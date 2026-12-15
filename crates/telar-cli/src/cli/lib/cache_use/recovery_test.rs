#[cfg(test)]
mod tests {
    use super::super::super::home::files_for_dir;
    use super::super::super::seat_state::write_seat_state;
    use super::super::fixture_test::fixture::{
        Fixture, ProofPathGen, decl_shared, expect_admitted, handoff_req, proof_exited,
        proof_nospawn, shared_req, target,
    };
    use super::super::{
        AssociatedUsePermit, CachePolicy, CheckedInstallation, ChildRetainedObjects, DeferReason,
        ExitProof, HandoffAction, HandoffRequest, ObservedConsumers, PhysicalWitness,
        PolicyDecision, RetainedDescriptor, StaticObserver, SurvivingChild, WeakExitSignal,
    };
    use std::fs::{self, File};
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use telar_powers::files::{Attempt, Reservations, Reserve, inspect_open_file_witness};
    use telar_std::host::{RunnerState, SeatRunnerState};

    fn reopen_raw_reservations(fx: &Fixture) -> Reservations {
        let excl = super::super::store::load_under_exclusion(
            &CheckedInstallation::new(&fx.home, &fx.config, &fx.engine, &fx.pool).unwrap(),
        )
        .unwrap();
        let (_, super::super::store::LoadedEnrollment::Ready(ready)) = excl.into_parts() else {
            panic!("expected Ready store");
        };
        ready.reservations
    }

    fn both_paths(fx: &Fixture, gen_a: u64, gen_b: u64) -> Vec<ProofPathGen> {
        let root = fx.root_str("cache");
        vec![
            ((root.clone(), String::from("telar/a")), gen_a),
            ((root, String::from("telar/b")), gen_b),
        ]
    }

