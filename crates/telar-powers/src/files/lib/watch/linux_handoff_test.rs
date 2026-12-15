use super::super::super::FilesError;
use super::super::backend::InotifyBackend;
use super::super::engine::{
    BranchState, CoverageState, Engine, NodeId, PendingState, ScanBlockState, ScanPhase, SubState,
};
use super::super::linux_test::tests::{
    ModeGuard, RealEngine, dir_dev_ino, drain_engine, node_state_for, real_engine,
    watched_identities,
};
use super::super::{WatchChange, WatchSignal};
use rustix::fs::inotify::ReadFlags;
use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;
use std::sync::{Arc, Mutex, mpsc};
use telar_scratch::scratch;

#[derive(Clone, Copy, PartialEq, Eq)]
enum HandoffOrder {
    HandoffBeforeSweepFinish,
    SweepFinishBeforeHandoff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CompletionWakeError {
    UnexpectedWake(WatchChange),
    Fatal,
    Disconnected,
}

fn node_id_for<B, F>(engine: &Engine<B, F>, rel: &str) -> NodeId {
    engine
        .nodes
        .iter()
        .find(|(_, node)| node.rel == Path::new(rel))
        .map(|(id, _)| *id)
        .unwrap()
}

fn observe_silent_completion(rx: &mpsc::Receiver<WatchSignal>) -> Result<(), CompletionWakeError> {
    match rx.try_recv() {
        Err(TryRecvError::Empty) => Ok(()),
        Err(TryRecvError::Disconnected) => Err(CompletionWakeError::Disconnected),
        Ok(WatchSignal::TreeWake(wake)) => Err(CompletionWakeError::UnexpectedWake(wake.consume())),
        Ok(WatchSignal::Change(change)) => Err(CompletionWakeError::UnexpectedWake(change)),
        Ok(WatchSignal::Fatal) => Err(CompletionWakeError::Fatal),
    }
}

fn consume_single_dir_wake(rx: &mpsc::Receiver<WatchSignal>) {
    match rx.try_recv() {
        Ok(WatchSignal::TreeWake(wake)) => {
            assert_eq!(wake.consume(), WatchChange::Dir);
        }
        Ok(WatchSignal::Change(change)) => {
            panic!("expected coalesced TreeWake(Dir), got Change({change:?})");
        }
        Ok(WatchSignal::Fatal) => {
            panic!("expected coalesced TreeWake(Dir), got Fatal");
        }
        Err(TryRecvError::Empty) => {
            panic!("expected coalesced TreeWake(Dir), got Empty");
        }
        Err(TryRecvError::Disconnected) => {
            panic!("expected coalesced TreeWake(Dir), got Disconnected");
        }
    }
    assert_eq!(observe_silent_completion(rx), Ok(()));
}

fn drain_wakes_checked(rx: &mpsc::Receiver<WatchSignal>) -> Vec<WatchChange> {
    let mut out = Vec::new();
    loop {
        match observe_silent_completion(rx) {
            Ok(()) => return out,
            Err(CompletionWakeError::UnexpectedWake(change)) => out.push(change),
            Err(CompletionWakeError::Fatal) => panic!("unexpected Fatal signal on watch receiver"),
            Err(CompletionWakeError::Disconnected) => {
                panic!("unexpected Disconnected watch receiver");
            }
        }
    }
}

fn consume_setup_wakes(rx: &mpsc::Receiver<WatchSignal>) {
    drop(drain_wakes_checked(rx));
    assert_eq!(observe_silent_completion(rx), Ok(()));
}

struct SweepHandoffFixture {
    guard: ModeGuard,
    engine: RealEngine,
    rx: mpsc::Receiver<WatchSignal>,
    sticky: Arc<Mutex<Option<FilesError>>>,
    locked: PathBuf,
    moved: PathBuf,
    sibling: PathBuf,
    locked_id: NodeId,
    healthy_id: NodeId,
    old_node: NodeId,
    child_wd: i32,
    child_dev_ino: (u64, u64),
    locked_gen: u64,
    locked_epoch: u64,
    before_events: u64,
    before_denials: u64,
    scratch_dir: telar_scratch::Scratch,
}

struct SweepTree {
    dir: telar_scratch::Scratch,
    root: PathBuf,
    locked: PathBuf,
    healthy: PathBuf,
    filler: PathBuf,
}

#[derive(Clone, Copy)]
struct SweepIds {
    locked_id: NodeId,
    healthy_id: NodeId,
}

#[derive(Clone, Copy)]
struct StagedSweep {
    locked_gen: u64,
    locked_epoch: u64,
}

struct CausalProbe<'a> {
    dir: &'a Path,
    expected_node: NodeId,
    expected_wd: i32,
    file_name: &'a str,
    payload: &'a [u8],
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

fn assert_clear_sweep_cursor(engine: &RealEngine, locked_id: NodeId) -> StagedSweep {
    let expected_gen = engine.nodes[&locked_id].generation;
    let scan = engine
        .active_scans
        .iter()
        .find(|s| s.node_id == locked_id)
        .expect("locked sweep must still be active after turn 1");
    assert_eq!(scan.generation, expected_gen);
    assert_eq!(scan.block_state, ScanBlockState::Clear);
    assert!(matches!(scan.phase, ScanPhase::SweepingStale { .. }));
    StagedSweep {
        locked_gen: scan.generation,
        locked_epoch: scan.scan_epoch,
    }
}

fn stage_handoff_order(
    engine: &mut RealEngine,
    tree: &SweepTree,
    ids: SweepIds,
    order: HandoffOrder,
) -> StagedSweep {
    fs::set_permissions(&tree.locked, Permissions::from_mode(0o750)).unwrap();
    match order {
        HandoffOrder::HandoffBeforeSweepFinish => {
            fs::create_dir(tree.healthy.join("trigger")).unwrap();
            engine.step_turn().unwrap();
            let staged = assert_clear_sweep_cursor(engine, ids.locked_id);
            assert_eq!(
                engine.active_scans.front().map(|s| s.node_id),
                Some(ids.healthy_id)
            );
            staged
        }
        HandoffOrder::SweepFinishBeforeHandoff => {
            engine.step_turn().unwrap();
            assert_eq!(
                engine.active_scans.front().map(|s| s.node_id),
                Some(ids.locked_id)
            );
            let staged = assert_clear_sweep_cursor(engine, ids.locked_id);
            fs::create_dir(tree.healthy.join("trigger")).unwrap();
            engine.drain_events_bounded().unwrap();
            assert!(engine.dirty_queue.contains(&ids.healthy_id));
            assert_eq!(engine.nodes[&ids.healthy_id].pending, PendingState::Queued);
            assert_eq!(
                engine.active_scans.front().map(|s| s.node_id),
                Some(ids.locked_id)
            );
            staged
        }
    }
}

fn create_fillers_rename_and_lock(
    tree: &SweepTree,
    child: &Path,
    child_dev_ino: (u64, u64),
) -> (PathBuf, ModeGuard) {
    for i in 1..=128 {
        fs::create_dir(tree.filler.join(format!("f{i:03}"))).unwrap();
    }
    let moved = tree.healthy.join("moved");
    fs::rename(child, &moved).unwrap();
    assert_eq!(dir_dev_ino(&moved), child_dev_ino);
    let mut guard = ModeGuard::new();
    guard.lock(&tree.locked, 0o400);
    assert!(fs::read_dir(&tree.locked).is_ok());
    assert_eq!(
        fs::symlink_metadata(child).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    (moved, guard)
}

fn setup_sweep_handoff_fixture(tag: &str, order: HandoffOrder) -> SweepHandoffFixture {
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
    assert_eq!(engine.nodes[&old_node].identity.dev_ino(), child_dev_ino);
    assert_eq!(engine.wd_to_node.get(&child_wd), Some(&old_node));
    assert_eq!(
        engine.nodes[&locked_id].children.get(OsStr::new("child")),
        Some(&old_node)
    );
    assert_eq!(engine.nodes[&old_node].parent, Some(locked_id));

    let staged = stage_handoff_order(
        &mut engine,
        &tree,
        SweepIds {
            locked_id,
            healthy_id,
        },
        order,
    );
    consume_setup_wakes(&rx);
    let (moved, guard) = create_fillers_rename_and_lock(&tree, &child, child_dev_ino);
    let before_events = engine.metrics.events_ingested;
    let before_denials = engine.metrics.scoped_denials;
    SweepHandoffFixture {
        guard,
        engine,
        rx,
        sticky,
        locked: tree.locked,
        moved,
        sibling,
        locked_id,
        healthy_id,
        old_node,
        child_wd,
        child_dev_ino,
        locked_gen: staged.locked_gen,
        locked_epoch: staged.locked_epoch,
        before_events,
        before_denials,
        scratch_dir: tree.dir,
    }
}

fn ingested_since_staging(fx: &SweepHandoffFixture) -> u64 {
    fx.engine
        .metrics
        .events_ingested
        .saturating_sub(fx.before_events)
}

fn assert_locked_sweep_active_at_front(fx: &SweepHandoffFixture) {
    let front = fx
        .engine
        .active_scans
        .front()
        .expect("locked sweep must be at front");
    assert_eq!(front.node_id, fx.locked_id);
    assert_eq!(front.generation, fx.locked_gen);
    assert_eq!(front.scan_epoch, fx.locked_epoch);
}

fn assert_locked_sweep_absent(fx: &SweepHandoffFixture) {
    assert!(
        !fx.engine
            .active_scans
            .iter()
            .any(|s| s.node_id == fx.locked_id && s.scan_epoch == fx.locked_epoch)
    );
    assert!(
        !fx.engine
            .active_scans
            .iter()
            .any(|s| s.node_id == fx.locked_id)
    );
}

fn assert_single_live_moved_owner(fx: &SweepHandoffFixture, moved_node: NodeId) {
    assert_ne!(moved_node, fx.old_node);
    assert_eq!(fx.engine.nodes[&moved_node].wd, fx.child_wd);
    assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&moved_node));
    assert_eq!(
        fx.engine.nodes[&moved_node].identity.dev_ino(),
        fx.child_dev_ino
    );
    assert!(
        !fx.engine.nodes[&fx.locked_id]
            .children
            .contains_key(OsStr::new("child"))
    );
    assert_eq!(
        fx.engine
            .wd_to_node
            .values()
            .filter(|&&id| id == fx.old_node)
            .count(),
        0
    );
    assert_eq!(
        fx.engine
            .wd_to_node
            .values()
            .filter(|&&id| id == moved_node)
            .count(),
        1
    );
    let live_owners = fx
        .engine
        .nodes
        .values()
        .filter(|n| n.state != BranchState::Retired && n.identity.dev_ino() == fx.child_dev_ino)
        .count();
    assert_eq!(live_owners, 1);
}

