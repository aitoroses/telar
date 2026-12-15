#[cfg(test)]
mod tests {
    use super::super::super::conversation_auth::Binding as AuthBinding;
    use super::super::super::conversation_requests::{ConversationRequests, Target as ReqTarget};
    use super::super::super::seat_state::write_seat_state;
    use super::super::super::turn_pool::TurnPool;
    use super::super::fixture_test::fixture::{
        Fixture, clean_consumers, decl_ended, expect_admitted, handoff_req, shared_req, target,
    };
    use super::super::{
        BaselineStatus, CachePolicy, DeferReason, DenyReason, EnrollOutcome, HandoffAction,
        ObservedConsumers, PendingStart, PolicyContext, PolicyDecision, PolicyObserver,
        PolicyStore, RetainedDescriptor, StaticObserver, Subject, TerminalHold,
    };
    use serde_json::json;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use telar_core::case::Engine;
    use telar_core::protocol::ExactJson;
    use telar_core::seat::SeatId;
    use telar_core::world::ManualClock;
    use telar_std::host::{ActiveLease, RunnerState, SeatRunnerState};
    use telar_store::sqlite::SqliteTrailStore;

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
        res: &PolicyStore,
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
        res: &PolicyStore,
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
        write_runner_route(&fx, s2.as_str(), Some(&dir_a), None);
        assert_handoff_defers_for_seat(&fx, &res, &hreq, s2.as_str());
        write_runner_route(&fx, s2.as_str(), Some(&dir_b), None);
        assert!(matches!(
            fx.policy(Some(&res))
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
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
        let (res, _anchor) = fx.enroll_clean(&[target(&rel_a)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-invalid-route-seat");
        let mut bad_route = clean_consumers();
        bad_route.extra_route_seats.insert(String::from("S-000002"));
        let bad_called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(&res))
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
        let (res, _anchor) = fx.enroll_clean(&[target(&rel_a), target(&rel_b)]);
        let hreq = handoff_req(vec![target(&rel_a)], "op-outside-alias");

        let alias_root = fx.home.state_dir.join("outside-aliases");
        fs::create_dir_all(&alias_root).unwrap();
        let outside_alias = alias_root.join("alias-to-a");
        symlink(&dir_a, &outside_alias).unwrap();

        assert_handoff_defers_for_seat(&fx, &res, &hreq, s2.as_str());
        write_runner_route(&fx, s2.as_str(), None, None);
        assert_handoff_defers_for_seat(&fx, &res, &hreq, s2.as_str());
        write_runner_route(&fx, s2.as_str(), Some(&outside_alias), None);
        assert_handoff_defers_for_seat(&fx, &res, &hreq, s2.as_str());
        write_runner_route(&fx, s2.as_str(), Some(&dir_b), Some(&outside_alias));
        assert_handoff_defers_for_seat(&fx, &res, &hreq, s2.as_str());

        assert_profile_and_descriptor_aliases(
            &mut fx,
            &res,
            &hreq,
            (&dir_b, &outside_alias),
            s2.as_str(),
        );
    }

    fn assert_profile_and_descriptor_aliases(
        fx: &mut Fixture,
        res: &PolicyStore,
        hreq: &super::super::HandoffRequest,
        (dir_b, outside_alias): (&Path, &Path),
        s2: &str,
    ) {
        write_runner_route(fx, s2, Some(dir_b), None);
        fx.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .insert(
                String::from("cacheDir"),
                ExactJson::String(outside_alias.to_str().unwrap().to_owned()),
            );
        let prof_called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(res)).with_exclusive_handoff(
                hreq,
                &StaticObserver(clean_consumers()),
                |_| {
                    prof_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Denied(DenyReason::UncoveredWorkerOutput(_))
        ));
        assert!(!prof_called.load(Ordering::SeqCst));
        fx.seating.roles.get_mut("worker").unwrap().profiles[0]
            .cfg
            .clear();
        assert_descriptor_alias_and_disjoint_control(fx, res, hreq, (dir_b, outside_alias));
    }

    fn assert_descriptor_alias_and_disjoint_control(
        fx: &Fixture,
        res: &PolicyStore,
        hreq: &super::super::HandoffRequest,
        (dir_b, outside_alias): (&Path, &Path),
    ) {
        let mut alias_desc = clean_consumers();
        alias_desc.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("reader-alias"),
            launch_id: None,
            path: outside_alias.join("payload.bin"),
        });
        let desc_called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(res))
                .with_exclusive_handoff(hreq, &StaticObserver(alias_desc), |_| {
                    desc_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::RetainedDescriptor { .. })
        ));
        assert!(!desc_called.load(Ordering::SeqCst));

        let mut disjoint_desc = clean_consumers();
        disjoint_desc.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("reader-disjoint"),
            launch_id: None,
            path: dir_b.join("payload.bin"),
        });
        assert!(matches!(
            fx.policy(Some(res)).with_exclusive_handoff(
                hreq,
                &StaticObserver(disjoint_desc),
                |_| (HandoffAction::Abort, ())
            ),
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
        res: &PolicyStore,
        hreq: &super::super::HandoffRequest,
        seat: &str,
    ) {
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(res)).with_exclusive_handoff(
                hreq,
                &StaticObserver(clean_consumers()),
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
    fn enroll_pre_persist_defers_under_seat_guards_when_baseline_dirty() {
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
            EnrollOutcome::Denied(DenyReason::UnknownBaseline(_))
        ));
        let obs_rev = FlipEnrollObserver {
            calls: AtomicUsize::new(0),
            flip_at: 1,
            flip: EnrollFlip::BumpRevision,
        };
        assert!(matches!(
            fx_pre
                .policy(None)
                .enroll(&[target("telar/cargo-s-000001")], &[], &obs_rev),
            EnrollOutcome::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert!(!fx_pre.home.state_dir.join("reserve").exists());
    }

    #[test]
    fn enroll_post_persist_change_recovers_non_authorizing_state_across_restart() {
        let mut fx = Fixture::new(
            "cache-use-enroll-reval-post",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let sid = fx.add_active_seat();
        fx.end_seat(&sid);
        let rel = format!("telar/cargo-{}", sid.as_str());
        fx.create_tagged_dir("cache", &rel);

        let obs_post = FlipEnrollObserver {
            calls: AtomicUsize::new(0),
            flip_at: 2,
            flip: EnrollFlip::BumpRevision,
        };
        let EnrollOutcome::PendingRevalidation {
            store: pending_store,
            anchor,
            reason: DeferReason::MembershipChanged(_),
        } = fx.policy(None).enroll(&[target(&rel)], &[], &obs_post)
        else {
            panic!("expected PendingRevalidation(MembershipChanged)");
        };
        assert_non_authorizing_and_recover_after_restart(&fx, &pending_store, &anchor, &rel, &sid);
    }

    fn assert_non_authorizing_and_recover_after_restart(
        fx: &Fixture,
        pending_store: &PolicyStore,
        anchor: &super::super::PolicyAnchor,
        rel: &str,
        sid: &SeatId,
    ) {
        let obs = StaticObserver(clean_consumers());
        let hreq = handoff_req(vec![target(rel)], "op-before-reval");
        let sreq = shared_req(vec![target(rel)], sid.as_str(), "att-unval", "l-unval");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy(Some(pending_store))
                .with_exclusive_handoff(&hreq, &obs, |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::EnrollmentUnvalidated(_))
        ));
        assert!(matches!(
            fx.policy(Some(pending_store)).try_shared_use(&sreq, &obs),
            PolicyDecision::Deferred(DeferReason::EnrollmentUnvalidated(_))
        ));
        assert!(!called.load(Ordering::SeqCst));

        let restarted_engine = fx.reopen_engine();
        let restarted_pool = TurnPool::default();
        assert_restart_reopen_and_clean_retry(
            fx,
            (&restarted_engine, &restarted_pool),
            (anchor, rel),
            &hreq,
        );
    }

    fn assert_restart_reopen_and_clean_retry(
        fx: &Fixture,
        (restarted_engine, restarted_pool): (&Engine<SqliteTrailStore, ManualClock>, &TurnPool),
        (anchor, rel): (&super::super::PolicyAnchor, &str),
        hreq: &super::super::HandoffRequest,
    ) {
        let obs = StaticObserver(clean_consumers());
        let ctx = PolicyContext {
            instance: "demo",
            roster: &fx.roster,
            seating: &fx.seating,
            shared_caches: &fx.shared_caches,
            declarations: &fx.declarations,
            roots: &fx.roots,
            engine: restarted_engine,
            home: &fx.home,
            pool: restarted_pool,
        };
        let unmanaged = CachePolicy::new(ctx, None).unwrap();
        let reopened_pending = unmanaged.reopen(anchor).unwrap();
        let pending_policy = CachePolicy::new(ctx, Some(&reopened_pending)).unwrap();
        assert!(matches!(
            pending_policy.with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::EnrollmentUnvalidated(_))
        ));

        let EnrollOutcome::Enrolled {
            store: ready_store,
            anchor: ready_anchor,
        } = unmanaged.enroll(&[target(rel)], &[], &obs)
        else {
            panic!("expected clean retry Enrolled");
        };
        assert_eq!(&ready_anchor, anchor);
        let ready_reopened = unmanaged.reopen(&ready_anchor).unwrap();
        let ready_policy = CachePolicy::new(ctx, Some(&ready_reopened)).unwrap();
        assert!(matches!(
            ready_policy.with_exclusive_handoff(hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
        drop(ready_store);
    }
}
