#[cfg(test)]
mod tests {
    use super::super::super::home::{InstallationHome, files_for_dir};
    use super::super::super::seat_state::{guard_seat, guard_seat_in};
    use super::super::super::turn_pool::TurnPool;
    use super::super::super::{default_evaluators, default_validators};
    use super::super::fixture_test::fixture::{
        ControlledObserver, Fixture, decl_shared, expect_admitted, handoff_req, observe_count,
        shared_req, target,
    };
    use super::super::guard::ActivePathToken;
    use super::super::{
        AssociatedUsePermit, CachePolicy, CheckedInstallation, DeferReason, DenyReason,
        HandoffAction, ObservedConsumers, PendingResolution, PolicyDecision, PolicyObserver,
        ReservedUsePermit,
    };
    use core::marker::PhantomData;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use telar_core::case::Engine;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::files::{Attempt, Outcome, Reservations, Reserve};
    use telar_store::sqlite::SqliteTrailStore;

    type SyncBarriers = (Arc<Barrier>, Arc<Barrier>, Arc<Barrier>);

    fn reopen_raw_reservations(fx: &Fixture) -> Reservations {
        let excl = super::super::store::load_under_exclusion(
            &CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                .unwrap(),
        )
        .unwrap();
        let (_, super::super::store::LoadedEnrollment::Ready(ready)) = excl.into_parts() else {
            panic!("expected Ready store");
        };
        ready.reservations
    }

    #[test]
    fn seat_guard_ordering_and_out_of_order_or_under_path_refused() {
        let mut fx = Fixture::new(
            "cache-use-seat-guard-order",
            &[decl_shared("telar/shared"), decl_shared("telar/other")],
        );
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.create_tagged_dir("cache", "telar/other");
        fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);

        let mut obs = fx.clean_consumers();
        obs.extra_route_seats.insert(s2.as_str().to_owned());
        obs.extra_route_seats.insert(s1.as_str().to_owned());
        let hreq = handoff_req(vec![target("telar/shared")], "op-order");

