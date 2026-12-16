#[cfg(test)]
mod tests {
    use super::super::super::home::{SeatRunnerEntry, SeatRunnerRoute, files_for_dir};
    use super::super::fixture_test::fixture::{
        ControlledObserver, Fixture, FixtureWriters, decl_shared, expect_admitted, handoff_req,
        open_rw_engine_at, proof_exited, shared_req, stage_ready_at, target,
    };
    use super::super::guard::hook::{ArmedHook, HookPoint};
    use super::super::store::open_ready_for_operation;
    use super::super::{
        CachePolicy, CheckedInstallation, DeferReason, EnrollOutcome, HandoffAction,
        ObservedConsumers, PendingResolution, PolicyDecision, PolicyObserver, PolicyOutcome,
        RetainedDescriptor, StaticObserver, UnprotectedWriterDomain,
    };
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use telar_core::protocol::{ExactJson, FieldName, NonEmptyString, RoleName};
    use telar_core::seat::{SeatId, SeatKey};
    use telar_powers::files::{Attempt, Outcome, Reserve};

    struct UntrackedLiveObserver {
        base: ObservedConsumers,
        rev: Arc<AtomicU64>,
    }

    impl PolicyObserver for UntrackedLiveObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let mut snap = self.base.clone();
            snap.revision = self.rev.load(Ordering::SeqCst);
            Ok(snap)
        }
    }

    struct SpoofedHandleObserver {
        base: ObservedConsumers,
        spoofed_id: u64,
    }

    impl PolicyObserver for SpoofedHandleObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let mut snap = self.base.clone();
            snap.revision = snap.revision.saturating_add(7);
            Ok(snap)
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            Some(self.spoofed_id)
        }
    }

    #[derive(Clone, Copy)]
    enum PostCbSwapMode {
        ViaWriters,
        RawRename,
    }

    #[test]
    fn unprotected_writer_domain_and_contended_pin_defer_with_zero_mutation() {
        let mut fx = Fixture::new("cache-use-pin-unprotected", &[decl_shared("telar/a")]);
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        let unprot = UnprotectedWriterDomain;
        let inst_u =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &unprot).unwrap();
        let policy_u = CachePolicy::new(inst_u);
        let obs = fx.clean_observer();
        assert!(matches!(
            policy_u.enroll(&[target("telar/a")], &[], &obs),
            EnrollOutcome::Deferred(DeferReason::WriterUnavailable(_))
        ));
        fx.enroll_clean(&[target("telar/a")]);
        let rev_before = fx.observe_ready().revision();
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/a")], "op-unprot");
        assert!(matches!(
            policy_u.with_exclusive_handoff(&hreq, &obs, |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Deferred(DeferReason::WriterUnavailable(_))
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().revision(), rev_before);

        assert_contended_pin_defers_then_retries(&fx, &sid);
    }

    fn assert_contended_pin_defers_then_retries(fx: &Fixture, sid: &SeatId) {
        let obs = fx.clean_observer();
        let hreq = handoff_req(vec![target("telar/a")], "op-busy-pin");
        let lock = fx.writers.hold_write_lock();
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::WriterContended(_))
        ));
        drop(lock);

        let sreq = shared_req(
            vec![target("telar/a")],
            sid.as_str(),
            "att-pin-c",
            "l-pin-c",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let lock_2 = fx.writers.hold_write_lock();
        assert!(matches!(
            permit.cancel_before_exposure(),
            Err(DeferReason::WriterContended(_))
        ));
        drop(lock_2);
        let retry_obs = fx.clean_observer();
        let seen = fx.observe_ready();
        assert_eq!(seen.uses().len(), 1);
        let ready = match open_ready_for_operation(
            &CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                .unwrap(),
        ) {
            Ok(r) => r,
            Err(e) => panic!("expected ready: {e:?}"),
        };
        ready.reservations.clear(&seen, "att-pin-c").unwrap();
        fx.writers
            .sync_reservation_rev(ready.reservations.observe().unwrap().revision());
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &retry_obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn conflicting_writer_is_rejected_inside_pin_during_protected_actions() {
        let mut fx = Fixture::new("cache-use-pin-reject-write", &[decl_shared("telar/a")]);
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.enroll_clean(&[target("telar/a")]);
        let obs = fx.clean_observer();

        let rejected = arm_inside_pin_reject(&fx, &obs, sid.as_str(), &dir_a);
        let sreq = shared_req(
            vec![target("telar/a")],
            sid.as_str(),
            "att-inpin",
            "l-inpin",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        assert!(rejected.0.load(Ordering::SeqCst));
        drop(rejected);

        let assoc_rej = arm_inside_pin_reject(&fx, &obs, sid.as_str(), &dir_a);
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        assert!(assoc_rej.0.load(Ordering::SeqCst));
        drop(assoc_rej);

        let mut clear_consumers = fx.clean_consumers();
        clear_consumers.exit_proofs.push(proof_exited(
            "att-inpin",
            "l-inpin",
            &grant,
            vec![((fx.root_str("cache"), String::from("telar/a")), 0)],
        ));
        let clear_obs = fx.observer(clear_consumers);
        let handoff_rej = arm_inside_pin_reject(&fx, &clear_obs, sid.as_str(), &dir_a);
        let hreq = handoff_req(vec![target("telar/a")], "op-inpin");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &clear_obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
        assert!(handoff_rej.0.load(Ordering::SeqCst));
        assert!(fx.home.read_seat_runners().unwrap().is_empty());
    }

    fn arm_inside_pin_reject(
        fx: &Fixture,
        obs: &ControlledObserver,
        seat: &str,
        dir_a: &Path,
    ) -> (Arc<AtomicBool>, ArmedHook) {
        let flag = Arc::new(AtomicBool::new(false));
        let (home_c, writers_c, obs_c) = (fx.home.clone(), fx.writers.clone(), obs.clone());
        let (seat_c, dir_c) = (seat.to_owned(), dir_a.to_path_buf());
        let flag_c = Arc::clone(&flag);
        let hook = ArmedHook::arm(HookPoint::InsidePin, move || {
            let route = SeatRunnerRoute {
                runner: String::from("demo/runner/fake/1"),
                options: BTreeMap::from([(
                    String::from("targetDir"),
                    ExactJson::String(dir_c.to_str().unwrap().to_owned()),
                )]),
            };
            assert!(
                writers_c
                    .add_pending_cleanup_route(&home_c, &seat_c, &route)
                    .is_err()
            );
            assert!(writers_c.try_write_identity(|| ()).is_err());
            assert!(obs_c.set_revision(99).is_err());
            assert!(
                obs_c
                    .mutate(|s| {
                        s.retained_descriptors.push(RetainedDescriptor {
                            holder: String::from("raced-reader"),
                            launch_id: None,
                            path: dir_c.join("payload.bin"),
                            witness: None,
                        });
                    })
                    .is_err()
            );
            assert!(writers_c.stage_ready_completion(&home_c, &seat_c).is_err());
            flag_c.store(true, Ordering::SeqCst);
        });
        (flag, hook)
    }

    #[test]
    fn disturbance_after_handoff_callback_leaves_pending_row_for_guarded_recovery() {
        let mut fx = Fixture::new("cache-use-pin-after-cb", &[decl_shared("telar/a")]);
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.enroll_clean(&[target("telar/a")]);
        let (home_c, writers_c, sid_c) =
            (fx.home.clone(), fx.writers.clone(), sid.as_str().to_owned());
        let _hook = ArmedHook::arm(HookPoint::AfterHandoffCallback, move || {
            let route = SeatRunnerRoute {
                runner: String::from("demo/runner/fake/1"),
                options: BTreeMap::from([(
                    String::from("targetDir"),
                    ExactJson::String(dir_a.to_str().unwrap().to_owned()),
                )]),
            };
            writers_c
                .write_seat_runner(&home_c, &sid_c, &route)
                .unwrap();
        });
        let calls = AtomicUsize::new(0);
        let hreq = handoff_req(vec![target("telar/a")], "op-after-cb");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.clean_observer(), |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    (HandoffAction::Transfer, ())
                }),
            PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let seen = fx.observe_ready();
        assert_eq!(seen.pending().len(), 1);
        assert_eq!(seen.pending()[0].operation, "op-after-cb");
        let pend = &seen.pending()[0];
        let gens = pend
            .paths
            .iter()
            .map(|p| ((p.root.clone(), p.relative.clone()), p.generation))
            .collect();
        let mut res_obs = fx.clean_consumers();
        res_obs.pending_resolutions.push(PendingResolution {
            operation: String::from("op-after-cb"),
            grant: pend.grant.clone(),
            generations: gens,
            outcome: Outcome::Transferred,
        });
        let done = expect_admitted(fx.policy().reconcile(&[], &fx.observer(res_obs)));
        assert_eq!(done.pending(), []);
    }

    #[test]
    fn live_observer_and_store_changes_before_associate_defer_and_preserve_unrelated() {
        let mut fx = Fixture::new(
            "cache-use-pin-live-obs-store",
            &[decl_shared("telar/a"), decl_shared("telar/keep")],
        );
        let (s_keep, sid) = (fx.add_active_seat(), fx.add_active_seat());
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/keep");
        fx.enroll_clean(&[target("telar/a"), target("telar/keep")]);
        let keep_req = shared_req(
            vec![target("telar/keep")],
            s_keep.as_str(),
            "att-keep-pin",
            "l-keep-pin",
        );
        fx.associate_clean(&keep_req);

        let live_obs = fx.clean_observer();
        let sreq = shared_req(vec![target("telar/a")], sid.as_str(), "att-live-o", "l-o");
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &live_obs));
        live_obs.set_revision(1).unwrap();
        assert!(matches!(
            permit.associate(),
            Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(_)))
        ));
        assert_eq!(fx.observe_ready().uses().len(), 1);
        assert_eq!(fx.observe_ready().uses()[0].attempt, "att-keep-pin");

        assert_store_bump_before_associate_defers(&fx, &sid);
        assert_cancel_with_drifted_rows_refuses(&fx, &sid);
        assert_trail_after_callback_leaves_pending(&fx);
    }

    fn assert_cancel_with_drifted_rows_refuses(fx: &Fixture, sid: &SeatId) {
        let inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                .unwrap();
        let ready = match open_ready_for_operation(&inst) {
            Ok(r) => r,
            Err(e) => panic!("expected ready: {e:?}"),
        };
        let obs = fx.clean_observer();
        let sreq = shared_req(
            vec![target("telar/a")],
            sid.as_str(),
            "att-cancel-drift",
            "l-cd",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let seen = ready.reservations.observe().unwrap();
        ready.reservations.clear(&seen, "att-cancel-drift").unwrap();
        assert!(matches!(
            permit.cancel_before_exposure(),
            Err(DeferReason::StaleObservation(_))
        ));
        assert_eq!(fx.observe_ready().uses().len(), 1);
        assert_eq!(fx.observe_ready().uses()[0].attempt, "att-keep-pin");
        fx.writers
            .sync_reservation_rev(fx.observe_ready().revision());
    }

    fn assert_store_bump_before_associate_defers(fx: &Fixture, sid: &SeatId) {
        let inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &fx.writers)
                .unwrap();
        let ready = match open_ready_for_operation(&inst) {
            Ok(r) => r,
            Err(e) => panic!("expected ready: {e:?}"),
        };
        let obs = fx.clean_observer();
        let sreq = shared_req(vec![target("telar/a")], sid.as_str(), "att-st-b", "l-st-b");
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let out = files_for_dir(&fx.granted_dir().join("cache")).unwrap();
        let key = fx.config.disposable_caches[1].key();
        let ext_guard = ready
            .reservations
            .try_use(
                &[Reserve {
                    out,
                    key,
                    relative: String::from("telar/keep"),
                }],
                &Attempt {
                    seat: String::from("publisher:ext"),
                    purpose: String::from("bg"),
                    id: String::from("att-ext-bump"),
                },
            )
            .unwrap();
        let seen_mid = ready.reservations.observe().unwrap();
        ext_guard.finish(&seen_mid).unwrap();
        assert!(matches!(
            permit.associate(),
            Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(_)))
        ));
        assert_eq!(fx.observe_ready().uses().len(), 1);
        assert_eq!(fx.observe_ready().uses()[0].attempt, "att-keep-pin");
        fx.writers
            .sync_reservation_rev(fx.observe_ready().revision());
    }

    fn assert_trail_after_callback_leaves_pending(fx: &Fixture) {
        let (home_c, spec_c) = (fx.home.clone(), fx.config.spec.clone());
        let _hook = ArmedHook::arm(HookPoint::AfterHandoffCallback, move || {
            let mut eng = open_rw_engine_at(&home_c);
            eng.adopt_spec(spec_c, None).unwrap();
            eng.bind_seat(
                RoleName::new("worker").unwrap(),
                SeatKey::Field {
                    field: FieldName::new("slot").unwrap(),
                    value: NonEmptyString::new("late-after-cb").unwrap(),
                },
            )
            .unwrap();
        });
        let hreq = handoff_req(vec![target("telar/a")], "op-trail-after-cb");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.clean_observer(), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        let fresh = fx.reopen_engine();
        let inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool, &fx.writers).unwrap();
        let seen = CachePolicy::new(inst).observe_ready_store().unwrap();
        assert_eq!(seen.pending().len(), 1);
        assert_eq!(seen.pending()[0].operation, "op-trail-after-cb");
    }

    #[test]
    fn foreign_second_gate_unbound_observer_and_untracked_inside_pin_write_defer() {
        let mut fx = Fixture::new(
            "cache-use-pin-bound-src",
            &[decl_shared("telar/a"), decl_shared("telar/keep")],
        );
        let fx_other = Fixture::new("cache-use-pin-foreign-home", &[decl_shared("telar/a")]);
        let (s_keep, sid) = (fx.add_active_seat(), fx.add_active_seat());
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/keep");
        fx.enroll_clean(&[target("telar/a"), target("telar/keep")]);
        fx.associate_clean(&shared_req(
            vec![target("telar/keep")],
            s_keep.as_str(),
            "att-keep-bnd",
            "l-keep-bnd",
        ));

        let foreign_inst = CheckedInstallation::new(
            &fx.home,
            &fx.config,
            &fx.engine,
            &fx.pool,
            &fx_other.writers,
        )
        .unwrap();
        let hreq = handoff_req(vec![target("telar/a")], "op-foreign-gate");
        assert!(matches!(
            CachePolicy::new(foreign_inst).with_exclusive_handoff(
                &hreq,
                &fx.clean_observer(),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::WriterUnavailable(_))
        ));

        let second_gate = FixtureWriters::for_installation(&fx.home, &fx.checkout_dir, &fx.engine);
        let dup_inst =
            CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool, &second_gate)
                .unwrap();
        assert!(matches!(
            CachePolicy::new(dup_inst).with_exclusive_handoff(&hreq, &fx.clean_observer(), |_| (
                HandoffAction::Abort,
                ()
            )),
            PolicyDecision::Deferred(DeferReason::WriterUnavailable(_))
        ));

        assert_untracked_observers_and_inside_pin_writes_defer(&fx, &sid, &dir_a);
    }

    fn assert_untracked_observers_and_inside_pin_writes_defer(
        fx: &Fixture,
        sid: &SeatId,
        dir_a: &Path,
    ) {
        let hreq = handoff_req(vec![target("telar/a")], "op-unbound-obs");
        let registered = fx.clean_observer();
        let spoofed = SpoofedHandleObserver {
            base: registered.current(),
            spoofed_id: registered.controlled_handle_id().unwrap(),
        };
        let untracked_live = UntrackedLiveObserver {
            base: fx.clean_consumers(),
            rev: Arc::new(AtomicU64::new(0)),
        };
        let static_obs = StaticObserver(fx.clean_consumers());
        let observers: [&dyn PolicyObserver; 3] = [&static_obs, &untracked_live, &spoofed];
        for obs in observers {
            let called = AtomicBool::new(false);
            assert!(matches!(
                fx.policy().with_exclusive_handoff(&hreq, obs, |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
                PolicyDecision::Deferred(DeferReason::WriterUnavailable(_))
            ));
            assert!(!called.load(Ordering::SeqCst));
        }
        assert_untracked_completion_and_runner_at_inside_pin_defer(fx, sid, dir_a);
    }

    fn assert_untracked_completion_and_runner_at_inside_pin_defer(
        fx: &Fixture,
        sid: &SeatId,
        dir_a: &Path,
    ) {
        assert_untracked_completion_at_inside_pin_defer(fx, sid);
        assert_untracked_runner_at_inside_pin_defer(fx, sid, dir_a);
    }

    fn assert_untracked_completion_at_inside_pin_defer(fx: &Fixture, sid: &SeatId) {
        let (home_comp, sid_comp) = (fx.home.clone(), sid.as_str().to_owned());
        let comp_hook = ArmedHook::arm(HookPoint::InsidePin, move || {
            stage_ready_at(&home_comp, &sid_comp);
        });
        let comp_called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/a")], "op-untracked-comp");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.clean_observer(), |_| {
                    comp_called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::WriterUnavailable(_))
        ));
        assert!(!comp_called.load(Ordering::SeqCst));
        drop(comp_hook);
        fx.writers
            .remove_completion(&fx.home, sid.as_str())
            .unwrap();
    }

    fn assert_untracked_runner_at_inside_pin_defer(fx: &Fixture, sid: &SeatId, dir_a: &Path) {
        let obs = fx.clean_observer();
        let sreq = shared_req(
            vec![target("telar/a")],
            sid.as_str(),
            "att-untracked-inpin",
            "l-untracked-inpin",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let (home_c, sid_c, dir_c) = (
            fx.home.clone(),
            sid.as_str().to_owned(),
            dir_a.to_path_buf(),
        );
        let _hook = ArmedHook::arm(HookPoint::InsidePin, move || {
            let route = SeatRunnerRoute {
                runner: String::from("demo/runner/fake/1"),
                options: BTreeMap::from([(
                    String::from("targetDir"),
                    ExactJson::String(dir_c.to_str().unwrap().to_owned()),
                )]),
            };
            home_c
                .save_seat_runner(&sid_c, &SeatRunnerEntry::new(route))
                .unwrap();
        });
        assert!(matches!(
            permit.associate(),
            Err(PolicyOutcome::Deferred(DeferReason::WriterUnavailable(_)))
        ));
        let seen = fx.observe_ready();
        assert_eq!(seen.uses().len(), 1);
        assert_eq!(seen.uses()[0].attempt, "att-keep-bnd");
    }

    #[test]
    fn post_callback_transfer_replacement_defers_while_clean_transfer_commits() {
        let fx = Fixture::new("cache-use-pin-post-cb-xfer", &[decl_shared("telar/a")]);
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.enroll_clean(&[target("telar/a")]);
        let parent = dir_a.parent().unwrap().to_path_buf();

        let moved_clean = parent.join("a-clean-transferred");
        let (src_clean, dst_clean) = (dir_a.clone(), moved_clean);
        let hreq_clean = handoff_req(vec![target("telar/a")], "op-clean-xfer");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq_clean, &fx.clean_observer(), |_| {
                    fs::rename(&src_clean, &dst_clean).unwrap();
                    (HandoffAction::Transfer, ())
                }),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(fx.observe_ready().pending(), []);

        fx.create_tagged_dir("cache", "telar/a");
        assert_post_cb_replacement_keeps_pending(&fx, &dir_a, &parent, PostCbSwapMode::ViaWriters);
        fx.create_tagged_dir("cache", "telar/a");
        assert_post_cb_replacement_keeps_pending(&fx, &dir_a, &parent, PostCbSwapMode::RawRename);
    }

    fn assert_post_cb_replacement_keeps_pending(
        fx: &Fixture,
        dir_a: &Path,
        parent: &Path,
        mode: PostCbSwapMode,
    ) {
        let op = match mode {
            PostCbSwapMode::ViaWriters => "op-post-cb-writers-swap",
            PostCbSwapMode::RawRename => "op-post-cb-raw-rename",
        };
        let moved_cb = parent.join(format!("{op}-moved"));
        let repl_src = parent.join(format!("{op}-repl"));
        fs::create_dir_all(&repl_src).unwrap();
        fs::write(
            repl_src.join("CACHEDIR.TAG"),
            super::super::fixture_test::fixture::CACHEDIR_TAG_CONTENT,
        )
        .unwrap();
        let (dir_h, repl_h, writers_h) = (dir_a.to_path_buf(), repl_src, fx.writers.clone());
        let _hook = ArmedHook::arm(HookPoint::AfterHandoffCallback, move || match mode {
            PostCbSwapMode::ViaWriters => writers_h
                .try_write_identity(|| replace_dir_on_disk(&dir_h, &repl_h))
                .unwrap(),
            PostCbSwapMode::RawRename => replace_dir_on_disk(&dir_h, &repl_h),
        });
        let hreq = handoff_req(vec![target("telar/a")], op);
        let calls = AtomicUsize::new(0);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.clean_observer(), |_| {
                    calls.fetch_add(1, Ordering::SeqCst);
                    if matches!(mode, PostCbSwapMode::ViaWriters) {
                        fs::rename(dir_a, &moved_cb).unwrap();
                    }
                    (HandoffAction::Transfer, ())
                }),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        resolve_pending_op(fx, op);
    }

    fn replace_dir_on_disk(dir: &Path, repl: &Path) {
        if dir.exists() {
            fs::remove_dir_all(dir).unwrap();
        }
        fs::rename(repl, dir).unwrap();
    }

    fn resolve_pending_op(fx: &Fixture, op: &str) {
        let seen = fx.observe_ready();
        assert_eq!(seen.pending().len(), 1);
        assert_eq!(seen.pending()[0].operation, op);
        let pend = &seen.pending()[0];
        let gens = pend
            .paths
            .iter()
            .map(|p| ((p.root.clone(), p.relative.clone()), p.generation))
            .collect();
        let mut res_obs = fx.clean_consumers();
        res_obs.pending_resolutions.push(PendingResolution {
            operation: op.to_owned(),
            grant: pend.grant.clone(),
            generations: gens,
            outcome: Outcome::Transferred,
        });
        let done = expect_admitted(fx.policy().reconcile(&[], &fx.observer(res_obs)));
        assert_eq!(done.pending(), []);
    }
}
