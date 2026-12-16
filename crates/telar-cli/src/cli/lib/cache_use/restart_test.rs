#[cfg(test)]
mod tests {
    use super::super::fixture_test::fixture::{
        ControlledObserver, Fixture, decl_shared, expect_admitted, handoff_req, proof_exited,
        shared_req, target,
    };
    use super::super::{
        ArmedStageFault, CachePolicy, CheckedInstallation, DeferReason, EnrollOutcome,
        EnrollmentStageKind, HandoffAction, ObservedConsumers, PolicyDecision, PolicyObserver,
        StageFault,
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    struct FlipRevObserver {
        handle: ControlledObserver,
        calls: AtomicUsize,
        flip_at: usize,
    }

    impl PolicyObserver for FlipRevObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let mut c = self.handle.snapshot()?;
            if n >= self.flip_at {
                c.revision = 1;
            }
            Ok(c)
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            self.handle.controlled_handle_id()
        }
    }

    #[test]
    fn restart_boundary_fail_creating_confirm_leaves_store_unmutated() {
        let fx = Fixture::new("cache-use-rst-confirm", &[decl_shared("telar/a")]);
        fx.create_tagged_dir("cache", "telar/a");
        let obs = fx.observer(fx.clean_consumers());

        let _fault = ArmedStageFault::arm(StageFault::CreatingConfirm);
        assert!(matches!(
            fx.policy().enroll(&[target("telar/a")], &[], &obs),
            EnrollOutcome::Deferred(DeferReason::Io(_))
        ));
        assert!(!fx.home.state_dir.join("reserve").exists());
        assert!(!fx.home.state_dir.join("cache-use/enrollment.json").exists());
        assert_eq!(
            fx.policy().inspect_enrollment().unwrap().0,
            EnrollmentStageKind::Unmanaged
        );

        let EnrollOutcome::Enrolled { .. } = fx.policy().enroll(&[target("telar/a")], &[], &obs)
        else {
            panic!("expected Enrolled after clearing confirm fault");
        };
        assert_eq!(
            fx.policy().inspect_enrollment().unwrap().0,
            EnrollmentStageKind::Ready
        );
    }

    #[test]
    fn restart_boundary_lost_first_pending_write_after_u1_commit_recovers_via_resume() {
        let fx = Fixture::new(
            "cache-use-rst-first-meta",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        let obs = fx.observer(fx.clean_consumers());

        let _fault = ArmedStageFault::arm(StageFault::FirstPendingWrite);
        assert!(matches!(
            fx.policy()
                .enroll(&[target("telar/a"), target("telar/b")], &[], &obs),
            EnrollOutcome::Deferred(DeferReason::Io(_))
        ));
        assert!(fx.home.state_dir.join("reserve").exists());
        assert_eq!(
            fx.policy().inspect_enrollment().unwrap().0,
            EnrollmentStageKind::Creating
        );

        let hreq = handoff_req(vec![target("telar/a")], "op-during-creating");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy().with_exclusive_handoff(&hreq, &obs, |_| {
                called.store(true, Ordering::SeqCst);
                (HandoffAction::Abort, ())
            }),
            PolicyDecision::Deferred(DeferReason::EnrollmentUnvalidated(_))
        ));
        assert!(!called.load(Ordering::SeqCst));

        let engine_re = fx.reopen_engine();
        let pool_re = fx.reopen_pool();
        let inst_re =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_re, &pool_re, &fx.writers)
                .unwrap();
        let policy_re = CachePolicy::new(inst_re);
        let EnrollOutcome::Enrolled { receipt } =
            policy_re.enroll(&[target("telar/a"), target("telar/b")], &[], &obs)
        else {
            panic!("expected cold restart resume to enroll cleanly");
        };
        assert_eq!(
            policy_re.inspect_enrollment().unwrap(),
            (EnrollmentStageKind::Ready, Some(receipt))
        );
        assert!(matches!(
            policy_re.with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn restart_boundary_lost_pending_ack_recovers_same_enrollment_without_callback() {
        let fx = Fixture::new("cache-use-rst-lost-ack", &[decl_shared("telar/a")]);
        fx.create_tagged_dir("cache", "telar/a");
        let obs = fx.observer(fx.clean_consumers());

        let _fault = ArmedStageFault::arm(StageFault::PendingAck);
        assert!(matches!(
            fx.policy().enroll(&[target("telar/a")], &[], &obs),
            EnrollOutcome::Deferred(DeferReason::Io(_))
        ));
        let (stage, pending_receipt) = fx.policy().inspect_enrollment().unwrap();
        assert_eq!(stage, EnrollmentStageKind::PendingBaseline);
        let pending_receipt = pending_receipt.unwrap();

        let engine_re = fx.reopen_engine();
        let pool_re = fx.reopen_pool();
        let inst_re =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_re, &pool_re, &fx.writers)
                .unwrap();
        let policy_re = CachePolicy::new(inst_re);
        let EnrollOutcome::Enrolled { receipt } = policy_re.enroll(&[target("telar/a")], &[], &obs)
        else {
            panic!("expected recovery after lost ack");
        };
        assert_eq!(receipt.creation_digest(), pending_receipt.creation_digest());
        assert_eq!(receipt.anchor_digest(), pending_receipt.anchor_digest());
    }

    #[test]
    fn restart_boundary_pending_baseline_blocks_authorization_until_clean_revalidation() {
        let mut fx = Fixture::new("cache-use-rst-pending-base", &[decl_shared("telar/a")]);
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        let flip_obs = FlipRevObserver {
            handle: fx.clean_observer(),
            calls: AtomicUsize::new(0),
            flip_at: 4,
        };
        assert!(matches!(
            fx.policy().enroll(&[target("telar/a")], &[], &flip_obs),
            EnrollOutcome::PendingRevalidation {
                reason: DeferReason::MembershipChanged(_)
            }
        ));
        let (stage, pending_receipt) = fx.policy().inspect_enrollment().unwrap();
        assert_eq!(stage, EnrollmentStageKind::PendingBaseline);
        let pending_receipt = pending_receipt.unwrap();

        let obs = fx.observer(fx.clean_consumers());
        let hreq = handoff_req(vec![target("telar/a")], "op-pending-base");
        let sreq = shared_req(vec![target("telar/a")], sid.as_str(), "att-pb", "l-pb");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::EnrollmentUnvalidated(_))
        ));
        assert!(matches!(
            fx.policy().try_shared_use(&sreq, &obs),
            PolicyDecision::Deferred(DeferReason::EnrollmentUnvalidated(_))
        ));

        let engine_re = fx.reopen_engine();
        let pool_re = fx.reopen_pool();
        let inst_re =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_re, &pool_re, &fx.writers)
                .unwrap();
        let policy_re = CachePolicy::new(inst_re);
        let EnrollOutcome::Enrolled { receipt } = policy_re.enroll(&[target("telar/a")], &[], &obs)
        else {
            panic!("expected Enrolled on clean revalidation");
        };
        assert_eq!(receipt, pending_receipt);
    }

    #[test]
    fn restart_boundary_ready_promotion_fault_preserves_pending_then_promotes() {
        let fx = Fixture::new("cache-use-rst-ready-fault", &[decl_shared("telar/a")]);
        fx.create_tagged_dir("cache", "telar/a");
        let obs = fx.observer(fx.clean_consumers());

        let _fault = ArmedStageFault::arm(StageFault::ReadyWrite);
        assert!(matches!(
            fx.policy().enroll(&[target("telar/a")], &[], &obs),
            EnrollOutcome::PendingRevalidation {
                reason: DeferReason::Io(_)
            }
        ));
        let (stage, pending_receipt) = fx.policy().inspect_enrollment().unwrap();
        assert_eq!(stage, EnrollmentStageKind::PendingBaseline);
        let pending_receipt = pending_receipt.unwrap();

        let engine_re = fx.reopen_engine();
        let pool_re = fx.reopen_pool();
        let inst_re =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_re, &pool_re, &fx.writers)
                .unwrap();
        let policy_re = CachePolicy::new(inst_re);
        let EnrollOutcome::Enrolled { receipt } = policy_re.enroll(&[target("telar/a")], &[], &obs)
        else {
            panic!("expected Enrolled on retry after ready fault");
        };
        assert_eq!(receipt, pending_receipt);
        assert_eq!(
            policy_re.inspect_enrollment().unwrap().0,
            EnrollmentStageKind::Ready
        );
    }

    #[test]
    fn restart_boundary_two_cold_reopens_associate_two_paths_and_keep_obligations_on_empty_reload()
    {
        let mut fx = Fixture::new(
            "cache-use-rst-two-cold",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        let receipt_initial = fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let engine_1 = fx.reopen_engine();
        let pool_1 = fx.reopen_pool();
        let inst_1 =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_1, &pool_1, &fx.writers)
                .unwrap();
        let policy_1 = CachePolicy::new(inst_1);
        let mut obs_1 = fx.clean_consumers();
        obs_1.provenance = Some(policy_1.provenance().clone());
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-two-cold",
            "launch-two-cold",
        );
        let obs_1_owner = fx.observer(obs_1);
        let permit = expect_admitted(policy_1.try_shared_use(&sreq, &obs_1_owner));
        let grant = permit.grant().to_owned();
        let assoc = permit.associate().unwrap();
        drop(assoc);
        drop(policy_1);
        drop(engine_1);
        drop(pool_1);

        fx.set_declarations(&[]);
        assert_second_cold_reopen_keeps_and_clears(&fx, receipt_initial, &grant);
    }

    fn assert_second_cold_reopen_keeps_and_clears(
        fx: &Fixture,
        receipt_initial: super::super::EnrollmentReceipt,
        grant: &str,
    ) {
        let engine_2 = fx.reopen_engine();
        let pool_2 = fx.reopen_pool();
        let inst_2 =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_2, &pool_2, &fx.writers)
                .unwrap();
        let policy_2 = CachePolicy::new(inst_2);
        assert_eq!(
            policy_2.inspect_enrollment().unwrap(),
            (EnrollmentStageKind::Ready, Some(receipt_initial))
        );
        assert!(matches!(
            policy_2.check_empty_transition(),
            PolicyDecision::Deferred(DeferReason::PriorObligationsRemain(2))
        ));

        let root = fx.root_str("cache");
        let mut clear_obs = fx.clean_consumers();
        clear_obs.provenance = Some(policy_2.provenance().clone());
        clear_obs.exit_proofs.push(proof_exited(
            "att-two-cold",
            "launch-two-cold",
            grant,
            vec![
                ((root.clone(), String::from("telar/a")), 0),
                ((root, String::from("telar/b")), 0),
            ],
        ));
        let done = expect_admitted(policy_2.reconcile(&[], &fx.observer(clear_obs)));
        assert_eq!(done.uses(), []);
        assert!(matches!(
            policy_2.check_empty_transition(),
            PolicyDecision::EmptyPass
        ));
    }

    #[test]
    fn restart_empty_reload_unknown_reach_preserves_rows_and_revision_until_resolved() {
        let mut fx = Fixture::new(
            "cache-use-empty-unknown-reach",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-unk-empty",
            "launch-unk-empty",
        );
        let obs = fx.observer(fx.clean_consumers());
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        fx.set_declarations(&[]);
        assert_empty_unknown_reach_blocks_then_clears(&fx, &grant);
    }

    fn assert_empty_unknown_reach_blocks_then_clears(fx: &Fixture, grant: &str) {
        let rev_before = fx.observe_ready().revision();
        let mut with_unknown = fx.clean_consumers();
        with_unknown.unknown_reach = Some(String::from("unobserved external reader"));
        with_unknown.exit_proofs.push(proof_exited(
            "att-unk-empty",
            "launch-unk-empty",
            grant,
            vec![
                ((fx.root_str("cache"), String::from("telar/a")), 0),
                ((fx.root_str("cache"), String::from("telar/b")), 0),
            ],
        ));
        assert!(matches!(
            fx.policy()
                .reconcile(&[], &fx.observer(with_unknown.clone())),
            PolicyDecision::Denied(super::super::DenyReason::UnknownReach(_))
        ));
        assert_eq!(fx.observe_ready().revision(), rev_before);
        assert_eq!(fx.observe_ready().uses().len(), 2);
        assert!(matches!(
            fx.policy().check_empty_transition(),
            PolicyDecision::Deferred(DeferReason::PriorObligationsRemain(2))
        ));
        with_unknown.unknown_reach = None;
        let cleared = expect_admitted(fx.policy().reconcile(&[], &fx.observer(with_unknown)));
        assert_eq!(cleared.uses(), []);
        assert!(matches!(
            fx.policy().check_empty_transition(),
            PolicyDecision::EmptyPass
        ));
    }
}
