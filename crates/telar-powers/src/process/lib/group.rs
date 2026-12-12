use super::{WAIT_POLL_STEP, poll_pgid_gone, raw_pgid, remaining_until, wait_step};
use core::fmt;
use core::time::Duration;
use rustix::process::{Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use std::process::{Child, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError};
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
    inner: Arc<GroupInner>,
}

struct GroupInner {
    pgid: u32,
    child: Mutex<Option<Child>>,
    exit: OnceLock<GroupExit>,
}

impl fmt::Debug for LiveGroup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveGroup")
            .field("pgid", &self.inner.pgid)
            .finish_non_exhaustive()
    }
}

impl LiveGroup {
    pub(super) fn new(child: Child) -> Self {
        let inner = GroupInner {
            pgid: child.id(),
            child: Mutex::new(Some(child)),
            exit: OnceLock::new(),
        };
        Self {
            inner: Arc::new(inner),
        }
    }

    #[must_use]
    pub fn pgid(&self) -> u32 {
        self.inner.pgid
    }

    #[must_use]
    pub fn exit(&self) -> Option<GroupExit> {
        self.inner.exit.get().copied()
    }

    #[must_use]
    pub fn kill(&self) -> bool {
        let slot = match self.inner.child.try_lock() {
            Ok(slot) => slot,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        if slot.is_some() {
            signal_group(self.inner.pgid, Signal::KILL);
        }
        drop(slot);
        true
    }

    #[cfg(feature = "fixture")]
    pub fn while_reaping<T>(&self, hold: impl FnOnce() -> T) -> T {
        let slot = self.lock();
        let out = hold();
        drop(slot);
        out
    }

    fn lock(&self) -> MutexGuard<'_, Option<Child>> {
        self.inner
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn unreaped_pgid(&self) -> Option<u32> {
        self.lock().as_ref().map(|_| self.inner.pgid)
    }

    pub(super) fn leader_exited_unreaped(&self) -> Option<bool> {
        self.lock().as_ref().map(leader_exited)
    }

    pub(super) fn reap(&self) -> (GroupExit, Option<ExitStatus>) {
        let mut slot = self.lock();
        let Some(mut child) = slot.take() else {
            drop(slot);
            return (self.exit().unwrap_or(GroupExit::Unproven), None);
        };
        let pgid = self.inner.pgid;
        signal_group(pgid, Signal::TERM);
        let grace_end = Instant::now().checked_add(GROUP_TERM_GRACE);
        while !leader_exited(&child) && !remaining_until(grace_end).is_zero() {
            wait_step(remaining_until(grace_end).min(WAIT_POLL_STEP));
        }
        wait_step(remaining_until(grace_end));
        signal_group(pgid, Signal::KILL);
        let status = child.wait().ok();
        let gone = poll_pgid_gone(pgid, GROUP_EXIT_WAIT);
        let exit = if gone {
            GroupExit::Gone
        } else {
            GroupExit::Unproven
        };
        let exit = *self.inner.exit.get_or_init(|| exit);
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