fn assert_engine_quiescent(fx: &mut SweepHandoffFixture) {
    assert!(!fx.engine.has_pending_work());
    assert!(fx.engine.dirty_queue.is_empty());
    assert!(fx.engine.active_scans.is_empty());
    assert!(fx.engine.retire_queue.is_empty());
    assert_eq!(observe_silent_completion(&fx.rx), Ok(()));
    let reruns_before = fx.engine.metrics.reruns;
    fx.engine.step_turn().unwrap();
    assert_eq!(fx.engine.metrics.reruns, reruns_before);
    assert!(!fx.engine.has_pending_work());
    assert_eq!(observe_silent_completion(&fx.rx), Ok(()));
}

fn assert_isolated_causal_probe(fx: &mut SweepHandoffFixture, probe: &CausalProbe<'_>) {
    assert!(!fx.engine.has_pending_work());
    assert_eq!(observe_silent_completion(&fx.rx), Ok(()));
    assert_eq!(
        fx.engine.wd_to_node.get(&probe.expected_wd),
        Some(&probe.expected_node)
    );

    fs::write(probe.dir.join(probe.file_name), probe.payload).unwrap();
    let expected_name = OsStr::new(probe.file_name);
    let mut saw_matching_dir_wake = false;
    while let Some(ev) = fx.engine.backend.try_read_event().unwrap() {
        fx.engine.metrics.events_ingested = fx.engine.metrics.events_ingested.saturating_add(1);
        fx.engine.handle_raw_event(&ev).unwrap();
        let wakes = drain_wakes_checked(&fx.rx);
        let is_probe = ev.wd == probe.expected_wd && ev.name.as_deref() == Some(expected_name);
        if !is_probe {
            assert!(
                wakes.is_empty(),
                "unrelated event supplied wake during probe {}: wd={} name={:?} wakes={wakes:?}",
                probe.file_name,
                ev.wd,
                ev.name
            );
        }
        if is_probe
            && ev
                .flags
                .intersects(ReadFlags::CREATE | ReadFlags::MODIFY | ReadFlags::ATTRIB)
            && wakes.contains(&WatchChange::Dir)
        {
            saw_matching_dir_wake = true;
        }
    }
    assert!(
        saw_matching_dir_wake,
        "probe {} on wd {} did not directly produce a Dir wake",
        probe.file_name, probe.expected_wd
    );
    assert_eq!(fx.engine.sub_state, SubState::Active);
    assert!(fx.sticky.lock().unwrap().is_none());
    assert_engine_quiescent(fx);
}