    #[test]
    fn partial_proof_keeps_every_path_of_attempt_blocked_until_full_proof() {
        let mut fx = Fixture::new(
            "cache-use-partial-proof",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-multi",
            "launch-multi",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        let assoc = permit.associate().unwrap();
        drop(assoc);
        assert_partial_blocks_then_full_clears(&fx, &grant);
    }

    fn assert_partial_blocks_then_full_clears(fx: &Fixture, grant: &str) {
        let root = fx.root_str("cache");
        let mut partial = fx.clean_consumers();
        partial.exit_proofs.push(proof_exited(
            "att-multi",
            "launch-multi",
            grant,
            vec![((root, String::from("telar/a")), 0)],
        ));
        for rel in ["telar/a", "telar/b"] {
            let hreq = handoff_req(
                vec![target(rel)],
                &format!("op-p-{}", rel.replace('/', "-")),
            );
            assert!(matches!(
                fx.policy()
                    .with_exclusive_handoff(&hreq, &StaticObserver(partial.clone()), |_| (
                        HandoffAction::Abort,
                        ()
                    )),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
        }
        assert_eq!(fx.observe_ready().uses().len(), 2);

        let mut full = fx.clean_consumers();
        full.exit_proofs.push(proof_exited(
            "att-multi",
            "launch-multi",
            grant,
            both_paths(fx, 0, 0),
        ));
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-full-proof");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(full), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(fx.observe_ready().uses(), []);
    }

    #[test]
    fn partial_pre_exposure_cancel_finishes_cleanly() {
        let mut fx = Fixture::new(
            "cache-use-pre-exposure-cancel",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let obs = StaticObserver(fx.clean_consumers());

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-cancel",
            "launch-cancel",
        );
        let reserved = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        assert_eq!(reserved.paths().len(), 2);
        reserved.cancel_before_exposure().unwrap();
        assert_eq!(fx.observe_ready().uses(), []);

        let hreq = handoff_req(
            vec![target("telar/a"), target("telar/b")],
            "op-after-cancel",
        );
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn partial_associated_permit_has_no_finish_and_drop_keeps_both_rows_blocked() {
        trait ProbeNoFinish {
            fn finish(&self) -> bool {
                false
            }
        }
        impl ProbeNoFinish for () {}
        impl ProbeNoFinish for AssociatedUsePermit {}

        let mut fx = Fixture::new(
            "cache-use-assoc-no-finish",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let obs = StaticObserver(fx.clean_consumers());

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-assoc-drop",
            "launch-assoc-drop",
        );
        let reserved = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let reserved_grant = reserved.grant().to_owned();
        let associated = reserved.associate().unwrap();
        assert_eq!(associated.grant(), reserved_grant);
        assert_eq!(associated.paths().len(), 2);
        assert_eq!(associated.evidence().attempt_id, "att-assoc-drop");
        assert!(!().finish());
        assert!(
            !associated.finish(),
            "AssociatedUsePermit must not expose an inherent finish method"
        );
        drop(associated);

        assert_eq!(fx.observe_ready().uses().len(), 2);
        let engine_re = fx.reopen_engine();
        let pool_re = fx.reopen_pool();
        let inst_re = CheckedInstallation::new(&fx.home, &fx.config, &engine_re, &pool_re).unwrap();
        let policy_re = CachePolicy::new(inst_re);
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-after-drop");
        assert!(matches!(
            policy_re.with_exclusive_handoff(&hreq, &obs, |_| (HandoffAction::Abort, ())),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);
    }

    #[test]
    fn partial_forge_only_attempt_id_with_matching_grant_refused() {
        let mut fx = Fixture::new(
            "cache-use-forge-attempt",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-real",
            "launch-real",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let mut forged = fx.clean_consumers();
        forged.exit_proofs.push(proof_exited(
            "att-forged-only",
            "launch-real",
            &grant,
            both_paths(&fx, 0, 0),
        ));
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-f-att");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(forged), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);
    }

    #[test]
    fn partial_forge_only_launch_id_with_matching_grant_refused() {
        let mut fx = Fixture::new(
            "cache-use-forge-launch",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-real",
            "launch-real",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let mut forged = fx.clean_consumers();
        forged.exit_proofs.push(proof_exited(
            "att-real",
            "launch-forged-only",
            &grant,
            both_paths(&fx, 0, 0),
        ));
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-f-launch");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(forged), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);
    }

    #[test]
    fn partial_forge_only_generation_with_matching_grant_refused() {
        let mut fx = Fixture::new(
            "cache-use-forge-gen",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-real",
            "launch-real",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let mut forged = fx.clean_consumers();
        forged.exit_proofs.push(proof_exited(
            "att-real",
            "launch-real",
            &grant,
            both_paths(&fx, 0, 1),
        ));
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-f-gen");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(forged), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);
    }

    #[test]
    fn retained_removed_alias_open_reader_without_launch_id_blocks_empty_reload_reconcile_and_handoff()
     {
        let mut fx = Fixture::new(
            "cache-use-removed-alias-reader",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-alias-rm",
            "launch-alias-rm",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let alias_dir = fx.home.state_dir.join("outside-rm-alias");
        fs::create_dir_all(&alias_dir).unwrap();
        let alias_link = alias_dir.join("payload-alias.bin");
        symlink(dir_a.join("payload.bin"), &alias_link).unwrap();
        let open_reader = File::open(&alias_link).unwrap();
        let live_witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_reader, Some(&alias_link)).unwrap(),
        );
        fs::remove_file(&alias_link).unwrap();

        assert_removed_alias_blocks_and_recovers(
            &mut fx,
            &grant,
            (&alias_link, &live_witness),
            open_reader,
        );
    }

    fn assert_removed_alias_blocks_and_recovers(
        fx: &mut Fixture,
        grant: &str,
        (alias_link, live_witness): (&Path, &PhysicalWitness),
        open_reader: File,
    ) {
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-rm-alias");
        let paths = both_paths(fx, 0, 0);
        let make_obs = |obs_base: ObservedConsumers, with_witness: bool| {
            let mut obs = obs_base;
            obs.exit_proofs.push(proof_exited(
                "att-alias-rm",
                "launch-alias-rm",
                grant,
                paths.clone(),
            ));
            obs.retained_descriptors.push(RetainedDescriptor {
                holder: String::from("reader-unlinked-alias"),
                launch_id: None,
                path: alias_link.to_path_buf(),
                witness: with_witness.then(|| live_witness.clone()),
            });
            obs
        };
        for with_witness in [true, false] {
            let called = AtomicBool::new(false);
            let obs = make_obs(fx.clean_consumers(), with_witness);
            assert!(matches!(
                fx.policy()
                    .with_exclusive_handoff(&hreq, &StaticObserver(obs), |_| {
                        called.store(true, Ordering::SeqCst);
                        (HandoffAction::Abort, ())
                    }),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
            assert!(!called.load(Ordering::SeqCst));
            assert_eq!(fx.observe_ready().uses().len(), 2);
        }
        fx.set_declarations(&[]);
        let obs_empty = make_obs(fx.clean_consumers(), true);
        let seen = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(obs_empty)));
        assert_eq!(seen.uses().len(), 2);
        drop(open_reader);
        let mut cleared = fx.clean_consumers();
        cleared.exit_proofs.push(proof_exited(
            "att-alias-rm",
            "launch-alias-rm",
            grant,
            paths,
        ));
        let done = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(cleared)));
        assert_eq!(done.uses(), []);
    }

    #[test]
    fn surviving_child_different_launch_blocks_empty_reload_reconcile_and_handoff() {
        let mut fx = Fixture::new(
            "cache-use-diff-launch-child",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-child-diff",
            "launch-orig",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let mut with_other_child = fx.clean_consumers();
        with_other_child.exit_proofs.push(proof_exited(
            "att-child-diff",
            "launch-orig",
            &grant,
            both_paths(&fx, 0, 0),
        ));
        with_other_child.surviving_children.push(SurvivingChild {
            launch_id: String::from("launch-different"),
            seat: None,
            prospective_outputs: vec![dir_a.join("payload.bin")],
            retained_objects: ChildRetainedObjects::Proven(Vec::new()),
        });

        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-diff-child");
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(with_other_child.clone()),
                |_| (HandoffAction::Abort, ())
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);

        fx.set_declarations(&[]);
        with_other_child.provenance = Some(fx.policy().provenance().clone());
        let seen = expect_admitted(
            fx.policy()
                .reconcile(&[], &StaticObserver(with_other_child)),
        );
        assert_eq!(seen.uses().len(), 2);
    }

    #[test]
    fn retained_disjoint_and_closed_controls_clear_cleanly() {
        let mut fx = Fixture::new(
            "cache-use-disjoint-closed-ctrl",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let unrelated_dir = fx.home.state_dir.join("unrelated-reader");
        fs::create_dir_all(&unrelated_dir).unwrap();
        let unrelated_file = unrelated_dir.join("other.txt");
        fs::write(&unrelated_file, b"unrelated").unwrap();
        let open_other = File::open(&unrelated_file).unwrap();
        let other_witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_other, Some(&unrelated_file)).unwrap(),
        );

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-ctrl-clear",
            "launch-ctrl-clear",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-ctrl-clear",
            "launch-ctrl-clear",
            &grant,
            both_paths(&fx, 0, 0),
        ));
        obs.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("unrelated-holder"),
            launch_id: None,
            path: unrelated_file,
            witness: Some(other_witness.clone()),
        });
        obs.surviving_children.push(SurvivingChild {
            launch_id: String::from("launch-unrelated"),
            seat: None,
            prospective_outputs: vec![unrelated_dir],
            retained_objects: ChildRetainedObjects::Proven(vec![other_witness]),
        });
        assert_disjoint_handoff_admitted(&fx, obs);
        drop(open_other);
    }

