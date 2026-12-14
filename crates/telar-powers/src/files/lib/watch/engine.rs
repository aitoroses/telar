use super::super::cursor::{DirCursor, OpenCursor, ScopedDenial};
use super::super::{FileIdentity, FilesError};
use super::WatchSink;
use super::anchor::{
    ChildPinMode, PinMode, PinOutcome, PinnedDir, SearchProbe, VerifyOutcome, errno_io,
    pin_dir_from_root, probe_searchable_fd, verify_node_anchor,
};
use super::backend::{InotifyBackend, PollOutcome};
use rustix::fs::inotify::WatchFlags;
use rustix::io::Errno;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(super) const EVENT_BUDGET: usize = 64;
pub(super) const STEP_BUDGET: usize = 64;
pub(super) const MAX_ACTIVE_CURSORS: usize = 4;

pub(super) fn dir_watch_flags() -> WatchFlags {
    WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::DELETE_SELF
        | WatchFlags::MODIFY
        | WatchFlags::MOVE_SELF
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::ATTRIB
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::ONLYDIR
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct NodeId(pub(super) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BranchState {
    Registering,
    Enumerating,
    Covered,
    Dirty,
    Blocked,
    Retired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CoverageState {
    Pending,
    Blocked,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PendingState {
    Idle,
    Queued,
    Scanning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BlockedFrontier {
    Clear,
    HasBlockedChildren,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InitPhase {
    Initial,
    Live,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubState {
    Active,
    Fatal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RetirePolicy {
    RemoveWatch,
    KeepWatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScanBlockState {
    Clear,
    SawBlocked,
    SawIncompleteChild,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct EngineMetrics {
    pub(super) marks: usize,
    pub(super) active_cursors: usize,
    pub(super) active_cursors_high_water: usize,
    pub(super) queue_high_water: usize,
    pub(super) entries_scanned: u64,
    pub(super) events_ingested: u64,
    pub(super) transitions: u64,
    pub(super) reruns: u64,
    pub(super) scoped_denials: u64,
    pub(super) turns: u64,
}

pub(super) struct WatchNode {
    pub(super) wd: i32,
    pub(super) parent: Option<NodeId>,
    pub(super) name: OsString,
    pub(super) rel: PathBuf,
    pub(super) abs: PathBuf,
    pub(super) identity: FileIdentity,
    pub(super) generation: u64,
    pub(super) state: BranchState,
    pub(super) coverage: CoverageState,
    pub(super) coverage_gen: u64,
    pub(super) dirty_gen: u64,
    pub(super) scanned_gen: u64,
    pub(super) last_seen_epoch: u64,
    pub(super) pending: PendingState,
    pub(super) frontier: BlockedFrontier,
    pub(super) frontier_gen: u64,
    pub(super) children: BTreeMap<OsString, NodeId>,
}

pub(super) enum ScanPhase {
    Listing { cursor: DirCursor },
    SweepingStale { after: Option<OsString> },
}

pub(super) struct ActiveScan {
    pub(super) node_id: NodeId,
    pub(super) generation: u64,
    pub(super) target_gen: u64,
    pub(super) scan_epoch: u64,
    pub(super) start_coverage_gen: u64,
    pub(super) start_frontier_gen: u64,
    pub(super) identity: FileIdentity,
    pub(super) rel: PathBuf,
    pub(super) pinned: PinnedDir,
    pub(super) block_state: ScanBlockState,
    pub(super) phase: ScanPhase,
}

struct ScanStart {
    node_id: NodeId,
    generation: u64,
    target_gen: u64,
    start_coverage_gen: u64,
    start_frontier_gen: u64,
    identity: FileIdentity,
    abs: PathBuf,
    rel: PathBuf,
}

pub(super) struct NewNode {
    pub(super) wd: i32,
    pub(super) parent: Option<NodeId>,
    pub(super) name: OsString,
    pub(super) rel: PathBuf,
    pub(super) abs: PathBuf,
    pub(super) identity: FileIdentity,
    pub(super) last_seen_epoch: u64,
}

pub(super) struct Engine<B, F> {
    pub(super) backend: B,
    pub(super) canonical_root: PathBuf,
    pub(super) start_rel: PathBuf,
    pub(super) allow_denied: F,
    pub(super) sink: WatchSink,
    pub(super) phase: InitPhase,
    pub(super) sub_state: SubState,
    pub(super) next_node_id: u64,
    pub(super) next_generation: u64,
    pub(super) next_scan_epoch: u64,
    pub(super) root_id: Option<NodeId>,
    pub(super) nodes: BTreeMap<NodeId, WatchNode>,
    pub(super) wd_to_node: BTreeMap<i32, NodeId>,
    pub(super) quarantined_wds: BTreeMap<i32, u32>,
    pub(super) dirty_queue: VecDeque<NodeId>,
    pub(super) active_scans: VecDeque<ActiveScan>,
    pub(super) retire_queue: VecDeque<NodeId>,
    pub(super) metrics: EngineMetrics,
    pub(super) last_denial: Option<ScopedDenial>,
}

impl<B: InotifyBackend, F: Fn(&Path) -> bool> Engine<B, F> {
    pub(super) fn new(
        backend: B,
        canonical_root: PathBuf,
        start_rel: PathBuf,
        allow_denied: F,
        sink: WatchSink,
    ) -> Self {
        Self {
            backend,
            canonical_root,
            start_rel,
            allow_denied,
            sink,
            phase: InitPhase::Initial,
            sub_state: SubState::Active,
            next_node_id: 1,
            next_generation: 1,
            next_scan_epoch: 1,
            root_id: None,
            nodes: BTreeMap::new(),
            wd_to_node: BTreeMap::new(),
            quarantined_wds: BTreeMap::new(),
            dirty_queue: VecDeque::new(),
            active_scans: VecDeque::new(),
            retire_queue: VecDeque::new(),
            metrics: EngineMetrics::default(),
            last_denial: None,
        }
    }

    pub(super) fn initialize(&mut self) -> Result<(), FilesError> {
        let pinned = self.pin_strict_root()?;
        match probe_searchable_fd(pinned.as_fd(), &self.start_rel, &|_| false)? {
            SearchProbe::Searchable => {}
            SearchProbe::Disappeared => {
                return Err(FilesError::NotFound {
                    path: self.start_rel.display().to_string(),
                });
            }
            SearchProbe::ScopedDenied(_) => {
                return Err(FilesError::Io {
                    message: String::from("watch root directory is not searchable"),
                });
            }
        }
        let wd = self
            .backend
            .add_watch(&pinned.proc_fd_path(), dir_watch_flags())
            .map_err(errno_io)?;
        let start_abs = if self.start_rel.as_os_str().is_empty() {
            self.canonical_root.clone()
        } else {
            self.canonical_root.join(&self.start_rel)
        };
        let root_id = self.insert_node(NewNode {
            wd,
            parent: None,
            name: OsString::new(),
            rel: self.start_rel.clone(),
            abs: start_abs,
            identity: pinned.identity(),
            last_seen_epoch: 0,
        });
        self.root_id = Some(root_id);
        self.mark_dirty(root_id);
        self.run_initial_cut()?;
        self.phase = InitPhase::Live;
        Ok(())
    }

    fn pin_strict_root(&self) -> Result<PinnedDir, FilesError> {
        match pin_dir_from_root(
            &self.canonical_root,
            &self.start_rel,
            &self.allow_denied,
            PinMode::StrictRoot,
            ChildPinMode::Strict,
        )? {
            PinOutcome::Pinned(pinned) => Ok(pinned),
            PinOutcome::Disappeared => Err(FilesError::NotFound {
                path: self.start_rel.display().to_string(),
            }),
            PinOutcome::ScopedDenied(_) => Err(FilesError::Io {
                message: String::from("watch root directory is not accessible"),
            }),
        }
    }

    fn run_initial_cut(&mut self) -> Result<(), FilesError> {
        while self.has_initial_work() {
            self.drain_events_bounded()?;
            self.step_reconciliation()?;
            if self.sub_state == SubState::Fatal {
                return Err(FilesError::Io {
                    message: String::from("file watcher failed during initialization"),
                });
            }
        }
        Ok(())
    }

    fn has_initial_work(&self) -> bool {
        if !self.active_scans.is_empty() || !self.retire_queue.is_empty() {
            return true;
        }
        self.dirty_queue
            .iter()
            .any(|id| self.nodes.get(id).is_some_and(|node| node.scanned_gen == 0))
    }

    pub(super) fn run_loop(&mut self) {
        while self.sub_state == SubState::Active {
            if self.backend.stop_requested() {
                return;
            }
            if !self.has_pending_work() && !self.wait_for_events() {
                return;
            }
            if self.backend.stop_requested() {
                return;
            }
            if let Err(err) = self.step_turn() {
                self.fail_fatal(err);
                return;
            }
        }
    }

    fn wait_for_events(&mut self) -> bool {
        match self.backend.poll_wait() {
            Ok(PollOutcome::Ready) => true,
            Ok(PollOutcome::StopRequested) => false,
            Err(err) => {
                self.fail_fatal(errno_io(err));
                false
            }
        }
    }

    pub(super) fn has_pending_work(&self) -> bool {
        self.backend.has_buffered()
            || !self.dirty_queue.is_empty()
            || !self.active_scans.is_empty()
            || !self.retire_queue.is_empty()
    }

    pub(super) fn step_turn(&mut self) -> Result<(), FilesError> {
        if self.sub_state == SubState::Fatal {
            return Ok(());
        }
        self.metrics.turns = self.metrics.turns.saturating_add(1);
        self.drain_events_bounded()?;
        if self.sub_state == SubState::Fatal {
            return Ok(());
        }
        self.step_reconciliation()
    }

    pub(super) fn step_reconciliation(&mut self) -> Result<(), FilesError> {
        let mut budget = STEP_BUDGET;
        budget = self.process_retire_queue(budget);
        self.refill_active_scans(&mut budget)?;
        if budget == 0 {
            self.sync_cursor_metrics();
            return Ok(());
        }
        let Some(mut scan) = self.active_scans.pop_front() else {
            self.sync_cursor_metrics();
            return Ok(());
        };
        let keep = self.advance_scan(&mut scan, budget)?;
        if keep {
            self.active_scans.push_back(scan);
        }
        self.sync_cursor_metrics();
        Ok(())
    }

    pub(super) fn sync_cursor_metrics(&mut self) {
        self.metrics.active_cursors = self.active_scans.len();
        self.metrics.active_cursors_high_water = self
            .metrics
            .active_cursors_high_water
            .max(self.active_scans.len());
        self.metrics.marks = self.wd_to_node.len();
    }

    fn process_retire_queue(&mut self, mut budget: usize) -> usize {
        while budget > 0 {
            let Some(node_id) = self.retire_queue.pop_front() else {
                break;
            };
            budget = self.retire_step(node_id, budget);
        }
        self.sync_cursor_metrics();
        budget
    }

    fn retire_step(&mut self, node_id: NodeId, mut budget: usize) -> usize {
        self.detach_watch_for_retirement(node_id, RetirePolicy::RemoveWatch);
        while budget > 0 {
            let next_child = self
                .nodes
                .get_mut(&node_id)
                .and_then(|node| node.children.pop_first().map(|(_, child)| child));
            let Some(child_id) = next_child else {
                self.nodes.remove(&node_id);
                return budget.saturating_sub(1);
            };
            budget = budget.saturating_sub(1);
            self.retire_queue.push_back(child_id);
        }
        if self.nodes.contains_key(&node_id) {
            self.retire_queue.push_front(node_id);
        }
        budget
    }

    pub(super) fn schedule_retire(&mut self, node_id: NodeId, policy: RetirePolicy) {
        self.detach_watch_for_retirement(node_id, policy);
        self.retire_queue.push_back(node_id);
    }

    fn detach_watch_for_retirement(&mut self, node_id: NodeId, policy: RetirePolicy) {
        let Some((wd, already_retired)) = self.nodes.get_mut(&node_id).map(|node| {
            let was = node.state == BranchState::Retired;
            node.state = BranchState::Retired;
            node.pending = PendingState::Idle;
            (node.wd, was)
        }) else {
            return;
        };
        if !already_retired {
            self.record_transition();
        }
        self.active_scans.retain(|scan| scan.node_id != node_id);
        if self.wd_to_node.get(&wd) == Some(&node_id) {
            self.wd_to_node.remove(&wd);
            if policy == RetirePolicy::RemoveWatch {
                self.remove_and_quarantine(wd);
            }
        }
        self.metrics.marks = self.wd_to_node.len();
    }

    pub(super) fn remove_and_quarantine(&mut self, wd: i32) {
        let count = self.quarantined_wds.entry(wd).or_insert(0);
        *count = count.saturating_add(1);
        match self.backend.remove_watch(wd) {
            Ok(()) | Err(Errno::INVAL) => {}
            Err(err) => self.fail_fatal(errno_io(err)),
        }
    }

    fn refill_active_scans(&mut self, budget: &mut usize) -> Result<(), FilesError> {
        while *budget > 0 && self.active_scans.len() < MAX_ACTIVE_CURSORS {
            let Some(node_id) = self.pop_next_dirty() else {
                break;
            };
            *budget = budget.saturating_sub(1);
            self.start_scan(node_id)?;
        }
        Ok(())
    }

    fn pop_next_dirty(&mut self) -> Option<NodeId> {
        if self.phase == InitPhase::Initial {
            let pos = self.dirty_queue.iter().position(|id| {
                self.nodes
                    .get(id)
                    .is_some_and(|node| node.scanned_gen == 0 && node.state != BranchState::Retired)
            })?;
            return self.dirty_queue.remove(pos);
        }
        self.dirty_queue.pop_front()
    }

    pub(super) fn live_node_pin_mode(&self, node_id: NodeId) -> ChildPinMode {
        if self.phase == InitPhase::Live && self.root_id != Some(node_id) {
            ChildPinMode::Live
        } else {
            ChildPinMode::Strict
        }
    }

    fn start_scan(&mut self, node_id: NodeId) -> Result<(), FilesError> {
        let Some(start) = self.nodes.get_mut(&node_id).and_then(|node| {
            if node.state == BranchState::Retired {
                return None;
            }
            node.pending = PendingState::Scanning;
            node.state = BranchState::Enumerating;
            Some(ScanStart {
                node_id,
                generation: node.generation,
                target_gen: node.dirty_gen,
                start_coverage_gen: node.coverage_gen,
                start_frontier_gen: node.frontier_gen,
                identity: node.identity,
                abs: node.abs.clone(),
                rel: node.rel.clone(),
            })
        }) else {
            return Ok(());
        };
        self.record_transition();
        match verify_node_anchor(
            &self.canonical_root,
            &start.rel,
            start.identity,
            &self.allow_denied,
            self.live_node_pin_mode(node_id),
        )? {
            VerifyOutcome::Matched(pinned) => self.begin_pinned_scan(pinned, start),
            VerifyOutcome::ReplacedOrGone => self.handle_vanished_scan_node(node_id),
            VerifyOutcome::ScopedDenied(denial) => {
                self.publish_scoped_denial(node_id, start.generation, denial);
                self.abort_scan_blocked(node_id, start.generation, start.target_gen);
                Ok(())
            }
        }
    }

    fn begin_pinned_scan(&mut self, pinned: PinnedDir, start: ScanStart) -> Result<(), FilesError> {
        match probe_searchable_fd(pinned.as_fd(), &start.rel, &self.allow_denied)? {
            SearchProbe::Searchable => {}
            SearchProbe::Disappeared => return self.handle_vanished_scan_node(start.node_id),
            SearchProbe::ScopedDenied(denial) => {
                self.publish_scoped_denial(start.node_id, start.generation, denial);
                self.abort_scan_blocked(start.node_id, start.generation, start.target_gen);
                return Ok(());
            }
        }
        let read_path = pinned.proc_fd_path();
        match DirCursor::open_from(&read_path, start.abs, start.rel.clone(), &self.allow_denied)? {
            OpenCursor::Ready(cursor) => {
                let scan_epoch = self.next_scan_epoch;
                let Some(next_epoch) = scan_epoch.checked_add(1) else {
                    return Err(FilesError::Io {
                        message: String::from("watch scan epoch counter exhausted"),
                    });
                };
                self.next_scan_epoch = next_epoch;
                self.active_scans.push_back(ActiveScan {
                    node_id: start.node_id,
                    generation: start.generation,
                    target_gen: start.target_gen,
                    scan_epoch,
                    start_coverage_gen: start.start_coverage_gen,
                    start_frontier_gen: start.start_frontier_gen,
                    identity: start.identity,
                    rel: start.rel,
                    pinned,
                    block_state: ScanBlockState::Clear,
                    phase: ScanPhase::Listing { cursor },
                });
                Ok(())
            }
            OpenCursor::Disappeared => self.handle_vanished_scan_node(start.node_id),
            OpenCursor::ScopedDenied(denial) => {
                self.publish_scoped_denial(start.node_id, start.generation, denial);
                self.abort_scan_blocked(start.node_id, start.generation, start.target_gen);
                Ok(())
            }
        }
    }

    pub(super) fn handle_vanished_scan_node(&mut self, node_id: NodeId) -> Result<(), FilesError> {
        if self.root_id == Some(node_id) {
            return Err(FilesError::Io {
                message: String::from("watched root directory disappeared or was replaced"),
            });
        }
        let parent_id = self.detach_from_parent(node_id);
        self.schedule_retire(node_id, RetirePolicy::RemoveWatch);
        if let Some(pid) = parent_id {
            self.mark_dirty(pid);
        }
        Ok(())
    }

    fn bump_counter(&mut self, value: u64, label: &str) -> Option<u64> {
        value.checked_add(1).map_or_else(
            || {
                self.fail_fatal(FilesError::Io {
                    message: format!("watch {label} counter exhausted"),
                });
                None
            },
            Some,
        )
    }

    pub(super) fn publish_scoped_denial(
        &mut self,
        node_id: NodeId,
        generation: u64,
        denial: ScopedDenial,
    ) {
        let Some((parent_id, coverage_gen)) = self.nodes.get(&node_id).and_then(|node| {
            if node.generation != generation || node.state == BranchState::Retired {
                return None;
            }
            Some((node.parent, node.coverage_gen))
        }) else {
            return;
        };
        let Some(next_coverage_gen) = self.bump_counter(coverage_gen, "coverage generation") else {
            return;
        };
        if let Some(node) = self.nodes.get_mut(&node_id) {
            node.coverage = CoverageState::Blocked;
            node.coverage_gen = next_coverage_gen;
        }
        for scan in &mut self.active_scans {
            if scan.node_id == node_id && scan.generation == generation {
                scan.block_state = ScanBlockState::SawBlocked;
            }
        }
        self.record_scoped_denial(denial);
        self.propagate_blocked_frontier(parent_id);
    }

    pub(super) fn abort_scan_blocked(&mut self, node_id: NodeId, generation: u64, target_gen: u64) {
        let updated = self.nodes.get_mut(&node_id).is_some_and(|node| {
            if node.generation != generation || node.state == BranchState::Retired {
                return false;
            }
            node.state = BranchState::Blocked;
            node.coverage = CoverageState::Blocked;
            node.scanned_gen = target_gen;
            node.pending = PendingState::Idle;
            true
        });
        if !updated {
            return;
        }
        self.record_transition();
        self.requeue_if_dirty_again(node_id, target_gen);
    }

    pub(super) fn propagate_blocked_frontier(&mut self, mut current: Option<NodeId>) {
        while let Some(id) = current {
            let Some((parent, frontier_gen)) = self.nodes.get(&id).and_then(|node| {
                (node.state != BranchState::Retired).then_some((node.parent, node.frontier_gen))
            }) else {
                break;
            };
            let Some(next_frontier_gen) = self.bump_counter(frontier_gen, "frontier generation")
            else {
                break;
            };
            if let Some(node) = self.nodes.get_mut(&id) {
                node.frontier = BlockedFrontier::HasBlockedChildren;
                node.frontier_gen = next_frontier_gen;
            }
            current = parent;
        }
    }

    pub(super) fn requeue_if_dirty_again(&mut self, node_id: NodeId, scanned_gen: u64) {
        let needs_rerun = self.nodes.get(&node_id).is_some_and(|node| {
            node.state != BranchState::Retired && node.dirty_gen != scanned_gen
        });
        if needs_rerun {
            self.metrics.reruns = self.metrics.reruns.saturating_add(1);
            if let Some(node) = self.nodes.get_mut(&node_id) {
                node.state = BranchState::Dirty;
                node.pending = PendingState::Queued;
            }
            self.dirty_queue.push_back(node_id);
            self.metrics.queue_high_water =
                self.metrics.queue_high_water.max(self.dirty_queue.len());
            self.record_transition();
        }
    }

    pub(super) fn insert_node(&mut self, spec: NewNode) -> NodeId {
        let id = NodeId(self.next_node_id);
        if let Some(next_id) = self.bump_counter(self.next_node_id, "node id") {
            self.next_node_id = next_id;
        }
        let generation = self.next_generation;
        if let Some(next_gen) = self.bump_counter(self.next_generation, "node generation") {
            self.next_generation = next_gen;
        }
        self.nodes.insert(
            id,
            WatchNode {
                wd: spec.wd,
                parent: spec.parent,
                name: spec.name,
                rel: spec.rel,
                abs: spec.abs,
                identity: spec.identity,
                generation,
                state: BranchState::Registering,
                coverage: CoverageState::Pending,
                coverage_gen: 0,
                dirty_gen: 0,
                scanned_gen: 0,
                last_seen_epoch: spec.last_seen_epoch,
                pending: PendingState::Idle,
                frontier: BlockedFrontier::Clear,
                frontier_gen: 0,
                children: BTreeMap::new(),
            },
        );
        self.wd_to_node.insert(spec.wd, id);
        self.metrics.marks = self.wd_to_node.len();
        self.record_transition();
        id
    }

    pub(super) fn mark_dirty(&mut self, node_id: NodeId) {
        let Some(current_dirty) = self
            .nodes
            .get(&node_id)
            .and_then(|node| (node.state != BranchState::Retired).then_some(node.dirty_gen))
        else {
            return;
        };
        let Some(next_dirty) = self.bump_counter(current_dirty, "dirty generation") else {
            return;
        };
        let Some(node) = self.nodes.get_mut(&node_id) else {
            return;
        };
        node.dirty_gen = next_dirty;
        if matches!(
            node.state,
            BranchState::Registering | BranchState::Covered | BranchState::Blocked
        ) {
            node.state = BranchState::Dirty;
            self.metrics.transitions = self.metrics.transitions.saturating_add(1);
        }
        if node.pending == PendingState::Idle {
            node.pending = PendingState::Queued;
            self.dirty_queue.push_back(node_id);
            self.metrics.queue_high_water =
                self.metrics.queue_high_water.max(self.dirty_queue.len());
        }
    }

    pub(super) fn detach_from_parent(&mut self, node_id: NodeId) -> Option<NodeId> {
        let (parent_id, name) = self
            .nodes
            .get(&node_id)
            .map(|node| (node.parent, node.name.clone()))?;
        if let Some(pid) = parent_id
            && let Some(parent) = self.nodes.get_mut(&pid)
            && parent.children.get(&name) == Some(&node_id)
        {
            parent.children.remove(&name);
        }
        parent_id
    }

    pub(super) fn fail_fatal(&mut self, err: FilesError) {
        if self.sub_state != SubState::Fatal {
            self.sub_state = SubState::Fatal;
            self.sink.set_fatal(err);
        }
    }

    pub(super) const fn record_transition(&mut self) {
        self.metrics.transitions = self.metrics.transitions.saturating_add(1);
    }

    pub(super) fn record_scoped_denial(&mut self, denial: ScopedDenial) {
        if denial.is_typed_denial() {
            self.metrics.scoped_denials = self.metrics.scoped_denials.saturating_add(1);
            self.last_denial = Some(denial);
        }
    }
}
