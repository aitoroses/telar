#[cfg(test)]
mod tests {
    use super::super::backend::{InotifyBackend, PollOutcome, RawInotifyEvent, RealInotify};
    use super::super::engine::{
        BlockedFrontier, BranchState, CoverageState, Engine, NodeId, STEP_BUDGET, ScanBlockState,
        ScanPhase, SubState,
    };
    use super::super::linux_test::tests::{
        ModeGuard, allow_under_allowed, dir_dev_ino, drain_engine, drain_rx, node_state_for,
        real_engine, watched_identities,
    };
    use super::super::{WatchChange, WatchSignal, WatchSink};
    use rustix::fs::FileType;
    use rustix::fs::inotify::WatchFlags;
    use rustix::io::Errno;
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use telar_scratch::scratch;

    fn node_id_for<B, F>(engine: &Engine<B, F>, rel: &str) -> NodeId {
        engine
            .nodes
            .iter()
            .find(|(_, node)| node.rel == Path::new(rel))
            .map(|(id, _)| *id)
            .unwrap()
    }

    struct DenyTrap {
        target_id: (u64, u64),
        lock_path: PathBuf,
        mode: u32,
    }

    struct DenyDuringAddBackend {
        inner: RealInotify,
        armed: Option<DenyTrap>,
        intercepted_wds: Vec<i32>,
        removed_wds: Vec<i32>,
    }

    fn lock_trap_path(path: &Path, mode: u32) {
        assert!(fs::set_permissions(path, Permissions::from_mode(mode)).is_ok());
    }

    impl InotifyBackend for DenyDuringAddBackend {
        fn add_watch(&mut self, path: &Path, flags: WatchFlags) -> Result<i32, Errno> {
            let matched = self.armed.as_ref().is_some_and(|trap| {
                fs::metadata(path).is_ok_and(|meta| (meta.dev(), meta.ino()) == trap.target_id)
            });
            let wd = self.inner.add_watch(path, flags)?;
            if matched && let Some(trap) = self.armed.take() {
                lock_trap_path(&trap.lock_path, trap.mode);
                self.intercepted_wds.push(wd);
            }
            Ok(wd)
        }

        fn remove_watch(&mut self, wd: i32) -> Result<(), Errno> {
            self.removed_wds.push(wd);
            self.inner.remove_watch(wd)
        }

        fn try_read_event(&mut self) -> Result<Option<RawInotifyEvent>, Errno> {
            self.inner.try_read_event()
        }

        fn has_buffered(&self) -> bool {
            self.inner.has_buffered()
        }

        fn stop_requested(&self) -> bool {
            self.inner.stop_requested()
        }

        fn poll_wait(&mut self) -> Result<PollOutcome, Errno> {
            self.inner.poll_wait()
        }
    }

    struct RestoreOnDrop {
        path: PathBuf,
        armed: bool,
    }

    impl RestoreOnDrop {
        const fn new(path: PathBuf) -> Self {
            Self { path, armed: true }
        }

        fn restore(&mut self) {
            if self.armed {
                self.armed = false;
                fs::set_permissions(&self.path, Permissions::from_mode(0o700)).unwrap();
            }
        }
    }

    impl Drop for RestoreOnDrop {
        fn drop(&mut self) {
            if self.armed {
                drop(fs::set_permissions(
                    &self.path,
                    Permissions::from_mode(0o700),
                ));
            }
        }
    }

    type DenyEngine = Engine<DenyDuringAddBackend, fn(&Path) -> bool>;

    struct LateDenialFixture {
        _dir: telar_scratch::Scratch,
        engine: DenyEngine,
        rx: mpsc::Receiver<WatchSignal>,
        locked: PathBuf,
        nested: PathBuf,
        arrival: PathBuf,
        arrival_rel: String,
        arrival_id: (u64, u64),
        locked_id: NodeId,
        nested_id: NodeId,
        allowed_id: NodeId,
        nested_gen: u64,
        before_reruns: u64,
        guard: RestoreOnDrop,
    }

