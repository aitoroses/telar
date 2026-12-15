#[cfg(test)]
mod tests {
    use super::super::fixture_test::fixture::{
        Fixture, ProofPathGen, decl_shared, expect_admitted, handoff_req, proof_exited,
        proof_nospawn, shared_paid_req, shared_req, target,
    };
    use super::super::{
        ChildRetainedObjects, DeferReason, HandoffAction, ObservedConsumers, PhysicalWitness,
        PolicyDecision, RetainedDescriptor, StaticObserver, SurvivingChild,
    };
    use std::fs::{self, File};
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use telar_core::seat::SeatId;
    use telar_powers::files::inspect_open_file_witness;

    fn both_paths(fx: &Fixture, gen_a: u64, gen_b: u64) -> Vec<ProofPathGen> {
        vec![
            ((fx.root_str("cache"), String::from("telar/a")), gen_a),
            ((fx.root_str("cache"), String::from("telar/b")), gen_b),
        ]
    }

    #[test]
    fn retained_replaced_alias_without_witness_blocks_handoff_and_empty_reload_while_open_disjoint_passes()
     {
        let mut fx = Fixture::new(
            "cache-use-replaced-alias-reader",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-rep-alias",
            "launch-rep-alias",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let alias_dir = fx.home.state_dir.join("outside-rep-alias");
        fs::create_dir_all(&alias_dir).unwrap();
        let alias_path = alias_dir.join("payload.bin");
        symlink(dir_a.join("payload.bin"), &alias_path).unwrap();
        let open_reader_on_a = File::open(&alias_path).unwrap();
        fs::remove_file(&alias_path).unwrap();
        fs::write(&alias_path, b"unrelated single-link replacement").unwrap();

        assert_replaced_alias_blocked_then_open_disjoint_and_closed_pass(
            &mut fx,
            &grant,
            &alias_path,
            open_reader_on_a,
        );
    }

    fn assert_replaced_alias_blocked_then_open_disjoint_and_closed_pass(
        fx: &mut Fixture,
        grant: &str,
        alias_path: &Path,
        open_reader_on_a: File,
    ) {
        let paths = both_paths(fx, 0, 0);
        let make_replaced_obs = |base: ObservedConsumers| {
            let mut obs = base;
            obs.exit_proofs.push(proof_exited(
                "att-rep-alias",
                "launch-rep-alias",
                grant,
                paths.clone(),
            ));
            obs.retained_descriptors.push(RetainedDescriptor {
                holder: String::from("reader-held-a-via-replaced-alias"),
                launch_id: None,
                path: alias_path.to_path_buf(),
                witness: None,
            });
            obs
        };
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-rep-alias");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(make_replaced_obs(fx.clean_consumers())),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().uses().len(), 2);

        fx.set_declarations(&[]);
        let seen = expect_admitted(fx.policy().reconcile(
            &[],
            &StaticObserver(make_replaced_obs(fx.clean_consumers())),
        ));
        assert_eq!(seen.uses().len(), 2);
        drop(open_reader_on_a);
        assert_open_disjoint_reader_clears(fx, grant, alias_path, paths);
    }

    fn assert_open_disjoint_reader_clears(
        fx: &Fixture,
        grant: &str,
        alias_path: &Path,
        paths: Vec<ProofPathGen>,
    ) {
        let open_disjoint = File::open(alias_path).unwrap();
        let disjoint_witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_disjoint, Some(alias_path)).unwrap(),
        );
        let mut ok_obs = fx.clean_consumers();
        ok_obs.exit_proofs.push(proof_exited(
            "att-rep-alias",
            "launch-rep-alias",
            grant,
            paths,
        ));
        ok_obs.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("genuinely-disjoint-open-reader"),
            launch_id: None,
            path: alias_path.to_path_buf(),
            witness: Some(disjoint_witness),
        });
        let cleared = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(ok_obs)));
        assert_eq!(cleared.uses(), []);
        drop(open_disjoint);
    }

    #[test]
    fn surviving_child_prospective_only_with_unknown_retained_objects_blocks_after_alias_replaced()
    {
        let mut fx = Fixture::new(
            "cache-use-child-unknown-retained",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-child-unk",
            "launch-child-unk",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let alias_dir = fx.home.state_dir.join("outside-child-alias");
        fs::create_dir_all(&alias_dir).unwrap();
        let alias_path = alias_dir.join("child.bin");
        symlink(dir_a.join("payload.bin"), &alias_path).unwrap();
        let _held = File::open(&alias_path).unwrap();
        fs::remove_file(&alias_path).unwrap();
        fs::write(&alias_path, b"unrelated replacement").unwrap();
        assert_child_unknown_retained_blocks(&mut fx, &grant, alias_path);
    }

    fn assert_child_unknown_retained_blocks(fx: &mut Fixture, grant: &str, alias_path: PathBuf) {
        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-child-unk",
            "launch-child-unk",
            grant,
            both_paths(fx, 0, 0),
        ));
        obs.surviving_children.push(SurvivingChild {
            launch_id: String::from("launch-different-child"),
            seat: None,
            prospective_outputs: vec![alias_path],
            retained_objects: ChildRetainedObjects::Unknown,
        });
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-child-unk");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(obs.clone()), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);
        fx.set_declarations(&[]);
        obs.provenance = Some(fx.policy().provenance().clone());
        let seen = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(obs)));
        assert_eq!(seen.uses().len(), 2);
    }

    #[test]
    fn partial_paid_turn_missing_or_different_settled_ordinal_blocks_until_exact_turn_settled() {
        let mut fx = Fixture::new(
            "cache-use-paid-turn-settle",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_paid_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-paid-1",
            "launch-paid-1",
            1,
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        assert_paid_turn_blocks_until_exact_ordinal_settled(&mut fx, &sid, &grant);
    }

    fn assert_paid_turn_blocks_until_exact_ordinal_settled(
        fx: &mut Fixture,
        sid: &SeatId,
        grant: &str,
    ) {
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-paid-1");
        let make_proof_obs = |fx: &Fixture| {
            let mut obs = fx.clean_consumers();
            obs.exit_proofs.push(proof_exited(
                "att-paid-1",
                "launch-paid-1",
                grant,
                both_paths(fx, 0, 0),
            ));
            obs
        };
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(make_proof_obs(fx)), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);

        fx.record_settled_paid_turn(sid, 2);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(make_proof_obs(fx)), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(fx.observe_ready().uses().len(), 2);

        fx.record_settled_paid_turn(sid, 1);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(make_proof_obs(fx)), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_eq!(fx.observe_ready().uses(), []);
    }

    #[test]
    fn partial_paid_turn_nospawn_clears_without_turn_history() {
        let mut fx = Fixture::new(
            "cache-use-paid-turn-nospawn",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_paid_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-paid-ns",
            "launch-paid-ns",
            1,
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_nospawn(
            "att-paid-ns",
            "launch-paid-ns",
            &grant,
            both_paths(&fx, 0, 0),
        ));
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-paid-ns");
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
}