fn assert_unique_moved_identity(fx: &SweepHandoffFixture, moved_node: NodeId) {
    assert!(node_state_for(&fx.engine, "allowed/locked/child").is_none());
    assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&moved_node));
    let total_owners = fx
        .engine
        .nodes
        .values()
        .filter(|n| n.identity.dev_ino() == fx.child_dev_ino)
        .count();
    assert_eq!(total_owners, 1);
}

fn assert_denied_phase_recovery(fx: &mut SweepHandoffFixture, moved_node: NodeId) {
    drain_engine(&mut fx.engine);
    assert!(ingested_since_staging(fx) > 128);
    assert_eq!(fx.engine.sub_state, SubState::Active);
    assert!(fx.sticky.lock().unwrap().is_none());
    assert_eq!(
        fx.engine.nodes[&fx.locked_id].coverage,
        CoverageState::Blocked
    );
    assert_eq!(fx.engine.nodes[&fx.locked_id].state, BranchState::Blocked);
    assert_eq!(
        node_state_for(&fx.engine, "ordinary/healthy/moved"),
        Some(BranchState::Covered)
    );
    assert_eq!(
        node_state_for(&fx.engine, "ordinary/healthy/sibling"),
        Some(BranchState::Covered)
    );
    assert_unique_moved_identity(fx, moved_node);
    let watched = watched_identities(&fx.engine);
    assert!(watched.contains(&fx.child_dev_ino));
    assert!(watched.contains(&dir_dev_ino(&fx.sibling)));

    consume_setup_wakes(&fx.rx);
    assert_engine_quiescent(fx);
    let sibling_node = node_id_for(&fx.engine, "ordinary/healthy/sibling");
    let sibling_wd = fx.engine.nodes[&sibling_node].wd;
    assert_isolated_causal_probe(
        fx,
        &CausalProbe {
            dir: &fx.moved.clone(),
            expected_node: moved_node,
            expected_wd: fx.child_wd,
            file_name: "moved.bin",
            payload: b"while-denied",
        },
    );
    assert_isolated_causal_probe(
        fx,
        &CausalProbe {
            dir: &fx.sibling.clone(),
            expected_node: sibling_node,
            expected_wd: sibling_wd,
            file_name: "sib.bin",
            payload: b"while-denied",
        },
    );
}

