use super::{
    CallDeadline, DEFAULT_CALL_TIMEOUT, ExitCode, ProcessError, WAIT_POLL_STEP,
    read_bounded_stderr, remaining_until, spawn_error, timeout_ms,
};
use core::sync::atomic::AtomicBool;
use core::time::Duration;
use rustix::io::{FdFlags, fcntl_setfd};
use signal_hook::consts::{SIGINT, SIGQUIT};
use signal_hook::flag;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

const MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
type PipeCapture = (Arc<Mutex<Vec<u8>>>, Receiver<()>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandRequest {
    executable: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    cwd: Option<PathBuf>,
    stdin: Option<String>,
    timeout: Duration,
    deadline: Option<CallDeadline>,
}

impl CommandRequest {
    #[must_use]
    pub fn new(executable: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            executable: executable.into(),
            args,
            env: Vec::new(),
            cwd: None,
            stdin: None,
            timeout: DEFAULT_CALL_TIMEOUT,
            deadline: None,
        }
    }

    #[must_use]
    pub fn with_env(mut self, env: Vec<(String, String)>) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: PathBuf) -> Self {
        self.cwd = Some(cwd);
        self
    }

    #[must_use]
    pub fn with_stdin(mut self, stdin: impl Into<String>) -> Self {
        self.stdin = Some(stdin.into());
        self
    }

    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub const fn with_deadline(mut self, deadline: CallDeadline) -> Self {
        self.deadline = Some(deadline);
        self
    }

    #[must_use]
    pub fn executable(&self) -> &str {
        &self.executable
    }

    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    exit_code: i32,
    stdout: String,
    stderr: String,
}

impl CommandOutput {
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        self.exit_code
    }

    #[must_use]
    pub fn stdout(&self) -> &str {
        &self.stdout
    }

    #[must_use]
    pub fn stderr(&self) -> &str {
        &self.stderr
    }
}

fn effective_wait_deadline(req: &CommandRequest) -> (Option<Instant>, u64) {
    let relative = Instant::now().checked_add(req.timeout);
    match (req.deadline, relative) {
        (Some(outer), Some(rel)) => match outer.instant() {
            Some(abs) if abs <= rel => (Some(abs), outer.timeout_ms()),
            Some(_) => (Some(rel), timeout_ms(req.timeout)),
            None => (None, outer.timeout_ms()),
        },
        (Some(outer), None) => (outer.instant(), outer.timeout_ms()),
        (None, rel) => (rel, timeout_ms(req.timeout)),
    }
}

pub(super) fn run_verified(req: &CommandRequest) -> Result<CommandOutput, ProcessError> {
    run_verified_with(req, || {})
}

fn run_verified_with(
    req: &CommandRequest,
    after_prepare: impl FnOnce(),
) -> Result<CommandOutput, ProcessError> {
    let mut cmd = prepare_one_shot(req);
    after_prepare();
    if let Some(outer) = req.deadline
        && outer.is_expired()
    {
        return Err(ProcessError::DeadlineExpiredBeforeSpawn {
            timeout_ms: outer.timeout_ms(),
        });
    }
    let mut child =
        crate::fd_exclusive(|| cmd.spawn()).map_err(|err| spawn_error(&req.executable, &err))?;
    let (deadline, timeout_ms_for_err) = effective_wait_deadline(req);
    if let Some(input) = req.stdin.as_deref()
        && let Some(mut pipe) = child.stdin.take()
    {
        let bytes = input.as_bytes().to_vec();
        thread::spawn(move || {
            drop(pipe.write_all(&bytes));
        });
    } else {
        drop(child.stdin.take());
    }
    let (stdout_buf, stdout_done) = start_reader(child.stdout.take(), MAX_STDOUT_BYTES);
    let (stderr_buf, stderr_done) = start_stderr_reader(child.stderr.take());
    let Some(exit_code) = wait_exit(&mut child, deadline) else {
        drop(child.kill());
        drop(child.wait());
        let stderr = take_utf8(&stderr_buf);
        return Err(ProcessError::TimedOut {
            timeout_ms: timeout_ms_for_err,
            stderr,
        });
    };
    drain_done(&stdout_done, deadline);
    drain_done(&stderr_done, deadline);
    Ok(CommandOutput {
        exit_code,
        stdout: take_utf8(&stdout_buf),
        stderr: take_utf8(&stderr_buf),
    })
}

