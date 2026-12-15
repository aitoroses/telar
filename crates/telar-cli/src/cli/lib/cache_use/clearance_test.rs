#[cfg(test)]
mod tests {
    use super::super::fixture_test::fixture::{
        Fixture, ProofPathGen, decl_shared, expect_admitted, handoff_req, proof_exited,
        proof_nospawn, shared_paid_req, shared_req, target,
    };
    use super::super::{
        ChildRetainedObjects, DeferReason, ExitProof, HandoffAction, ObservedConsumers,
        PhysicalWitness, PolicyDecision, PolicyObserver, PublisherEntry, PublisherParticipation,
        PublisherState, RetainedDescriptor, SharedUseRequest, StaticObserver, Subject,
        SurvivingChild,
    };
    use std::cell::RefCell;
    use std::fs::{self, File};
    use std::os::unix::fs::symlink;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

    #[test]
    fn prospective_absent_target_created_moved_and_recreated_blocks_until_reader_closes() {
        let mut fx = Fixture::new(
            "cache-use-prospective-moved-a",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-prosp-a",
            "launch-prosp-a",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let moved_a = dir_a.parent().unwrap().join("a-moved");
        let open_reader = File::open(dir_a.join("payload.bin")).unwrap();
        fs::rename(&dir_a, &moved_a).unwrap();
        fx.create_tagged_dir("cache", "telar/a");
        let moved_payload = moved_a.join("payload.bin");
        let witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_reader, Some(&moved_payload)).unwrap(),
        );
        assert_prospective_moved_blocks_then_clears(
            &mut fx,
            &grant,
            (&moved_payload, witness),
            open_reader,
        );
    }

    fn assert_prospective_moved_blocks_then_clears(
        fx: &mut Fixture,
        grant: &str,
        (moved_payload, witness): (&Path, PhysicalWitness),
        open_reader: File,
    ) {
        let rev_before = fx.observe_ready().revision();
        let make_obs = |fx: &Fixture, keep_reader: bool| {
            let mut obs = fx.clean_consumers();
            obs.exit_proofs.push(proof_exited(
                "att-prosp-a",
                "launch-prosp-a",
                grant,
                both_paths(fx, 0, 0),
            ));
            if keep_reader {
                obs.retained_descriptors.push(RetainedDescriptor {
                    holder: String::from("reader-on-moved-prospective-a"),
                    launch_id: None,
                    path: moved_payload.to_path_buf(),
                    witness: Some(witness.clone()),
                });
            }
            obs
        };
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-prosp-a");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(make_obs(fx, true)), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().uses().len(), 2);
        assert_eq!(fx.observe_ready().revision(), rev_before);

        fx.set_declarations(&[]);
        let seen = expect_admitted(
            fx.policy()
                .reconcile(&[], &StaticObserver(make_obs(fx, true))),
        );
        assert_eq!(seen.uses().len(), 2);
        assert_eq!(seen.revision(), rev_before);

        drop(open_reader);
        let cleared = expect_admitted(
            fx.policy()
                .reconcile(&[], &StaticObserver(make_obs(fx, false))),
        );
        assert_eq!(cleared.uses(), []);
    }

    #[test]
    fn contradictory_publisher_active_and_exited_preserves_rows_in_both_orders() {
        let mut fx = Fixture::new(
            "cache-use-pub-contradict",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let dir_b = fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let preq = SharedUseRequest {
            targets: vec![target("telar/a"), target("telar/b")],
            subject: Subject::Publisher(String::from("pub-1")),
            purpose: String::from("publish"),
            attempt_id: String::from("att-pub-c"),
            launch_id: String::from("launch-pub-c"),
            paid_ordinal: None,
            route: String::from("publisher/pub-1"),
            worker_outputs: Vec::new(),
        };
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&preq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        assert_contradictory_publisher_orders_preserve_then_clean_clears(
            &mut fx,
            &grant,
            vec![dir_a, dir_b],
        );
    }

    fn assert_contradictory_publisher_orders_preserve_then_clean_clears(
        fx: &mut Fixture,
        grant: &str,
        dirs: Vec<PathBuf>,
    ) {
        let rev_before = fx.observe_ready().revision();
        let active = PublisherEntry {
            id: String::from("pub-1"),
            participation: PublisherParticipation::Participates,
            state: PublisherState::Active,
            reachable_paths: dirs.clone(),
        };
        let exited = PublisherEntry {
            id: String::from("pub-1"),
            participation: PublisherParticipation::Participates,
            state: PublisherState::Exited,
            reachable_paths: dirs,
        };
        for pair in [
            vec![active.clone(), exited.clone()],
            vec![exited.clone(), active],
        ] {
            assert_publisher_pair_blocked(fx, grant, pair, rev_before);
        }
        let clean = make_pub_obs(fx, grant, vec![exited]);
        let cleared = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(clean)));
        assert_eq!(cleared.uses(), []);
    }

    fn make_pub_obs(fx: &Fixture, grant: &str, entries: Vec<PublisherEntry>) -> ObservedConsumers {
        let mut obs = fx.clean_consumers();
        obs.publishers = entries;
        obs.exit_proofs.push(proof_exited(
            "att-pub-c",
            "launch-pub-c",
            grant,
            both_paths(fx, 0, 0),
        ));
        obs
    }

    fn assert_publisher_pair_blocked(
        fx: &mut Fixture,
        grant: &str,
        pair: Vec<PublisherEntry>,
        rev_before: u64,
    ) {
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-pub-c");
        assert!(matches!(
            fx.policy().with_exclusive_handoff(
                &hreq,
                &StaticObserver(make_pub_obs(fx, grant, pair.clone())),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().uses().len(), 2);
        assert_eq!(fx.observe_ready().revision(), rev_before);

        fx.set_declarations(&[]);
        let seen = expect_admitted(
            fx.policy()
                .reconcile(&[], &StaticObserver(make_pub_obs(fx, grant, pair))),
        );
        assert_eq!(seen.uses().len(), 2);
        assert_eq!(seen.revision(), rev_before);
        fx.set_declarations(&[decl_shared("telar/a"), decl_shared("telar/b")]);
    }

    #[test]
    fn contradictory_nospawn_and_ran_exit_proofs_preserve_rows_in_both_orders() {
        let mut fx = Fixture::new(
            "cache-use-proof-contradict",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-mix-1",
            "launch-mix-1",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        assert_mixed_proofs_preserve_then_consistent_controls_clear(&mut fx, &sid, &grant);
    }

    fn assert_mixed_proofs_preserve_then_consistent_controls_clear(
        fx: &mut Fixture,
        sid: &SeatId,
        grant: &str,
    ) {
        let rev_before = fx.observe_ready().revision();
        let path_a = vec![((fx.root_str("cache"), String::from("telar/a")), 0)];
        let path_b = vec![((fx.root_str("cache"), String::from("telar/b")), 0)];
        let ns_a = proof_nospawn("att-mix-1", "launch-mix-1", grant, path_a.clone());
        let ex_a = proof_exited("att-mix-1", "launch-mix-1", grant, path_a);
        let ex_b = proof_exited("att-mix-1", "launch-mix-1", grant, path_b);
        for mixed in [vec![ns_a.clone(), ex_b.clone()], vec![ex_b.clone(), ns_a]] {
            assert_mixed_pair_blocked(fx, mixed, rev_before);
        }

        let mut consistent_ran = fx.clean_consumers();
        consistent_ran.exit_proofs = vec![ex_a, ex_b];
        let cleared = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(consistent_ran)));
        assert_eq!(cleared.uses(), []);

        let sreq2 = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-ns-perpath",
            "launch-ns-perpath",
        );
        let permit2 = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq2, &StaticObserver(fx.clean_consumers())),
        );
        let grant2 = permit2.grant().to_owned();
        drop(permit2.associate().unwrap());
        let mut consistent_ns = fx.clean_consumers();
        consistent_ns.exit_proofs = vec![
            proof_nospawn(
                "att-ns-perpath",
                "launch-ns-perpath",
                &grant2,
                vec![((fx.root_str("cache"), String::from("telar/a")), 0)],
            ),
            proof_nospawn(
                "att-ns-perpath",
                "launch-ns-perpath",
                &grant2,
                vec![((fx.root_str("cache"), String::from("telar/b")), 0)],
            ),
        ];
        let cleared2 = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(consistent_ns)));
        assert_eq!(cleared2.uses(), []);
    }

    fn assert_mixed_pair_blocked(fx: &mut Fixture, proofs: Vec<ExitProof>, rev_before: u64) {
        let mut obs = fx.clean_consumers();
        obs.exit_proofs = proofs.clone();
        let called = AtomicBool::new(false);
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-mix-1");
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
        assert_eq!(fx.observe_ready().revision(), rev_before);

        fx.set_declarations(&[]);
        let mut empty_obs = fx.clean_consumers();
        empty_obs.exit_proofs = proofs;
        let seen = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(empty_obs)));
        assert_eq!(seen.uses().len(), 2);
        assert_eq!(seen.revision(), rev_before);
        fx.set_declarations(&[decl_shared("telar/a"), decl_shared("telar/b")]);
    }

    struct CreateOnSnapshotObserver {
        base: ObservedConsumers,
        calls: AtomicUsize,
        trigger_at: usize,
        dir_to_create: RefCell<Option<PathBuf>>,
    }

    impl PolicyObserver for CreateOnSnapshotObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == self.trigger_at
                && let Some(dir) = self.dir_to_create.borrow_mut().take()
            {
                fs::create_dir_all(&dir).map_err(|e| DeferReason::Io(e.to_string()))?;
                fs::write(dir.join("payload.bin"), b"transient-leaf")
                    .map_err(|e| DeferReason::Io(e.to_string()))?;
            }
            Ok(self.base.clone())
        }
    }

    #[test]
    fn transient_leaf_appearing_during_shared_acquisition_preserves_uncertainty_against_moved_reader()
     {
        let mut fx = Fixture::new(
            "cache-use-transient-leaf",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let dir_a = fx.granted_dir().join("cache").join("telar/a");
        let obs = CreateOnSnapshotObserver {
            base: fx.clean_consumers(),
            calls: AtomicUsize::new(0),
            trigger_at: 2,
            dir_to_create: RefCell::new(Some(dir_a.clone())),
        };
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-transient-a",
            "launch-transient-a",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        assert_eq!(obs.calls.load(Ordering::SeqCst), 3);
        let grant = permit.grant().to_owned();

        let temp_moved = dir_a.parent().unwrap().join("a-temp-moved");
        fs::rename(&dir_a, &temp_moved).unwrap();
        drop(permit.associate().unwrap());

        fx.create_tagged_dir("cache", "telar/a");
        let moved_2 = dir_a.parent().unwrap().join("a-moved-2");
        let open_reader = File::open(dir_a.join("payload.bin")).unwrap();
        fs::rename(&dir_a, &moved_2).unwrap();
        fx.create_tagged_dir("cache", "telar/a");
        let moved_payload = moved_2.join("payload.bin");
        let witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_reader, Some(&moved_payload)).unwrap(),
        );
        assert_transient_reader_blocks_then_clears(
            &mut fx,
            &grant,
            (&moved_payload, witness),
            open_reader,
        );
    }

    fn assert_transient_reader_blocks_then_clears(
        fx: &mut Fixture,
        grant: &str,
        (moved_payload, witness): (&Path, PhysicalWitness),
        open_reader: File,
    ) {
        let rev_before = fx.observe_ready().revision();
        let make_obs = |fx: &Fixture, keep_reader: bool| {
            let mut obs = fx.clean_consumers();
            obs.exit_proofs.push(proof_exited(
                "att-transient-a",
                "launch-transient-a",
                grant,
                both_paths(fx, 0, 0),
            ));
            if keep_reader {
                obs.retained_descriptors.push(RetainedDescriptor {
                    holder: String::from("reader-after-transient-leaf"),
                    launch_id: None,
                    path: moved_payload.to_path_buf(),
                    witness: Some(witness.clone()),
                });
            }
            obs
        };
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-transient");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(make_obs(fx, true)), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().uses().len(), 2);
        assert_eq!(fx.observe_ready().revision(), rev_before);

        fx.set_declarations(&[]);
        let seen = expect_admitted(
            fx.policy()
                .reconcile(&[], &StaticObserver(make_obs(fx, true))),
        );
        assert_eq!(seen.uses().len(), 2);
        assert_eq!(seen.revision(), rev_before);

        drop(open_reader);
        let cleared = expect_admitted(
            fx.policy()
                .reconcile(&[], &StaticObserver(make_obs(fx, false))),
        );
        assert_eq!(cleared.uses(), []);
    }

    #[test]
    fn surviving_child_prospective_output_without_open_descriptors_blocks_unestablished_target() {
        let mut fx = Fixture::new(
            "cache-use-child-prosp-unest",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);

        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-ch-prosp",
            "launch-ch-prosp",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let moved_a = dir_a.parent().unwrap().join("a-child-moved");
        fs::rename(&dir_a, &moved_a).unwrap();
        fx.create_tagged_dir("cache", "telar/a");
        let moved_payload = moved_a.join("payload.bin");
        assert_child_prospective_blocks_then_established_disjoint_passes(
            &mut fx,
            &sid,
            &grant,
            &moved_payload,
        );
    }

    fn make_child_prosp_obs(fx: &Fixture, grant: &str, out: Option<&Path>) -> ObservedConsumers {
        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-ch-prosp",
            "launch-ch-prosp",
            grant,
            both_paths(fx, 0, 0),
        ));
        if let Some(path) = out {
            obs.surviving_children.push(SurvivingChild {
                launch_id: String::from("launch-other-child"),
                seat: None,
                prospective_outputs: vec![path.to_path_buf()],
                retained_objects: ChildRetainedObjects::Proven(Vec::new()),
            });
        }
        obs
    }

    fn assert_child_prospective_blocks_then_established_disjoint_passes(
        fx: &mut Fixture,
        sid: &SeatId,
        grant: &str,
        moved_payload: &Path,
    ) {
        let rev_before = fx.observe_ready().revision();
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-ch-prosp");
        let called = AtomicBool::new(false);
        let obs_h = make_child_prosp_obs(fx, grant, Some(moved_payload));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &StaticObserver(obs_h), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().uses().len(), 2);
        assert_eq!(fx.observe_ready().revision(), rev_before);

        fx.set_declarations(&[]);
        let obs_r = make_child_prosp_obs(fx, grant, Some(moved_payload));
        let seen = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(obs_r)));
        assert_eq!(seen.uses().len(), 2);
        assert_eq!(seen.revision(), rev_before);

        let obs_c = make_child_prosp_obs(fx, grant, None);
        let cleared = expect_admitted(fx.policy().reconcile(&[], &StaticObserver(obs_c)));
        assert_eq!(cleared.uses(), []);
        assert_established_disjoint_child_clears(fx, sid);
    }

    fn assert_established_disjoint_child_clears(fx: &mut Fixture, sid: &SeatId) {
        fx.set_declarations(&[decl_shared("telar/a"), decl_shared("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-ch-est",
            "launch-ch-est",
        );
        let permit = expect_admitted(
            fx.policy()
                .try_shared_use(&sreq, &StaticObserver(fx.clean_consumers())),
        );
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());

        let unrelated = fx.home.state_dir.join("outside-disjoint-child");
        fs::create_dir_all(&unrelated).unwrap();
        let unrelated_file = unrelated.join("other.bin");
        fs::write(&unrelated_file, b"disjoint").unwrap();
        let mut obs = fx.clean_consumers();
        obs.exit_proofs.push(proof_exited(
            "att-ch-est",
            "launch-ch-est",
            &grant,
            both_paths(fx, 0, 0),
        ));
        obs.surviving_children.push(SurvivingChild {
            launch_id: String::from("launch-disjoint-child"),
            seat: None,
            prospective_outputs: vec![unrelated_file],
            retained_objects: ChildRetainedObjects::Proven(Vec::new()),
        });
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-ch-est");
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

    struct MidSwapObserver {
        base: ObservedConsumers,
        calls: AtomicUsize,
        dir_a: PathBuf,
        moved_a: PathBuf,
    }

    impl PolicyObserver for MidSwapObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                fs::rename(&self.dir_a, &self.moved_a).unwrap();
                fs::create_dir_all(&self.dir_a).unwrap();
                fs::write(self.dir_a.join("payload.bin"), b"dir-b-swap").unwrap();
            }
            Ok(self.base.clone())
        }
    }

    #[test]
    fn baseline_middle_swap_restored_endpoints_must_block_surviving_child() {
        let mut fx = Fixture::new(
            "cache-use-base-mid-swap",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let pre_req = shared_req(vec![target("telar/b")], sid.as_str(), "att-pre", "l-pre");
        let pre_p = expect_admitted(
            fx.policy()
                .try_shared_use(&pre_req, &StaticObserver(fx.clean_consumers())),
        );
        let pre_g = pre_p.grant().to_owned();
        drop(pre_p.associate().unwrap());

        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let moved_a = dir_a.parent().unwrap().join("a-mid-away");
        let dir_b_hold = dir_a.parent().unwrap().join("b-swap-out");
        let mut base_obs = fx.clean_consumers();
        base_obs.exit_proofs.push(proof_exited(
            "att-pre",
            "l-pre",
            &pre_g,
            vec![((fx.root_str("cache"), String::from("telar/b")), 0)],
        ));
        let obs = MidSwapObserver {
            base: base_obs,
            calls: AtomicUsize::new(0),
            dir_a: dir_a.clone(),
            moved_a: moved_a.clone(),
        };
        let (da, ma, bh) = (dir_a.clone(), moved_a, dir_b_hold);
        let _hook = super::super::guard::hook::ArmedHook::arm(
            super::super::guard::hook::HookPoint::ClearCommit,
            move || {
                fs::rename(&da, &bh).unwrap();
                fs::rename(&ma, &da).unwrap();
            },
        );
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-mid-swap",
            "launch-mid-swap",
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        assert_eq!(obs.calls.load(Ordering::SeqCst), 3);
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        assert_mid_swap_child_blocks(&fx, &dir_a, &grant);
    }

    fn assert_mid_swap_child_blocks(fx: &Fixture, dir_a: &Path, grant: &str) {
        let child_out = dir_a
            .parent()
            .unwrap()
            .join("b-swap-out")
            .join("payload.bin");
        let mut hobs = fx.clean_consumers();
        hobs.exit_proofs.push(proof_exited(
            "att-mid-swap",
            "launch-mid-swap",
            grant,
            both_paths(fx, 0, 0),
        ));
        hobs.surviving_children.push(SurvivingChild {
            launch_id: String::from("launch-other-child"),
            seat: None,
            prospective_outputs: vec![child_out],
            retained_objects: ChildRetainedObjects::Proven(Vec::new()),
        });
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-mid-swap");
        let decision = fx
            .policy()
            .with_exclusive_handoff(&hreq, &StaticObserver(hobs), |_| (HandoffAction::Abort, ()));
        assert!(
            matches!(
                decision,
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ),
            "expected OutstandingUse after A->B->A swap for surviving child, got {decision:?}"
        );
    }
}