    fn replace_early_file_with_dir(nested: &Path) -> (OsString, PathBuf) {
        let first_name = fs::read_dir(nested)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .file_name();
        let arrival = nested.join(&first_name);
        fs::remove_file(&arrival).unwrap();
        fs::create_dir(&arrival).unwrap();
        let listed: Vec<OsString> = fs::read_dir(nested)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        let pos = listed.iter().position(|n| n == &first_name).unwrap();
        assert!(pos < STEP_BUDGET / 2, "target at {pos} not in first chunk");
        assert!(listed.len().saturating_sub(pos) > STEP_BUDGET);
        (first_name, arrival)
    }

    fn build_deny_engine(root: PathBuf) -> (DenyEngine, mpsc::Receiver<WatchSignal>) {
        let (inner, _stop) = RealInotify::new().unwrap();
        let backend = DenyDuringAddBackend {
            inner,
            armed: None,
            intercepted_wds: Vec::new(),
            removed_wds: Vec::new(),
        };
        let (tx, rx) = mpsc::channel();
        let policy: fn(&Path) -> bool = allow_under_allowed;
        let mut engine = Engine::new(
            backend,
            root,
            PathBuf::new(),
            policy,
            WatchSink::new(tx, Arc::new(Mutex::new(None))),
        );
        engine.initialize().unwrap();
        (engine, rx)
    }

    fn setup_late_denial_fixture(tag: &str) -> LateDenialFixture {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let nested = locked.join("nested");
        fs::create_dir_all(&nested).unwrap();
        for i in 1..=200 {
            fs::write(nested.join(format!("f{i:03}.bin")), b"x").unwrap();
        }
        let (mut engine, rx) = build_deny_engine(root);
        let (first_name, arrival) = replace_early_file_with_dir(&nested);
        let arrival_id = dir_dev_ino(&arrival);
        let arrival_rel = format!("allowed/locked/nested/{}", first_name.to_string_lossy());
        let allowed_id = node_id_for(&engine, "allowed");
        let locked_id = node_id_for(&engine, "allowed/locked");
        let nested_id = node_id_for(&engine, "allowed/locked/nested");
        let nested_gen = engine.nodes[&nested_id].generation;
        let before_reruns = engine.metrics.reruns;
        let guard = RestoreOnDrop::new(locked.clone());
        engine.backend.armed = Some(DenyTrap {
            target_id: arrival_id,
            lock_path: locked.clone(),
            mode: 0o400,
        });
        LateDenialFixture {
            _dir: dir,
            engine,
            rx,
            locked,
            nested,
            arrival,
            arrival_rel,
            arrival_id,
            locked_id,
            nested_id,
            allowed_id,
            nested_gen,
            before_reruns,
            guard,
        }
    }

