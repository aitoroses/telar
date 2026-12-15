#[cfg(test)]
mod tests {
    use super::super::super::home::{InstallationHome, SeatRunnerRoute, files_for_dir};
    use super::super::super::seat_state::write_seat_state;
    use super::super::fixture_test::fixture::{
        Fixture, abs_output, confined_route, decl_ended, decl_shared, expect_admitted, handoff_req,
        open_rw_engine_at, proof_exited, shared_req, target,
    };
    use super::super::guard::hook::{ArmedHook, HookPoint};
    use super::super::store::open_ready_for_operation;
    use super::super::{
        BaselineStatus, CachePolicy, CheckedInstallation, Confinement, DeferReason, EnrollOutcome,
        EnrollmentStageKind, HandoffAction, ObservedConsumers, PendingResolution, PolicyDecision,
        PolicyObserver, PolicyOutcome, StaticObserver,
    };
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use telar_core::case::Engine;
    use telar_core::protocol::{ExactJson, FieldName, InstallationSpec, NonEmptyString, RoleName};
    use telar_core::seat::SeatKey;
    use telar_core::world::ManualClock;
    use telar_powers::files::{Outcome, Reserve};
    use telar_std::host::{RunnerState, SeatRunnerState};
    use telar_store::sqlite::SqliteTrailStore;

    fn append_late_seat_at(home: &InstallationHome, spec: &InstallationSpec, slot: &str) {
        let mut engine = open_rw_engine_at(home);
        engine.adopt_spec(spec.clone(), None).unwrap();
        let role = RoleName::new("worker").unwrap();
        let key = SeatKey::Field {
            field: FieldName::new("slot").unwrap(),
            value: NonEmptyString::new(slot).unwrap(),
        };
        engine.bind_seat(role, key).unwrap();
    }

    type AppendTrigger = (InstallationHome, InstallationSpec, String);

    struct SnapshotAppendObserver {
        base: ObservedConsumers,
        calls: AtomicUsize,
        trigger_at: usize,
        trigger: RefCell<Option<AppendTrigger>>,
    }

    impl SnapshotAppendObserver {
        fn new(
            base: ObservedConsumers,
            trigger_at: usize,
            home: InstallationHome,
            spec: InstallationSpec,
            slot: &str,
        ) -> Self {
            Self {
                base,
                calls: AtomicUsize::new(0),
                trigger_at,
                trigger: RefCell::new(Some((home, spec, slot.to_owned()))),
            }
        }
    }