fn spawn_inherited(req: &CommandRequest, stdin: Stdio) -> Result<Child, ProcessError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "ProcessPower is the sole A3 process execution boundary"
    )]
    let mut cmd = Command::new(&req.executable);
    cmd.args(&req.args)
        .stdin(stdin)
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    cmd.envs(req.env.iter().map(|(k, v)| (k, v)))
        .env_remove(super::PRIVATE_ENV);
    if let Some(cwd) = &req.cwd {
        cmd.current_dir(cwd);
    }
    crate::fd_exclusive(|| cmd.spawn()).map_err(|err| spawn_error(&req.executable, &err))
}

pub(super) fn pipe_inherited_verified(req: &CommandRequest) -> Result<ExitCode, ProcessError> {
    let mut child = spawn_inherited(req, Stdio::piped())?;
    if let (Some(input), Some(mut pipe)) = (req.stdin.as_deref(), child.stdin.take()) {
        drop(pipe.write_all(input.as_bytes()));
    }
    wait_exit_code(&mut child)
}

const fn io_error(message: String) -> ProcessError {
    ProcessError::Io {
        message,
        stderr: String::new(),
    }
}

fn wait_exit_code(child: &mut Child) -> Result<ExitCode, ProcessError> {
    wait_raw_code(child).map(ExitCode::from)
}

fn wait_raw_code(child: &mut Child) -> Result<u8, ProcessError> {
    let status = child.wait().map_err(|err| io_error(err.to_string()))?;
    Ok(status
        .code()
        .and_then(|c| u8::try_from(c).ok())
        .unwrap_or(1))
}

const GATE_FD_LIMIT: RawFd = 9;
const PERMISSION_DENIED_EXIT: u8 = 126;

#[cfg(not(target_os = "macos"))]
fn gate_script(fd: RawFd) -> String {
    format!(
        "read -r go <&{fd} || exit; trap 'printf x >&{fd}' EXIT; \
         {{ shopt -s execfail; }} 2>/dev/null; {{ exec \"$@\"; }} {fd}<&-; \
         rc=$?; trap - EXIT; printf x >&{fd}; exit \"$rc\""
    )
}

fn launch_error(req: &CommandRequest, code: u8) -> ProcessError {
    let executable = req.executable.clone();
    if code == PERMISSION_DENIED_EXIT {
        ProcessError::PermissionDenied { executable }
    } else {
        ProcessError::NotFound { executable }
    }
}

fn split_gate() -> Result<(OwnedFd, File), ProcessError> {
    let (a, b) = UnixStream::pair().map_err(|err| io_error(err.to_string()))?;
    let (gate, parent) = if a.as_raw_fd() < b.as_raw_fd() {
        (a, b)
    } else {
        (b, a)
    };
    let gate = OwnedFd::from(gate);
    if gate.as_raw_fd() > GATE_FD_LIMIT {
        let message = "no descriptor below 10 is free for the attach gate";
        return Err(io_error(String::from(message)));
    }
    fcntl_setfd(&gate, FdFlags::empty()).map_err(|err| io_error(err.to_string()))?;
    Ok((gate, File::from(OwnedFd::from(parent))))
}