    fn assert_late_denial_preconditions(fx: &LateDenialFixture) -> (u64, u64) {
        assert_eq!(fx.engine.backend.intercepted_wds.len(), 1);
        let provisional_wd = fx.engine.backend.intercepted_wds[0];
        assert!(fx.engine.backend.removed_wds.contains(&provisional_wd));
        assert_eq!(
            fs::symlink_metadata(&fx.nested).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        assert!(fx.engine.metrics.scoped_denials >= 1);
        assert!(fx.engine.last_denial.is_some());
        let scan = fx
            .engine
            .active_scans
            .iter()
            .find(|s| s.node_id == fx.nested_id)
            .expect("nested scan must still be enumerating");
        assert_eq!(scan.generation, fx.nested_gen);
        assert!(matches!(scan.phase, ScanPhase::Listing { .. }));
        assert_eq!(
            fx.engine.nodes[&fx.nested_id].state,
            BranchState::Enumerating
        );
        (scan.scan_epoch, scan.target_gen)
    }

    struct LateDenialObservations {
        cov_before: CoverageState,
        locked_fr_before: BlockedFrontier,
        allowed_fr_before: BlockedFrontier,
        dirty_after_locked: u64,
        old_target: u64,
        dup_queued: usize,
    }

    fn run_overlap_restore(fx: &mut LateDenialFixture) -> LateDenialObservations {
        fx.engine.step_turn().unwrap();
        let (old_epoch, old_target) = assert_late_denial_preconditions(fx);
        let cov_before = fx.engine.nodes[&fx.nested_id].coverage;
        let locked_fr_before = fx.engine.nodes[&fx.locked_id].frontier;
        let allowed_fr_before = fx.engine.nodes[&fx.allowed_id].frontier;

        fx.guard.restore();
        fx.engine.step_turn().unwrap();
        fx.engine.step_turn().unwrap();
        assert!(
            fx.engine
                .active_scans
                .iter()
                .any(|s| s.node_id == fx.nested_id && s.scan_epoch == old_epoch),
            "locked recovery must visit nested while old cursor remains active"
        );
        assert!(
            !fx.engine
                .active_scans
                .iter()
                .any(|s| s.node_id == fx.locked_id)
        );
        let dirty_after_locked = fx.engine.nodes[&fx.nested_id].dirty_gen;
        let dup_queued = fx
            .engine
            .dirty_queue
            .iter()
            .filter(|&&id| id == fx.nested_id)
            .count();
        LateDenialObservations {
            cov_before,
            locked_fr_before,
            allowed_fr_before,
            dirty_after_locked,
            old_target,
            dup_queued,
        }
    }

    #[test]
    fn linux_watch_late_denial_published_before_yield() {
        let mut fx = setup_late_denial_fixture("lx-late-denial-yield");
        let obs = run_overlap_restore(&mut fx);

        drain_engine(&mut fx.engine);
        assert!(!fx.engine.has_pending_work());
        let nested_final = node_state_for(&fx.engine, "allowed/locked/nested");
        let arrival_final = node_state_for(&fx.engine, &fx.arrival_rel);
        let watched = watched_identities(&fx.engine);
        let arrival_marked = watched.contains(&fx.arrival_id);
        let reruns = fx.engine.metrics.reruns.saturating_sub(fx.before_reruns);
        drop(drain_rx(&fx.rx));
        let probe = fx.arrival.join("probe.bin");
        fs::write(&probe, b"isolated-late-probe").unwrap();
        drain_engine(&mut fx.engine);
        let wakes = drain_rx(&fx.rx);

        assert_eq!(
            wakes,
            vec![WatchChange::Dir],
            "missing isolated wake: pre=({:?},{:?},{:?}) dirty={}/{} final=({:?},{:?},marked={},reruns={})",
            obs.cov_before,
            obs.locked_fr_before,
            obs.allowed_fr_before,
            obs.dirty_after_locked,
            obs.old_target,
            nested_final,
            arrival_final,
            arrival_marked,
            reruns
        );
        assert_eq!(obs.cov_before, CoverageState::Blocked);
        assert_eq!(obs.locked_fr_before, BlockedFrontier::HasBlockedChildren);
        assert_eq!(obs.allowed_fr_before, BlockedFrontier::HasBlockedChildren);
        assert!(obs.dirty_after_locked > obs.old_target);
        assert_eq!(obs.dup_queued, 0);
        assert_eq!(reruns, 1);
        assert_eq!(
            node_state_for(&fx.engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        assert_eq!(nested_final, Some(BranchState::Covered));
        assert_eq!(arrival_final, Some(BranchState::Covered));
        assert!(arrival_marked);
        assert!(watched.contains(&dir_dev_ino(&fx.locked)));
        assert!(watched.contains(&dir_dev_ino(&fx.nested)));
        assert_eq!(fs::metadata(&probe).unwrap().len(), 19);
    }

    #[test]
    fn linux_watch_late_denial_published_before_yield_restore_after_completion() {
        let mut fx = setup_late_denial_fixture("lx-late-denial-after-complete");
        fx.engine.step_turn().unwrap();
        let _ = assert_late_denial_preconditions(&fx);
        drain_engine(&mut fx.engine);
        assert_eq!(
            node_state_for(&fx.engine, "allowed/locked/nested"),
            Some(BranchState::Blocked)
        );
        assert!(!fx.engine.has_pending_work());

        fx.guard.restore();
        drain_engine(&mut fx.engine);
        assert_eq!(
            node_state_for(&fx.engine, &fx.arrival_rel),
            Some(BranchState::Covered)
        );
        assert!(watched_identities(&fx.engine).contains(&fx.arrival_id));
        drop(drain_rx(&fx.rx));
        fs::write(fx.arrival.join("probe.bin"), b"after-complete").unwrap();
        drain_engine(&mut fx.engine);
        assert_eq!(drain_rx(&fx.rx), vec![WatchChange::Dir]);
    }

    #[test]
    fn linux_watch_control_persistent_denial_idles_while_healthy_peer_wakes() {
        let dir = scratch("lx-control-persistent-idle").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let nested = locked.join("nested");
        let beta = root.join("ordinary/beta");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&beta).unwrap();

        let (mut engine, rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Blocked)
        );
        assert!(!engine.has_pending_work());
        assert!(engine.dirty_queue.is_empty());
        assert!(engine.active_scans.is_empty());
        let reruns_idle = engine.metrics.reruns;
        drop(drain_rx(&rx));

        engine.step_turn().unwrap();
        assert_eq!(engine.metrics.reruns, reruns_idle);
        assert!(!engine.has_pending_work());
        assert_eq!(drain_rx(&rx), Vec::new());

        fs::write(beta.join("peer.bin"), b"beta-ok").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);

        guard.restore();
        drain_engine(&mut engine);
        assert_eq!(
            node_state_for(&engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        assert_eq!(
            node_state_for(&engine, "allowed/locked/nested"),
            Some(BranchState::Covered)
        );
        drop(drain_rx(&rx));
        fs::write(nested.join("recovered.bin"), b"after").unwrap();
        drain_engine(&mut engine);
        assert_eq!(drain_rx(&rx), vec![WatchChange::Dir]);
    }

    #[test]
    fn linux_watch_control_generation_counter_exhaustion_fails_closed() {
        let dir = scratch("lx-control-gen-exhaust").unwrap();
        let root = dir.canonicalize().unwrap();
        let sub = root.join("allowed/sub");
        fs::create_dir_all(&sub).unwrap();
        let (mut engine, _rx, sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let sub_id = node_id_for(&engine, "allowed/sub");
        engine.nodes.get_mut(&sub_id).unwrap().dirty_gen = u64::MAX;
        engine.mark_dirty(sub_id);
        assert_eq!(engine.sub_state, SubState::Fatal);
        assert!(sticky.lock().unwrap().is_some());
    }

    struct ReplacedLeaf<'a> {
        sib_node: NodeId,
        old_sib_id: (u64, u64),
        keep: &'a Path,
    }

    fn assert_leaf_file_retired_and_sibling_wakes(
        engine: &mut super::super::linux_test::tests::RealEngine,
        rx: &mpsc::Receiver<WatchSignal>,
        sticky: &Arc<Mutex<Option<super::super::super::FilesError>>>,
        leaf: &ReplacedLeaf<'_>,
    ) {
        assert_eq!(engine.sub_state, SubState::Active);
        assert!(sticky.lock().unwrap().is_none());
        assert!(!engine.wd_to_node.values().any(|&id| id == leaf.sib_node));
        assert!(matches!(
            node_state_for(engine, "allowed/sub/sib"),
            Some(BranchState::Retired) | None
        ));

        drain_engine(engine);
        assert!(!engine.has_pending_work());
        assert!(!watched_identities(engine).contains(&leaf.old_sib_id));
        assert_eq!(
            node_state_for(engine, "allowed/sub"),
            Some(BranchState::Covered)
        );
        assert_eq!(
            node_state_for(engine, "allowed/sub/keep"),
            Some(BranchState::Covered)
        );
        assert!(node_state_for(engine, "allowed/sub/sib").is_none());

        drop(drain_rx(rx));
        fs::write(leaf.keep.join("alive.bin"), b"sibling-ok").unwrap();
        drain_engine(engine);
        assert_eq!(drain_rx(rx), vec![WatchChange::Dir]);
    }

    #[test]
    fn linux_watch_final_leaf_replaced_by_file_in_queued_scan() {
        let dir = scratch("lx-queued-leaf-file").unwrap();
        let root = dir.canonicalize().unwrap();
        let sub = root.join("allowed/sub");
        let sib = sub.join("sib");
        let keep = sub.join("keep");
        fs::create_dir_all(&sib).unwrap();
        fs::create_dir_all(&keep).unwrap();

        let (mut engine, rx, sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let sib_node = node_id_for(&engine, "allowed/sub/sib");
        let old_sib_id = dir_dev_ino(&sib);
        engine.mark_dirty(sib_node);
        fs::remove_dir_all(&sib).unwrap();
        fs::write(&sib, b"regular-file").unwrap();
        assert_eq!(
            FileType::from_raw_mode(fs::symlink_metadata(&sib).unwrap().mode()),
            FileType::RegularFile
        );

        let res = engine.step_reconciliation();
        assert!(
            res.is_ok(),
            "queued live leaf replaced by regular file failed fatally: {res:?}"
        );
        assert_leaf_file_retired_and_sibling_wakes(
            &mut engine,
            &rx,
            &sticky,
            &ReplacedLeaf {
                sib_node,
                old_sib_id,
                keep: &keep,
            },
        );
    }

    #[test]
    fn linux_watch_final_leaf_replaced_by_file_in_resumed_scan() {
        let dir = scratch("lx-resumed-leaf-file").unwrap();
        let root = dir.canonicalize().unwrap();
        let sub = root.join("allowed/sub");
        let sib = sub.join("sib");
        let keep = sub.join("keep");
        fs::create_dir_all(&sib).unwrap();
        fs::create_dir_all(&keep).unwrap();
        for i in 1..=100 {
            fs::write(sib.join(format!("f{i:03}.bin")), b"x").unwrap();
        }

        let (mut engine, rx, sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let sib_node = node_id_for(&engine, "allowed/sub/sib");
        let old_sib_id = dir_dev_ino(&sib);
        engine.mark_dirty(sib_node);
        engine.step_reconciliation().unwrap();
        assert!(engine.active_scans.iter().any(|s| s.node_id == sib_node));

        fs::remove_dir_all(&sib).unwrap();
        fs::write(&sib, b"regular-file").unwrap();
        assert_eq!(
            FileType::from_raw_mode(fs::symlink_metadata(&sib).unwrap().mode()),
            FileType::RegularFile
        );

        let res = engine.step_reconciliation();
        assert!(
            res.is_ok(),
            "resumed live leaf replaced by regular file failed fatally: {res:?}"
        );
        assert!(engine.active_scans.is_empty());
        assert_leaf_file_retired_and_sibling_wakes(
            &mut engine,
            &rx,
            &sticky,
            &ReplacedLeaf {
                sib_node,
                old_sib_id,
                keep: &keep,
            },
        );
    }

    struct MovedChildFixture {
        _dir: telar_scratch::Scratch,
        engine: super::super::linux_test::tests::RealEngine,
        rx: mpsc::Receiver<WatchSignal>,
        sticky: Arc<Mutex<Option<super::super::super::FilesError>>>,
        locked: PathBuf,
        moved: PathBuf,
        sibling: PathBuf,
        child_wd: i32,
        child_dev_ino: (u64, u64),
        guard: ModeGuard,
        before_events: u64,
    }

    fn setup_moved_child_behind_64_events(tag: &str, locked_rel: &str) -> MovedChildFixture {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join(locked_rel);
        let child = locked.join("child");
        let healthy = root.join("ordinary/healthy");
        let sibling = healthy.join("sibling");
        let filler = root.join("ordinary/filler");
        for p in [&child, &sibling, &filler] {
            fs::create_dir_all(p).unwrap();
        }
        let (mut engine, rx, sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let child_rel = format!("{locked_rel}/child");
        let old_node = node_id_for(&engine, &child_rel);
        let child_wd = engine.nodes[&old_node].wd;
        let child_dev_ino = dir_dev_ino(&child);

        fs::create_dir(healthy.join("trigger")).unwrap();
        for i in 1..=63 {
            fs::create_dir(filler.join(format!("f{i:02}"))).unwrap();
        }
        let moved = healthy.join("moved");
        fs::rename(&child, &moved).unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        assert_eq!(
            fs::symlink_metadata(&child).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        let before_events = engine.metrics.events_ingested;
        MovedChildFixture {
            _dir: dir,
            engine,
            rx,
            sticky,
            locked,
            moved,
            sibling,
            child_wd,
            child_dev_ino,
            guard,
            before_events,
        }
    }

    fn assert_moved_child_denied_phase(fx: &mut MovedChildFixture) {
        drain_engine(&mut fx.engine);
        assert!(!fx.engine.has_pending_work());
        assert!(fx.engine.dirty_queue.is_empty());
        assert!(fx.engine.active_scans.is_empty());
        assert_eq!(
            node_state_for(&fx.engine, "allowed/locked"),
            Some(BranchState::Blocked)
        );
        assert_eq!(
            node_state_for(&fx.engine, "ordinary/healthy/moved"),
            Some(BranchState::Covered)
        );
        assert!(node_state_for(&fx.engine, "allowed/locked/child").is_none());
        let reruns_idle = fx.engine.metrics.reruns;
        fx.engine.step_turn().unwrap();
        assert_eq!(fx.engine.metrics.reruns, reruns_idle);
        assert!(!fx.engine.has_pending_work());

        for target in [fx.moved.join("moved.bin"), fx.sibling.join("sib.bin")] {
            drop(drain_rx(&fx.rx));
            fs::write(target, b"while-denied").unwrap();
            drain_engine(&mut fx.engine);
            assert_eq!(drain_rx(&fx.rx), vec![WatchChange::Dir]);
        }
    }

    fn assert_moved_child_restored_phase(fx: &mut MovedChildFixture, moved_node: NodeId) {
        fx.guard.restore();
        drain_engine(&mut fx.engine);
        assert!(!fx.engine.has_pending_work());
        assert_eq!(
            node_state_for(&fx.engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        assert_eq!(
            node_state_for(&fx.engine, "ordinary/healthy/moved"),
            Some(BranchState::Covered)
        );
        assert!(node_state_for(&fx.engine, "allowed/locked/child").is_none());
        assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&moved_node));
        let owner_count = fx
            .engine
            .nodes
            .values()
            .filter(|n| n.identity.dev_ino() == fx.child_dev_ino)
            .count();
        assert_eq!(owner_count, 1);

        for target in [fx.locked.join("after.bin"), fx.moved.join("after.bin")] {
            drop(drain_rx(&fx.rx));
            fs::write(target, b"after-restore").unwrap();
            drain_engine(&mut fx.engine);
            assert_eq!(drain_rx(&fx.rx), vec![WatchChange::Dir]);
        }
    }

    #[test]
    fn linux_watch_burst_pending_arrivals_moved_child_old_parent_denied() {
        let mut fx = setup_moved_child_behind_64_events("lx-moved-old-denied", "allowed/locked");
        let res = fx.engine.step_turn();
        assert_eq!(
            fx.engine
                .metrics
                .events_ingested
                .saturating_sub(fx.before_events),
            64
        );
        assert!(
            res.is_ok(),
            "moved child with denied old parent failed fatally: {res:?}"
        );
        assert_eq!(fx.engine.sub_state, SubState::Active);
        assert!(fx.sticky.lock().unwrap().is_none());
        assert!(fx.engine.metrics.scoped_denials >= 1);
        let moved_node = node_id_for(&fx.engine, "ordinary/healthy/moved");
        assert_eq!(fx.engine.nodes[&moved_node].wd, fx.child_wd);
        assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&moved_node));
        assert_moved_child_denied_phase(&mut fx);
        assert_moved_child_restored_phase(&mut fx, moved_node);
    }

    #[test]
    fn linux_watch_control_moved_child_out_of_scope_old_parent_denied_fails_closed() {
        let mut fx =
            setup_moved_child_behind_64_events("lx-moved-out-of-scope-denied", "ordinary/locked");
        let err = fx.engine.step_turn().unwrap_err();
        assert_eq!(
            fx.engine
                .metrics
                .events_ingested
                .saturating_sub(fx.before_events),
            64
        );
        assert!(
            matches!(err, super::super::super::FilesError::Io { .. }),
            "{err:?}"
        );
    }

    struct SweepHandoffFixture {
        _dir: telar_scratch::Scratch,
        engine: super::super::linux_test::tests::RealEngine,
        rx: mpsc::Receiver<WatchSignal>,
        sticky: Arc<Mutex<Option<super::super::super::FilesError>>>,
        locked: PathBuf,
        moved: PathBuf,
        sibling: PathBuf,
        locked_id: NodeId,
        child_wd: i32,
        child_dev_ino: (u64, u64),
        locked_epoch: u64,
        before_events: u64,
        guard: ModeGuard,
    }

    struct SweepTree {
        dir: telar_scratch::Scratch,
        root: PathBuf,
        locked: PathBuf,
        healthy: PathBuf,
        filler: PathBuf,
    }

    fn seed_sweep_handoff_tree(tag: &str) -> SweepTree {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let child = locked.join("child");
        let healthy = root.join("ordinary/healthy");
        let sibling = healthy.join("sibling");
        let filler = root.join("ordinary/filler");
        for p in [&child, &sibling, &filler] {
            fs::create_dir_all(p).unwrap();
        }
        for i in 1..=39 {
            fs::create_dir(locked.join(format!("e{i:02}"))).unwrap();
        }
        SweepTree {
            dir,
            root,
            locked,
            healthy,
            filler,
        }
    }

    fn stage_locked_sweep_before_handoff(
        engine: &mut super::super::linux_test::tests::RealEngine,
        tree: &SweepTree,
        locked_id: NodeId,
        healthy_id: NodeId,
    ) -> u64 {
        fs::set_permissions(&tree.locked, Permissions::from_mode(0o750)).unwrap();
        fs::create_dir(tree.healthy.join("trigger")).unwrap();
        engine.step_turn().unwrap();
        let locked_epoch = {
            let scan = engine
                .active_scans
                .iter()
                .find(|s| s.node_id == locked_id)
                .expect("locked sweep must still be active after turn 1");
            assert_eq!(scan.block_state, ScanBlockState::Clear);
            assert!(matches!(scan.phase, ScanPhase::SweepingStale { .. }));
            scan.scan_epoch
        };
        assert_eq!(
            engine.active_scans.front().map(|s| s.node_id),
            Some(healthy_id)
        );
        locked_epoch
    }

    fn setup_sweep_handoff_fixture(tag: &str) -> SweepHandoffFixture {
        let tree = seed_sweep_handoff_tree(tag);
        let child = tree.locked.join("child");
        let sibling = tree.healthy.join("sibling");
        let (mut engine, rx, sticky) = real_engine(&tree.root);
        engine.initialize().unwrap();
        let locked_id = node_id_for(&engine, "allowed/locked");
        let healthy_id = node_id_for(&engine, "ordinary/healthy");
        let old_node = node_id_for(&engine, "allowed/locked/child");
        let child_wd = engine.nodes[&old_node].wd;
        let child_dev_ino = dir_dev_ino(&child);
        let locked_epoch =
            stage_locked_sweep_before_handoff(&mut engine, &tree, locked_id, healthy_id);

        for i in 1..=128 {
            fs::create_dir(tree.filler.join(format!("f{i:03}"))).unwrap();
        }
        let moved = tree.healthy.join("moved");
        fs::rename(&child, &moved).unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&tree.locked, 0o400);
        assert_eq!(
            fs::symlink_metadata(&child).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        let before_events = engine.metrics.events_ingested;
        SweepHandoffFixture {
            _dir: tree.dir,
            engine,
            rx,
            sticky,
            locked: tree.locked,
            moved,
            sibling,
            locked_id,
            child_wd,
            child_dev_ino,
            locked_epoch,
            before_events,
            guard,
        }
    }

    fn assert_sweep_handoff_recovery(fx: &mut SweepHandoffFixture, moved_node: NodeId) {
        drain_engine(&mut fx.engine);
        assert!(!fx.engine.has_pending_work());
        assert_eq!(
            node_state_for(&fx.engine, "allowed/locked"),
            Some(BranchState::Blocked)
        );
        for target in [fx.moved.join("moved.bin"), fx.sibling.join("sib.bin")] {
            drop(drain_rx(&fx.rx));
            fs::write(target, b"while-denied").unwrap();
            drain_engine(&mut fx.engine);
            assert_eq!(drain_rx(&fx.rx), vec![WatchChange::Dir]);
        }

        fx.guard.restore();
        drain_engine(&mut fx.engine);
        assert!(!fx.engine.has_pending_work());
        assert_eq!(
            node_state_for(&fx.engine, "allowed/locked"),
            Some(BranchState::Covered)
        );
        assert_eq!(
            node_state_for(&fx.engine, "ordinary/healthy/moved"),
            Some(BranchState::Covered)
        );
        assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&moved_node));
        let owner_count = fx
            .engine
            .nodes
            .values()
            .filter(|n| n.identity.dev_ino() == fx.child_dev_ino)
            .count();
        assert_eq!(owner_count, 1);
        for target in [fx.locked.join("after.bin"), fx.moved.join("after.bin")] {
            drop(drain_rx(&fx.rx));
            fs::write(target, b"after-restore").unwrap();
            drain_engine(&mut fx.engine);
            assert_eq!(drain_rx(&fx.rx), vec![WatchChange::Dir]);
        }
    }

    fn run_handoff_turn_before_sweep_finish(fx: &mut SweepHandoffFixture) -> NodeId {
        fx.engine.step_turn().unwrap();
        let ingested = fx
            .engine
            .metrics
            .events_ingested
            .saturating_sub(fx.before_events);
        assert_eq!(ingested, 64);
        assert_eq!(
            fx.engine.nodes[&fx.locked_id].coverage,
            CoverageState::Blocked
        );
        let moved_node = node_id_for(&fx.engine, "ordinary/healthy/moved");
        assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&moved_node));
        assert!(
            fx.engine
                .active_scans
                .iter()
                .any(|s| s.node_id == fx.locked_id && s.scan_epoch == fx.locked_epoch)
        );
        assert_eq!(
            fx.engine.active_scans.front().map(|s| s.node_id),
            Some(fx.locked_id)
        );
        drop(drain_rx(&fx.rx));
        moved_node
    }

