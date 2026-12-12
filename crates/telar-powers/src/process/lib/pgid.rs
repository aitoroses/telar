use super::{ProcessError, WAIT_POLL_STEP, remaining_until};
use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, geteuid, kill_process_group, test_kill_process_group};
#[cfg(target_os = "linux")]
use std::path::Path;
use std::process;
#[cfg(not(target_os = "linux"))]
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub const PGID_TOKEN_ENV: &str = "TELAR_PROCESS_GROUP_TOKEN";
pub(super) const PGID_TERM_GRACE: Duration = Duration::from_millis(500);
const PGID_KILL_WAIT: Duration = Duration::from_secs(2);
static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessGroupHandle {
    pid: Pid,
    token: String,
}

impl ProcessGroupHandle {
    #[must_use]
    pub fn new(pgid: u32, token: String) -> Option<Self> {
        let group = i32::try_from(pgid).ok().and_then(Pid::from_raw)?;
        if token.is_empty()
            || token.contains('\0')
            || token.bytes().any(|b| b.is_ascii_whitespace())
        {
            return None;
        }
        Some(Self { pid: group, token })
    }

    #[must_use]
    pub fn pgid(&self) -> u32 {
        pid_to_u32(self.pid)
    }

    #[must_use]
    pub fn token(&self) -> &str {
        &self.token
    }

    pub(super) const fn pid(&self) -> Pid {
        self.pid
    }
}