#[cfg(target_os = "macos")]
fn gate_command(fd: RawFd, executable: &str) -> (String, Vec<String>) {
    let script = r#"use Fcntl qw(F_SETFD FD_CLOEXEC);
open my $gate, "+<&=", shift or die $!;
fcntl($gate, F_SETFD, FD_CLOEXEC) or die $!;
exit 1 unless <$gate> eq "go\n";
exec {$ARGV[0]} @ARGV or do {
    my $code = $!{ENOENT} ? 127 : 126;
    syswrite($gate, "x");
    exit $code;
};"#;
    (
        String::from("/usr/bin/perl"),
        vec![
            String::from("-f"),
            String::from("-e"),
            String::from(script),
            String::from("--"),
            fd.to_string(),
            executable.to_owned(),
        ],
    )
}

#[cfg(not(target_os = "macos"))]
fn gate_command(fd: RawFd, executable: &str) -> (String, Vec<String>) {
    let script = gate_script(fd);
    let args = ["-c", &script, "telar-attach-gate", executable].map(String::from);
    (String::from("/bin/sh"), args.into())
}

fn spawn_gated(req: &CommandRequest) -> Result<(Child, File), ProcessError> {
    let (gate, parent) = split_gate()?;
    let (executable, head) = gate_command(gate.as_raw_fd(), &req.executable);
    let gated = CommandRequest {
        executable,
        args: head.into_iter().chain(req.args.iter().cloned()).collect(),
        ..req.clone()
    };
    let child = spawn_inherited(&gated, Stdio::inherit());
    drop(gate);
    Ok((child?, parent))
}

pub(super) fn attach_inherited_verified(
    req: &CommandRequest,
    on_spawn: &mut dyn FnMut(u32) -> Result<(), String>,
) -> Result<ExitCode, ProcessError> {
    for sig in [SIGINT, SIGQUIT] {
        flag::register(sig, Arc::new(AtomicBool::new(false)))
            .map_err(|err| io_error(err.to_string()))?;
    }
    let (mut child, mut gate) = spawn_gated(req)?;
    let go = on_spawn(child.id()).and_then(|()| gate.write_all(b"go\n").map_err(|e| e.to_string()));
    if let Err(message) = go {
        drop(gate);
        drop(child.kill());
        drop(child.wait());
        return Err(io_error(message));
    }
    let exec_failed = io::copy(&mut gate, &mut io::sink());
    let code = wait_raw_code(&mut child)?;
    match exec_failed.map_err(|err| io_error(err.to_string()))? {
        0 => Ok(ExitCode::from(code)),
        _ => Err(launch_error(req, code)),
    }
}

fn prepare_one_shot(req: &CommandRequest) -> Command {
    #[expect(
        clippy::disallowed_methods,
        reason = "ProcessPower is the sole A3 process execution boundary"
    )]
    let mut cmd = Command::new(&req.executable);
    cmd.args(&req.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &req.env {
        cmd.env(k, v);
    }
    cmd.env_remove(super::PRIVATE_ENV);
    if let Some(cwd) = &req.cwd {
        cmd.current_dir(cwd);
    }
    cmd
}

fn start_reader<R: Read + Send + 'static>(pipe: Option<R>, limit: usize) -> PipeCapture {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    if let Some(mut reader) = pipe {
        let shared = Arc::clone(&buf);
        thread::spawn(move || {
            read_bounded(&mut reader, &shared, limit);
            match tx.send(()) {
                Ok(()) | Err(_) => {}
            }
        });
    } else {
        match tx.send(()) {
            Ok(()) | Err(_) => {}
        }
    }
    (buf, rx)
}

fn start_stderr_reader<R: Read + Send + 'static>(pipe: Option<R>) -> PipeCapture {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let (tx, rx) = mpsc::channel();
    if let Some(reader) = pipe {
        let shared = Arc::clone(&buf);
        thread::spawn(move || {
            read_bounded_stderr(reader, &shared);
            match tx.send(()) {
                Ok(()) | Err(_) => {}
            }
        });
    } else {
        match tx.send(()) {
            Ok(()) | Err(_) => {}
        }
    }
    (buf, rx)
}