    fn assert_disjoint_handoff_admitted(fx: &Fixture, obs: ObservedConsumers) {
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-ctrl-ok");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(fx.observe_ready().uses(), []);
    }

    #[test]
    fn restart_with_surviving_child_and_lost_seat_state_preserves_coverage() {
        let mut fx = Fixture::new("cache-use-restart-child", &[decl_shared("telar/shared")]);
        let sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let sreq = shared_req(vec![target("telar/shared")], sid.as_str(), "att-r", "l-r");
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let engine_re = fx.reopen_engine();
        let pool_re = fx.reopen_pool();
        let inst_re = CheckedInstallation::new(&fx.home, &fx.config, &engine_re, &pool_re).unwrap();
        let policy_re = CachePolicy::new(inst_re);
        let hreq = handoff_req(vec![target("telar/shared")], "op-restart");
        let mut proof_only = fx.clean_consumers();
        proof_only.exit_proofs.push(proof_exited(
            "att-r",
            "l-r",
            &grant,
            vec![((fx.root_str("cache"), String::from("telar/shared")), 0)],
        ));
        let mut with_child = proof_only.clone();
        with_child.surviving_children.push(SurvivingChild {
            launch_id: String::from("l-r"),
            seat: Some(sid.as_str().to_owned()),
            prospective_outputs: vec![dir],
            retained_objects: ChildRetainedObjects::Unknown,
        });
        assert!(matches!(
            policy_re.with_exclusive_handoff(&hreq, &StaticObserver(with_child), |_| (
                HandoffAction::Abort,
                ()
            )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_lost_state_and_tampered_control(&fx, &policy_re, sid.as_str(), &proof_only);
    }

    fn assert_lost_state_and_tampered_control(
        fx: &Fixture,
        policy_re: &CachePolicy<'_>,
        seat: &str,
        proof_only: &ObservedConsumers,
    ) {
        let hreq = handoff_req(vec![target("telar/shared")], "op-restart-2");
        let seat_json = fx.home.state_dir.join("seats").join(format!("{seat}.json"));
        fs::remove_file(&seat_json).unwrap();
        assert!(matches!(
            policy_re.with_exclusive_handoff(&hreq, &StaticObserver(proof_only.clone()), |_| (
                HandoffAction::Abort,
                ()
            )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        write_seat_state(
            &fx.home,
            seat,
            &SeatRunnerState {
                last_state: RunnerState::Idle,
                ..SeatRunnerState::default()
            },
        )
        .unwrap();
        assert!(matches!(
            policy_re.with_exclusive_handoff(&hreq, &StaticObserver(proof_only.clone()), |_| (
                HandoffAction::Abort,
                ()
            )),
            PolicyDecision::Admitted(())
        ));
        fs::write(fx.home.state_dir.join("reserve/control"), b"tampered").unwrap();
        assert!(matches!(
            policy_re.reconcile(&[], &StaticObserver(proof_only.clone())),
            PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(_))
        ));
    }

    #[test]
    fn retained_descriptor_and_weak_exit_signals_never_clear() {
        let mut fx = Fixture::new("cache-use-retained-weak", &[decl_shared("telar/shared")]);
        let sid = fx.add_active_seat();
        let dir = fx.create_tagged_dir("cache", "telar/shared");
        fx.enroll_clean(&[target("telar/shared")]);
        let sreq = shared_req(vec![target("telar/shared")], sid.as_str(), "att-w", "l-w");
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let hreq = handoff_req(vec![target("telar/shared")], "op-weak");
        assert_weak_signals_never_clear(&fx, &hreq, &grant);
        assert_retained_blocks_then_nospawn_clears(&fx, dir, &hreq, &grant);
    }

    fn assert_weak_signals_never_clear(fx: &Fixture, hreq: &HandoffRequest, grant: &str) {
        for signal in [
            WeakExitSignal::ElapsedTime,
            WeakExitSignal::ProcessListAbsent,
            WeakExitSignal::PidFileMissing,
            WeakExitSignal::ParentMissing,
            WeakExitSignal::FlockAvailable,
        ] {
            let mut weak = fx.clean_consumers();
            weak.exit_proofs.push(ExitProof::UnverifiedSignal {
                attempt_id: String::from("att-w"),
                launch_id: String::from("l-w"),
                grant: grant.to_owned(),
                signal,
            });
            assert!(matches!(
                fx.policy()
                    .with_exclusive_handoff(hreq, &StaticObserver(weak), |_| (
                        HandoffAction::Abort,
                        ()
                    )),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
        }
    }

    fn assert_retained_blocks_then_nospawn_clears(
        fx: &Fixture,
        dir: PathBuf,
        hreq: &HandoffRequest,
        grant: &str,
    ) {
        let root = fx.root_str("cache");
        let mut retained = fx.clean_consumers();
        retained.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("reader-fd-7"),
            launch_id: Some(String::from("l-w")),
            path: dir,
            witness: None,
        });
        retained.exit_proofs.push(proof_exited(
            "att-w",
            "l-w",
            grant,
            vec![((root.clone(), String::from("telar/shared")), 0)],
        ));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &StaticObserver(retained), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        let mut clear_obs = fx.clean_consumers();
        clear_obs.exit_proofs.push(proof_nospawn(
            "att-w",
            "l-w",
            grant,
            vec![((root, String::from("telar/shared")), 0)],
        ));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(hreq, &StaticObserver(clear_obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn exit_proof_bound_to_own_attempt_cannot_clear_different_live_attempt() {
        let mut fx = Fixture::new(
            "cache-use-attempt-bound-proof",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let obs = StaticObserver(fx.clean_consumers());

        let req_a = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-a",
            "launch-a",
        );
        let req_b = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-b",
            "launch-b",
        );
        let permit_a = expect_admitted(fx.policy().try_shared_use(&req_a, &obs));
        let grant_a = permit_a.grant().to_owned();
        let reused_ev = serde_json::to_string(permit_a.evidence()).unwrap();
        drop(permit_a.associate().unwrap());

        let permit_b = expect_admitted(fx.policy().try_shared_use(&req_b, &obs));
        let grant_b = permit_b.grant().to_owned();
        assert_ne!(grant_a, grant_b);
        drop(permit_b.associate().unwrap());

        assert_cross_attempt_proof_blocked(&fx, (&grant_a, &grant_b), &reused_ev, sid.as_str());
    }

    fn assert_cross_attempt_proof_blocked(
        fx: &Fixture,
        (grant_a, grant_b): (&str, &str),
        reused_ev: &str,
        seat: &str,
    ) {
        let both = both_paths(fx, 0, 0);
        let mut only_a = fx.clean_consumers();
        only_a
            .exit_proofs
            .push(proof_exited("att-a", "launch-a", grant_a, both.clone()));
        for rel in ["telar/a", "telar/b"] {
            let hreq = handoff_req(
                vec![target(rel)],
                &format!("op-a-only-{}", rel.replace('/', "-")),
            );
            assert!(matches!(
                fx.policy()
                    .with_exclusive_handoff(&hreq, &StaticObserver(only_a.clone()), |_| (
                        HandoffAction::Abort,
                        ()
                    )),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
        }
        assert_eq!(fx.observe_ready().uses().len(), 2);

        let hreq_both = handoff_req(vec![target("telar/a"), target("telar/b")], "op-b-check");
        let mut own_b = fx.clean_consumers();
        own_b
            .exit_proofs
            .push(proof_exited("att-b", "launch-b", grant_b, both.clone()));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq_both, &StaticObserver(own_b), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(fx.observe_ready().uses(), []);
        assert_forged_evidence_row_blocked(fx, (reused_ev, grant_a), seat, &both);
    }

    fn assert_forged_evidence_row_blocked(
        fx: &Fixture,
        (reused_ev, grant_a): (&str, &str),
        seat: &str,
        both: &[ProofPathGen],
    ) {
        let res = reopen_raw_reservations(fx);
        let out = files_for_dir(&fx.granted_dir().join("cache")).unwrap();
        let raw_items = vec![
            Reserve {
                out: out.clone(),
                key: fx.config.disposable_caches[0].key(),
                relative: String::from("telar/a"),
            },
            Reserve {
                out,
                key: fx.config.disposable_caches[1].key(),
                relative: String::from("telar/b"),
            },
        ];
        let forged = res
            .try_use(
                &raw_items,
                &Attempt {
                    seat: seat.to_owned(),
                    purpose: String::from("worker"),
                    id: String::from("att-forged"),
                },
            )
            .unwrap();
        forged.associate(reused_ev).unwrap();
        drop(forged);

        let mut proof_a = fx.clean_consumers();
        proof_a
            .exit_proofs
            .push(proof_exited("att-a", "launch-a", grant_a, both.to_vec()));
        let hreq_a = handoff_req(vec![target("telar/a")], "op-forged-check");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq_a, &StaticObserver(proof_a), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);
    }

    #[test]
    fn reused_attempt_and_launch_ids_cannot_be_cleared_by_earlier_grant_proof() {
        let mut fx = Fixture::new(
            "cache-use-reused-id-grant-proof",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let both = both_paths(&fx, 0, 0);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-reused",
            "launch-reused",
        );
        let (grant_1, saved_proof_1) = acquire_and_clear_first_launch(&fx, &sreq, &both);
        let permit_2 = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant_2 = permit_2.grant().to_owned();
        assert_ne!(grant_1, grant_2);
        drop(permit_2.associate().unwrap());

        assert_saved_proof_blocked_then_second_grant_clears(&fx, saved_proof_1, &grant_2, &both);
    }

    fn acquire_and_clear_first_launch(
        fx: &Fixture,
        sreq: &super::super::SharedUseRequest,
        both: &[ProofPathGen],
    ) -> (String, ExitProof) {
        let obs = StaticObserver(fx.clean_consumers());
        let permit_1 = expect_admitted(fx.policy().try_shared_use(sreq, &obs));
        let grant_1 = permit_1.grant().to_owned();
        drop(permit_1.associate().unwrap());

        let saved_proof_1 =
            proof_exited(&sreq.attempt_id, &sreq.launch_id, &grant_1, both.to_vec());
        let mut clear_1 = fx.clean_consumers();
        clear_1.exit_proofs.push(saved_proof_1.clone());
        let hreq_1 = handoff_req(vec![target("telar/a"), target("telar/b")], "op-clear-1");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq_1, &StaticObserver(clear_1), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(fx.observe_ready().uses(), []);
        (grant_1, saved_proof_1)
    }

    fn assert_saved_proof_blocked_then_second_grant_clears(
        fx: &Fixture,
        saved_proof_1: ExitProof,
        grant_2: &str,
        both: &[ProofPathGen],
    ) {
        let mut replay = fx.clean_consumers();
        replay.exit_proofs.push(saved_proof_1);
        for rel in ["telar/a", "telar/b"] {
            let hreq = handoff_req(
                vec![target(rel)],
                &format!("op-replay-{}", rel.replace('/', "-")),
            );
            assert!(matches!(
                fx.policy()
                    .with_exclusive_handoff(&hreq, &StaticObserver(replay.clone()), |_| (
                        HandoffAction::Abort,
                        ()
                    )),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
        }
        assert_eq!(fx.observe_ready().uses().len(), 2);

        let mut own_2 = replay;
        own_2.exit_proofs.push(proof_exited(
            "att-reused",
            "launch-reused",
            grant_2,
            both.to_vec(),
        ));
        let hreq_2 = handoff_req(vec![target("telar/a"), target("telar/b")], "op-clear-2");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq_2, &StaticObserver(own_2), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(fx.observe_ready().uses(), []);
    }
}
