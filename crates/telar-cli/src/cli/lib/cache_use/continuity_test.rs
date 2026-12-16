#[cfg(test)]
mod tests {
    use super::super::super::home::InstallationHome;
    use super::super::super::turn_pool::TurnPool;
    use super::super::fixture_test::fixture::{
        CACHEDIR_TAG_CONTENT, ControlledObserver, Fixture, FixtureWriters, ProofPathGen,
        build_default_config, decl_shared, expect_admitted, handoff_req, open_cold_installation,
        proof_exited, shared_req, target,
    };
    use super::super::guard::hook::{ArmedHook, HookPoint};
    use super::super::{
        BaselineStatus, CachePolicy, CheckedInstallation, ChildRetainedObjects, Confinement,
        DeferReason, HandoffAction, ObservedConsumers, PhysicalWitness, PolicyDecision,
        PolicyObserver, RetainedDescriptor, SurvivingChild,
    };
    use serde::{Deserialize, Serialize};
    use std::env;
    use std::fs::{self, File};
    use std::io::{self, BufRead, Write};
    use std::os::unix::fs::MetadataExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use telar_core::seat::SeatId;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::files::inspect_open_file_witness;
    use telar_powers::process::ProcessPower;

    fn both_paths(fx: &Fixture) -> Vec<ProofPathGen> {
        let root = fx.root_str("cache");
        vec![
            ((root.clone(), String::from("telar/a")), 0),
            ((root, String::from("telar/b")), 0),
        ]
    }

    struct MidAbsentObserver {
        handle: ControlledObserver,
        calls: AtomicUsize,
        dir_a: PathBuf,
        moved_a: PathBuf,
        saw_missing: Arc<AtomicBool>,
        restored: Arc<AtomicBool>,
    }