fn assert_restored_phase_recovery(fx: &mut SweepHandoffFixture, moved_node: NodeId) {
    fx.guard.restore();
    drain_engine(&mut fx.engine);
    assert_eq!(fx.engine.sub_state, SubState::Active);
    assert!(fx.sticky.lock().unwrap().is_none());
    assert_eq!(
        fx.engine.nodes[&fx.locked_id].coverage,
        CoverageState::Complete
    );
    assert_eq!(fx.engine.nodes[&fx.locked_id].state, BranchState::Covered);
    assert_eq!(
        fx.engine.nodes[&moved_node].coverage,
        CoverageState::Complete
    );
    assert_eq!(fx.engine.nodes[&moved_node].state, BranchState::Covered);
    assert_unique_moved_identity(fx, moved_node);
    let watched = watched_identities(&fx.engine);
    assert!(watched.contains(&dir_dev_ino(&fx.locked)));
    assert!(watched.contains(&fx.child_dev_ino));

    consume_setup_wakes(&fx.rx);
    assert_engine_quiescent(fx);
    let locked_wd = fx.engine.nodes[&fx.locked_id].wd;
    assert_isolated_causal_probe(
        fx,
        &CausalProbe {
            dir: &fx.locked.clone(),
            expected_node: fx.locked_id,
            expected_wd: locked_wd,
            file_name: "after.bin",
            payload: b"after-restore",
        },
    );
    assert_isolated_causal_probe(
        fx,
        &CausalProbe {
            dir: &fx.moved.clone(),
            expected_node: moved_node,
            expected_wd: fx.child_wd,
            file_name: "after.bin",
            payload: b"after-restore",
        },
    );
}