fn read_bounded(pipe: &mut impl Read, shared: &Mutex<Vec<u8>>, limit: usize) {
    let mut chunk = [0_u8; 4096];
    while let Ok(n) = pipe.read(&mut chunk) {
        if n == 0 {
            return;
        }
        let Ok(mut guard) = shared.lock() else {
            return;
        };
        let rem = limit.saturating_sub(guard.len());
        if let Some(slice) = chunk.get(..n.min(rem)) {
            guard.extend_from_slice(slice);
        }
    }
}

#[cfg(target_os = "macos")]
fn exit_signal(child: &Child) -> Option<impl FnOnce(Duration) + use<>> {
    use kqueue::{EventFilter, FilterFlag, Watcher};

    let mut queue = Watcher::new().ok()?;
    let pid = i32::try_from(child.id()).ok()?;
    queue
        .add_pid(pid, EventFilter::EVFILT_PROC, FilterFlag::NOTE_EXIT)
        .ok()?;
    queue.watch().ok()?;
    Some(move |remaining| drop(queue.poll(Some(remaining))))
}

#[cfg(target_os = "linux")]
fn exit_signal(child: &Child) -> Option<impl FnOnce(Duration) + use<>> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::process::{Pid, PidfdFlags, pidfd_open};

    let fd = pidfd_open(Pid::from_child(child), PidfdFlags::empty()).ok()?;
    Some(move |remaining: Duration| {
        if let Ok(timeout) = Timespec::try_from(remaining) {
            let _ready = poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&timeout));
        }
    })
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
const fn exit_signal(_child: &Child) -> Option<fn(Duration)> {
    None
}

fn wait_exit(child: &mut Child, deadline: Option<Instant>) -> Option<i32> {
    let mut signal = exit_signal(child);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status.code().unwrap_or(1)),
            Ok(None) => {}
            Err(_) => return Some(1),
        }
        let rem = remaining_until(deadline);
        if rem.is_zero() {
            return None;
        }
        if let Some(wait) = signal.take() {
            wait(rem);
        } else {
            super::wait_step(rem.min(WAIT_POLL_STEP));
        }
    }
}

fn drain_done(rx: &Receiver<()>, deadline: Option<Instant>) {
    let rem = remaining_until(deadline).max(Duration::from_millis(50));
    match rx.recv_timeout(rem) {
        Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
    }
}

fn take_utf8(shared: &Mutex<Vec<u8>>) -> String {
    shared.lock().map_or_else(
        |_| String::new(),
        |g| String::from_utf8_lossy(&g).into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::{CallDeadline, CommandRequest, ProcessError, run_verified_with};
    use core::time::Duration;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use telar_scratch::scratch;

    fn wait_until_expired(deadline: CallDeadline) {
        let (_tx, rx) = mpsc::channel::<()>();
        while !deadline.is_expired() {
            let step = deadline.remaining().max(Duration::from_millis(1));
            match rx.recv_timeout(step) {
                Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
            }
        }
    }

    #[test]
    fn run_verified_refuses_spawn_when_deadline_expires_during_preparation() {
        let dir = scratch("powers-prep-expiry").unwrap();
        let marker = dir.join("spawned");
        let args = vec![
            String::from("-c"),
            format!("touch '{}' && sleep 10", marker.display()),
        ];
        let deadline = CallDeadline::start(Duration::from_millis(50));
        assert!(!deadline.is_expired());
        let req = CommandRequest::new("/bin/sh", args)
            .with_timeout(Duration::from_secs(5))
            .with_deadline(deadline);
        let err = run_verified_with(&req, || wait_until_expired(deadline)).unwrap_err();
        assert!(
            matches!(
                err,
                ProcessError::DeadlineExpiredBeforeSpawn { timeout_ms: 50 }
            ),
            "{err:?}"
        );
        assert!(!marker.exists(), "must not spawn after preparation expiry");
    }
}
