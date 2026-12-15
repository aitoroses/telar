#[cfg(test)]
mod tests {
    use super::super::super::conversation_auth::Binding as AuthBinding;
    use super::super::super::conversation_requests::{ConversationRequests, Target as ReqTarget};
    use super::super::super::seat_state::write_seat_state;
    use super::super::fixture_test::fixture::{
        Fixture, abs_output, confined_route, decl_ended, decl_shared, expect_admitted, handoff_req,
        proof_exited, shared_req, target,
    };
    use super::super::{
        BaselineStatus, DeferReason, DenyReason, EnrollOutcome, HandoffAction, ObservedConsumers,
        PendingStart, PhysicalWitness, PolicyDecision, PolicyObserver, PublisherEntry,
        PublisherParticipation, PublisherState, RetainedDescriptor, RouteOutputSet,
        SharedUseRequest, StaticObserver, Subject, TerminalHold,
    };
    use serde_json::{Value, json};
    use std::fs::{self, File};
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use telar_core::protocol::ExactJson;
    use telar_powers::files::inspect_open_file_witness;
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
        fx.enroll_clean(&[target(&active_rel), target(missing_rel)]);
        let obs = StaticObserver(fx.clean_consumers());

        let miss_req = handoff_req(vec![target(missing_rel)], "op-missing");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&miss_req, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::MissingOwner(ref s)) if s == "s-000099"
        ));

        let live_req = handoff_req(vec![target(&active_rel)], "op-active");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&live_req, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::ActiveOwner(ref s)) if s == sid.as_str()
        ));

        let sreq = shared_req(vec![target(&active_rel)], sid.as_str(), "att-1", "l-1");
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        permit.cancel_before_exposure().unwrap();

        fx.end_seat(&sid);
        let obs_ended = StaticObserver(fx.clean_consumers());
        let control = fx
            .policy()
            .with_exclusive_handoff(&live_req, &obs_ended, |scope| {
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
        fx.enroll_clean(&[target(&canonical_rel)]);
        let obs = StaticObserver(fx.clean_consumers());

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
                    fx.policy()
                        .with_exclusive_handoff(&req, &obs, |_| (HandoffAction::Abort, ())),
                    PolicyDecision::Denied(DenyReason::InvalidSeatSpelling(_))
                ),
                "expected InvalidSeatSpelling for {bad}"
            );
        }

        let good_req = handoff_req(vec![target(&canonical_rel)], "op-good-spelling");
        assert!(matches!(
            fx.policy()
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
        fx.enroll_clean(&[target(&rel)]);
        let obs = StaticObserver(fx.clean_consumers());
        let hreq = handoff_req(vec![target(&rel)], "op-gate-a");

        fx.write_staged_ready(sid.as_str());
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        fx.write_staged_resolving(sid.as_str());
        assert!(matches!(
            fx.policy()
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

        assert_dirty_state_defers(&fx, sid.as_str(), &hreq);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    fn assert_dirty_state_defers(fx: &Fixture, seat: &str, hreq: &super::super::HandoffRequest) {
        let obs = StaticObserver(fx.clean_consumers());
        let mut dirty = SeatRunnerState {
            last_state: RunnerState::Idle,
            completion_conflict: Some(String::from("COMPLETION_CONFLICT: prior")),
            ..SeatRunnerState::default()
        };
        write_seat_state(&fx.home, seat, &dirty).unwrap();
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        dirty.completion_conflict = None;
        dirty.launch_unresolved = true;
        write_seat_state(&fx.home, seat, &dirty).unwrap();
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatNotSettled { .. })
        ));
        dirty.launch_unresolved = false;
        dirty.active_pgid = Some(42_424);
        write_seat_state(&fx.home, seat, &dirty).unwrap();
        assert!(matches!(
            fx.policy()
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
            fx.policy()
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
        fx.enroll_clean(&[target(&rel)]);
        let obs = StaticObserver(fx.clean_consumers());
        let hreq = handoff_req(vec![target(&rel)], "op-gate-b");

        fx.write_hold_file(sid.as_str());
        assert!(matches!(
            fx.policy()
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
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatReserved(_))
        ));
        let mut sink = Vec::new();
        journal.end(sid.as_str(), &mut sink).unwrap();

        fx.pool.hold_recovery(sid.as_str());
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::SeatPoolActive(_))
        ));
        fx.pool.settle_recovery(sid.as_str());

        assert_runtime_holds_defer(&fx, sid.as_str(), &dir, &hreq);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    fn assert_runtime_holds_defer(
        fx: &Fixture,
        seat: &str,
        dir: &Path,
        hreq: &super::super::HandoffRequest,
    ) {
        let mut with_start = fx.clean_consumers();
        with_start.pending_starts.push(PendingStart {
            subject: Subject::Seat(seat.to_owned()),
            route: String::from("worker/acct-a"),
            paths: vec![dir.to_path_buf()],
        });
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &StaticObserver(with_start), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::PendingStart(_))
        ));
        let mut with_term = fx.clean_consumers();
        with_term.terminal_holds.push(TerminalHold {
            seat: seat.to_owned(),
            surface: String::from("attach-tty"),
            paths: vec![dir.to_path_buf()],
        });
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &StaticObserver(with_term), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::SeatHeld(_))
        ));
    }

    #[test]
    fn ended_seat_handoff_guards_shared_live_route_and_admits_disjoint_control() {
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
        fx.enroll_clean(&[target(&rel_a), target(&rel_b)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-ended-shared-route");

        fx.config.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .insert(
                String::from("cacheDir"),
                ExactJson::String(dir_a.to_str().unwrap().to_owned()),
            );
        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());

        fx.config.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .clear();
        write_runner_route(&fx, s2.as_str(), Some(&dir_a), None);
        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());

        write_runner_route(&fx, s2.as_str(), Some(&dir_b), None);
        let mut disjoint_obs = fx.clean_consumers();
        disjoint_obs.seat_routes.insert(
            s2.as_str().to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_b)],
            ),
        );
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(disjoint_obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn owner_output_coverage_executable_only_route_guards_seat() {
        let mut fx = Fixture::new(
            "cache-use-exec-only-route",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.end_seat(&s1);
        fx.pool.hold_recovery(s2.as_str());
        let rel_a = format!("telar/cargo-{}", s1.as_str());
        fx.create_tagged_dir("cache", &rel_a);
        fx.enroll_clean(&[target(&rel_a)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-exec-only");

        write_raw_runner_route(
            &fx,
            s2.as_str(),
            &json!({ "executable": "/usr/bin/cargo" }),
            &json!([]),
        );
        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());
    }

    #[test]
    fn owner_output_coverage_nested_relative_output_guards_seat() {
        let mut fx = Fixture::new(
            "cache-use-nested-rel-route",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.end_seat(&s1);
        fx.pool.hold_recovery(s2.as_str());
        let rel_a = format!("telar/cargo-{}", s1.as_str());
        let rel_b = format!("telar/cargo-{}", s2.as_str());
        fx.create_tagged_dir("cache", &rel_a);
        let dir_b = fx.create_tagged_dir("cache", &rel_b);
        fx.enroll_clean(&[target(&rel_a), target(&rel_b)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-nested-rel");

        write_raw_runner_route(
            &fx,
            s2.as_str(),
            &json!({ "cargo": { "targetDir": "nested/target" } }),
            &json!([]),
        );
        let mut obs = fx.clean_consumers();
        obs.seat_routes.insert(
            s2.as_str().to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_b)],
            ),
        );
        assert_handoff_defers_for_seat(&fx, &hreq, &obs, s2.as_str());
    }

    #[test]
    fn owner_output_coverage_missing_route_guards_seat_while_disjoint_target_proceeds() {
        let mut fx = Fixture::new(
            "cache-use-missing-route-ctrl",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let s1 = fx.add_active_seat();
        let s2 = fx.add_active_seat();
        fx.end_seat(&s1);
        fx.pool.hold_recovery(s2.as_str());
        let rel_a = format!("telar/cargo-{}", s1.as_str());
        let rel_b = format!("telar/cargo-{}", s2.as_str());
        fx.create_tagged_dir("cache", &rel_a);
        let dir_b = fx.create_tagged_dir("cache", &rel_b);
        fx.enroll_clean(&[target(&rel_a), target(&rel_b)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-missing-route");

        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());

        let mut unknown_route = fx.clean_consumers();
        unknown_route.seat_routes.insert(
            s2.as_str().to_owned(),
            RouteOutputSet::Unknown(String::from("wrapper output unresolved")),
        );
        assert_handoff_defers_for_seat(&fx, &hreq, &unknown_route, s2.as_str());

        write_runner_route(&fx, s2.as_str(), Some(&dir_b), None);
        let mut valid_disjoint = fx.clean_consumers();
        valid_disjoint.seat_routes.insert(
            s2.as_str().to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_b)],
            ),
        );
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(valid_disjoint), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn owner_shared_mode_guards_unknown_route_and_admits_proven_disjoint_control() {
        let mut fx = Fixture::new(
            "cache-use-shared-mode-coverage",
            &[decl_shared("telar/shared"), decl_shared("telar/other")],
        );
        let s_other = fx.add_active_seat();
        fx.pool.hold_recovery(s_other.as_str());
        fx.create_tagged_dir("cache", "telar/shared");
        let dir_other = fx.create_tagged_dir("cache", "telar/other");
        fx.enroll_clean(&[target("telar/shared"), target("telar/other")]);
        let hreq = handoff_req(vec![target("telar/shared")], "op-shared-mode-cov");

        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s_other.as_str());

        write_runner_route(&fx, s_other.as_str(), Some(&dir_other), None);
        let mut disjoint = fx.clean_consumers();
        disjoint.seat_routes.insert(
            s_other.as_str().to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_other)],
            ),
        );
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(disjoint), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn owner_publisher_must_positively_exit_before_clearance() {
        let fx = Fixture::new("cache-use-pub-exit", &[decl_shared("telar/shared")]);
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);

        let pub_req = SharedUseRequest {
            targets: vec![target("telar/shared")],
            subject: Subject::Publisher(String::from("pub-1")),
            purpose: String::from("publish"),
            attempt_id: String::from("att-pub-1"),
            launch_id: String::from("launch-pub-1"),
            paid_ordinal: None,
            route: String::from("publisher/pub-1"),
            worker_outputs: Vec::new(),
        };
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&pub_req, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        assert_publisher_active_blocks_then_exited_clears(&fx, &dir, &grant);
    }

    fn assert_publisher_active_blocks_then_exited_clears(fx: &Fixture, dir: &Path, grant: &str) {
        let hreq = handoff_req(vec![target("telar/shared")], "op-pub-clear");
        let mut active_pub = fx.clean_consumers();
        active_pub.publishers.push(PublisherEntry {
            id: String::from("pub-1"),
            participation: PublisherParticipation::Participates,
            state: PublisherState::Active,
            reachable_paths: vec![dir.to_path_buf()],
        });
        active_pub.exit_proofs.push(proof_exited(
            "att-pub-1",
            "launch-pub-1",
            grant,
            vec![((fx.root_str("cache"), String::from("telar/shared")), 0)],
        ));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(active_pub), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        let mut exited_pub = fx.clean_consumers();
        exited_pub.publishers.push(PublisherEntry {
            id: String::from("pub-1"),
            participation: PublisherParticipation::Participates,
            state: PublisherState::Exited,
            reachable_paths: vec![dir.to_path_buf()],
        });
        exited_pub.exit_proofs.push(proof_exited(
            "att-pub-1",
            "launch-pub-1",
            grant,
            vec![((fx.root_str("cache"), String::from("telar/shared")), 0)],
        ));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(exited_pub), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn invalid_route_seat_spelling_defers_before_callback() {
        let mut fx = Fixture::new(
            "cache-use-invalid-route-seat",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let s1 = fx.add_active_seat();
        fx.end_seat(&s1);
        let rel_a = format!("telar/cargo-{}", s1.as_str());
        fx.create_tagged_dir("cache", &rel_a);
        fx.enroll_clean(&[target(&rel_a)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-invalid-route-seat");
        let mut bad_route = fx.clean_consumers();
        bad_route.extra_route_seats.insert(String::from("S-000002"));
        let bad_called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(bad_route), |_| {
                    bad_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::AmbiguousBinding(_))
        ));
        assert!(!bad_called.load(Ordering::SeqCst));
    }

    #[test]
    fn outside_symlink_alias_and_unknown_route_hide_no_seat_or_retained_reader() {
        let mut fx = Fixture::new(
            "cache-use-outside-alias-disjoint",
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
        fx.enroll_clean(&[target(&rel_a), target(&rel_b)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-outside-alias");

        let alias_root = fx.home.state_dir.join("outside-aliases");
        fs::create_dir_all(&alias_root).unwrap();
        let outside_alias = alias_root.join("alias-to-a");
        symlink(&dir_a, &outside_alias).unwrap();

        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());
        write_runner_route(&fx, s2.as_str(), None, None);
        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());
        write_runner_route(&fx, s2.as_str(), Some(&outside_alias), None);
        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());
        write_runner_route(&fx, s2.as_str(), Some(&dir_b), Some(&outside_alias));
        assert_handoff_defers_for_seat(&fx, &hreq, &fx.clean_consumers(), s2.as_str());

        assert_profile_and_descriptor_aliases(
            &mut fx,
            &hreq,
            (&dir_b, &outside_alias),
            s2.as_str(),
        );
    }

    fn assert_profile_and_descriptor_aliases(
        fx: &mut Fixture,
        hreq: &super::super::HandoffRequest,
        (dir_b, outside_alias): (&Path, &Path),
        s2: &str,
    ) {
        write_runner_route(fx, s2, Some(dir_b), None);
        fx.config.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .insert(
                String::from("cacheDir"),
                ExactJson::String(outside_alias.to_str().unwrap().to_owned()),
            );
        let prof_called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &StaticObserver(fx.clean_consumers()), |_| {
                    prof_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
        ));
        assert!(!prof_called.load(Ordering::SeqCst));
        fx.config.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .clear();
        assert_descriptor_alias_and_disjoint_control(fx, hreq, (dir_b, outside_alias), s2);
    }

    fn assert_descriptor_alias_and_disjoint_control(
        fx: &Fixture,
        hreq: &super::super::HandoffRequest,
        (dir_b, outside_alias): (&Path, &Path),
        s2: &str,
    ) {
        let mut alias_desc = fx.clean_consumers();
        alias_desc.seat_routes.insert(
            s2.to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_b.to_path_buf())],
            ),
        );
        alias_desc.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("reader-alias"),
            launch_id: None,
            path: outside_alias.join("payload.bin"),
            witness: None,
        });
        let desc_called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &StaticObserver(alias_desc), |_| {
                    desc_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::RetainedDescriptor { .. })
        ));
        assert!(!desc_called.load(Ordering::SeqCst));

        let open_disjoint = File::open(dir_b.join("payload.bin")).unwrap();
        let disjoint_witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_disjoint, Some(&dir_b.join("payload.bin"))).unwrap(),
        );
        let mut disjoint_desc = fx.clean_consumers();
        disjoint_desc.seat_routes.insert(
            s2.to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_b.to_path_buf())],
            ),
        );
        disjoint_desc.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("reader-disjoint"),
            launch_id: None,
            path: dir_b.join("payload.bin"),
            witness: Some(disjoint_witness),
        });
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &StaticObserver(disjoint_desc), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    fn write_runner_route(
        fx: &Fixture,
        seat: &str,
        primary_dir: Option<&Path>,
        pending_dir: Option<&Path>,
    ) {
        let primary_opts = primary_dir.map_or_else(
            || json!({}),
            |d| json!({ "targetDir": d.to_str().unwrap() }),
        );
        let pending = pending_dir.map_or_else(
            || json!([]),
            |d| {
                json!([{
                    "runner": "demo/runner/fake/1",
                    "options": { "targetDir": d.to_str().unwrap() }
                }])
            },
        );
        write_raw_runner_route(fx, seat, &primary_opts, &pending);
    }

    fn write_raw_runner_route(fx: &Fixture, seat: &str, primary_opts: &Value, pending: &Value) {
        let entry = json!({
            seat: {
                "runner": "demo/runner/fake/1",
                "options": primary_opts,
                "pendingCleanup": pending
            }
        });
        fs::write(
            fx.home.share_dir.join("seat-runners.json"),
            format!("{entry}\n"),
        )
        .unwrap();
    }

    fn assert_handoff_defers_for_seat(
        fx: &Fixture,
        hreq: &super::super::HandoffRequest,
        obs: &ObservedConsumers,
        seat: &str,
    ) {
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                hreq,
                &StaticObserver(obs.clone()),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::SeatPoolActive(ref s)) if s == seat
        ));
        assert!(!called.load(Ordering::SeqCst));
    }

    #[derive(Clone, Copy)]
    enum EnrollFlip {
        DirtyBaseline,
        BumpRevision,
    }

    struct FlipEnrollObserver {
        base: ObservedConsumers,
        calls: AtomicUsize,
        flip_at: usize,
        flip: EnrollFlip,
    }

    impl PolicyObserver for FlipEnrollObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut c = self.base.clone();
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
    fn enroll_pre_persist_defers_under_seat_guards_when_baseline_dirty() {
        let fx_pre = Fixture::new(
            "cache-use-enroll-reval-pre",
            &[decl_ended("telar/cargo-{seat}")],
        );
        fx_pre.create_tagged_dir("cache", "telar/cargo-s-000001");
        let obs_pre = FlipEnrollObserver {
            base: fx_pre.clean_consumers(),
            calls: AtomicUsize::new(0),
            flip_at: 1,
            flip: EnrollFlip::DirtyBaseline,
        };
        assert!(matches!(
            fx_pre
                .policy()
                .enroll(&[target("telar/cargo-s-000001")], &[], &obs_pre),
            EnrollOutcome::Denied(DenyReason::UnknownBaseline(_))
        ));
        let obs_rev = FlipEnrollObserver {
            base: fx_pre.clean_consumers(),
            calls: AtomicUsize::new(0),
            flip_at: 1,
            flip: EnrollFlip::BumpRevision,
        };
        assert!(matches!(
            fx_pre
                .policy()
                .enroll(&[target("telar/cargo-s-000001")], &[], &obs_rev),
            EnrollOutcome::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert!(!fx_pre.home.state_dir.join("reserve").exists());
        assert!(!fx_pre.home.state_dir.join("cache-use").exists());
    }

    #[test]
    fn owner_unreadable_seat_state_defers_without_callback() {
        let mut fx = Fixture::new("cache-use-bad-seat-state", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.end_seat(&s1);
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);

        let state_file = fx
            .home
            .state_dir
            .join(format!("seats/{}.json", s1.as_str()));
        fs::write(&state_file, b"{corrupt-seat-state").unwrap();

        let hreq = handoff_req(vec![target("telar/shared")], "op-bad-state");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx.clean_consumers()),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::Io(_))
        ));
        assert!(!called.load(Ordering::SeqCst));

        fs::remove_file(&state_file).unwrap();
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx.clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn owner_unreadable_seat_hold_defers_without_callback() {
        let mut fx = Fixture::new("cache-use-bad-seat-hold", &[decl_shared("telar/shared")]);
        let s1 = fx.add_active_seat();
        fx.end_seat(&s1);
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);

        let state_file = fx
            .home
            .state_dir
            .join(format!("seats/{}.json", s1.as_str()));
        fs::remove_file(&state_file).unwrap();
        let hold_dir = fx.home.state_dir.join("holds");
        fs::create_dir_all(&hold_dir).unwrap();
        let hold_file = hold_dir.join(format!("{}.json", s1.as_str()));
        fs::write(&hold_file, b"{corrupt-seat-hold").unwrap();

        let hreq = handoff_req(vec![target("telar/shared")], "op-bad-hold");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx.clean_consumers()),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::Io(_))
        ));
        assert!(!called.load(Ordering::SeqCst));

        fs::remove_file(&hold_file).unwrap();
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx.clean_consumers()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Admitted(())
        ));
    }
}