fn assert_sweep_handoff_recovery(fx: &mut SweepHandoffFixture, moved_node: NodeId) {
    assert_denied_phase_recovery(fx, moved_node);
    assert_restored_phase_recovery(fx, moved_node);
}

fn run_forward_handoff_at_64(fx: &mut SweepHandoffFixture) -> NodeId {
    fx.engine.step_turn().unwrap();
    assert_eq!(ingested_since_staging(fx), 64);
    assert!(fx.engine.metrics.scoped_denials > fx.before_denials);
    assert_eq!(
        fx.engine.nodes[&fx.locked_id].coverage,
        CoverageState::Blocked
    );
    let moved_node = node_id_for(&fx.engine, "ordinary/healthy/moved");
    assert_single_live_moved_owner(fx, moved_node);
    assert_locked_sweep_active_at_front(fx);
    consume_single_dir_wake(&fx.rx);
    moved_node
}

fn run_forward_schedule_through_completion(fx: &mut SweepHandoffFixture) -> NodeId {
    let moved_node = run_forward_handoff_at_64(fx);
    fx.engine.drain_events_bounded().unwrap();
    assert_eq!(ingested_since_staging(fx), 128);
    assert_locked_sweep_active_at_front(fx);
    consume_single_dir_wake(&fx.rx);

    fx.engine.step_reconciliation().unwrap();
    assert_eq!(ingested_since_staging(fx), 128);
    assert_locked_sweep_absent(fx);
    let cov_after_sweep = fx.engine.nodes[&fx.locked_id].coverage;
    let state_after_sweep = fx.engine.nodes[&fx.locked_id].state;
    assert_eq!(
        cov_after_sweep,
        CoverageState::Blocked,
        "older sweep cleared newer handoff denial before record 129: state={state_after_sweep:?}"
    );
    assert_eq!(state_after_sweep, BranchState::Blocked);
    assert_single_live_moved_owner(fx, moved_node);
    assert_eq!(fx.engine.sub_state, SubState::Active);
    assert!(fx.sticky.lock().unwrap().is_none());
    moved_node
}

fn run_reverse_completion_at_64(fx: &mut SweepHandoffFixture) {
    fx.engine.step_turn().unwrap();
    assert_eq!(ingested_since_staging(fx), 64);
    assert_locked_sweep_absent(fx);
    assert_eq!(fx.engine.nodes[&fx.locked_id].state, BranchState::Covered);
    assert_eq!(
        fx.engine.nodes[&fx.locked_id].coverage,
        CoverageState::Complete
    );
    assert_eq!(fx.engine.nodes[&fx.locked_id].pending, PendingState::Idle);
    assert_eq!(fx.engine.metrics.scoped_denials, fx.before_denials);
    assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&fx.old_node));
    assert_eq!(fx.engine.nodes[&fx.old_node].wd, fx.child_wd);
    assert_eq!(
        fx.engine.nodes[&fx.old_node].identity.dev_ino(),
        fx.child_dev_ino
    );
    assert!(node_state_for(&fx.engine, "ordinary/healthy/moved").is_none());
    assert_eq!(
        fx.engine.active_scans.front().map(|s| s.node_id),
        Some(fx.healthy_id)
    );
    consume_single_dir_wake(&fx.rx);
}

