use super::super::FilesError;
use super::anchor::{ChildPinMode, VerifyOutcome, errno_io, verify_node_anchor};
use super::backend::{InotifyBackend, RawInotifyEvent};
use super::engine::{
    BranchState, EVENT_BUDGET, Engine, InitPhase, NodeId, PendingState, RetirePolicy, SubState,
};
use rustix::fs::inotify::ReadFlags;
use std::path::Path;

const STRUCTURAL_INBOUND: ReadFlags = ReadFlags::CREATE.union(ReadFlags::MOVED_TO);
const STRUCTURAL_OUTBOUND: ReadFlags = ReadFlags::DELETE.union(ReadFlags::MOVED_FROM);
const DIR_WAKE_FLAGS: ReadFlags = ReadFlags::CREATE
    .union(ReadFlags::DELETE)
    .union(ReadFlags::DELETE_SELF)
    .union(ReadFlags::MODIFY)
    .union(ReadFlags::MOVE_SELF)
    .union(ReadFlags::MOVED_FROM)
    .union(ReadFlags::MOVED_TO)
    .union(ReadFlags::ATTRIB);

impl<B: InotifyBackend, F: Fn(&Path) -> bool> Engine<B, F> {
    pub(super) fn drain_events_bounded(&mut self) -> Result<(), FilesError> {
        for _ in 0..EVENT_BUDGET {
            let ev = match self.backend.try_read_event() {
                Ok(Some(ev)) => ev,
                Ok(None) => break,
                Err(err) => return Err(errno_io(err)),
            };
            self.metrics.events_ingested = self.metrics.events_ingested.saturating_add(1);
            self.handle_raw_event(&ev)?;
            if self.sub_state == SubState::Fatal {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn handle_raw_event(&mut self, ev: &RawInotifyEvent) -> Result<(), FilesError> {
        if ev.flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            return Err(FilesError::Io {
                message: String::from("inotify event queue overflow"),
            });
        }
        if ev.flags.contains(ReadFlags::UNMOUNT) {
            return Err(FilesError::Io {
                message: String::from("watched filesystem unmounted"),
            });
        }
        if ev.flags.contains(ReadFlags::IGNORED) {
            return self.handle_ignored(ev.wd);
        }
        let Some(&node_id) = self.wd_to_node.get(&ev.wd) else {
            return Ok(());
        };
        if ev.flags.contains(ReadFlags::DELETE_SELF) {
            return self.handle_self_delete(node_id, ev.wd);
        }
        if ev.flags.contains(ReadFlags::MOVE_SELF) {
            return self.handle_self_move(node_id);
        }
        self.handle_node_event(node_id, ev);
        Ok(())
    }

    fn handle_ignored(&mut self, wd: i32) -> Result<(), FilesError> {
        if let Some(count) = self.quarantined_wds.get_mut(&wd) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.quarantined_wds.remove(&wd);
            }
            return Ok(());
        }
        if self.wd_to_node.contains_key(&wd) {
            return Err(FilesError::Io {
                message: String::from("unexpected inotify watch removal"),
            });
        }
        Ok(())
    }

    fn handle_self_delete(&mut self, node_id: NodeId, wd: i32) -> Result<(), FilesError> {
        if self.root_id == Some(node_id) {
            return Err(FilesError::Io {
                message: String::from("watched root directory was removed"),
            });
        }
        let count = self.quarantined_wds.entry(wd).or_insert(0);
        *count = count.saturating_add(1);
        let parent_id = self.detach_from_parent(node_id);
        self.schedule_retire(node_id, RetirePolicy::KeepWatch);
        if let Some(pid) = parent_id {
            self.mark_dirty(pid);
        }
        if self.phase == InitPhase::Live {
            self.sink.wake_dir();
        }
        Ok(())
    }

    fn handle_self_move(&mut self, node_id: NodeId) -> Result<(), FilesError> {
        if self.root_id == Some(node_id) {
            return Err(FilesError::Io {
                message: String::from("watched root directory was moved"),
            });
        }
        let Some((rel, identity, generation)) = self
            .nodes
            .get(&node_id)
            .map(|node| (node.rel.clone(), node.identity, node.generation))
        else {
            return Ok(());
        };
        match verify_node_anchor(
            &self.canonical_root,
            &rel,
            identity,
            &self.allow_denied,
            ChildPinMode::Strict,
        )? {
            VerifyOutcome::Matched(_) => {
                self.mark_dirty(node_id);
            }
            VerifyOutcome::ScopedDenied(denial) => {
                self.publish_scoped_denial(node_id, generation, denial);
                if let Some(node) = self.nodes.get_mut(&node_id)
                    && node.generation == generation
                    && node.pending == PendingState::Idle
                    && node.state != BranchState::Retired
                {
                    node.state = BranchState::Blocked;
                }
            }
            VerifyOutcome::ReplacedOrGone => {
                let parent_id = self.detach_from_parent(node_id);
                self.schedule_retire(node_id, RetirePolicy::RemoveWatch);
                if let Some(pid) = parent_id {
                    self.mark_dirty(pid);
                }
            }
        }
        if self.phase == InitPhase::Live {
            self.sink.wake_dir();
        }
        Ok(())
    }

    fn handle_node_event(&mut self, node_id: NodeId, ev: &RawInotifyEvent) {
        let is_dir = ev.flags.contains(ReadFlags::ISDIR);
        let named_child = ev.name.as_deref().and_then(|name| {
            self.nodes
                .get(&node_id)
                .and_then(|node| node.children.get(name).copied())
        });
        if ev.flags.intersects(STRUCTURAL_OUTBOUND)
            && let Some(child_id) = named_child
        {
            if let Some(name) = ev.name.as_deref()
                && let Some(node) = self.nodes.get_mut(&node_id)
            {
                node.children.remove(name);
            }
            self.schedule_retire(child_id, RetirePolicy::RemoveWatch);
            self.mark_dirty(node_id);
        }
        if ev.flags.intersects(STRUCTURAL_INBOUND) && (is_dir || named_child.is_some()) {
            self.mark_dirty(node_id);
        }
        if ev.flags.contains(ReadFlags::ATTRIB) {
            if let Some(child_id) = named_child {
                self.mark_dirty(child_id);
            } else if ev.name.is_none() || is_dir {
                self.mark_dirty(node_id);
            }
        }
        if self.phase == InitPhase::Live {
            self.emit_event_wake(ev.flags);
        }
    }

    fn emit_event_wake(&self, flags: ReadFlags) {
        if flags.intersects(DIR_WAKE_FLAGS) {
            self.sink.wake_dir();
        } else if flags.contains(ReadFlags::CLOSE_WRITE) {
            self.sink.wake_close_write();
        }
    }
}
