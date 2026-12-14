use super::super::cursor::{CursorItem, DirCursor, OpenCursor, ScopedDenial};
use super::super::{FileIdentity, FilesError};
use super::WatchSink;
use super::anchor::{
    ChildPinMode, PinMode, PinOutcome, PinnedDir, VerifyOutcome, allow_child_denial_fd, errno_io,
    is_permission_denied, is_searchable_fd, pin_dir_from_root, pin_direct_child,
    verify_node_anchor,
};
use super::backend::{InotifyBackend, PollOutcome};
use core::mem;
use rustix::fs::inotify::WatchFlags;
use rustix::io::Errno;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::{OsStr, OsString};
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
pub(super) enum RecheckPolicy {
    AllowOnce,
    NoRetry,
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
    pub(super) dirty_gen: u64,
    pub(super) scanned_gen: u64,
    pub(super) pending: PendingState,
    pub(super) frontier: BlockedFrontier,
    pub(super) children: BTreeMap<OsString, NodeId>,
}

enum ScanPhase {
    Listing { cursor: DirCursor },
    SweepingStale { stale: VecDeque<OsString> },
}

pub(super) struct ActiveScan {
    pub(super) node_id: NodeId,
    pub(super) generation: u64,
    pub(super) target_gen: u64,
    pub(super) prior_state: BranchState,
    pinned: PinnedDir,
    remaining_stale: BTreeSet<OsString>,
    saw_blocked: bool,
    phase: ScanPhase,
}

struct ScanStart {
    node_id: NodeId,
    generation: u64,
    target_gen: u64,
    prior_state: BranchState,
    remaining_stale: BTreeSet<OsString>,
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
}