    impl PolicyObserver for MidAbsentObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                fs::rename(&self.dir_a, &self.moved_a)
                    .map_err(|e| DeferReason::Io(e.to_string()))?;
                self.saw_missing
                    .store(!self.dir_a.exists(), Ordering::SeqCst);
            } else if n == 4 {
                fs::rename(&self.moved_a, &self.dir_a)
                    .map_err(|e| DeferReason::Io(e.to_string()))?;
                self.restored.store(self.dir_a.exists(), Ordering::SeqCst);
            }
            self.handle.snapshot()
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            self.handle.controlled_handle_id()
        }
    }

    struct MidSwapObserver {
        handle: ControlledObserver,
        calls: AtomicUsize,
        dir_a: PathBuf,
        moved_a: PathBuf,
        orig_ino: u64,
        saw_swap: Arc<AtomicBool>,
    }

    impl PolicyObserver for MidSwapObserver {
        fn snapshot(&self) -> Result<ObservedConsumers, DeferReason> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                fs::rename(&self.dir_a, &self.moved_a)
                    .map_err(|e| DeferReason::Io(e.to_string()))?;
                fs::create_dir_all(&self.dir_a).map_err(|e| DeferReason::Io(e.to_string()))?;
                fs::write(self.dir_a.join("payload.bin"), b"dir-b-swap")
                    .map_err(|e| DeferReason::Io(e.to_string()))?;
                let swapped_ino = fs::metadata(&self.dir_a)
                    .map_err(|e| DeferReason::Io(e.to_string()))?
                    .ino();
                self.saw_swap
                    .store(swapped_ino != self.orig_ino, Ordering::SeqCst);
            }
            self.handle.snapshot()
        }

        fn controlled_handle_id(&self) -> Option<u64> {
            self.handle.controlled_handle_id()
        }
    }

    fn setup_middle_fixture(tag: &str) -> (Fixture, SeatId, String) {
        let mut fx = Fixture::new(
            tag,
            &[
                decl_shared("telar/a"),
                decl_shared("telar/b"),
                decl_shared("telar/keep"),
            ],
        );
        let s_keep = fx.add_active_seat();
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/b");
        fx.create_tagged_dir("cache", "telar/keep");
        fx.enroll_clean(&[target("telar/a"), target("telar/b"), target("telar/keep")]);
        let keep_req = shared_req(
            vec![target("telar/keep")],
            s_keep.as_str(),
            "att-keep",
            "l-keep",
        );
        let keep_grant = fx.associate_clean(&keep_req);
        (fx, sid, keep_grant)
    }

    fn run_middle_absent_acquisition(
        fx: &Fixture,
        sid: &SeatId,
        att: &str,
        launch: &str,
    ) -> (PathBuf, String) {
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let saw_missing = Arc::new(AtomicBool::new(false));
        let restored = Arc::new(AtomicBool::new(false));
        let obs = MidAbsentObserver {
            handle: fx.clean_observer(),
            calls: AtomicUsize::new(0),
            dir_a: dir_a.clone(),
            moved_a: dir_a.parent().unwrap().join("a-mid-away"),
            saw_missing: Arc::clone(&saw_missing),
            restored: Arc::clone(&restored),
        };
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            att,
            launch,
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        assert!(saw_missing.load(Ordering::SeqCst));
        assert!(restored.load(Ordering::SeqCst));
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        (dir_a, grant)
    }

    fn run_middle_swap_acquisition(
        fx: &Fixture,
        sid: &SeatId,
        att: &str,
        launch: &str,
    ) -> (PathBuf, PathBuf, String) {
        let pre_req = shared_req(vec![target("telar/b")], sid.as_str(), "att-pre", "l-pre");
        let pre_g = fx.associate_clean(&pre_req);
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let orig_ino = fs::metadata(&dir_a).unwrap().ino();
        let moved_a = dir_a.parent().unwrap().join("a-mid-away");
        let dir_b_hold = dir_a.parent().unwrap().join("b-swap-out");
        let saw_swap = Arc::new(AtomicBool::new(false));
        let mut base = fx.clean_consumers();
        base.exit_proofs.push(proof_exited(
            "att-pre",
            "l-pre",
            &pre_g,
            vec![((fx.root_str("cache"), String::from("telar/b")), 0)],
        ));
        let obs = MidSwapObserver {
            handle: fx.observer(base),
            calls: AtomicUsize::new(0),
            dir_a: dir_a.clone(),
            moved_a: moved_a.clone(),
            orig_ino,
            saw_swap: Arc::clone(&saw_swap),
        };
        let (da, ma, bh) = (dir_a.clone(), moved_a, dir_b_hold.clone());
        let _hook = ArmedHook::arm(HookPoint::ClearCommit, move || {
            fs::rename(&da, &bh).unwrap();
            fs::rename(&ma, &da).unwrap();
            assert_eq!(fs::metadata(&da).unwrap().ino(), orig_ino);
        });
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            att,
            launch,
        );
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        assert!(saw_swap.load(Ordering::SeqCst));
        let grant = permit.grant().to_owned();
        drop(permit.associate().unwrap());
        (dir_a, dir_b_hold, grant)
    }

    fn cold_reopen_assert_blocks_then_clears(
        fx: &mut Fixture,
        (att, launch, grant): (&str, &str, &str),
        make_blocked_obs: impl Fn(&Fixture, &CachePolicy<'_>) -> ObservedConsumers,
    ) {
        let rev_before = fx.observe_ready().revision();
        let engine_1 = fx.reopen_engine();
        let pool_1 = fx.reopen_pool();
        let inst_1 =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_1, &pool_1, &fx.writers)
                .unwrap();
        let policy_1 = CachePolicy::new(inst_1);
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-cont");
        let called = AtomicBool::new(false);
        assert!(matches!(
            policy_1.with_exclusive_handoff(
                &hreq,
                &fx.observer(make_blocked_obs(fx, &policy_1)),
                |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }
            ),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(policy_1.observe_ready_store().unwrap().uses().len(), 3);
        assert_eq!(
            policy_1.observe_ready_store().unwrap().revision(),
            rev_before
        );
        drop(policy_1);
        drop(engine_1);
        drop(pool_1);

        fx.set_declarations(&[]);
        let engine_2 = fx.reopen_engine();
        let pool_2 = fx.reopen_pool();
        let inst_2 =
            CheckedInstallation::new(&fx.home, &fx.config, &engine_2, &pool_2, &fx.writers)
                .unwrap();
        let policy_2 = CachePolicy::new(inst_2);
        let blocked_seen =
            expect_admitted(policy_2.reconcile(&[], &fx.observer(make_blocked_obs(fx, &policy_2))));
        assert_eq!(blocked_seen.uses().len(), 3);
        assert_eq!(blocked_seen.revision(), rev_before);

        let mut clear_obs = fx.clean_consumers();
        clear_obs.provenance = Some(policy_2.provenance().clone());
        clear_obs
            .exit_proofs
            .push(proof_exited(att, launch, grant, both_paths(fx)));
        let cleared = expect_admitted(policy_2.reconcile(&[], &fx.observer(clear_obs)));
        assert_eq!(cleared.uses().len(), 1);
        assert_eq!(cleared.uses()[0].attempt, "att-keep");
    }

    #[test]
    fn middle_absence_a_missing_a_blocks_retained_unlabelled_reader_and_clears() {
        let (mut fx, sid, _keep) = setup_middle_fixture("cache-use-cont-abs-reader");
        let (dir_a, grant) = run_middle_absent_acquisition(&fx, &sid, "att-ar", "l-ar");
        let reader_dir = dir_a.parent().unwrap().join("a-reader-copy");
        fs::create_dir_all(&reader_dir).unwrap();
        let reader_file = reader_dir.join("payload.bin");
        fs::write(&reader_file, b"moved-reader").unwrap();
        let open_reader = File::open(&reader_file).unwrap();
        let witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_reader, Some(&reader_file)).unwrap(),
        );
        cold_reopen_assert_blocks_then_clears(&mut fx, ("att-ar", "l-ar", &grant), |fx, p| {
            let mut obs = fx.clean_consumers();
            obs.provenance = Some(p.provenance().clone());
            obs.exit_proofs
                .push(proof_exited("att-ar", "l-ar", &grant, both_paths(fx)));
            obs.retained_descriptors.push(RetainedDescriptor {
                holder: String::from("unlabelled-reader"),
                launch_id: None,
                path: reader_file.clone(),
                witness: Some(witness.clone()),
            });
            obs
        });
        drop(open_reader);
    }

    #[test]
    fn middle_absence_a_missing_a_blocks_surviving_child_prospective_only_and_clears() {
        let (mut fx, sid, _keep) = setup_middle_fixture("cache-use-cont-abs-child");
        let (dir_a, grant) = run_middle_absent_acquisition(&fx, &sid, "att-ac", "l-ac");
        let child_out = dir_a.parent().unwrap().join("a-child-copy").join("out.bin");
        fs::create_dir_all(child_out.parent().unwrap()).unwrap();
        fs::write(&child_out, b"child-out").unwrap();
        cold_reopen_assert_blocks_then_clears(&mut fx, ("att-ac", "l-ac", &grant), |fx, p| {
            let mut obs = fx.clean_consumers();
            obs.provenance = Some(p.provenance().clone());
            obs.exit_proofs
                .push(proof_exited("att-ac", "l-ac", &grant, both_paths(fx)));
            obs.surviving_children.push(SurvivingChild {
                launch_id: String::from("launch-diff-child"),
                seat: None,
                prospective_outputs: vec![child_out.clone()],
                retained_objects: ChildRetainedObjects::Proven(Vec::new()),
            });
            obs
        });
    }

    #[test]
    fn middle_swap_a_b_a_blocks_retained_unlabelled_reader_and_clears() {
        let (mut fx, sid, _keep) = setup_middle_fixture("cache-use-cont-swap-reader");
        let (_dir_a, dir_b_hold, grant) = run_middle_swap_acquisition(&fx, &sid, "att-sr", "l-sr");
        let reader_file = dir_b_hold.join("payload.bin");
        let open_reader = File::open(&reader_file).unwrap();
        let witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_reader, Some(&reader_file)).unwrap(),
        );
        cold_reopen_assert_blocks_then_clears(&mut fx, ("att-sr", "l-sr", &grant), |fx, p| {
            let mut obs = fx.clean_consumers();
            obs.provenance = Some(p.provenance().clone());
            obs.exit_proofs
                .push(proof_exited("att-sr", "l-sr", &grant, both_paths(fx)));
            obs.retained_descriptors.push(RetainedDescriptor {
                holder: String::from("unlabelled-swap-reader"),
                launch_id: None,
                path: reader_file.clone(),
                witness: Some(witness.clone()),
            });
            obs
        });
        drop(open_reader);
    }

    #[test]
    fn middle_swap_a_b_a_blocks_surviving_child_prospective_only_and_clears() {
        let (mut fx, sid, _keep) = setup_middle_fixture("cache-use-cont-swap-child");
        let (_dir_a, dir_b_hold, grant) = run_middle_swap_acquisition(&fx, &sid, "att-sc", "l-sc");
        let child_out = dir_b_hold.join("payload.bin");
        cold_reopen_assert_blocks_then_clears(&mut fx, ("att-sc", "l-sc", &grant), |fx, p| {
            let mut obs = fx.clean_consumers();
            obs.provenance = Some(p.provenance().clone());
            obs.exit_proofs
                .push(proof_exited("att-sc", "l-sc", &grant, both_paths(fx)));
            obs.surviving_children.push(SurvivingChild {
                launch_id: String::from("launch-diff-swap-child"),
                seat: None,
                prospective_outputs: vec![child_out.clone()],
                retained_objects: ChildRetainedObjects::Proven(Vec::new()),
            });
            obs
        });
    }

    #[test]
    fn stable_a_disjoint_reader_and_child_clear_and_epoch_bump_downgrades_continuity() {
        let (mut fx, sid, _keep) = setup_middle_fixture("cache-use-cont-stable-epoch");
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        let stable_req = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-stable",
            "l-stable",
        );
        let stable_grant = fx.associate_clean(&stable_req);
        let outside = fx.home.state_dir.join("outside-disjoint");
        fs::create_dir_all(&outside).unwrap();
        let out_file = outside.join("file.bin");
        fs::write(&out_file, b"disjoint").unwrap();
        let open_disjoint = File::open(&out_file).unwrap();
        let disj_witness = PhysicalWitness::from_power(
            inspect_open_file_witness(&open_disjoint, Some(&out_file)).unwrap(),
        );
        let mut stable_obs = fx.clean_consumers();
        stable_obs.exit_proofs.push(proof_exited(
            "att-stable",
            "l-stable",
            &stable_grant,
            both_paths(&fx),
        ));
        stable_obs.retained_descriptors.push(RetainedDescriptor {
            holder: String::from("disjoint-reader"),
            launch_id: None,
            path: out_file.clone(),
            witness: Some(disj_witness.clone()),
        });
        stable_obs.surviving_children.push(SurvivingChild {
            launch_id: String::from("disjoint-child"),
            seat: None,
            prospective_outputs: vec![out_file.clone()],
            retained_objects: ChildRetainedObjects::Proven(Vec::new()),
        });
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-stable-ok");
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(stable_obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
        assert_epoch_bump_blocks(&mut fx, &sid, (&dir_a, &out_file, &disj_witness));
        drop(open_disjoint);
    }

    fn assert_epoch_bump_blocks(
        fx: &mut Fixture,
        sid: &SeatId,
        (dir_a, out_file, disj_witness): (&Path, &Path, &PhysicalWitness),
    ) {
        let ep_req = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-epoch",
            "l-epoch",
        );
        let obs = fx.clean_observer();
        let permit = expect_admitted(fx.policy().try_shared_use(&ep_req, &obs));
        let ep_grant = permit.grant().to_owned();
        let moved = dir_a.parent().unwrap().join("a-epoch-tmp");
        fx.writers
            .try_write_identity(|| {
                fs::rename(dir_a, &moved).unwrap();
                fs::rename(&moved, dir_a).unwrap();
            })
            .unwrap();
        let assoc = permit.associate().unwrap();
        let a_gkey = format!("{}\0telar/a", fx.root_str("cache"));
        assert_eq!(
            assoc.evidence().witnesses.get(&a_gkey).and_then(|w| w.leaf),
            None
        );
        drop(assoc);

        cold_reopen_assert_blocks_then_clears(fx, ("att-epoch", "l-epoch", &ep_grant), |fx, p| {
            let mut hobs = fx.clean_consumers();
            hobs.provenance = Some(p.provenance().clone());
            hobs.exit_proofs.push(proof_exited(
                "att-epoch",
                "l-epoch",
                &ep_grant,
                both_paths(fx),
            ));
            hobs.retained_descriptors.push(RetainedDescriptor {
                holder: String::from("reader-after-epoch-gap"),
                launch_id: None,
                path: out_file.to_path_buf(),
                witness: Some(disj_witness.clone()),
            });
            hobs
        });
    }

    #[derive(Clone, Copy)]
    enum ReachKind {
        RetainedReader,
        SurvivingChild,
    }

    fn open_witness(f: &File, p: &Path) -> PhysicalWitness {
        PhysicalWitness::from_power(inspect_open_file_witness(f, Some(p)).unwrap())
    }

    fn make_tagged_stage(parent: &Path, name: &str, body: &[u8]) -> PathBuf {
        let dir = parent.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("CACHEDIR.TAG"), CACHEDIR_TAG_CONTENT).unwrap();
        fs::write(dir.join("payload.bin"), body).unwrap();
        dir
    }

    fn attach_reach(
        obs: &mut ObservedConsumers,
        path: &Path,
        witness: &PhysicalWitness,
        reach: ReachKind,
    ) {
        match reach {
            ReachKind::SurvivingChild => obs.surviving_children.push(SurvivingChild {
                launch_id: String::from("other-launch-child"),
                seat: None,
                prospective_outputs: vec![path.to_path_buf()],
                retained_objects: ChildRetainedObjects::Proven(Vec::new()),
            }),
            ReachKind::RetainedReader => obs.retained_descriptors.push(RetainedDescriptor {
                holder: String::from("reader-moved"),
                launch_id: None,
                path: path.to_path_buf(),
                witness: Some(witness.clone()),
            }),
        }
    }

    fn assert_blocks_and_clears_after_reach(
        fx: &Fixture,
        (att, launch, grant): (&str, &str, &str),
        (path, witness): (&Path, &PhysicalWitness),
        reach: ReachKind,
    ) {
        let rev_before = fx.observe_ready().revision();
        let mut obs = fx.clean_consumers();
        obs.exit_proofs
            .push(proof_exited(att, launch, grant, both_paths(fx)));
        attach_reach(&mut obs, path, witness, reach);
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-blk-reach");
        let called = AtomicBool::new(false);
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(obs), |_| {
                    called.store(true, Ordering::SeqCst);
                    (HandoffAction::Abort, ())
                }),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert!(!called.load(Ordering::SeqCst));
        assert_eq!(fx.observe_ready().revision(), rev_before);

        let mut clear_obs = fx.clean_consumers();
        clear_obs
            .exit_proofs
            .push(proof_exited(att, launch, grant, both_paths(fx)));
        assert!(matches!(
            fx.policy()
                .with_exclusive_handoff(&hreq, &fx.observer(clear_obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn final_shared_plan_swap_restored_before_associate_blocks_reader_and_child() {
        assert_final_shared_swap_case("reader", ReachKind::RetainedReader);
        assert_final_shared_swap_case("child", ReachKind::SurvivingChild);
    }

    fn assert_final_shared_swap_case(label: &str, reach: ReachKind) {
        let mut fx = Fixture::new(
            &format!("cache-use-cont-final-{label}"),
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let parent = dir_a.parent().unwrap();
        let aside_a = parent.join("a-final-aside");
        let staged_b = make_tagged_stage(parent, "b-final-stage", b"b-final");

        let (da, aa, sb) = (dir_a.clone(), aside_a.clone(), staged_b);
        let _hook = ArmedHook::arm(HookPoint::FinalSharedPlan, move || {
            fs::rename(&da, &aa).unwrap();
            fs::rename(&sb, &da).unwrap();
        });
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            &format!("att-fin-{label}"),
            &format!("l-fin-{label}"),
        );
        let obs = fx.clean_observer();
        let permit = expect_admitted(fx.policy().try_shared_use(&sreq, &obs));
        let grant = permit.grant().to_owned();
        let moved_b = parent.join("b-final-moved");
        fs::rename(&dir_a, &moved_b).unwrap();
        fs::rename(&aside_a, &dir_a).unwrap();
        let assoc = permit.associate().unwrap();
        let a_gkey = format!("{}\0telar/a", fx.root_str("cache"));
        assert_eq!(
            assoc.evidence().witnesses.get(&a_gkey).and_then(|w| w.leaf),
            None
        );
        drop(assoc);

        let moved_file = moved_b.join("payload.bin");
        let open_reader = File::open(&moved_file).unwrap();
        let rw = open_witness(&open_reader, &moved_file);
        assert_blocks_and_clears_after_reach(
            &fx,
            (&sreq.attempt_id, &sreq.launch_id, &grant),
            (&moved_file, &rw),
            reach,
        );
        drop(open_reader);
    }

    #[test]
    fn post_associate_swap_across_reconcile_retry_and_cold_reopen_blocks() {
        assert_retry_swap_case("reader", ReachKind::RetainedReader);
        assert_retry_swap_case("child", ReachKind::SurvivingChild);
        assert_cold_reopen_unknown_continuity_blocks("reader", ReachKind::RetainedReader);
        assert_cold_reopen_unknown_continuity_blocks("child", ReachKind::SurvivingChild);
    }

    fn assert_retry_swap_case(label: &str, reach: ReachKind) {
        let mut fx = Fixture::new(
            &format!("cache-use-cont-retry-{label}"),
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            &format!("att-rty-{label}"),
            &format!("l-rty-{label}"),
        );
        let grant = fx.associate_clean(&sreq);

        let parent = dir_a.parent().unwrap();
        let aside_a = parent.join("a-retry-aside");
        let staged_b = make_tagged_stage(parent, "b-retry-stage", b"b-retry");
        fx.writers
            .try_write_identity(|| {
                fs::rename(&dir_a, &aside_a).unwrap();
                fs::rename(&staged_b, &dir_a).unwrap();
            })
            .unwrap();
        let mid_rec = expect_admitted(fx.policy().reconcile(&[], &fx.clean_observer()));
        assert_eq!(mid_rec.uses().len(), 2);

        let moved_b = parent.join("b-retry-moved");
        fx.writers
            .try_write_identity(|| {
                fs::rename(&dir_a, &moved_b).unwrap();
                fs::rename(&aside_a, &dir_a).unwrap();
            })
            .unwrap();
        let moved_file = moved_b.join("payload.bin");
        let open_reader = File::open(&moved_file).unwrap();
        let rw = open_witness(&open_reader, &moved_file);
        assert_blocks_and_clears_after_reach(
            &fx,
            (&sreq.attempt_id, &sreq.launch_id, &grant),
            (&moved_file, &rw),
            reach,
        );
        drop(open_reader);
    }

    fn assert_cold_reopen_unknown_continuity_blocks(label: &str, reach: ReachKind) {
        let mut fx = Fixture::new(
            &format!("cache-use-cont-cold-{label}"),
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            &format!("att-cold-{label}"),
            &format!("l-cold-{label}"),
        );
        let grant = fx.associate_clean(&sreq);
        let out_file = fx.checkout_dir.join("cold-disjoint.txt");
        fs::write(&out_file, b"cold-disjoint").unwrap();
        let open_reader = File::open(&out_file).unwrap();
        let rw = open_witness(&open_reader, &out_file);

        let engine_re = fx.reopen_engine();
        let pool_re = fx.reopen_pool();
        let writers_re = FixtureWriters::cold_reopen(&fx.home, &fx.checkout_dir, &engine_re);
        let reopened_policy = CachePolicy::new(
            CheckedInstallation::new(&fx.home, &fx.config, &engine_re, &pool_re, &writers_re)
                .unwrap(),
        );
        assert_cold_policy_blocks_then_clears(
            &fx,
            (&reopened_policy, &writers_re),
            (&sreq.attempt_id, &sreq.launch_id, &grant),
            (&out_file, &rw, reach),
        );
        drop(open_reader);
    }

    fn assert_cold_policy_blocks_then_clears(
        fx: &Fixture,
        (pol_re, writers_re): (&CachePolicy<'_>, &FixtureWriters),
        (att, launch, grant): (&str, &str, &str),
        (path, rw, reach): (&Path, &PhysicalWitness, ReachKind),
    ) {
        let rev_before = pol_re.observe_ready_store().unwrap().revision();
        let mut obs = fx.clean_consumers();
        obs.provenance = Some(pol_re.provenance().clone());
        obs.exit_proofs
            .push(proof_exited(att, launch, grant, both_paths(fx)));
        attach_reach(&mut obs, path, rw, reach);
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-cold-blk");
        assert!(matches!(
            pol_re.with_exclusive_handoff(&hreq, &writers_re.observer(obs), |_| (
                HandoffAction::Abort,
                ()
            )),
            PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
        ));
        assert_eq!(pol_re.observe_ready_store().unwrap().revision(), rev_before);

        let mut clear_obs = fx.clean_consumers();
        clear_obs.provenance = Some(pol_re.provenance().clone());
        clear_obs
            .exit_proofs
            .push(proof_exited(att, launch, grant, both_paths(fx)));
        assert!(matches!(
            pol_re.with_exclusive_handoff(&hreq, &writers_re.observer(clear_obs), |_| (
                HandoffAction::Abort,
                ()
            )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn direct_fs_rename_between_decisions_invalidates_continuity_for_reader_and_child() {
        assert_direct_fs_rename_invalidates("reader", ReachKind::RetainedReader);
        assert_direct_fs_rename_invalidates("child", ReachKind::SurvivingChild);
    }

    fn assert_direct_fs_rename_invalidates(label: &str, reach: ReachKind) {
        let mut fx = Fixture::new(
            &format!("cache-use-cont-direct-ren-{label}"),
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        let dir_a = fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            &format!("att-dren-{label}"),
            &format!("l-dren-{label}"),
        );
        let grant = fx.associate_clean(&sreq);

        let parent = dir_a.parent().unwrap();
        let moved_a = parent.join("a-direct-away");
        let moved_b = parent.join("b-direct-away");
        fs::rename(&dir_a, &moved_a).unwrap();
        let kept = expect_admitted(fx.policy().reconcile(&[], &fx.clean_observer()));
        assert_eq!(kept.uses().len(), 2);
        fs::create_dir_all(&moved_b).unwrap();
        let moved_file = moved_b.join("payload.bin");
        fs::write(&moved_file, b"moved-under-b").unwrap();
        fs::rename(&moved_a, &dir_a).unwrap();

        let open_reader = File::open(&moved_file).unwrap();
        let rw = open_witness(&open_reader, &moved_file);
        assert_blocks_and_clears_after_reach(
            &fx,
            (&sreq.attempt_id, &sreq.launch_id, &grant),
            (&moved_file, &rw),
            reach,
        );
        drop(open_reader);
    }

    #[derive(Serialize, Deserialize)]
    struct ColdChildArgs {
        config_dir: PathBuf,
        share_dir: PathBuf,
        state_dir: PathBuf,
        checkout_dir: PathBuf,
        att: String,
        launch: String,
        grant: String,
        root_str: String,
        disjoint_file: PathBuf,
    }

    const COLD_CHILD: &str =
        "cli::lib::cache_use::continuity_test::tests::real_fresh_process_cold_reopen_child";

    #[test]
    #[ignore = "an independent process spawned by fresh-process continuity tests"]
    fn real_fresh_process_cold_reopen_child() {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).unwrap();
        let args: ColdChildArgs = serde_json::from_str(line.trim()).unwrap();
        let home = InstallationHome {
            name: String::from("demo"),
            config_dir: args.config_dir.clone(),
            share_dir: args.share_dir.clone(),
            state_dir: args.state_dir.clone(),
        };
        let cfg = build_default_config(
            "demo",
            &args.checkout_dir,
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let (engine, writers) = open_cold_installation(&home, &args.checkout_dir);
        let pool = TurnPool::for_home(&home).unwrap();
        let policy = CachePolicy::new(
            CheckedInstallation::new(&home, &cfg, &engine, &pool, &writers).unwrap(),
        );
        verify_child_cold_continuity(&policy, &writers, &args);
        let mut out = io::stdout().lock();
        writeln!(out, "cold-reopen-process: ok").unwrap();
        out.flush().unwrap();
    }

    fn verify_child_cold_continuity(
        policy: &CachePolicy<'_>,
        writers: &FixtureWriters,
        args: &ColdChildArgs,
    ) {
        let open_reader = File::open(&args.disjoint_file).unwrap();
        let rw = open_witness(&open_reader, &args.disjoint_file);
        let rev_before = policy.observe_ready_store().unwrap().revision();
        let paths = vec![
            ((args.root_str.clone(), String::from("telar/a")), 0),
            ((args.root_str.clone(), String::from("telar/b")), 0),
        ];
        let hreq = handoff_req(vec![target("telar/a"), target("telar/b")], "op-child-cold");
        for reach in [ReachKind::RetainedReader, ReachKind::SurvivingChild] {
            let mut obs = ObservedConsumers {
                provenance: Some(policy.provenance().clone()),
                baseline: Some(BaselineStatus::ProvenClean),
                process_confinement: Confinement::Unconfined,
                ..ObservedConsumers::default()
            };
            obs.exit_proofs.push(proof_exited(
                &args.att,
                &args.launch,
                &args.grant,
                paths.clone(),
            ));
            attach_reach(&mut obs, &args.disjoint_file, &rw, reach);
            assert!(matches!(
                policy.with_exclusive_handoff(&hreq, &writers.observer(obs), |_| (
                    HandoffAction::Abort,
                    ()
                )),
                PolicyDecision::Deferred(DeferReason::OutstandingUse { .. })
            ));
            assert_eq!(policy.observe_ready_store().unwrap().revision(), rev_before);
        }
        drop(open_reader);
        let mut clear_obs = ObservedConsumers {
            provenance: Some(policy.provenance().clone()),
            baseline: Some(BaselineStatus::ProvenClean),
            process_confinement: Confinement::Unconfined,
            ..ObservedConsumers::default()
        };
        clear_obs
            .exit_proofs
            .push(proof_exited(&args.att, &args.launch, &args.grant, paths));
        assert!(matches!(
            policy.with_exclusive_handoff(&hreq, &writers.observer(clear_obs), |_| (
                HandoffAction::Abort,
                ()
            )),
            PolicyDecision::Admitted(())
        ));
    }

    #[test]
    fn real_fresh_process_cold_reopen_blocks_reader_and_child_until_reach_ends() {
        let mut fx = Fixture::new(
            "cache-use-cont-real-proc",
            &[decl_shared("telar/a"), decl_shared("telar/b")],
        );
        let sid = fx.add_active_seat();
        fx.create_tagged_dir("cache", "telar/a");
        fx.create_tagged_dir("cache", "telar/b");
        fx.enroll_clean(&[target("telar/a"), target("telar/b")]);
        let sreq = shared_req(
            vec![target("telar/a"), target("telar/b")],
            sid.as_str(),
            "att-real-proc",
            "l-real-proc",
        );
        let grant = fx.associate_clean(&sreq);
        let disjoint_file = fx.checkout_dir.join("real-proc-disjoint.txt");
        fs::write(&disjoint_file, b"cold-proc-disjoint").unwrap();
        let payload = ColdChildArgs {
            config_dir: fx.home.config_dir.clone(),
            share_dir: fx.home.share_dir.clone(),
            state_dir: fx.home.state_dir.clone(),
            checkout_dir: fx.checkout_dir.clone(),
            att: sreq.attempt_id,
            launch: sreq.launch_id,
            grant,
            root_str: fx.root_str("cache"),
            disjoint_file,
        };
        assert_eq!(run_cold_reopen_child(&payload), "ok");
    }

    fn run_cold_reopen_child(payload: &ColdChildArgs) -> String {
        let exe = env::current_exe().unwrap().to_str().unwrap().to_owned();
        let argv: Vec<String> = [COLD_CHILD, "--exact", "--ignored", "--nocapture"]
            .map(str::to_owned)
            .to_vec();
        let allowed = AllowedCommand::new(exe.clone(), argv.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let g = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let mut child = ProcessPower::from_grant(g)
            .unwrap()
            .spawn_stdio(&exe, &argv)
            .unwrap();
        child
            .write_line(&serde_json::to_string(payload).unwrap())
            .unwrap();
        let status = loop {
            let line = child.read_line().unwrap().unwrap();
            if let Some(body) = line.strip_prefix("cold-reopen-process: ") {
                break body.to_owned();
            }
        };
        assert_eq!(child.close_stdin_and_wait().unwrap().exit_code(), 0);
        status
    }
}
