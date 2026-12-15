#[cfg(test)]
mod tests {
    use super::super::super::home::files_for_dir;
    use super::super::super::seat_state::{guard_seat, guard_seat_in};
    use super::super::fixture_test::fixture::{
        Fixture, clean_consumers, decl_shared, expect_admitted, handoff_req, observe_count,
        shared_req, target,
    };
    use super::super::{
        DeferReason, DenyReason, HandoffAction, PendingResolution, PolicyDecision, StaticObserver,
    };
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::thread;
    use telar_powers::files::{Attempt, Outcome, Reservations, Reserve};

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
        let rev_before = res.observe().unwrap().revision();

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
        assert_eq!(res.observe().unwrap().revision(), rev_before);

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
            res.clone(),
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
        assert_eq!(res.observe().unwrap().uses(), []);

        let c_post = AtomicUsize::new(0);
        let obs_post = observe_count(|| bump_on(&c_post, 2, s1.as_str(), s2.as_str()));
        let sreq2 = shared_req(vec![target("telar/shared")], s1.as_str(), "att-nu-2", "l-2");
        assert!(matches!(
            fx.policy(Some(&res)).try_shared_use(&sreq2, &obs_post),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(res.observe().unwrap().uses(), []);

        let c_hand = AtomicUsize::new(0);
        let obs_hand = observe_count(|| bump_on(&c_hand, 2, s1.as_str(), s2.as_str()));
        let hreq = handoff_req(vec![target("telar/shared")], "op-handoff-nu");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs_hand, |_| (HandoffAction::Transfer, ())),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(res.observe().unwrap().pending(), []);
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
            fx.policy(Some(res)).with_exclusive_handoff(
                hreq,
                &StaticObserver(clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(res.observe().unwrap().uses().len(), 1);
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
        let grant = res.observe().unwrap().pending()[0].grant.clone();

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

    fn bump_on(
        counter: &AtomicUsize,
        at: usize,
        s1: &str,
        s2: &str,
    ) -> super::super::ObservedConsumers {
        let n = counter.fetch_add(1, Ordering::SeqCst);
        let mut c = clean_consumers();
        c.extra_route_seats.insert(s1.to_owned());
        if n >= at {
            c.revision = 1;
            c.extra_route_seats.insert(s2.to_owned());
        }
        c
    }
}
