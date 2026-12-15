#[cfg(test)]
mod tests {
    use super::super::super::conversation_auth::Binding as AuthBinding;
    use super::super::super::conversation_requests::{ConversationRequests, Target as ReqTarget};
    use super::super::super::seat_state::write_seat_state;
    use super::super::fixture_test::fixture::{
        Fixture, clean_consumers, decl_ended, expect_admitted, handoff_req, shared_req, target,
    };
    use super::super::{
        BaselineStatus, DeferReason, DenyReason, HandoffAction, ObservedConsumers, PendingStart,
        PolicyDecision, PolicyObserver, StaticObserver, Subject, TerminalHold,
    };
    use serde_json::json;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use telar_core::protocol::ExactJson;
    use telar_powers::files::Reservations;
    use telar_std::host::{ActiveLease, RunnerState, SeatRunnerState};

    #[test]
    fn ended_seat_owner_missing_and_active_defer_while_settled_ended_clears() {
        let mut fx = Fixture::new(
            "cache-use-owner-states",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let sid = fx.add_active_seat();
        let active_rel = format!("telar/cargo-{}", sid.as_str());
        let missing_rel = "telar/cargo-s-000099";
        fx.create_tagged_dir("cache", &active_rel);
        fx.create_tagged_dir("cache", missing_rel);
        let (res, _anchor) = fx.enroll_clean(&[target(&active_rel), target(missing_rel)]);
        let obs = StaticObserver(clean_consumers());

        let miss_req = handoff_req(vec![target(missing_rel)], "op-missing");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&miss_req, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::MissingOwner(ref s)) if s == "s-000099"
        ));

        let live_req = handoff_req(vec![target(&active_rel)], "op-active");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&live_req, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::ActiveOwner(ref s)) if s == sid.as_str()
        ));

        let sreq = shared_req(vec![target(&active_rel)], sid.as_str(), "att-1", "l-1");
        let permit = expect_admitted(fx.policy(Some(&res)).try_shared_use(&sreq, &obs));
        permit.finish(&res).unwrap();

        fx.end_seat(&sid);
        let control = fx
            .policy(Some(&res))
            .with_exclusive_handoff(&live_req, &obs, |scope| {
                assert_eq!(scope.operation(), "op-active");
                assert_eq!(scope.selections().len(), 1);
                assert_eq!(scope.paths().len(), 1);
                assert!(scope.selections()[0].logical_bytes() > 0);
                (HandoffAction::Abort, 42_u32)
            });
        assert!(matches!(control, PolicyDecision::Admitted(42)));
    }

    #[test]
    fn ended_seat_spelling_wrong_refused_and_capture_seat_canonical_admitted() {
        let mut fx = Fixture::new(
            "cache-use-seat-spelling",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let sid = fx.add_active_seat();
        fx.end_seat(&sid);
        let canonical_rel = format!("telar/cargo-{}", sid.as_str());
        fx.create_tagged_dir("cache", &canonical_rel);
        let (res, _anchor) = fx.enroll_clean(&[target(&canonical_rel)]);
        let obs = StaticObserver(clean_consumers());

        for bad in [
            "telar/cargo-s-1",
            "telar/cargo-s-0000001",
            "telar/cargo-S-000001",
            "telar/cargo-s-+00001",
            "telar/cargo-s-000001/extra",
            "telar/other-s-000001",
        ] {
            let req = handoff_req(vec![target(bad)], "op-bad-spelling");
            assert!(
                matches!(
                    fx.policy(Some(&res))
                        .with_exclusive_handoff(&req, &obs, |_| (HandoffAction::Abort, ())),
                    PolicyDecision::Denied(DenyReason::InvalidSeatSpelling(_))
                ),
                "expected InvalidSeatSpelling for {bad}"
            );
        }

        let good_req = handoff_req(vec![target(&canonical_rel)], "op-good-spelling");
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&good_req, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn ended_seat_owner_staged_conflict_unproven_and_lease_defer_readonly() {
        let mut fx = Fixture::new(
            "cache-use-ended-seat-gates-a",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let sid = fx.add_active_seat();
        fx.end_seat(&sid);
        let rel = format!("telar/cargo-{}", sid.as_str());
        fx.create_tagged_dir("cache", &rel);
        let (res, _anchor) = fx.enroll_clean(&[target(&rel)]);
        let obs = StaticObserver(clean_consumers());
        let hreq = handoff_req(vec![target(&rel)], "op-gate-a");

        fx.write_staged_ready(sid.as_str());
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        fx.write_staged_resolving(sid.as_str());
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        let comp = fx
            .home
            .state_dir
            .join("completions")
            .join(format!("{}.json", sid.as_str()));
        assert!(comp.exists());
        fs::remove_file(&comp).unwrap();

        assert_dirty_state_defers(&fx, &res, sid.as_str(), &hreq);
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    fn assert_dirty_state_defers(
        fx: &Fixture,
        res: &Reservations,
        seat: &str,
        hreq: &super::super::HandoffRequest,
    ) {
        let obs = StaticObserver(clean_consumers());
        let mut dirty = SeatRunnerState {
            last_state: RunnerState::Idle,
            completion_conflict: Some(String::from("COMPLETION_CONFLICT: prior")),
            ..SeatRunnerState::default()
        };
        write_seat_state(&fx.home, seat, &dirty).unwrap();
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        dirty.completion_conflict = None;
        dirty.launch_unresolved = true;
        write_seat_state(&fx.home, seat, &dirty).unwrap();
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        dirty.launch_unresolved = false;
        dirty.active_pgid = Some(42_424);
        write_seat_state(&fx.home, seat, &dirty).unwrap();
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        assert_eq!(
            fx.home.read_seat_state(seat).unwrap().active_pgid,
            Some(42_424)
        );
        dirty.active_pgid = None;
        dirty.lease = Some(ActiveLease {
            machine: String::from("cap"),
            case: String::from("c-000001"),
            turn: String::from("turn-1"),
            renew_at: 2_000,
            heartbeat_ms: 1_000,
            expires_after_ms: 5_000,
            limited_until: None,
        });
        write_seat_state(&fx.home, seat, &dirty).unwrap();
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatHasLease(_))
        ));
        dirty.lease = None;
        write_seat_state(&fx.home, seat, &dirty).unwrap();
    }

    #[test]
    fn ended_seat_owner_hold_request_pool_and_pending_start_defer() {
        let mut fx = Fixture::new(
            "cache-use-ended-seat-gates-b",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let sid = fx.add_active_seat();
        fx.end_seat(&sid);
        let rel = format!("telar/cargo-{}", sid.as_str());
        let dir = fx.create_tagged_dir("cache", &rel);
        let (res, _anchor) = fx.enroll_clean(&[target(&rel)]);
        let obs = StaticObserver(clean_consumers());
        let hreq = handoff_req(vec![target(&rel)], "op-gate-b");

        fx.write_hold_file(sid.as_str());
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatHeld(_))
        ));
        fx.home.remove_seat_hold(sid.as_str()).unwrap();

        let journal = ConversationRequests::for_home(&fx.home);
        let auth = AuthBinding {
            instance: String::from("demo"),
            surface: String::from("surface-a"),
            seat: sid.as_str().to_owned(),
            generation: String::from("gen-1"),
        };
        journal
            .submit(&auth, "req-1", &ReqTarget::new("p", "s", "a"), "hello")
            .unwrap();
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatReserved(_))
        ));
        let mut sink = Vec::new();
        journal.end(sid.as_str(), &mut sink).unwrap();

        fx.pool.hold_recovery(sid.as_str());
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatPoolActive(_))
        ));
        fx.pool.settle_recovery(sid.as_str());

        assert_runtime_holds_defer(&fx, &res, sid.as_str(), &dir, &hreq);
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    fn assert_runtime_holds_defer(
        fx: &Fixture,
        res: &Reservations,
        seat: &str,
        dir: &Path,
        hreq: &super::super::HandoffRequest,
    ) {
        let mut with_start = clean_consumers();
        with_start.pending_starts.push(PendingStart {
            subject: Subject::Seat(seat.to_owned()),
            route: String::from("worker/acct-a"),
            paths: vec![dir.to_path_buf()],
        });
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &StaticObserver(with_start), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::PendingStart(_))
        ));
        let mut with_term = clean_consumers();
        with_term.terminal_holds.push(TerminalHold {
            seat: seat.to_owned(),
            surface: String::from("attach-tty"),
            paths: vec![dir.to_path_buf()],
        });
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &StaticObserver(with_term), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::SeatHeld(_))
        ));
    }

    #[test]
    fn ended_seat_handoff_guards_shared_live_route_and_rejects_invalid_route_seat() {
        let mut fx = Fixture::new(
            "cache-use-ended-live-route",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.end_seat(&s1);
        fx.pool.hold_recovery(s2.as_str());
        let rel_a = format!("telar/cargo-{}", s1.as_str());
        let rel_b = format!("telar/cargo-{}", s2.as_str());
        let dir_a = fx.create_tagged_dir("cache", &rel_a);
        let dir_b = fx.create_tagged_dir("cache", &rel_b);
        let (res, _anchor) = fx.enroll_clean(&[target(&rel_a), target(&rel_b)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-ended-shared-route");
        let obs = StaticObserver(clean_consumers());

        fx.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .insert(
                String::from("cacheDir"),
                ExactJson::String(dir_a.to_str().unwrap().to_owned()),
            );
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::SeatPoolActive(ref s)) if s == s2.as_str()
        ));
        assert!(!called.load(Ordering::SeqCst));

        fx.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .clear();
        assert_runner_route_disjoint_and_invalid_seat(
            &fx,
            &res,
            (&hreq, s2.as_str()),
            (&dir_a, &dir_b),
        );
    }

    fn assert_runner_route_disjoint_and_invalid_seat(
        fx: &Fixture,
        res: &Reservations,
        (hreq, s2): (&super::super::HandoffRequest, &str),
        (dir_a, dir_b): (&Path, &Path),
    ) {
        let obs = StaticObserver(clean_consumers());
        let set_route = |dir: &Path| {
            let entry = json!({
                s2: {
                    "runner": "demo/runner/fake/1",
                    "options": { "targetDir": dir.to_str().unwrap() }
                }
            });
            fs::write(
                fx.home.share_dir.join("seat-runners.json"),
                format!("{entry}\n"),
            )
            .unwrap();
        };

        set_route(dir_a);
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &obs, |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::SeatPoolActive(ref s)) if s == s2
        ));
        assert!(!called.load(Ordering::SeqCst));

        set_route(dir_b);
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));

        let mut bad_route = clean_consumers();
        bad_route.extra_route_seats.insert(String::from("S-000002"));
        let bad_called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &StaticObserver(bad_route), |_| {
                    bad_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::AmbiguousBinding(_))
        ));
        assert!(!bad_called.load(Ordering::SeqCst));
    }

    #[derive(Clone, Copy)]
    enum EnrollFlip {
        DirtyBaseline,
        BumpRevision,
    }

    struct FlipEnrollObserver {
        calls: AtomicUsize,
        flip_at: usize,
        flip: EnrollFlip,
    }

    impl PolicyObserver for FlipEnrollObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut c = clean_consumers();
            if n < self.flip_at {
                return Ok(c);
            }
            match self.flip {
                EnrollFlip::DirtyBaseline => {
                    c.baseline = Some(BaselineStatus::Unknown(String::from("raced")));
                }
                EnrollFlip::BumpRevision => c.revision = 1,
            }
            Ok(c)
        }
    }

    #[test]
    fn enroll_holds_and_revalidates_clean_baseline_under_seat_guards() {
        let fx_pre = Fixture::new(
            "cache-use-enroll-reval-pre",
            &[decl_ended("telar/cargo-{seat}")],
        );
        fx_pre.create_tagged_dir("cache", "telar/cargo-s-000001");
        let obs_pre = FlipEnrollObserver {
            calls: AtomicUsize::new(0),
            flip_at: 1,
            flip: EnrollFlip::DirtyBaseline,
        };
        assert!(matches!(
            fx_pre
                .policy(None)
                .enroll(&[target("telar/cargo-s-000001")], &[], &obs_pre),
            PolicyDecision::Denied(DenyReason::UnknownBaseline(_))
        ));
        assert!(!fx_pre.home.state_dir.join("reserve").exists());

        let fx_post = Fixture::new(
            "cache-use-enroll-reval-post",
            &[decl_ended("telar/cargo-{seat}")],
        );
        fx_post.create_tagged_dir("cache", "telar/cargo-s-000001");
        let obs_post = FlipEnrollObserver {
            calls: AtomicUsize::new(0),
            flip_at: 2,
            flip: EnrollFlip::BumpRevision,
        };
        assert!(matches!(
            fx_post
                .policy(None)
                .enroll(&[target("telar/cargo-s-000001")], &[], &obs_post),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
    }
}