struct ChildMeta<'a> {
    parent_id: NodeId,
    name: &'a OsStr,
    abs: &'a Path,
    rel: &'a Path,
    identity: FileIdentity,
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
        let pinned = match pin_dir_from_root(
            &self.canonical_root,
            &self.start_rel,
            &self.allow_denied,
            PinMode::StrictRoot,
        )? {
            PinOutcome::Pinned(pinned) => pinned,
            PinOutcome::Disappeared => {
                return Err(FilesError::NotFound {
                    path: self.start_rel.display().to_string(),
                });
            }
            PinOutcome::ScopedDenied(_) => {
                return Err(FilesError::Io {
                    message: String::from("watch root directory is not accessible"),
                });
            }
        };
        if !is_searchable_fd(pinned.as_fd()) {
            return Err(FilesError::Io {
                message: String::from("watch root directory is not searchable"),
            });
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
        });
        self.root_id = Some(root_id);
        self.mark_dirty(root_id);
        self.run_initial_cut()?;
        self.phase = InitPhase::Live;
        Ok(())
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
            if !self.has_pending_work() && !self.wait_for_events() {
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
        self.refill_active_scans()?;
        if budget == 0 {
            return Ok(());
        }
        let Some(mut scan) = self.active_scans.pop_front() else {
            return Ok(());
        };
        let keep = self.advance_scan(&mut scan, budget)?;
        if keep {
            self.active_scans.push_back(scan);
        }
        self.sync_cursor_metrics();
        Ok(())
    }

    fn sync_cursor_metrics(&mut self) {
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
            budget = budget.saturating_sub(1);
            self.retire_one(node_id, RetirePolicy::RemoveWatch);
        }
        self.sync_cursor_metrics();
        budget
    }

    pub(super) fn retire_one(&mut self, node_id: NodeId, policy: RetirePolicy) {
        let Some(mut node) = self.nodes.remove(&node_id) else {
            return;
        };
        node.state = BranchState::Retired;
        self.record_transition();
        self.active_scans.retain(|scan| scan.node_id != node_id);
        if self.wd_to_node.get(&node.wd) == Some(&node_id) {
            self.wd_to_node.remove(&node.wd);
            if policy == RetirePolicy::RemoveWatch {
                self.remove_and_quarantine(node.wd);
            }
        }
        for (_, child_id) in node.children {
            self.retire_queue.push_back(child_id);
        }
    }

    pub(super) fn remove_and_quarantine(&mut self, wd: i32) {
        let count = self.quarantined_wds.entry(wd).or_insert(0);
        *count = count.saturating_add(1);
        match self.backend.remove_watch(wd) {
            Ok(()) | Err(Errno::INVAL) => {}
            Err(err) => self.fail_fatal(errno_io(err)),
        }
    }

    fn refill_active_scans(&mut self) -> Result<(), FilesError> {
        while self.active_scans.len() < MAX_ACTIVE_CURSORS {
            let Some(node_id) = self.pop_next_dirty() else {
                break;
            };
            self.start_scan(node_id)?;
        }
        self.sync_cursor_metrics();
        Ok(())
    }

    fn pop_next_dirty(&mut self) -> Option<NodeId> {
        if self.phase == InitPhase::Initial {
            let pos = self
                .dirty_queue
                .iter()
                .position(|id| self.nodes.get(id).is_some_and(|node| node.scanned_gen == 0))?;
            return self.dirty_queue.remove(pos);
        }
        self.dirty_queue.pop_front()
    }

    fn start_scan(&mut self, node_id: NodeId) -> Result<(), FilesError> {
        let Some((identity, start)) = self.nodes.get_mut(&node_id).map(|node| {
            let prior_state = node.state;
            node.pending = PendingState::Scanning;
            node.state = BranchState::Enumerating;
            (
                node.identity,
                ScanStart {
                    node_id,
                    generation: node.generation,
                    target_gen: node.dirty_gen,
                    prior_state,
                    remaining_stale: node.children.keys().cloned().collect(),
                    abs: node.abs.clone(),
                    rel: node.rel.clone(),
                },
            )
        }) else {
            return Ok(());
        };
        self.record_transition();
        match verify_node_anchor(
            &self.canonical_root,
            &start.rel,
            identity,
            &self.allow_denied,
        )? {
            VerifyOutcome::Matched(pinned) => self.begin_pinned_scan(pinned, start),
            VerifyOutcome::ReplacedOrGone => self.handle_vanished_scan_node(node_id),
            VerifyOutcome::ScopedDenied(denial) => {
                self.record_scoped_denial(denial);
                self.mark_node_blocked(node_id, start.target_gen);
                Ok(())
            }
        }
    }

    fn begin_pinned_scan(&mut self, pinned: PinnedDir, start: ScanStart) -> Result<(), FilesError> {
        if !is_searchable_fd(pinned.as_fd()) {
            if (self.allow_denied)(&start.rel) {
                self.mark_node_blocked(start.node_id, start.target_gen);
                return Ok(());
            }
            return Err(FilesError::Io {
                message: String::from("watched directory is not searchable"),
            });
        }
        let read_path = pinned.proc_fd_path();
        match DirCursor::open_from(&read_path, start.abs, start.rel, &self.allow_denied)? {
            OpenCursor::Ready(cursor) => {
                self.active_scans.push_back(ActiveScan {
                    node_id: start.node_id,
                    generation: start.generation,
                    target_gen: start.target_gen,
                    prior_state: start.prior_state,
                    pinned,
                    remaining_stale: start.remaining_stale,
                    saw_blocked: false,
                    phase: ScanPhase::Listing { cursor },
                });
                Ok(())
            }
            OpenCursor::Disappeared => self.handle_vanished_scan_node(start.node_id),
            OpenCursor::ScopedDenied(denial) => {
                self.record_scoped_denial(denial);
                self.mark_node_blocked(start.node_id, start.target_gen);
                Ok(())
            }
        }
    }

    fn handle_vanished_scan_node(&mut self, node_id: NodeId) -> Result<(), FilesError> {
        if self.root_id == Some(node_id) {
            return Err(FilesError::Io {
                message: String::from("watched root directory disappeared or was replaced"),
            });
        }
        let parent_id = self.detach_from_parent(node_id);
        self.retire_one(node_id, RetirePolicy::RemoveWatch);
        if let Some(pid) = parent_id {
            self.mark_dirty(pid);
        }
        Ok(())
    }

    fn mark_node_blocked(&mut self, node_id: NodeId, target_gen: u64) {
        self.metrics.scoped_denials = self.metrics.scoped_denials.saturating_add(1);
        let parent_id = self.nodes.get_mut(&node_id).map(|node| {
            node.state = BranchState::Blocked;
            node.scanned_gen = target_gen;
            node.pending = PendingState::Idle;
            node.parent
        });
        self.record_transition();
        if let Some(Some(pid)) = parent_id
            && let Some(parent) = self.nodes.get_mut(&pid)
        {
            parent.frontier = BlockedFrontier::HasBlockedChildren;
        }
        self.requeue_if_dirty_again(node_id, target_gen);
    }

    fn advance_scan(
        &mut self,
        scan: &mut ActiveScan,
        mut budget: usize,
    ) -> Result<bool, FilesError> {
        let alive = self
            .nodes
            .get(&scan.node_id)
            .is_some_and(|node| node.generation == scan.generation);
        if !alive {
            return Ok(false);
        }
        while budget > 0 {
            budget = budget.saturating_sub(1);
            if !self.advance_scan_once(scan)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn advance_scan_once(&mut self, scan: &mut ActiveScan) -> Result<bool, FilesError> {
        match &mut scan.phase {
            ScanPhase::Listing { cursor } => {
                let item = cursor.next_item(&self.allow_denied)?;
                self.advance_listing_item(scan, item)
            }
            ScanPhase::SweepingStale { stale } => {
                let Some(name) = stale.pop_front() else {
                    self.finish_scan(scan);
                    return Ok(false);
                };
                self.retire_stale_child(scan.node_id, &name);
                Ok(true)
            }
        }
    }

    fn advance_listing_item(
        &mut self,
        scan: &mut ActiveScan,
        item: Option<CursorItem>,
    ) -> Result<bool, FilesError> {
        let Some(item) = item else {
            if scan.saw_blocked || scan.remaining_stale.is_empty() {
                self.finish_scan(scan);
                return Ok(false);
            }
            let stale = mem::take(&mut scan.remaining_stale).into_iter().collect();
            scan.phase = ScanPhase::SweepingStale { stale };
            return Ok(true);
        };
        self.metrics.entries_scanned = self.metrics.entries_scanned.saturating_add(1);
        self.handle_cursor_item(scan, item)?;
        Ok(true)
    }

    fn handle_cursor_item(
        &mut self,
        scan: &mut ActiveScan,
        item: CursorItem,
    ) -> Result<(), FilesError> {
        match item {
            CursorItem::File { .. } | CursorItem::Disappeared | CursorItem::SkippedSymlink => {
                Ok(())
            }
            CursorItem::ScopedDenied(denial) => {
                scan.saw_blocked = true;
                self.record_scoped_denial(denial);
                Ok(())
            }
            CursorItem::Dir {
                abs,
                rel,
                name,
                identity,
            } => {
                scan.remaining_stale.remove(&name);
                let meta = ChildMeta {
                    parent_id: scan.node_id,
                    name: &name,
                    abs: &abs,
                    rel: &rel,
                    identity,
                };
                self.reconcile_child(scan, &meta)
            }
        }
    }

    fn reconcile_child(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
    ) -> Result<(), FilesError> {
        let existing = self
            .nodes
            .get(&meta.parent_id)
            .and_then(|parent| parent.children.get(meta.name).copied());
        if let Some(child_id) = existing {
            let same_identity = self
                .nodes
                .get(&child_id)
                .is_some_and(|child| child.identity == meta.identity);
            if same_identity {
                return Ok(());
            }
            if let Some(parent) = self.nodes.get_mut(&meta.parent_id) {
                parent.children.remove(meta.name);
            }
            self.retire_one(child_id, RetirePolicy::RemoveWatch);
        }
        self.register_child(scan, meta, RecheckPolicy::AllowOnce)
    }

    fn register_child(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
        recheck: RecheckPolicy,
    ) -> Result<(), FilesError> {
        let parent_rel = self
            .nodes
            .get(&meta.parent_id)
            .map_or_default(|n| n.rel.clone());
        let child_mode = match self.phase {
            InitPhase::Initial => ChildPinMode::Strict,
            InitPhase::Live => ChildPinMode::Live,
        };
        let outcome = pin_direct_child(
            scan.pinned.as_fd(),
            &parent_rel,
            meta.name,
            &self.allow_denied,
            child_mode,
        )?;
        match outcome {
            PinOutcome::Disappeared => Ok(()),
            PinOutcome::ScopedDenied(denial) => {
                if recheck == RecheckPolicy::AllowOnce {
                    return self.register_child(scan, meta, RecheckPolicy::NoRetry);
                }
                scan.saw_blocked = true;
                self.record_scoped_denial(denial);
                Ok(())
            }
            PinOutcome::Pinned(pinned) => {
                self.attach_pinned_child(scan, meta, &parent_rel, &pinned)
            }
        }
    }

    fn attach_pinned_child(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
        parent_rel: &Path,
        pinned: &PinnedDir,
    ) -> Result<(), FilesError> {
        let wd = match self
            .backend
            .add_watch(&pinned.proc_fd_path(), dir_watch_flags())
        {
            Ok(wd) => wd,
            Err(Errno::NOENT) => return Ok(()),
            Err(err)
                if is_permission_denied(err)
                    && allow_child_denial_fd(
                        scan.pinned.as_fd(),
                        parent_rel,
                        meta.name,
                        &self.allow_denied,
                    ) =>
            {
                scan.saw_blocked = true;
                self.metrics.scoped_denials = self.metrics.scoped_denials.saturating_add(1);
                return Ok(());
            }
            Err(err) => return Err(errno_io(err)),
        };
        self.resolve_wd_ownership(wd, meta.rel)?;
        let searchable = is_searchable_fd(pinned.as_fd());
        if !searchable && !(self.allow_denied)(meta.rel) {
            self.remove_and_quarantine(wd);
            return Err(FilesError::Io {
                message: String::from("watched child directory is not searchable"),
            });
        }
        let child_id = self.insert_node(NewNode {
            wd,
            parent: Some(meta.parent_id),
            name: meta.name.to_os_string(),
            rel: meta.rel.to_path_buf(),
            abs: meta.abs.to_path_buf(),
            identity: pinned.identity(),
        });
        if let Some(parent) = self.nodes.get_mut(&meta.parent_id) {
            parent.children.insert(meta.name.to_os_string(), child_id);
        }
        if searchable {
            self.mark_dirty(child_id);
        } else {
            self.mark_node_blocked(child_id, 0);
        }
        Ok(())
    }

    fn resolve_wd_ownership(&mut self, wd: i32, new_rel: &Path) -> Result<(), FilesError> {
        let Some(&old_id) = self.wd_to_node.get(&wd) else {
            return Ok(());
        };
        let Some((old_rel, old_identity)) = self
            .nodes
            .get(&old_id)
            .map(|node| (node.rel.clone(), node.identity))
        else {
            self.wd_to_node.remove(&wd);
            return Ok(());
        };
        if old_rel == new_rel {
            return Ok(());
        }
        match verify_node_anchor(
            &self.canonical_root,
            &old_rel,
            old_identity,
            &self.allow_denied,
        )? {
            VerifyOutcome::ReplacedOrGone => {
                let _ = self.detach_from_parent(old_id);
                self.retire_one(old_id, RetirePolicy::KeepWatch);
                Ok(())
            }
            VerifyOutcome::Matched(_) | VerifyOutcome::ScopedDenied(_) => Err(FilesError::Io {
                message: String::from("ambiguous directory watch ownership"),
            }),
        }
    }

    fn retire_stale_child(&mut self, parent_id: NodeId, name: &OsStr) {
        let child_id = self
            .nodes
            .get_mut(&parent_id)
            .and_then(|parent| parent.children.remove(name));
        if let Some(id) = child_id {
            self.retire_one(id, RetirePolicy::RemoveWatch);
        }
    }

    fn finish_scan(&mut self, scan: &ActiveScan) {
        let new_state = if scan.saw_blocked {
            BranchState::Blocked
        } else {
            BranchState::Covered
        };
        let new_frontier = if scan.saw_blocked {
            BlockedFrontier::HasBlockedChildren
        } else {
            BlockedFrontier::Clear
        };
        let mut emit_post_attach = false;
        if let Some(node) = self.nodes.get_mut(&scan.node_id) {
            let was_new_or_blocked = node.scanned_gen == 0
                || matches!(
                    scan.prior_state,
                    BranchState::Registering | BranchState::Enumerating | BranchState::Blocked
                );
            node.state = new_state;
            node.frontier = new_frontier;
            node.scanned_gen = scan.target_gen;
            node.pending = PendingState::Idle;
            if self.phase == InitPhase::Live
                && new_state == BranchState::Covered
                && was_new_or_blocked
            {
                emit_post_attach = true;
            }
        }
        self.record_transition();
        self.requeue_if_dirty_again(scan.node_id, scan.target_gen);
        if emit_post_attach {
            self.sink.wake_dir();
        }
    }

    fn requeue_if_dirty_again(&mut self, node_id: NodeId, scanned_gen: u64) {
        let needs_rerun = self
            .nodes
            .get(&node_id)
            .is_some_and(|node| node.dirty_gen != scanned_gen);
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
        self.next_node_id = self.next_node_id.saturating_add(1);
        let generation = self.next_generation;
        self.next_generation = self.next_generation.saturating_add(1);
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
                dirty_gen: 0,
                scanned_gen: 0,
                pending: PendingState::Idle,
                frontier: BlockedFrontier::Clear,
                children: BTreeMap::new(),
            },
        );
        self.wd_to_node.insert(spec.wd, id);
        self.metrics.marks = self.wd_to_node.len();
        self.record_transition();
        id
    }

    pub(super) fn mark_dirty(&mut self, node_id: NodeId) {
        let Some(node) = self.nodes.get_mut(&node_id) else {
            return;
        };
        node.dirty_gen = node.dirty_gen.saturating_add(1);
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