fn run_reverse_handoff_at_128(fx: &mut SweepHandoffFixture) -> NodeId {
    fx.engine.drain_events_bounded().unwrap();
    assert_eq!(ingested_since_staging(fx), 128);
    assert_locked_sweep_absent(fx);
    assert_eq!(fx.engine.nodes[&fx.locked_id].pending, PendingState::Idle);
    assert_eq!(fx.engine.nodes[&fx.locked_id].state, BranchState::Covered);
    assert_eq!(
        fx.engine.nodes[&fx.locked_id].coverage,
        CoverageState::Complete
    );
    assert_eq!(fx.engine.wd_to_node.get(&fx.child_wd), Some(&fx.old_node));
    assert_eq!(
        fx.engine.active_scans.front().map(|s| s.node_id),
        Some(fx.healthy_id)
    );
    consume_single_dir_wake(&fx.rx);

    fx.engine.step_reconciliation().unwrap();
    assert_eq!(ingested_since_staging(fx), 128);
    assert!(fx.engine.metrics.scoped_denials > fx.before_denials);
    assert!(fx.engine.last_denial.is_some());
    assert_eq!(
        fx.engine.nodes[&fx.locked_id].coverage,
        CoverageState::Blocked
    );
    assert_eq!(fx.engine.nodes[&fx.locked_id].state, BranchState::Blocked);
    assert_eq!(fx.engine.nodes[&fx.locked_id].pending, PendingState::Idle);
    let moved_node = node_id_for(&fx.engine, "ordinary/healthy/moved");
    assert_single_live_moved_owner(fx, moved_node);
    assert_eq!(fx.engine.sub_state, SubState::Active);
    assert!(fx.sticky.lock().unwrap().is_none());
    moved_node
}

#[test]
fn linux_watch_burst_pending_arrivals_handoff_preserves_old_parent_denial_during_sweep() {
    let mut fx = setup_sweep_handoff_fixture(
        "lx-sweep-handoff-denial",
        HandoffOrder::HandoffBeforeSweepFinish,
    );
    let moved_node = run_forward_schedule_through_completion(&mut fx);
    assert_eq!(
        observe_silent_completion(&fx.rx),
        Ok(()),
        "stale blocked sweep completion must not emit a wake before record 129"
    );
    assert_sweep_handoff_recovery(&mut fx, moved_node);
}

#[test]
fn linux_watch_control_handoff_completion_rejects_extra_wake() {
    let mut fx = setup_sweep_handoff_fixture(
        "lx-sweep-handoff-extra-wake-ctl",
        HandoffOrder::HandoffBeforeSweepFinish,
    );
    let scratch_root = fx.scratch_dir.to_path_buf();
    let _moved_node = run_forward_schedule_through_completion(&mut fx);
    fx.engine.sink.wake_dir();
    assert_eq!(
        observe_silent_completion(&fx.rx),
        Err(CompletionWakeError::UnexpectedWake(WatchChange::Dir)),
        "silence assertion must reject an extra completion Dir wake"
    );
    assert_eq!(observe_silent_completion(&fx.rx), Ok(()));
    drop(fx);
    assert!(
        !scratch_root.exists(),
        "extra-wake control leaked scratch tree at {}",
        scratch_root.display()
    );
}

#[test]
fn linux_watch_burst_pending_arrivals_handoff_preserves_old_parent_denial_after_sweep_completion() {
    let mut fx = setup_sweep_handoff_fixture(
        "lx-sweep-handoff-reverse",
        HandoffOrder::SweepFinishBeforeHandoff,
    );
    run_reverse_completion_at_64(&mut fx);
    let moved_node = run_reverse_handoff_at_128(&mut fx);
    assert_sweep_handoff_recovery(&mut fx, moved_node);
}