        let held_s2 = guard_seat(&fx.home, s2.as_str()).unwrap();
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(obs.clone()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Denied(DenyReason::OutOfOrderSeatLock(_))
        ));
        drop(held_s2);

        let nested = expect_admitted(fx.policy().with_exclusive_handoff(
            &hreq,
            &fx.observer(obs),
            |_scope| {
                let nreq = shared_req(vec![target("telar/other")], s1.as_str(), "att-n", "l-n");
                let inner_obs = fx.observer(fx.clean_consumers());
                let inner = fx.policy().try_shared_use(&nreq, &inner_obs);
                let res = match inner {
                    PolicyDecision::Denied(r) => PolicyDecision::Denied(r),
                    PolicyDecision::Deferred(r) => PolicyDecision::Deferred(r),
                    PolicyDecision::EmptyPass => PolicyDecision::EmptyPass,
                    PolicyDecision::Admitted(_) => PolicyDecision::Admitted(()),
                };
                (HandoffAction::Abort, res)
            },
        ));
        assert!(matches!(
            nested,
            PolicyDecision::Denied(DenyReason::SeatUnderPathForbidden(_))
        ));
    }

    #[test]
    fn seat_guard_second_seat_contention_unwinds_first_with_zero_path_work() {
        let mut fx = Fixture::new("cache-use-seat-contention", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let rev_before = fx.observe_ready().revision();

        let state_dir = fx.home.state_dir.clone();
        let s2_name = s2.as_str().to_owned();
        let locked = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let (l_bg, r_bg) = (Arc::clone(&locked), Arc::clone(&release));
        let holder = thread::spawn(move || {
            let _guard = guard_seat_in(&state_dir, &s2_name).unwrap();
            l_bg.wait();
            r_bg.wait();
        });
        locked.wait();

        let mut obs = fx.clean_consumers();
        obs.extra_route_seats.insert(s2.as_str().to_owned());
        obs.extra_route_seats.insert(s1.as_str().to_owned());
        let hreq = handoff_req(vec![target("telar/shared")], "op-seat-busy");
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &fx.observer(obs),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::SeatContended(ref s)) if s == s2.as_str()
        ));
        assert!(seat_unlocked_from_other_thread(
            &fx.home.state_dir,
            s1.as_str()
        ));
        assert_eq!(fx.observe_ready().revision(), rev_before);

        release.wait();
        holder.join().unwrap();
        fx.writers
            .sync_reservation_rev(fx.observe_ready().revision());
    }

    #[test]
    fn path_contention_unwind_leaves_no_leaked_locks() {
        let mut fx = Fixture::new("cache-use-path-contention", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let raw_res = reopen_raw_reservations(&fx);

        let (locked, release) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let holder = spawn_path_holder(
            raw_res,
            fx.granted_dir().join("cache"),
            fx.config.disposable_caches[0].key(),
            s1.as_str().to_owned(),
            (Arc::clone(&locked), Arc::clone(&release)),
        );
        locked.wait();

        let hreq = handoff_req(vec![target("telar/shared")], "op-path-busy");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(fx.clean_consumers()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(seat_unlocked_from_other_thread(
            &fx.home.state_dir,
            s1.as_str()
        ));

        release.wait();
        holder.join().unwrap();
        fx.writers
            .sync_reservation_rev(fx.observe_ready().revision());

        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(fx.clean_consumers()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn new_user_between_snapshot_and_admission_unwinds_cleanly() {
        let mut fx = Fixture::new("cache-use-new-user-unwind", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let base = fx.clean_consumers();

        let c_pre = AtomicUsize::new(0);
        let obs_pre = observe_count(|| bump_on(&base, &c_pre, 1, s1.as_str(), s2.as_str()));
        let sreq = shared_req(vec![target("telar/shared")], s1.as_str(), "att-nu-1", "l-1");
        assert!(matches!(
            fx.policy().try_shared_use(&sreq, &obs_pre),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(fx.observe_ready().uses(), []);

        let c_post = AtomicUsize::new(0);
        let obs_post = observe_count(|| bump_on(&base, &c_post, 2, s1.as_str(), s2.as_str()));
        let sreq2 = shared_req(vec![target("telar/shared")], s1.as_str(), "att-nu-2", "l-2");
        assert!(matches!(
            fx.policy().try_shared_use(&sreq2, &obs_post),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(fx.observe_ready().uses(), []);

        let c_hand = AtomicUsize::new(0);
        let obs_hand = observe_count(|| bump_on(&base, &c_hand, 2, s1.as_str(), s2.as_str()));
        let hreq = handoff_req(vec![target("telar/shared")], "op-handoff-nu");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs_hand, |_| (HandoffAction::Transfer, ())),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(fx.observe_ready().pending(), []);
    }

    #[test]
    fn ambiguous_and_unresolved_bindings_preserved_on_unwind() {
        let mut fx = Fixture::new("cache-use-ambiguous-bind", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let res = reopen_raw_reservations(&fx);
        let out = files_for_dir(&fx.granted_dir().join("cache")).unwrap();
        let set = vec![Reserve {
            out,
            key: fx.config.disposable_caches[0].key(),
            relative: String::from("telar/shared"),
        }];
        let unresolved = res
            .try_use(
                &set,
                &Attempt {
                    seat: s1.as_str().to_owned(),
                    purpose: String::from("turn"),
                    id: String::from("att-unresolved"),
                },
            )
            .unwrap();
        drop(unresolved);

        let hreq = handoff_req(vec![target("telar/shared")], "op-unres");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(fx.clean_consumers()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        let seen = res.observe().unwrap();
        res.clear(&seen, "att-unresolved").unwrap();
        assert_ambiguous_binding_preserved(&fx, &res, &set, s1.as_str(), &hreq);
    }

    fn assert_ambiguous_binding_preserved(
        fx: &Fixture,
        res: &Reservations,
        items: &[Reserve],
        seat: &str,
        hreq: &super::super::HandoffRequest,
    ) {
        let ambig = res
            .try_use(
                items,
                &Attempt {
                    seat: seat.to_owned(),
                    purpose: String::from("turn"),
                    id: String::from("att-ambig"),
                },
            )
            .unwrap();
        ambig.associate("{not-valid-evidence").unwrap();
        drop(ambig);

        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &fx.observer(fx.clean_consumers()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 1);
    }

    #[test]
    fn pending_handoff_blocks_until_explicit_fresh_resolution() {
        let mut fx = Fixture::new("cache-use-pending-handoff", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let obs = fx.observer(fx.clean_consumers());

        let hreq = handoff_req(vec![target("telar/shared")], "op-pending-1");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::LeavePending, ())),
            PolicyDecision::Admitted(())
        ));
        let pending = fx.observe_ready().pending()[0].clone();
        let grant = pending.grant.clone();
        let gens: BTreeMap<(String, String), u64> = pending
            .paths
            .iter()
            .map(|p| ((p.root.clone(), p.relative.clone()), p.generation))
            .collect();

        let sreq = shared_req(vec![target("telar/shared")], s1.as_str(), "att-p", "l-p");
        assert!(matches!(
            fx.policy().try_shared_use(&sreq, &obs),
            PolicyDecision::Deferred(DeferReason::PendingHandoff(_))
        ));
        let kept = expect_admitted(fx.policy().reconcile(&[], &obs));
        assert_eq!(kept.pending().len(), 1);
        assert_pending_resolution_checks(&fx, &sreq, &grant, gens);
    }

    fn assert_pending_resolution_checks(
        fx: &Fixture,
        sreq: &super::super::SharedUseRequest,
        grant: &str,
        gens: BTreeMap<(String, String), u64>,
    ) {
        let obs = fx.observer(fx.clean_consumers());
        let mut wrong_grant = fx.clean_consumers();
        wrong_grant.pending_resolutions.push(PendingResolution {
            operation: String::from("op-pending-1"),
            grant: String::from("stale-grant"),
            generations: gens.clone(),
            outcome: Outcome::Aborted,
        });
        assert!(matches!(
            fx.policy().reconcile(&[], &fx.observer(wrong_grant)),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        let mut wrong_gen = fx.clean_consumers();
        wrong_gen.pending_resolutions.push(PendingResolution {
            operation: String::from("op-pending-1"),
            grant: grant.to_owned(),
            generations: BTreeMap::from([(
                (fx.root_str("cache"), String::from("telar/shared")),
                99,
            )]),
            outcome: Outcome::Aborted,
        });
        assert!(matches!(
            fx.policy().reconcile(&[], &fx.observer(wrong_gen)),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        let mut exact = fx.clean_consumers();
        exact.pending_resolutions.push(PendingResolution {
            operation: String::from("op-pending-1"),
            grant: grant.to_owned(),
            generations: gens,
            outcome: Outcome::Aborted,
        });
        let done = expect_admitted(fx.policy().reconcile(&[], &fx.observer(exact)));
        assert_eq!(done.pending(), []);
        expect_admitted(fx.policy().try_shared_use(sreq, &obs))
            .cancel_before_exposure()
            .unwrap();
    }

    #[test]
    fn pending_handoff_conflicting_resolutions_defer_in_both_orders_without_moving_revision() {
        let fx = Fixture::new("cache-use-pending-conflict", &[decl_shared("telar/shared")]);
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let obs = fx.observer(fx.clean_consumers());

        let hreq = handoff_req(vec![target("telar/shared")], "op-pending-conflict");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::LeavePending, ())),
            PolicyDecision::Admitted(())
        ));
        let pending = fx.observe_ready().pending()[0].clone();
        let rev_before = fx.observe_ready().revision();
        let gens: BTreeMap<(String, String), u64> = pending
            .paths
            .iter()
            .map(|p| ((p.root.clone(), p.relative.clone()), p.generation))
            .collect();
        let make_res = |outcome| PendingResolution {
            operation: String::from("op-pending-conflict"),
            grant: pending.grant.clone(),
            generations: gens.clone(),
            outcome,
        };
        for pair in [
            vec![make_res(Outcome::Aborted), make_res(Outcome::Transferred)],
            vec![make_res(Outcome::Transferred), make_res(Outcome::Aborted)],
        ] {
            let mut conflict_obs = fx.clean_consumers();
            conflict_obs.pending_resolutions = pair;
            assert!(matches!(
                fx.policy().reconcile(&[], &fx.observer(conflict_obs)),
                PolicyDecision::Deferred(DeferReason::AmbiguousBinding(_))
            ));
            assert_eq!(fx.observe_ready().revision(), rev_before);
            assert_eq!(fx.observe_ready().pending().len(), 1);
        }
        let mut consistent = fx.clean_consumers();
        consistent
            .pending_resolutions
            .push(make_res(Outcome::Aborted));
        let resolved = expect_admitted(fx.policy().reconcile(&[], &fx.observer(consistent)));
        assert_eq!(resolved.pending(), []);
    }

    fn seat_unlocked_from_other_thread(state_dir: &Path, seat: &str) -> bool {
        let dir = state_dir.to_path_buf();
        let name = seat.to_owned();
        thread::spawn(move || guard_seat_in(&dir, &name).is_ok())
            .join()
            .unwrap()
    }

    fn spawn_path_holder(
        res: Reservations,
        cache_dir: PathBuf,
        key: String,
        seat: String,
        (locked, release): (Arc<Barrier>, Arc<Barrier>),
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            let out = files_for_dir(&cache_dir).unwrap();
            let items = vec![Reserve {
                out,
                key,
                relative: String::from("telar/shared"),
            }];
            let attempt = Attempt {
                seat,
                purpose: String::from("bg-use"),
                id: String::from("att-bg-contention"),
            };
            let guard = res.try_use(&items, &attempt).unwrap();
            locked.wait();
            release.wait();
            let seen = res.observe().unwrap();
            guard.finish(&seen).unwrap();
        })
    }

    fn bump_on(
        base: &ObservedConsumers,
        counter: &AtomicUsize,
        at: usize,
        s1: &str,
        s2: &str,
    ) -> ObservedConsumers {
        let n = counter.fetch_add(1, Ordering::SeqCst);
        let mut c = base.clone();
        c.extra_route_seats.insert(s1.to_owned());
        if n >= at {
            c.revision = 1;
            c.extra_route_seats.insert(s2.to_owned());
        }
        c
    }

    #[test]
    fn intervening_disjoint_commit_unwinds_shared_use_with_stale_observation() {
        let mut fx = Fixture::new(
            "cache-use-intervening-rev-shared",
            &[decl_shared("telar/shared"), decl_shared("telar/other")],
        );
        let s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.create_tagged_dir("cache", "telar/other");
        fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);
        let other_key = fx.config.disposable_caches[1].key();
        let raw_res = reopen_raw_reservations(&fx);

        let obs_shared = make_intervening_observer(
            fx.clean_observer(),
            raw_res,
            (fx.granted_dir().join("cache"), other_key),
            4,
            "att-intervene-s",
        );
        let sreq = shared_req(
            vec![target("telar/shared")],
            s1.as_str(),
            "att-raced-s",
            "l-raced-s",
        );
        assert!(matches!(
            fx.policy().try_shared_use(&sreq, &obs_shared),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert_eq!(fx.observe_ready().uses(), []);
    }

    #[test]
    fn intervening_disjoint_commit_unwinds_handoff_with_stale_observation() {
        let mut fx = Fixture::new(
            "cache-use-intervening-rev-handoff",
            &[decl_shared("telar/shared"), decl_shared("telar/other")],
        );
        let _s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.create_tagged_dir("cache", "telar/other");
        fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);
        let other_key = fx.config.disposable_caches[1].key();
        let raw_res = reopen_raw_reservations(&fx);

        let obs_handoff = make_intervening_observer(
            fx.clean_observer(),
            raw_res,
            (fx.granted_dir().join("cache"), other_key),
            4,
            "att-intervene-h",
        );
        let hreq = handoff_req(vec![target("telar/shared")], "op-raced-h");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs_handoff, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert_eq!(fx.observe_ready().pending(), []);
    }

    struct InterveningCommitObserver {
        handle: ControlledObserver,
        calls: AtomicUsize,
        trigger_at: usize,
        res: Reservations,
        cache_dir: PathBuf,
        other_key: String,
        attempt_id: String,
    }

    impl PolicyObserver for InterveningCommitObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == self.trigger_at {
                run_disjoint_commit_on_other_thread(
                    self.res.clone(),
                    self.cache_dir.clone(),
                    self.other_key.clone(),
                    self.attempt_id.clone(),
                );
            }
            self.handle.snapshot()
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            self.handle.controlled_handle_id()
        }
    }

    fn make_intervening_observer(
        handle: ControlledObserver,
        res: Reservations,
        (cache_dir, other_key): (PathBuf, String),
        trigger_at: usize,
        attempt_id: &str,
    ) -> InterveningCommitObserver {
        InterveningCommitObserver {
            handle,
            calls: AtomicUsize::new(0),
            trigger_at,
            res,
            cache_dir,
            other_key,
            attempt_id: attempt_id.to_owned(),
        }
    }

    fn run_disjoint_commit_on_other_thread(
        res: Reservations,
        cache_dir: PathBuf,
        other_key: String,
        attempt_id: String,
    ) {
        let done = Arc::new(Barrier::new(2));
        let bg = Arc::clone(&done);
        let handle = thread::spawn(move || {
            let out = files_for_dir(&cache_dir).unwrap();
            let items = vec![Reserve {
                out,
                key: other_key,
                relative: String::from("telar/other"),
            }];
            let attempt = Attempt {
                seat: String::from("publisher:other"),
                purpose: String::from("bg-disjoint"),
                id: attempt_id,
            };
            let guard = res.try_use(&items, &attempt).unwrap();
            let seen = res.observe().unwrap();
            guard.finish(&seen).unwrap();
            bg.wait();
        });
        done.wait();
        handle.join().unwrap();
    }

    #[test]
    fn shared_permit_is_non_send_and_cross_thread_release_reacquires_cleanly() {
        trait NotSend {
            fn is_send(&self) -> bool {
                false
            }
        }
        impl<T> NotSend for &SendProbe<T> {}
        struct SendProbe<T>(PhantomData<T>);
        impl<T: Send> SendProbe<T> {
            fn is_send(&self) -> bool {
                let _ = self;
                true
            }
        }
        trait NotSync {
            fn is_sync(&self) -> bool {
                false
            }
        }
        impl<T> NotSync for &SyncProbe<T> {}
        struct SyncProbe<T>(PhantomData<T>);
        impl<T: Sync> SyncProbe<T> {
            fn is_sync(&self) -> bool {
                let _ = self;
                true
            }
        }
        assert!(SendProbe::<String>(PhantomData).is_send());
        assert!(!(&SendProbe::<ActivePathToken>(PhantomData)).is_send());
        assert!(!(&SendProbe::<ReservedUsePermit<'_>>(PhantomData)).is_send());
        assert!(!(&SendProbe::<AssociatedUsePermit>(PhantomData)).is_send());
        assert!(SyncProbe::<String>(PhantomData).is_sync());
        assert!(!(&SyncProbe::<ActivePathToken>(PhantomData)).is_sync());
        assert!(!(&SyncProbe::<ReservedUsePermit<'_>>(PhantomData)).is_sync());
        assert!(!(&SyncProbe::<AssociatedUsePermit>(PhantomData)).is_sync());
        assert_cross_thread_independent_release_and_reacquire();
    }

    fn assert_cross_thread_independent_release_and_reacquire() {
        let mut fx = Fixture::new(
            "cache-use-cross-thread-release",
            &[decl_shared("telar/shared"), decl_shared("telar/other")],
        );
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.create_tagged_dir("cache", "telar/other");
        fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);
        let obs = fx.observer(fx.clean_consumers());

        let (b1, b2, b3) = (
            Arc::new(Barrier::new(2)),
            Arc::new(Barrier::new(2)),
            Arc::new(Barrier::new(2)),
        );
        let bg = spawn_thread_b_policy(
            (&fx, s2.as_str().to_owned()),
            (Arc::clone(&b1), Arc::clone(&b2), Arc::clone(&b3)),
        );

        let sreq = shared_req(
            vec![target("telar/shared")],
            s1.as_str(),
            "att-ct-a",
            "l-ct-a",
        );
        let permit_a = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        b1.wait();
        b2.wait();
        permit_a.cancel_before_exposure().unwrap();
        let hreq_a = handoff_req(vec![target("telar/shared")], "op-ct-a-reacquire");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq_a, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
        b3.wait();
        bg.join().unwrap();
    }

    fn reopen_thread_b_engine(
        home: &InstallationHome,
        writers: &super::super::fixture_test::fixture::FixtureWriters,
    ) -> Engine<SqliteTrailStore, ManualClock> {
        let db = writers.open_trail_rw(home).unwrap();
        let store = SqliteTrailStore::open_granted(db).unwrap();
        Engine::open_existing(
            store,
            ManualClock::new(TimestampMs::new(1_797_069_600_000)),
            default_validators(),
            (Box::new(default_evaluators()), |_| Ok(None)),
        )
        .unwrap()
    }

    fn spawn_thread_b_policy(
        (fx, seat): (&Fixture, String),
        (b1, b2, b3): SyncBarriers,
    ) -> thread::JoinHandle<()> {
        let home_b = fx.home.clone();
        let config_b = fx.config.clone();
        let writers_b = fx.writers.clone();
        let base_obs = fx.clean_consumers();
        thread::spawn(move || {
            b1.wait();
            let engine = reopen_thread_b_engine(&home_b, &writers_b);
            let pool = TurnPool::for_home(&home_b).unwrap();
            let inst =
                CheckedInstallation::new(&home_b, &config_b, &engine, &pool, &writers_b).unwrap();
            let policy = CachePolicy::new(inst);
            let obs = writers_b.observer(base_obs);
            let other_req = shared_req(vec![target("telar/other")], &seat, "att-ct-b", "l-ct-b");
            expect_admitted(policy.try_shared_use(&other_req, &obs))
                .cancel_before_exposure()
                .unwrap();
            let hreq_other = handoff_req(vec![target("telar/other")], "op-ct-b-other");
            assert!(matches!(
                policy.with_exclusive_handoff(&hreq_other, &obs, |_| (HandoffAction::Abort, ())),
                PolicyDecision::Admitted(())
            ));
            b2.wait();
            b3.wait();
            let hreq_shared = handoff_req(vec![target("telar/shared")], "op-ct-b-shared");
            assert!(matches!(
                policy.with_exclusive_handoff(&hreq_shared, &obs, |_| (HandoffAction::Abort, ())),
                PolicyDecision::Admitted(())
            ));
        })
    }
}
