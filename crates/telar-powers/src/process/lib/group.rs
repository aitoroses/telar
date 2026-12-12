use super::{WAIT_POLL_STEP, poll_pgid_gone, raw_pgid, remaining_until, wait_step};
use core::fmt;
use core::time::Duration;
use rustix::process::{Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

const GROUP_TERM_GRACE: Duration = Duration::from_millis(20);
const GROUP_EXIT_WAIT: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupExit {
    Gone,
    Unproven,
}

#[derive(Clone)]
pub struct LiveGroup {
    slot: Arc<Mutex<GroupSlot>>,
}

struct GroupSlot {
    pgid: u32,
    child: Option<Child>,
    exit: Option<GroupExit>,
}

impl fmt::Debug for LiveGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveGroup")
            .field("pgid", &self.pgid())
            .finish_non_exhaustive()
    }
}

impl LiveGroup {
    pub(super) fn new(child: Child) -> Self {
        let slot = GroupSlot {
            pgid: child.id(),
            child: Some(child),
            exit: None,
        };
        Self {
            slot: Arc::new(Mutex::new(slot)),
        }
    }

    fn slot(&self) -> MutexGuard<'_, GroupSlot> {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub fn pgid(&self) -> u32 {
        self.slot().pgid
    }

    #[must_use]
    pub fn exit(&self) -> Option<GroupExit> {
        self.slot().exit
    }

    #[must_use]
    pub fn teardown(&self) -> GroupExit {
        self.reap().0
    }

    pub(super) fn unreaped_pgid(&self) -> Option<u32> {
        let slot = self.slot();
        slot.child.as_ref().map(|_| slot.pgid)
    }

    pub(super) fn leader_exited_unreaped(&self) -> Option<bool> {
        self.slot().child.as_ref().map(leader_exited)
    }

    pub(super) fn reap(&self) -> (GroupExit, Option<ExitStatus>) {
        let mut slot = self.slot();
        let pgid = slot.pgid;
        let Some(mut child) = slot.child.take() else {
            return (slot.exit.unwrap_or(GroupExit::Unproven), None);
        };
        signal_group(pgid, Signal::TERM);
        let grace_end = Instant::now().checked_add(GROUP_TERM_GRACE);
        while !leader_exited(&child) && !remaining_until(grace_end).is_zero() {
            wait_step(remaining_until(grace_end).min(WAIT_POLL_STEP));
        }
        wait_step(remaining_until(grace_end));
        signal_group(pgid, Signal::KILL);
        let status = child.wait().ok();
        let exit = if poll_pgid_gone(pgid, GROUP_EXIT_WAIT) {
            GroupExit::Gone
        } else {
            GroupExit::Unproven
        };
        slot.exit = Some(exit);
        drop(slot);
        (exit, status)
    }
}

fn leader_exited(child: &Child) -> bool {
    let Some(pid) = raw_pgid(child.id()) else {
        return true;
    };
    let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    !matches!(waitid(WaitId::Pid(pid), opts), Ok(None))
}

fn signal_group(pgid: u32, sig: Signal) {
    if let Some(pid) = raw_pgid(pgid) {
        match kill_process_group(pid, sig) {
            Ok(()) | Err(_) => {}
        }
    }
}