    #[test]
    fn linux_watch_burst_pending_arrivals_handoff_preserves_old_parent_denial_during_sweep() {
        let mut fx = setup_sweep_handoff_fixture("lx-sweep-handoff-denial");
        let moved_node = run_handoff_turn_before_sweep_finish(&mut fx);

        fx.engine.step_turn().unwrap();
        let ingested = fx
            .engine
            .metrics
            .events_ingested
            .saturating_sub(fx.before_events);
        assert_eq!(ingested, 128);
        assert!(
            !fx.engine
                .active_scans
                .iter()
                .any(|s| s.node_id == fx.locked_id && s.scan_epoch == fx.locked_epoch)
        );
        let cov_after_sweep = fx.engine.nodes[&fx.locked_id].coverage;
        let state_after_sweep = fx.engine.nodes[&fx.locked_id].state;
        assert_eq!(
            cov_after_sweep,
            CoverageState::Blocked,
            "older sweep cleared newer handoff denial before record 129: state={state_after_sweep:?}"
        );
        assert_eq!(state_after_sweep, BranchState::Blocked);
        assert_eq!(fx.engine.sub_state, SubState::Active);
        assert!(fx.sticky.lock().unwrap().is_none());
        assert_sweep_handoff_recovery(&mut fx, moved_node);
    }
}