    impl PolicyObserver for SnapshotAppendObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == self.trigger_at
                && let Some((home, spec, slot)) = self.trigger.borrow_mut().take()
            {
                append_late_seat_at(&home, &spec, &slot);
            }
            Ok(self.base.clone())
        }
    }

    fn fresh_obs(
        fx: &Fixture,
        engine: &Engine<SqliteTrailStore, ManualClock>,
    ) -> ObservedConsumers {
        let inst = CheckedInstallation::new(&fx.home, &fx.config, engine, &fx.pool).unwrap();
        ObservedConsumers {
            provenance: Some(inst.provenance().clone()),
            baseline: Some(BaselineStatus::ProvenClean),
            process_confinement: Confinement::Unconfined,
            ..ObservedConsumers::default()
        }
    }

    #[test]
    fn late_seat_between_shared_reservation_and_associate_unwinds_and_defers_exposure() {
        let mut fx = Fixture::new(
            "cache-use-late-before-assoc",
            &[decl_shared("telar/a"), decl_shared("telar/keep")],
        );
        let sid_keep = fx.add_active_seat();
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/keep");
        fx.enroll_clean(&[target("telar/a"), target("telar/keep")]);

        let keep_req = shared_req(
            vec![target("telar/keep")],
            sid_keep.as_str(),
            "att-keep",
            "l-k",
        );
        let keep_permit = expect_admitted(
            fx.policy()
                .try_shared_use(&keep_req, &StaticObserver(fx.clean_consumers())),
        );
        drop(keep_permit.associate().unwrap());

        let sreq = shared_req(vec![target("telar/a")], sid.as_str(), "att-stale-a", "l-a");
        let reserved = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        assert_eq!(reserved.paths().len(), 1);

        append_late_seat_at(&fx.home, &fx.config.spec, "late-before-assoc");
        assert!(matches!(
            reserved.associate(),
            Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(_)))
        ));

        let fresh = fx.reopen_engine();
        let inst = CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool).unwrap();
        let policy = CachePolicy::new(inst);
        let seen = policy.observe_ready_store().unwrap();
        assert_eq!(seen.uses().len(), 1);
        assert_eq!(seen.uses()[0].attempt, "att-keep");

        let retry = shared_req(vec![target("telar/a")], sid.as_str(), "att-retry-a", "l-r");
        let retry_obs = fresh_obs(&fx, &fresh);
        let retry_permit =
            expect_admitted(policy.try_shared_use(&retry, &StaticObserver(retry_obs)));
        let assoc = retry_permit.associate().unwrap();
        assert_eq!(assoc.evidence().attempt_id, "att-retry-a");
        drop(assoc);
        assert_eq!(policy.observe_ready_store().unwrap().uses().len(), 2);
    }

    #[test]
    fn late_seat_during_final_shared_snapshot_unwinds_and_defers() {
        let mut fx = Fixture::new(
            "cache-use-late-shared-snap3",
            &[decl_shared("telar/a"), decl_shared("telar/keep")],
        );
        let sid_keep = fx.add_active_seat();
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/keep");
        fx.enroll_clean(&[target("telar/a"), target("telar/keep")]);

        let keep_req = shared_req(
            vec![target("telar/keep")],
            sid_keep.as_str(),
            "att-keep-s",
            "l-k",
        );
        let keep_permit = expect_admitted(
            fx.policy()
                .try_shared_use(&keep_req, &StaticObserver(fx.clean_consumers())),
        );
        drop(keep_permit.associate().unwrap());

        let obs = SnapshotAppendObserver::new(
            fx.clean_consumers(),
            2,
            fx.home.clone(),
            fx.config.spec.clone(),
            "late-shared-snap3",
        );
        let sreq = shared_req(vec![target("telar/a")], sid.as_str(), "att-snap3-a", "l-a");
        assert!(matches!(
            fx.policy().try_shared_use(&sreq, &obs),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert_eq!(obs.calls.load(Ordering::SeqCst), 3);

        let fresh = fx.reopen_engine();
        let inst = CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool).unwrap();
        let policy = CachePolicy::new(inst);
        let seen = policy.observe_ready_store().unwrap();
        assert_eq!(seen.uses().len(), 1);
        assert_eq!(seen.uses()[0].attempt, "att-keep-s");

        let retry_obs = fresh_obs(&fx, &fresh);
        let retry_permit =
            expect_admitted(policy.try_shared_use(&sreq, &StaticObserver(retry_obs)));
        drop(retry_permit.associate().unwrap());
        assert_eq!(policy.observe_ready_store().unwrap().uses().len(), 2);
    }

    #[test]
    fn late_seat_between_two_reconcile_clears_preserves_second_attempt_and_revision() {
        let mut fx = Fixture::new(
            "cache-use-between-two-clears",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid1 = fx.add_active_seat();
        let sid2 = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let g1 = associate_single(&fx, sid1.as_str(), "telar/a", "att-1", "l-1");
        let g2 = associate_single(&fx, sid2.as_str(), "telar/b", "att-2", "l-2");
        let rev_before = fx.observe_ready().revision();

        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-1",
            "l-1",
            &g1,
            vec![((fx.root_str("cache"), String::from("telar/a")), 0)],
        ));
        obs.exit_proofs.push(proof_exited(
            "att-2",
            "l-2",
            &g2,
            vec![((fx.root_str("cache"), String::from("telar/b")), 0)],
        ));

        let (home_c, spec_c) = (fx.home.clone(), fx.config.spec.clone());
        let _hook = ArmedHook::arm(HookPoint::ClearCommit, move || {
            append_late_seat_at(&home_c, &spec_c, "late-between-clears");
        });
        assert!(matches!(
            fx.policy().reconcile(&[], &StaticObserver(obs.clone())),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));

        let fresh = fx.reopen_engine();
        let inst = CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool).unwrap();
        let policy = CachePolicy::new(inst);
        let seen = policy.observe_ready_store().unwrap();
        assert_eq!(seen.uses().len(), 1);
        assert_eq!(seen.uses()[0].attempt, "att-2");
        assert_eq!(seen.revision(), rev_before.saturating_add(1));

        let mut retry_obs = obs;
        retry_obs.provenance = Some(policy.provenance().clone());
        let cleared = expect_admitted(policy.reconcile(&[], &StaticObserver(retry_obs)));
        assert_eq!(cleared.uses(), []);
        assert_eq!(cleared.revision(), rev_before.saturating_add(2));
    }

    #[test]
    fn late_seat_between_clear_and_pending_resolve_preserves_pending_operation() {
        let mut fx = Fixture::new(
            "cache-use-between-clear-resolve",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let g1 = associate_single(&fx, sid.as_str(), "telar/a", "att-cr-1", "l-cr-1");
        let pending_res = seed_disjoint_pending(&fx, "telar/b", "op-cr-pend");
        let rev_before = fx.observe_ready().revision();

        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-cr-1",
            "l-cr-1",
            &g1,
            vec![((fx.root_str("cache"), String::from("telar/a")), 0)],
        ));
        obs.pending_resolutions.push(pending_res);

        let (home_c, spec_c) = (fx.home.clone(), fx.config.spec.clone());
        let _hook = ArmedHook::arm(HookPoint::ClearCommit, move || {
            append_late_seat_at(&home_c, &spec_c, "late-between-clear-resolve");
        });
        assert!(matches!(
            fx.policy().reconcile(&[], &StaticObserver(obs.clone())),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));

        let fresh = fx.reopen_engine();
        let inst = CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool).unwrap();
        let policy = CachePolicy::new(inst);
        let seen = policy.observe_ready_store().unwrap();
        assert_eq!(seen.uses(), []);
        assert_eq!(seen.pending().len(), 1);
        assert_eq!(seen.pending()[0].operation, "op-cr-pend");
        assert_eq!(seen.revision(), rev_before.saturating_add(1));

        let mut retry_obs = obs;
        retry_obs.provenance = Some(policy.provenance().clone());
        let done = expect_admitted(policy.reconcile(&[], &StaticObserver(retry_obs)));
        assert_eq!(done.pending(), []);
        assert_eq!(done.revision(), rev_before.saturating_add(2));
    }

    #[test]
    fn late_seat_during_final_handoff_planning_defers_with_zero_callbacks() {
        let fx = Fixture::new(
            "cache-use-late-handoff-plan",
            &[decl_shared("telar/shared")],
        );
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);

        let (home_c, spec_c) = (fx.home.clone(), fx.config.spec.clone());
        let _hook = ArmedHook::arm(HookPoint::FinalHandoffPlan, move || {
            append_late_seat_at(&home_c, &spec_c, "late-handoff-plan");
        });
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/shared")], "op-late-h-plan");
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(fx.clean_consumers()),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));
        assert!(!called.load(Ordering::SeqCst));

        let fresh = fx.reopen_engine();
        for sid in fresh.seats().keys() {
            let idle = SeatRunnerState {
                last_state: RunnerState::Idle,
                ..SeatRunnerState::default()
            };
            write_seat_state(&fx.home, sid.as_str(), &idle).unwrap();
        }
        let inst = CheckedInstallation::new(&fx.home, &fx.config, &fresh, &fx.pool).unwrap();
        let policy = CachePolicy::new(inst);
        assert_eq!(policy.observe_ready_store().unwrap().pending(), []);

        let retry_obs = fresh_obs(&fx, &fresh);
        let ran = AtomicBool::new(false);
        expect_admitted(
            policy.with_exclusive_handoff(&hreq, &StaticObserver(retry_obs), |_| {
                ran.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
        );
        assert!(ran.load(Ordering::SeqCst));
    }

    #[test]
    fn late_seat_during_final_enroll_planning_defers_without_ready_promotion() {
        let fx = Fixture::new("cache-use-late-enroll-plan", &[decl_shared("telar/shared")]);
        fx.create_tagged_dir("cache", "telar/shared");

        let (home_e, spec_e) = (fx.home.clone(), fx.config.spec.clone());
        let _ehook = ArmedHook::arm(HookPoint::EnrollPlan, move || {
            append_late_seat_at(&home_e, &spec_e, "late-enroll-plan");
        });
        assert!(matches!(
            fx.policy().enroll(
                &[target("telar/shared")],
                &[],
                &StaticObserver(fx.clean_consumers())
            ),
            EnrollOutcome::PendingRevalidation {
                reason: DeferReason::StaleObservation(_)
            }
        ));

        let fresh_e = fx.reopen_engine();
        let inst_e = CheckedInstallation::new(&fx.home, &fx.config, &fresh_e, &fx.pool).unwrap();
        let policy_e = CachePolicy::new(inst_e);
        assert_eq!(
            policy_e.inspect_enrollment().unwrap().0,
            EnrollmentStageKind::PendingBaseline
        );
        let retry_e = fresh_obs(&fx, &fresh_e);
        assert!(matches!(
            policy_e.enroll(&[target("telar/shared")], &[], &StaticObserver(retry_e)),
            EnrollOutcome::Enrolled { .. }
        ));
    }

    #[test]
    fn late_seat_during_final_shared_planning_defers_and_unwinds() {
        let mut fx = Fixture::new("cache-use-late-shared-plan", &[decl_shared("telar/shared")]);
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let sreq = shared_req(
            vec![target("telar/shared")],
            sid.as_str(),
            "att-s-plan",
            "l-s-plan",
        );

        let (home_s, spec_s) = (fx.home.clone(), fx.config.spec.clone());
        let _shook = ArmedHook::arm(HookPoint::FinalSharedPlan, move || {
            append_late_seat_at(&home_s, &spec_s, "late-shared-plan");
        });
        assert!(matches!(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
            PolicyDecision::Deferred(DeferReason::StaleObservation(_))
        ));

        let fresh_2 = fx.reopen_engine();
        let inst_2 = CheckedInstallation::new(&fx.home, &fx.config, &fresh_2, &fx.pool).unwrap();
        let policy_2 = CachePolicy::new(inst_2);
        assert_eq!(policy_2.observe_ready_store().unwrap().uses(), []);
        let obs_2 = fresh_obs(&fx, &fresh_2);
        let permit = expect_admitted(policy_2.try_shared_use(&sreq, &StaticObserver(obs_2)));
        drop(permit.associate().unwrap());
        assert_eq!(policy_2.observe_ready_store().unwrap().uses().len(), 1);
    }

    fn associate_single(fx: &Fixture, seat: &str, rel: &str, att: &str, launch: &str) -> String {
        let sreq = shared_req(vec![target(rel)], seat, att, launch);
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        grant
    }

    fn seed_disjoint_pending(fx: &Fixture, rel: &str, op: &str) -> PendingResolution {
        let inst = CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool).unwrap();
        let ready = match open_ready_for_operation(&inst) {
            Ok(r) => r,
            Err(err) => panic!("expected ready store: {err:?}"),
        };
        let out = files_for_dir(&fx.granted_dir().join("cache")).unwrap();
        let key = fx
            .config
            .disposable_caches
            .iter()
            .find(|d| d.path() == rel)
            .unwrap()
            .key();
        let reserve = vec![Reserve {
            out,
            key,
            relative: rel.to_owned(),
        }];
        let handoff = ready.reservations.try_handoff(&reserve, op).unwrap();
        drop(handoff);
        let seen = ready.reservations.observe().unwrap();
        let pend = seen.pending().iter().find(|p| p.operation == op).unwrap();
        let mut generations = BTreeMap::new();
        for p in &pend.paths {
            generations.insert((p.root.clone(), p.relative.clone()), p.generation);
        }
        PendingResolution {
            operation: op.to_owned(),
            grant: pend.grant.clone(),
            generations,
            outcome: Outcome::Transferred,
        }
    }

    fn dir_route(dir: &std::path::Path) -> SeatRunnerRoute {
        SeatRunnerRoute {
            runner: String::from("demo/runner/fake/1"),
            options: BTreeMap::from([(
                String::from("targetDir"),
                ExactJson::String(dir.to_str().unwrap().to_owned()),
            )]),
        }
    }

    #[test]
    fn baseline_excluded_seat_route_change_at_final_handoff_plan_must_defer() {
        let mut fx = Fixture::new(
            "cache-use-base-final-h-route",
            &[decl_ended("telar/cargo-{seat}")],
        );
        let (s1, s2) = (fx.add_active_seat(), fx.add_active_seat());
        fx.end_seat(&s1);
        fx.pool.hold_recovery(s2.as_str());
        let (rel_a, rel_b) = (
            format!("telar/cargo-{}", s1.as_str()),
            format!("telar/cargo-{}", s2.as_str()),
        );
        let (dir_a, dir_b) = (
            fx.create_tagged_dir("cache", &rel_a),
            fx.create_tagged_dir("cache", &rel_b),
        );
        fx.enroll_clean(&[target(&rel_a), target(&rel_b)]);
        fx.home
            .write_seat_runner(s2.as_str(), &dir_route(&dir_b))
            .unwrap();
        let mut obs = fx.clean_consumers();
        obs.seat_routes.insert(
            s2.as_str().to_owned(),
            confined_route(
                fx.checkout_dir.clone(),
                vec![abs_output("targetDir", dir_b)],
            ),
        );
        let (home_c, s2_c) = (fx.home.clone(), s2.as_str().to_owned());
        let _hook = ArmedHook::arm(HookPoint::FinalHandoffPlan, move || {
            home_c.write_seat_runner(&s2_c, &dir_route(&dir_a)).unwrap();
        });
        let hreq = handoff_req(vec![target(&rel_a)], "op-base-final-h");
        let decision = fx
            .policy()
            .with_exclusive_handoff(&hreq, &StaticObserver(obs), |_| (HandoffAction::Abort, ()));
        assert!(
            matches!(
                decision,
                PolicyDecision::Deferred(DeferReason::MembershipChanged(_))
            ),
            "expected MembershipChanged on excluded seat route shift at FinalHandoffPlan, got {decision:?}"
        );
    }
}
