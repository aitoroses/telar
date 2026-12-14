use super::super::cursor::{CursorItem, ScopedDenial};
use super::super::{FileIdentity, FilesError};
use super::anchor::{
    ChildPinMode, PinOutcome, PinnedDir, SearchProbe, VerifyOutcome, classify_child_denial,
    errno_io, is_permission_denied, pin_direct_child, probe_searchable_fd, verify_node_anchor,
};
use super::backend::InotifyBackend;
use super::engine::{
    ActiveScan, BlockedFrontier, BranchState, CoverageState, Engine, InitPhase, NewNode, NodeId,
    PendingState, RetirePolicy, ScanBlockState, ScanPhase, dir_watch_flags,
};
use core::ops::Bound;
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq)]
enum WatchOrigin {
    NewlyInstalled,
    ExistingOwner,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PendingWatch {
    wd: i32,
    origin: WatchOrigin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildRecheck {
    Valid,
    SkipContinue,
    AbortScan,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecheckPolicy {
    AllowOnce,
    NoRetry,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScanStep {
    Continue,
    Finished,
}

struct ChildMeta<'a> {
    parent_id: NodeId,
    name: &'a OsStr,
    abs: &'a Path,
    rel: &'a Path,
    identity: FileIdentity,
}

impl<B: InotifyBackend, F: Fn(&Path) -> bool> Engine<B, F> {
    pub(super) fn advance_scan(
        &mut self,
        scan: &mut ActiveScan,
        mut budget: usize,
    ) -> Result<bool, FilesError> {
        let alive = self.nodes.get(&scan.node_id).is_some_and(|node| {
            node.generation == scan.generation && node.state != BranchState::Retired
        });
        if !alive {
            return Ok(false);
        }
        if !self.verify_scan_anchor(scan)? {
            return Ok(false);
        }
        while budget > 0 {
            budget = budget.saturating_sub(1);
            if self.advance_scan_once(scan)? == ScanStep::Finished {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn verify_scan_anchor(&mut self, scan: &ActiveScan) -> Result<bool, FilesError> {
        match verify_node_anchor(
            &self.canonical_root,
            &scan.rel,
            scan.identity,
            &self.allow_denied,
            self.live_node_pin_mode(scan.node_id),
        )? {
            VerifyOutcome::Matched(_) => Ok(true),
            VerifyOutcome::ReplacedOrGone => {
                self.handle_vanished_scan_node(scan.node_id)?;
                Ok(false)
            }
            VerifyOutcome::ScopedDenied(denial) => {
                self.publish_scoped_denial(scan.node_id, scan.generation, denial);
                self.abort_scan_blocked(scan.node_id, scan.generation, scan.target_gen);
                Ok(false)
            }
        }
    }

    fn advance_scan_once(&mut self, scan: &mut ActiveScan) -> Result<ScanStep, FilesError> {
        match &mut scan.phase {
            ScanPhase::Listing { cursor } => {
                let item = cursor.next_item(&self.allow_denied)?;
                self.advance_listing_item(scan, item)
            }
            ScanPhase::SweepingStale { after } => {
                if scan.block_state == ScanBlockState::SawBlocked {
                    self.finish_scan(scan)?;
                    return Ok(ScanStep::Finished);
                }
                let cursor_after = after.clone();
                let next_name = self.sweep_one_stale_child(scan, cursor_after.as_deref());
                if let Some(name) = next_name {
                    scan.phase = ScanPhase::SweepingStale { after: Some(name) };
                    Ok(ScanStep::Continue)
                } else {
                    self.finish_scan(scan)?;
                    Ok(ScanStep::Finished)
                }
            }
        }
    }

    fn advance_listing_item(
        &mut self,
        scan: &mut ActiveScan,
        item: Option<CursorItem>,
    ) -> Result<ScanStep, FilesError> {
        let Some(item) = item else {
            if scan.block_state == ScanBlockState::SawBlocked {
                self.finish_scan(scan)?;
                return Ok(ScanStep::Finished);
            }
            scan.phase = ScanPhase::SweepingStale { after: None };
            return Ok(ScanStep::Continue);
        };
        self.metrics.entries_scanned = self.metrics.entries_scanned.saturating_add(1);
        self.handle_cursor_item(scan, item)
    }

    fn sweep_one_stale_child(
        &mut self,
        scan: &ActiveScan,
        after: Option<&OsStr>,
    ) -> Option<OsString> {
        let next = self.nodes.get(&scan.node_id).and_then(|parent| {
            let mut iter = after.map_or_else(
                || parent.children.range::<OsStr, _>(..),
                |prev| {
                    parent
                        .children
                        .range::<OsStr, _>((Bound::Excluded(prev), Bound::Unbounded))
                },
            );
            iter.next()
                .map(|(name, &child_id)| (name.clone(), child_id))
        })?;
        let (name, child_id) = next;
        let stale = self
            .nodes
            .get(&child_id)
            .is_none_or(|child| child.last_seen_epoch != scan.scan_epoch);
        if stale {
            if let Some(parent) = self.nodes.get_mut(&scan.node_id) {
                parent.children.remove(&name);
            }
            self.schedule_retire(child_id, RetirePolicy::RemoveWatch);
        }
        Some(name)
    }

    fn handle_cursor_item(
        &mut self,
        scan: &mut ActiveScan,
        item: CursorItem,
    ) -> Result<ScanStep, FilesError> {
        match item {
            CursorItem::File { .. } | CursorItem::Disappeared | CursorItem::SkippedSymlink => {
                Ok(ScanStep::Continue)
            }
            CursorItem::ScopedDenied(denial) => {
                scan.block_state = ScanBlockState::SawBlocked;
                self.publish_scoped_denial(scan.node_id, scan.generation, denial);
                Ok(ScanStep::Continue)
            }
            CursorItem::Dir {
                abs,
                rel,
                name,
                identity,
            } => {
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

    fn touch_existing_child(
        &mut self,
        scan: &mut ActiveScan,
        child_id: NodeId,
        expected_identity: FileIdentity,
    ) -> bool {
        let Some(child) = self.nodes.get_mut(&child_id) else {
            return false;
        };
        if child.identity != expected_identity || child.state == BranchState::Retired {
            return false;
        }
        child.last_seen_epoch = scan.scan_epoch;
        let incomplete = child.coverage != CoverageState::Complete
            || child.frontier == BlockedFrontier::HasBlockedChildren;
        if incomplete {
            if scan.block_state == ScanBlockState::Clear {
                scan.block_state = ScanBlockState::SawIncompleteChild;
            }
            self.mark_dirty(child_id);
        }
        true
    }

    fn reconcile_child(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
    ) -> Result<ScanStep, FilesError> {
        let existing = self
            .nodes
            .get(&meta.parent_id)
            .and_then(|parent| parent.children.get(meta.name).copied());
        if let Some(child_id) = existing {
            if self.touch_existing_child(scan, child_id, meta.identity) {
                return Ok(ScanStep::Continue);
            }
            if let Some(parent) = self.nodes.get_mut(&meta.parent_id) {
                parent.children.remove(meta.name);
            }
            self.schedule_retire(child_id, RetirePolicy::RemoveWatch);
        }
        self.register_child(scan, meta, RecheckPolicy::AllowOnce)
    }

    fn register_child(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
        recheck: RecheckPolicy,
    ) -> Result<ScanStep, FilesError> {
        let child_mode = match self.phase {
            InitPhase::Initial => ChildPinMode::Strict,
            InitPhase::Live => ChildPinMode::Live,
        };
        let outcome = pin_direct_child(
            scan.pinned.as_fd(),
            &scan.rel,
            meta.name,
            &self.allow_denied,
            child_mode,
        )?;
        match outcome {
            PinOutcome::Disappeared => Ok(ScanStep::Continue),
            PinOutcome::ScopedDenied(denial) => {
                if recheck == RecheckPolicy::AllowOnce {
                    return self.register_child(scan, meta, RecheckPolicy::NoRetry);
                }
                scan.block_state = ScanBlockState::SawBlocked;
                self.publish_scoped_denial(scan.node_id, scan.generation, denial);
                Ok(ScanStep::Continue)
            }
            PinOutcome::Pinned(pinned) => self.attach_pinned_child(scan, meta, &pinned),
        }
    }

    fn attach_pinned_child(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
        pinned: &PinnedDir,
    ) -> Result<ScanStep, FilesError> {
        if !self.verify_scan_anchor(scan)? {
            return Ok(ScanStep::Finished);
        }
        let Some(wd) = self.install_child_watch(scan, meta, pinned)? else {
            return Ok(ScanStep::Continue);
        };
        let pending = PendingWatch {
            wd,
            origin: if self.wd_to_node.contains_key(&wd) {
                WatchOrigin::ExistingOwner
            } else {
                WatchOrigin::NewlyInstalled
            },
        };
        match self.revalidate_child_after_watch(scan, meta, pinned, pending)? {
            ChildRecheck::Valid => {}
            ChildRecheck::SkipContinue => return Ok(ScanStep::Continue),
            ChildRecheck::AbortScan => return Ok(ScanStep::Finished),
        }
        self.resolve_wd_ownership(wd, meta.rel, pinned.identity())?;
        self.commit_child_node(scan, meta, pinned, wd)
    }

    fn revalidate_child_after_watch(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
        pinned: &PinnedDir,
        pending: PendingWatch,
    ) -> Result<ChildRecheck, FilesError> {
        let final_mode = match self.phase {
            InitPhase::Initial => ChildPinMode::Strict,
            InitPhase::Live => ChildPinMode::Live,
        };
        let verified = match verify_node_anchor(
            &self.canonical_root,
            meta.rel,
            pinned.identity(),
            &self.allow_denied,
            final_mode,
        ) {
            Ok(outcome) => outcome,
            Err(err) => {
                self.unwind_watch_if_new(pending);
                return Err(err);
            }
        };
        match verified {
            VerifyOutcome::Matched(_) => Ok(ChildRecheck::Valid),
            VerifyOutcome::ReplacedOrGone => {
                self.unwind_watch_if_new(pending);
                if !self.verify_scan_anchor(scan)? {
                    return Ok(ChildRecheck::AbortScan);
                }
                self.mark_dirty(scan.node_id);
                Ok(ChildRecheck::SkipContinue)
            }
            VerifyOutcome::ScopedDenied(denial) => {
                self.unwind_watch_if_new(pending);
                scan.block_state = ScanBlockState::SawBlocked;
                self.publish_scoped_denial(scan.node_id, scan.generation, denial);
                Ok(ChildRecheck::SkipContinue)
            }
        }
    }

    fn unwind_watch_if_new(&mut self, pending: PendingWatch) {
        if pending.origin == WatchOrigin::NewlyInstalled {
            self.remove_and_quarantine(pending.wd);
        }
    }

    fn install_child_watch(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
        pinned: &PinnedDir,
    ) -> Result<Option<i32>, FilesError> {
        match self
            .backend
            .add_watch(&pinned.proc_fd_path(), dir_watch_flags())
        {
            Ok(wd) => Ok(Some(wd)),
            Err(Errno::NOENT) => Ok(None),
            Err(err) if is_permission_denied(err) => match classify_child_denial(
                scan.pinned.as_fd(),
                &scan.rel,
                meta.name,
                err,
                &self.allow_denied,
            )? {
                PinOutcome::ScopedDenied(denial) => {
                    scan.block_state = ScanBlockState::SawBlocked;
                    self.publish_scoped_denial(scan.node_id, scan.generation, denial);
                    Ok(None)
                }
                PinOutcome::Disappeared => Ok(None),
                PinOutcome::Pinned(_) => Err(errno_io(err)),
            },
            Err(err) => Err(errno_io(err)),
        }
    }

    fn commit_child_node(
        &mut self,
        scan: &mut ActiveScan,
        meta: &ChildMeta<'_>,
        pinned: &PinnedDir,
        wd: i32,
    ) -> Result<ScanStep, FilesError> {
        let probe = match probe_searchable_fd(pinned.as_fd(), meta.rel, &self.allow_denied) {
            Ok(probe) => probe,
            Err(err) => {
                if !self.wd_to_node.contains_key(&wd) {
                    self.remove_and_quarantine(wd);
                }
                return Err(err);
            }
        };
        if matches!(probe, SearchProbe::Disappeared) {
            if !self.wd_to_node.contains_key(&wd) {
                self.remove_and_quarantine(wd);
            }
            return Ok(ScanStep::Continue);
        }
        let child_id = self.insert_node(NewNode {
            wd,
            parent: Some(meta.parent_id),
            name: meta.name.to_os_string(),
            rel: meta.rel.to_path_buf(),
            abs: meta.abs.to_path_buf(),
            identity: pinned.identity(),
            last_seen_epoch: scan.scan_epoch,
        });
        let child_gen = self.nodes.get(&child_id).map_or(0, |node| node.generation);
        if let Some(parent) = self.nodes.get_mut(&meta.parent_id) {
            parent.children.insert(meta.name.to_os_string(), child_id);
        }
        match probe {
            SearchProbe::Searchable => self.mark_dirty(child_id),
            SearchProbe::ScopedDenied(denial) => {
                if scan.block_state == ScanBlockState::Clear {
                    scan.block_state = ScanBlockState::SawIncompleteChild;
                }
                self.publish_scoped_denial(child_id, child_gen, denial);
                self.abort_scan_blocked(child_id, child_gen, 0);
            }
            SearchProbe::Disappeared => {}
        }
        Ok(ScanStep::Continue)
    }

    fn resolve_wd_ownership(
        &mut self,
        wd: i32,
        new_rel: &Path,
        new_identity: FileIdentity,
    ) -> Result<(), FilesError> {
        let Some(&old_id) = self.wd_to_node.get(&wd) else {
            return Ok(());
        };
        let Some((old_rel, old_identity, old_parent)) = self
            .nodes
            .get(&old_id)
            .map(|node| (node.rel.clone(), node.identity, node.parent))
        else {
            self.wd_to_node.remove(&wd);
            return Ok(());
        };
        if old_rel == new_rel {
            return Ok(());
        }
        if self.root_id == Some(old_id) || old_identity != new_identity {
            return Err(FilesError::Io {
                message: String::from("ambiguous directory watch ownership"),
            });
        }
        match verify_node_anchor(
            &self.canonical_root,
            &old_rel,
            old_identity,
            &self.allow_denied,
            self.live_node_pin_mode(old_id),
        )? {
            VerifyOutcome::ReplacedOrGone => {
                let _ = self.detach_from_parent(old_id);
                self.schedule_retire(old_id, RetirePolicy::KeepWatch);
                Ok(())
            }
            VerifyOutcome::ScopedDenied(denial) => {
                self.retire_moved_owner_after_denial(old_id, old_parent, denial);
                Ok(())
            }
            VerifyOutcome::Matched(_) => Err(FilesError::Io {
                message: String::from("ambiguous directory watch ownership"),
            }),
        }
    }

    fn retire_moved_owner_after_denial(
        &mut self,
        old_id: NodeId,
        old_parent: Option<NodeId>,
        denial: ScopedDenial,
    ) {
        let _ = self.detach_from_parent(old_id);
        self.schedule_retire(old_id, RetirePolicy::KeepWatch);
        if let Some(pid) = old_parent
            && let Some(pgen) = self.nodes.get(&pid).map(|node| node.generation)
        {
            self.publish_scoped_denial(pid, pgen, denial);
            if let Some(parent) = self.nodes.get_mut(&pid)
                && parent.generation == pgen
                && parent.pending == PendingState::Idle
                && parent.state != BranchState::Retired
            {
                parent.state = BranchState::Blocked;
            }
        }
    }

    fn finish_scan(&mut self, scan: &ActiveScan) -> Result<(), FilesError> {
        if !self.verify_scan_anchor(scan)? {
            return Ok(());
        }
        let Some((parent_id, saw_blocked, keep_descendant_frontier, emit_post_attach)) =
            self.nodes.get_mut(&scan.node_id).and_then(|node| {
                if node.generation != scan.generation || node.state == BranchState::Retired {
                    return None;
                }
                let was_incomplete = node.coverage != CoverageState::Complete;
                let coverage_updated = node.coverage_gen != scan.start_coverage_gen;
                let saw_blocked =
                    scan.block_state == ScanBlockState::SawBlocked || coverage_updated;
                let frontier_updated = node.frontier_gen != scan.start_frontier_gen;
                let keep_descendant = scan.block_state == ScanBlockState::SawIncompleteChild
                    || frontier_updated
                    || (saw_blocked && node.frontier == BlockedFrontier::HasBlockedChildren);
                node.state = if saw_blocked {
                    BranchState::Blocked
                } else {
                    BranchState::Covered
                };
                node.coverage = if saw_blocked {
                    CoverageState::Blocked
                } else {
                    CoverageState::Complete
                };
                node.frontier = if keep_descendant {
                    BlockedFrontier::HasBlockedChildren
                } else {
                    BlockedFrontier::Clear
                };
                node.scanned_gen = scan.target_gen;
                node.pending = PendingState::Idle;
                let emit = self.phase == InitPhase::Live && !saw_blocked && was_incomplete;
                Some((node.parent, saw_blocked, keep_descendant, emit))
            })
        else {
            return Ok(());
        };
        self.record_transition();
        if saw_blocked || keep_descendant_frontier {
            self.propagate_blocked_frontier(parent_id);
        }
        self.requeue_if_dirty_again(scan.node_id, scan.target_gen);
        if emit_post_attach {
            self.sink.wake_dir();
        }
        Ok(())
    }
}
