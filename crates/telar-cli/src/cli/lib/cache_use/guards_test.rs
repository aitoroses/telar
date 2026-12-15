#[cfg(test)]
mod tests {
    use super::super::super::home::{InstallationHome, files_for_dir};
    use super::super::super::seat_state::{guard_seat, guard_seat_in};
    use super::super::super::turn_pool::TurnPool;
    use super::super::super::{default_evaluators, default_validators};
    use super::super::fixture_test::fixture::{
        Fixture, clean_consumers, decl_shared, expect_admitted, handoff_req, observe_count,
        shared_req, target,
    };
    use super::super::guard::ActivePathToken;
    use super::super::{
        CachePolicy, DeferReason, DenyReason, HandoffAction, ObservedConsumers, PendingResolution,
        PolicyAnchor, PolicyContext, PolicyDecision, PolicyObserver, PolicyOutcome, PolicyStore,
        SharedUsePermit, StaticObserver,
    };
    use core::marker::PhantomData;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use telar_core::case::Engine;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::files::{Attempt, Outcome, Reservations, Reserve};
    use telar_store::sqlite::SqliteTrailStore;

    type SyncBarriers = (Arc<Barrier>, Arc<Barrier>, Arc<Barrier>);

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
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);

        let mut obs = clean_consumers();
        obs.extra_route_seats.insert(s2.as_str().to_owned());
        obs.extra_route_seats.insert(s1.as_str().to_owned());
        let hreq = handoff_req(vec![target("telar/shared")], "op-order");

        let held_s2 = guard_seat(&fx.home, s2.as_str()).unwrap();
        assert!(matches!(
            fx.policy(Some(&res)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(obs.clone()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Denied(DenyReason::OutOfOrderSeatLock(_))
        ));
        drop(held_s2);

        let nested = expect_admitted(fx.policy(Some(&res)).with_exclusive_handoff(
            &hreq,
            &StaticObserver(obs),
            |_scope| {
                let nreq = shared_req(vec![target("telar/other")], s1.as_str(), "att-n", "l-n");
                let inner = fx
                    .policy(Some(&res))
                    .try_shared_use(&nreq, &StaticObserver(clean_consumers()));
                (HandoffAction::Abort, inner)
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
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared")]);
        let rev_before = res.reservations().observe().unwrap().revision();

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

        let mut obs = clean_consumers();
        obs.extra_route_seats.insert(s2.as_str().to_owned());
        obs.extra_route_seats.insert(s1.as_str().to_owned());
        let hreq = handoff_req(vec![target("telar/shared")], "op-seat-busy");
        assert!(matches!(
            fx.policy(Some(&res)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(obs),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::SeatContended(ref s)) if s == s2.as_str()
        ));
        assert!(seat_unlocked_from_other_thread(
            &fx.home.state_dir,
            s1.as_str()
        ));
        assert_eq!(res.reservations().observe().unwrap().revision(), rev_before);

        release.wait();
        holder.join().unwrap();
    }

    #[test]
    fn path_contention_unwind_leaves_no_leaked_locks() {
        let mut fx = Fixture::new("cache-use-path-contention", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared")]);

        let (locked, release) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
        let holder = spawn_path_holder(
            res.reservations().clone(),
            fx.roots.granted.join("cache"),
            fx.declarations[0].key(),
            s1.as_str().to_owned(),
            (Arc::clone(&locked), Arc::clone(&release)),
        );
        locked.wait();

        let hreq = handoff_req(vec![target("telar/shared")], "op-path-busy");
        assert!(matches!(
            fx.policy(Some(&res)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(seat_unlocked_from_other_thread(
            &fx.home.state_dir,
            s1.as_str()
        ));

        release.wait();
        holder.join().unwrap();

        assert!(matches!(
            fx.policy(Some(&res)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn new_user_between_snapshot_and_admission_unwinds_cleanly() {
        let mut fx = Fixture::new("cache-use-new-user-unwind", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared")]);

        let c_pre = AtomicUsize::new(0);
        let obs_pre = observe_count(|| bump_on(&c_pre, 1, s1.as_str(), s2.as_str()));
        let sreq = shared_req(vec![target("telar/shared")], s1.as_str(), "att-nu-1", "l-1");
        assert!(matches!(
            fx.policy(Some(&res)).try_shared_use(&sreq, &obs_pre),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(res.reservations().observe().unwrap().uses(), []);

        let c_post = AtomicUsize::new(0);
        let obs_post = observe_count(|| bump_on(&c_post, 2, s1.as_str(), s2.as_str()));
        let sreq2 = shared_req(vec![target("telar/shared")], s1.as_str(), "att-nu-2", "l-2");
        assert!(matches!(
            fx.policy(Some(&res)).try_shared_use(&sreq2, &obs_post),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(res.reservations().observe().unwrap().uses(), []);

        let c_hand = AtomicUsize::new(0);
        let obs_hand = observe_count(|| bump_on(&c_hand, 2, s1.as_str(), s2.as_str()));
        let hreq = handoff_req(vec![target("telar/shared")], "op-handoff-nu");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs_hand, |_| (HandoffAction::Transfer, ())),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(res.reservations().observe().unwrap().pending(), []);
    }

    #[test]
    fn ambiguous_and_unresolved_bindings_preserved_on_unwind() {
        let mut fx = Fixture::new("cache-use-ambiguous-bind", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared")]);
        let out = files_for_dir(&fx.roots.granted.join("cache")).unwrap();
        let set = vec![Reserve {
            out,
            key: fx.declarations[0].key(),
            relative: String::from("telar/shared"),
        }];
        let unresolved = res
            .reservations()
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
            fx.policy(Some(&res)).with_exclusive_handoff(
                &hreq,
                &StaticObserver(clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        let seen = res.reservations().observe().unwrap();
        res.reservations().clear(&seen, "att-unresolved").unwrap();
        assert_ambiguous_binding_preserved(&fx, &res, &set, s1.as_str(), &hreq);
    }

    fn assert_ambiguous_binding_preserved(
        fx: &Fixture,
        res: &PolicyStore,
        items: &[Reserve],
        seat: &str,
        hreq: &super::super::HandoffRequest,
    ) {
        let ambig = res
            .reservations()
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
            fx.policy(Some(res)).with_exclusive_handoff(
                hreq,
                &StaticObserver(clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(res.reservations().observe().unwrap().uses().len(), 1);
    }

    #[test]
    fn pending_handoff_blocks_until_explicit_fresh_resolution() {
        let mut fx = Fixture::new("cache-use-pending-handoff", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared")]);
        let obs = StaticObserver(clean_consumers());

        let hreq = handoff_req(vec![target("telar/shared")], "op-pending-1");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::LeavePending, ())),
            PolicyDecision::Admitted(())
        ));
        let grant = res.reservations().observe().unwrap().pending()[0]
            .grant
            .clone();

        let sreq = shared_req(vec![target("telar/shared")], s1.as_str(), "att-p", "l-p");
        assert!(matches!(
            fx.policy(Some(&res)).try_shared_use(&sreq, &obs),
            PolicyDecision::Deferred(DeferReason::PendingHandoff(_))
        ));
        let kept = expect_admitted(fx.policy(Some(&res)).reconcile(&[], &obs));
        assert_eq!(kept.pending().len(), 1);

        let mut wrong = clean_consumers();
        wrong.pending_resolutions.push(PendingResolution {
            operation: String::from("op-pending-1"),
            grant: String::from("stale-grant"),
            outcome: Outcome::Aborted,
        });
        assert!(matches!(
            fx.policy(Some(&res)).reconcile(&[], &StaticObserver(wrong)),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));

        let mut exact = clean_consumers();
        exact.pending_resolutions.push(PendingResolution {
            operation: String::from("op-pending-1"),
            grant,
            outcome: Outcome::Aborted,
        });
        let done = expect_admitted(fx.policy(Some(&res)).reconcile(&[], &StaticObserver(exact)));
        assert_eq!(done.pending(), []);
        expect_admitted(fx.policy(Some(&res)).try_shared_use(&sreq, &obs))
            .finish(&res)
            .unwrap();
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

    fn bump_on(counter: &AtomicUsize, at: usize, s1: &str, s2: &str) -> ObservedConsumers {
        let n = counter.fetch_add(1, Ordering::SeqCst);
        let mut c = clean_consumers();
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
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);
        let other_key = fx.declarations[1].key();

        let obs_shared = make_intervening_observer(
            res.reservations().clone(),
            fx.roots.granted.join("cache"),
            other_key,
            2,
            "att-intervene-s",
        );
        let sreq = shared_req(
            vec![target("telar/shared")],
            s1.as_str(),
            "att-raced-s",
            "l-raced-s",
        );
        assert!(matches!(
            fx.policy(Some(&res)).try_shared_use(&sreq, &obs_shared),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert_eq!(res.reservations().observe().unwrap().uses(), []);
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
        let (res, _anchor) = fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);
        let other_key = fx.declarations[1].key();

        let obs_handoff = make_intervening_observer(
            res.reservations().clone(),
            fx.roots.granted.join("cache"),
            other_key,
            2,
            "att-intervene-h",
        );
        let hreq = handoff_req(vec![target("telar/shared")], "op-raced-h");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs_handoff, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert_eq!(res.reservations().observe().unwrap().pending(), []);
    }

    #[test]
    fn mismatched_installation_store_refused_at_policy_construction_before_callback() {
        let mut fx_a = Fixture::new("cache-use-bound-store-a", &[decl_shared("telar/shared")]);
        let fx_b = Fixture::new("cache-use-bound-store-b", &[decl_shared("telar/shared")]);
        let sid_a = fx_a.add_active_seat();
        fx_a.create_tagged_dir("cache", "telar/shared");
        fx_b.create_tagged_dir("cache", "telar/shared");
        let (store_a, _anchor_a) = fx_a.enroll_clean(&[target("telar/shared")]);
        let (store_b, anchor_b) = fx_b.enroll_clean(&[target("telar/shared")]);
        let obs = StaticObserver(clean_consumers());

        let sreq = shared_req(
            vec![target("telar/shared")],
            sid_a.as_str(),
            "att-live-a",
            "l-live-a",
        );
        let permit_a = expect_admitted(fx_a.policy(Some(&store_a)).try_shared_use(&sreq, &obs));
        permit_a.associate().unwrap();
        drop(permit_a);

        let rev_b_before = store_b.reservations().observe().unwrap().revision();
        assert!(matches!(
            fx_a.try_policy(Some(&store_b)),
            Err(PolicyOutcome::Denied(DenyReason::StoreMismatch(_)))
        ));
        assert!(matches!(
            fx_a.policy(None).reopen(&anchor_b),
            Err(PolicyOutcome::Denied(DenyReason::StoreMismatch(_)))
        ));
        assert_eq!(
            store_b.reservations().observe().unwrap().revision(),
            rev_b_before
        );

        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-a-still-blocked");
        assert!(matches!(
            fx_a.policy(Some(&store_a))
                .with_exclusive_handoff(&hreq, &obs, |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
    }

    struct InterveningCommitObserver {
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
            Ok(clean_consumers())
        }
    }

    fn make_intervening_observer(
        res: Reservations,
        cache_dir: PathBuf,
        other_key: String,
        trigger_at: usize,
        attempt_id: &str,
    ) -> InterveningCommitObserver {
        InterveningCommitObserver {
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
        assert!(!(&SendProbe::<SharedUsePermit>(PhantomData)).is_send());
        assert!(SyncProbe::<String>(PhantomData).is_sync());
        assert!(!(&SyncProbe::<ActivePathToken>(PhantomData)).is_sync());
        assert!(!(&SyncProbe::<SharedUsePermit>(PhantomData)).is_sync());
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
        let (res, anchor) = fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);
        let obs = StaticObserver(clean_consumers());

        let (b1, b2, b3) = (
            Arc::new(Barrier::new(2)),
            Arc::new(Barrier::new(2)),
            Arc::new(Barrier::new(2)),
        );
        let bg = spawn_thread_b_policy(
            (&fx, anchor, s2.as_str().to_owned()),
            (Arc::clone(&b1), Arc::clone(&b2), Arc::clone(&b3)),
        );

        let sreq = shared_req(
            vec![target("telar/shared")],
            s1.as_str(),
            "att-ct-a",
            "l-ct-a",
        );
        let permit_a = expect_admitted(fx.policy(Some(&res)).try_shared_use(&sreq, &obs));
        let nested_req = shared_req(
            vec![target("telar/other")],
            s2.as_str(),
            "att-ct-n",
            "l-ct-n",
        );
        assert!(matches!(
            fx.policy(Some(&res)).try_shared_use(&nested_req, &obs),
            PolicyDecision::Denied(DenyReason::SeatUnderPathForbidden(_))
        ));
        b1.wait();
        b2.wait();
        permit_a.finish(&res).unwrap();
        let hreq_a = handoff_req(vec![target("telar/shared")], "op-ct-a-reacquire");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq_a, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
        b3.wait();
        bg.join().unwrap();
    }

    fn reopen_thread_b_engine(home: &InstallationHome) -> Engine<SqliteTrailStore, ManualClock> {
        let db = home
            .share_files()
            .unwrap()
            .open_existing_sqlite("trail.sqlite")
            .unwrap();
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
        (fx, anchor, seat): (&Fixture, PolicyAnchor, String),
        (b1, b2, b3): SyncBarriers,
    ) -> thread::JoinHandle<()> {
        let (home_b, roots_b) = (fx.home.clone(), fx.roots.clone());
        let (roster_b, seating_b) = (fx.roster.clone(), fx.seating.clone());
        let (shared_b, decls_b) = (fx.shared_caches.clone(), fx.declarations.clone());
        thread::spawn(move || {
            b1.wait();
            let engine = reopen_thread_b_engine(&home_b);
            let pool = TurnPool::default();
            let ctx = PolicyContext {
                instance: "demo",
                roster: &roster_b,
                seating: &seating_b,
                shared_caches: &shared_b,
                declarations: &decls_b,
                roots: &roots_b,
                engine: &engine,
                home: &home_b,
                pool: &pool,
            };
            let res_b = CachePolicy::new(ctx, None)
                .unwrap()
                .reopen(&anchor)
                .unwrap();
            let policy = CachePolicy::new(ctx, Some(&res_b)).unwrap();
            let obs = StaticObserver(clean_consumers());
            let other_req = shared_req(vec![target("telar/other")], &seat, "att-ct-b", "l-ct-b");
            expect_admitted(policy.try_shared_use(&other_req, &obs))
                .finish(&res_b)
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