pub(super) fn next_pgid_token() -> String {
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("telar-pg-{}-{nanos}-{seq}", process::id())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupProbe {
    Gone,
    OwnedAlive,
    Unrelated,
    Unverifiable(Errno),
}

fn pid_to_u32(pid: Pid) -> u32 {
    u32::try_from(pid.as_raw_nonzero().get()).unwrap_or(0)
}

fn unverifiable_err(pgid: Pid, errno: Errno) -> ProcessError {
    ProcessError::ProcessGroupNotExited {
        pgid: pid_to_u32(pgid),
        message: format!("failed to verify process group ownership ({errno})"),
    }
}

pub(super) fn signal_process_group(pgid: Pid, signal: Signal) {
    match kill_process_group(pgid, signal) {
        Ok(()) | Err(_) => {}
    }
}

fn wait_owned_gone_with<P>(pgid: Pid, deadline: Option<Instant>, probe: &mut P) -> GroupProbe
where
    P: FnMut(Pid) -> GroupProbe,
{
    let (_tx, rx) = mpsc::channel::<()>();
    loop {
        let status = probe(pgid);
        if status != GroupProbe::OwnedAlive {
            return status;
        }
        let rem = remaining_until(deadline);
        if rem.is_zero() {
            return GroupProbe::OwnedAlive;
        }
        match rx.recv_timeout(rem.min(WAIT_POLL_STEP)) {
            Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
    }
}

pub(super) fn reap_owned_process_group_with<P, S>(
    pgid: Pid,
    (term_grace, kill_wait): (Duration, Duration),
    mut probe: P,
    mut signal: S,
) -> Result<(), ProcessError>
where
    P: FnMut(Pid) -> GroupProbe,
    S: FnMut(Pid, Signal),
{
    match probe(pgid) {
        GroupProbe::Gone | GroupProbe::Unrelated => return Ok(()),
        GroupProbe::Unverifiable(errno) => return Err(unverifiable_err(pgid, errno)),
        GroupProbe::OwnedAlive => {}
    }
    if !term_grace.is_zero() {
        signal(pgid, Signal::TERM);
        match wait_owned_gone_with(pgid, Instant::now().checked_add(term_grace), &mut probe) {
            GroupProbe::Gone | GroupProbe::Unrelated => return Ok(()),
            GroupProbe::Unverifiable(errno) => return Err(unverifiable_err(pgid, errno)),
            GroupProbe::OwnedAlive => {}
        }
    }
    signal(pgid, Signal::KILL);
    match wait_owned_gone_with(pgid, Instant::now().checked_add(kill_wait), &mut probe) {
        GroupProbe::Gone | GroupProbe::Unrelated => Ok(()),
        GroupProbe::Unverifiable(errno) => Err(unverifiable_err(pgid, errno)),
        GroupProbe::OwnedAlive => Err(ProcessError::ProcessGroupNotExited {
            pgid: pid_to_u32(pgid),
            message: String::from("owned process group still alive after SIGKILL"),
        }),
    }
}

pub(super) fn reap_owned_process_group(
    group: Option<&ProcessGroupHandle>,
    term_grace: Duration,
) -> Result<(), ProcessError> {
    let Some(group) = group else {
        return Ok(());
    };
    reap_owned_process_group_with(
        group.pid,
        (term_grace, PGID_KILL_WAIT),
        |pid| probe_owned_process_group(pid, &group.token),
        signal_process_group,
    )
}

pub fn confirm_process_group_exited(handle: &ProcessGroupHandle) -> Result<(), ProcessError> {
    reap_owned_process_group(Some(handle), PGID_TERM_GRACE)
}

pub(super) fn parse_proc_stat_pgid(stat: &str) -> Option<(&str, u32)> {
    let (_, rest) = stat.rsplit_once(')')?;
    let mut fields = rest.split_ascii_whitespace();
    Some((fields.next()?, fields.nth(1)?.parse().ok()?))
}

pub(super) fn environ_has_token(bytes: &[u8], expected: &[u8]) -> bool {
    bytes.split(|&b| b == 0).any(|entry| entry == expected)
}

#[cfg(target_os = "linux")]
fn inspect_linux_member(proc_dir: &Path, my_uid: u32, expected: &[u8]) -> Option<bool> {
    use std::fs;
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::metadata(proc_dir) else {
        return None;
    };
    if meta.uid() != my_uid {
        return Some(false);
    }
    fs::read(proc_dir.join("environ"))
        .ok()
        .map(|bytes| environ_has_token(&bytes, expected))
}

#[cfg(target_os = "linux")]
fn scan_linux_proc_group(target_pgid: u32, my_uid: u32, expected: &[u8]) -> Option<GroupProbe> {
    use std::fs;
    let Ok(entries) = fs::read_dir("/proc") else {
        return Some(GroupProbe::Unverifiable(Errno::ACCESS));
    };
    let (mut unrelated, mut zombies, mut unverifiable) = (0_u32, 0_u32, false);
    for entry in entries.flatten() {
        if entry
            .file_name()
            .to_str()
            .is_none_or(|s| s.parse::<u32>().is_err())
        {
            continue;
        }
        let dir = entry.path();
        let Ok(stat) = fs::read_to_string(dir.join("stat")) else {
            continue;
        };
        let Some((state, pgrp)) = parse_proc_stat_pgid(&stat) else {
            continue;
        };
        if pgrp != target_pgid {
            continue;
        }
        if matches!(state, "Z" | "X" | "x") {
            zombies = zombies.saturating_add(1);
            continue;
        }
        match inspect_linux_member(&dir, my_uid, expected) {
            Some(true) => return Some(GroupProbe::OwnedAlive),
            Some(false) => unrelated = unrelated.saturating_add(1),
            None if dir.exists() => unverifiable = true,
            None => {}
        }
    }
    if unverifiable {
        Some(GroupProbe::Unverifiable(Errno::PERM))
    } else if unrelated > 0 {
        Some(GroupProbe::Unrelated)
    } else if zombies > 0 {
        Some(GroupProbe::Gone)
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn probe_owned_process_group(pgid: Pid, token: &str) -> GroupProbe {
    let (target_pgid, my_uid) = (pid_to_u32(pgid), geteuid().as_raw());
    let expected = format!("{PGID_TOKEN_ENV}={token}");
    for _ in 0..2 {
        if matches!(test_kill_process_group(pgid), Err(Errno::SRCH)) {
            return GroupProbe::Gone;
        }
        if let Some(found) = scan_linux_proc_group(target_pgid, my_uid, expected.as_bytes()) {
            return found;
        }
    }
    if matches!(test_kill_process_group(pgid), Err(Errno::SRCH)) {
        GroupProbe::Gone
    } else {
        GroupProbe::Unverifiable(Errno::AGAIN)
    }
}

#[cfg(not(target_os = "linux"))]
fn ps_pid_has_token(pid: u32, expected: &str) -> bool {
    #[expect(
        clippy::disallowed_methods,
        reason = "ProcessPower is the sole A3 process execution boundary"
    )]
    Command::new("/bin/ps")
        .args(["eww", "-p", &pid.to_string(), "-o", "command="])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_some_and(|out| {
            String::from_utf8_lossy(&out.stdout)
                .split_ascii_whitespace()
                .any(|tok| tok == expected)
        })
}

#[cfg(not(target_os = "linux"))]
fn probe_owned_process_group(pgid: Pid, token: &str) -> GroupProbe {
    if matches!(test_kill_process_group(pgid), Err(Errno::SRCH)) {
        return GroupProbe::Gone;
    }
    let (target_pgid, my_uid) = (pid_to_u32(pgid), geteuid().as_raw());
    let expected = format!("{PGID_TOKEN_ENV}={token}");
    #[expect(
        clippy::disallowed_methods,
        reason = "ProcessPower is the sole A3 process execution boundary"
    )]
    let Ok(out) = Command::new("/bin/ps")
        .args(["-ax", "-o", "pid=,pgid=,uid=,state="])
        .output()
    else {
        return GroupProbe::Unverifiable(Errno::ACCESS);
    };
    if !out.status.success() {
        return GroupProbe::Unverifiable(Errno::ACCESS);
    }
    let (mut unrelated, mut zombies) = (0_u32, 0_u32);
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut c = line.split_ascii_whitespace();
        let (Some(p), Some(g), Some(u), Some(s)) = (c.next(), c.next(), c.next(), c.next()) else {
            continue;
        };
        let (Ok(pid), Ok(pgrp), Ok(uid)) = (p.parse::<u32>(), g.parse::<u32>(), u.parse::<u32>())
        else {
            continue;
        };
        if pgrp != target_pgid {
            continue;
        }
        if s.starts_with('Z') {
            zombies = zombies.saturating_add(1);
        } else if uid == my_uid && ps_pid_has_token(pid, &expected) {
            return GroupProbe::OwnedAlive;
        } else {
            unrelated = unrelated.saturating_add(1);
        }
    }
    if unrelated > 0 {
        GroupProbe::Unrelated
    } else if zombies > 0 || matches!(test_kill_process_group(pgid), Err(Errno::SRCH)) {
        GroupProbe::Gone
    } else {
        GroupProbe::Unverifiable(Errno::AGAIN)
    }
}
