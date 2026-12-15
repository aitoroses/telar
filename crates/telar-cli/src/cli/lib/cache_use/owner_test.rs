#[cfg(test)]
mod tests {
    use super::super::super::conversation_auth::Binding as AuthBinding;
    use super::super::super::conversation_requests::{ConversationRequests, Target as ReqTarget};
    use super::super::super::seat_state::write_seat_state;
    use super::super::fixture_test::fixture::{
        Fixture, clean_consumers, decl_ended, expect_admitted, handoff_req, shared_req, target,
    };
    use super::super::{
        DeferReason, DenyReason, HandoffAction, PendingStart, PolicyDecision, StaticObserver,
        Subject, TerminalHold,
    };
    use std::fs;
    use std::path::Path;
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
}
