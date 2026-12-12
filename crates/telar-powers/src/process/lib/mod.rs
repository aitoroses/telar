mod run;

pub use self::run::{CommandOutput, CommandRequest};

use core::fmt;
use core::time::Duration;
use rustix::io::Errno;
use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
pub use std::process::ExitCode;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use telar_core::world::{AllowedCommand, Grant, GrantError, PowerKind};
use thiserror::Error;

pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STDERR_BYTES: usize = 65_536;
const TERMINATE_STDERR_WAIT: Duration = Duration::from_millis(200);
const WAIT_POLL_STEP: Duration = Duration::from_millis(5);
const PGID_TERM_GRACE: Duration = Duration::from_millis(500);
const PGID_KILL_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProcessError {
    #[error("process command not granted: {executable} {args:?}")]
    CommandNotGranted {
        executable: String,
        args: Vec<String>,
    },
    #[error("invalid stdio frame line: {message}")]
    InvalidLine { message: String },
    #[error("executable not found: {executable}")]
    NotFound { executable: String },
    #[error("failed to spawn {executable}: {message}")]
    Spawn { executable: String, message: String },
    #[error(
        "process timed out after {timeout_ms}ms{}",
        format_stderr_suffix(stderr)
    )]
    TimedOut { timeout_ms: u64, stderr: String },
    #[error("process deadline expired before spawn ({timeout_ms}ms)")]
    DeadlineExpiredBeforeSpawn { timeout_ms: u64 },
    #[error("process crashed (exit={exit_code:?}){}", format_stderr_suffix(stderr))]
    Crashed {
        exit_code: Option<i32>,
        stderr: String,
    },
    #[error("process I/O failed: {message}{}", format_stderr_suffix(stderr))]
    Io { message: String, stderr: String },
    #[error("process group {pgid} exit unconfirmed: {message}")]
    ProcessGroupNotExited { pgid: u32, message: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallDeadline {
    deadline: Option<Instant>,
    timeout: Duration,
}

impl CallDeadline {
    #[must_use]
    pub fn start(timeout: Duration) -> Self {
        Self {
            deadline: Instant::now().checked_add(timeout),
            timeout,
        }
    }

    #[must_use]
    pub fn default_call() -> Self {
        Self::start(DEFAULT_CALL_TIMEOUT)
    }

    #[must_use]
    pub fn is_expired(&self) -> bool {
        remaining_until(self.deadline).is_zero()
    }

    #[must_use]
    pub fn remaining(&self) -> Duration {
        remaining_until(self.deadline)
    }

    #[must_use]
    pub fn timeout_ms(&self) -> u64 {
        timeout_ms(self.timeout)
    }

    pub(super) const fn instant(&self) -> Option<Instant> {
        self.deadline
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinePoll {
    Line(String),
    Eof,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessShutdown {
    exit_code: i32,
    trailing_stdout: Vec<String>,
}

impl ProcessShutdown {
    #[must_use]
    pub const fn exit_code(&self) -> i32 {
        self.exit_code
    }

    #[must_use]
    pub fn trailing_stdout(&self) -> &[String] {
        &self.trailing_stdout
    }
}

fn format_stderr_suffix(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("; stderr: {trimmed}")
    }
}

fn remaining_until(deadline: Option<Instant>) -> Duration {
    deadline.map_or(Duration::ZERO, |d| {
        d.saturating_duration_since(Instant::now())
    })
}

fn timeout_ms(timeout: Duration) -> u64 {
    u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdioRequest {
    pub executable: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessPower {
    grant: Grant,
    allowed_execs: Vec<AllowedCommand>,
}

impl ProcessPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Process { allowed_execs } => {
                let allowed_execs = allowed_execs.clone();
                Ok(Self {
                    grant,
                    allowed_execs,
                })
            }
            PowerKind::Files { .. } | PowerKind::Network { .. } | PowerKind::Clock => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Process {
                        allowed_execs: Vec::new(),
                    },
                    actual: grant.kind().clone(),
                })
            }
        }
    }

    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }

    #[must_use]
    pub fn allowed_execs(&self) -> &[AllowedCommand] {
        &self.allowed_execs
    }

    pub fn spawn_stdio(
        &self,
        executable: &str,
        args: &[String],
    ) -> Result<GrantedStdioProcess, ProcessError> {
        self.spawn_stdio_with(&StdioRequest {
            executable: executable.to_owned(),
            args: args.to_vec(),
            env: Vec::new(),
            cwd: None,
        })
    }

    pub fn spawn_stdio_with(
        &self,
        req: &StdioRequest,
    ) -> Result<GrantedStdioProcess, ProcessError> {
        if !self
            .allowed_execs
            .iter()
            .any(|cmd| cmd.matches(&req.executable, &req.args))
        {
            return Err(ProcessError::CommandNotGranted {
                executable: req.executable.clone(),
                args: req.args.clone(),
            });
        }
        spawn_verified(&req.executable, &req.args, &req.env, req.cwd.as_deref())
    }

    #[must_use]
    pub fn exec(&self, executable: &str, args: &[String]) -> ProcessError {
        if !self
            .allowed_execs
            .iter()
            .any(|cmd| cmd.matches(executable, args))
        {
            return ProcessError::CommandNotGranted {
                executable: executable.to_owned(),
                args: args.to_vec(),
            };
        }
        #[expect(
            clippy::disallowed_methods,
            reason = "ProcessPower is the sole A3 process execution boundary"
        )]
        let err = Command::new(executable).args(args).exec();
        spawn_error(executable, &err)
    }

    pub fn run_command(&self, req: &CommandRequest) -> Result<CommandOutput, ProcessError> {
        if !self
            .allowed_execs
            .iter()
            .any(|cmd| cmd.matches(req.executable(), req.args()))
        {
            return Err(ProcessError::CommandNotGranted {
                executable: req.executable().to_owned(),
                args: req.args().to_vec(),
            });
        }
        run::run_verified(req)
    }

    pub fn pipe_to_inherited(&self, req: &CommandRequest) -> Result<ExitCode, ProcessError> {
        if !self
            .allowed_execs
            .iter()
            .any(|c| c.matches(req.executable(), req.args()))
        {
            return Err(ProcessError::CommandNotGranted {
                executable: req.executable().to_owned(),
                args: req.args().to_vec(),
            });
        }
        run::pipe_inherited_verified(req)
    }
}

type LineMessage = Result<Option<String>, String>;

struct StdinWrite {
    payload: Vec<u8>,
    done_tx: mpsc::Sender<Result<(), String>>,
}

enum DrainStatus {
    Done(Vec<String>),
    IoError(String),
    TimedOut,
}

pub struct GrantedStdioProcess {
    child: Option<Child>,
    pgid: Option<Pid>,
    stdin_tx: Option<mpsc::Sender<StdinWrite>>,
    stdout_rx: Receiver<LineMessage>,
    stderr_eof_rx: Option<Receiver<()>>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    captured_stderr: String,
}

impl fmt::Debug for GrantedStdioProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantedStdioProcess")
            .finish_non_exhaustive()
    }
}

impl Drop for GrantedStdioProcess {
    fn drop(&mut self) {
        drop(self.terminate_and_collect());
    }
}

impl GrantedStdioProcess {
    #[must_use]
    pub fn process_group_id(&self) -> Option<u32> {
        self.pgid
            .and_then(|pid| u32::try_from(pid.as_raw_nonzero().get()).ok())
    }

    pub fn write_line(&mut self, line: &str) -> Result<(), ProcessError> {
        self.write_line_before(line, CallDeadline::default_call())
    }

    pub fn write_line_timeout(
        &mut self,
        line: &str,
        timeout: Duration,
    ) -> Result<(), ProcessError> {
        self.write_line_before(line, CallDeadline::start(timeout))
    }

    pub fn write_line_before(
        &mut self,
        line: &str,
        deadline: CallDeadline,
    ) -> Result<(), ProcessError> {
        if line.contains('\n') || line.contains('\r') {
            return Err(ProcessError::InvalidLine {
                message: String::from("frame line must not contain CR or LF"),
            });
        }
        let Some(stdin_tx) = self.stdin_tx.as_ref() else {
            return Err(ProcessError::Io {
                message: String::from("stdin is already closed"),
                stderr: self.captured_stderr.clone(),
            });
        };
        let remaining = remaining_until(deadline.deadline);
        if remaining.is_zero() {
            return Err(self.timed_out_error(deadline.timeout));
        }
        let mut payload = Vec::with_capacity(line.len().saturating_add(1));
        payload.extend_from_slice(line.as_bytes());
        payload.push(b'\n');
        let (done_tx, done_rx) = mpsc::channel();
        if stdin_tx.send(StdinWrite { payload, done_tx }).is_err() {
            return Err(self.io_error(String::from("stdin writer exited")));
        }
        match done_rx.recv_timeout(remaining) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(message)) => Err(self.io_error(message)),
            Err(RecvTimeoutError::Disconnected) => {
                Err(self.io_error(String::from("stdin writer exited")))
            }
            Err(RecvTimeoutError::Timeout) => Err(self.timed_out_error(deadline.timeout)),
        }
    }

    pub fn read_line(&mut self) -> Result<Option<String>, ProcessError> {
        self.read_line_before(CallDeadline::default_call())
    }

    pub fn read_line_timeout(&mut self, timeout: Duration) -> Result<Option<String>, ProcessError> {
        self.read_line_before(CallDeadline::start(timeout))
    }

    pub fn read_line_before(
        &mut self,
        deadline: CallDeadline,
    ) -> Result<Option<String>, ProcessError> {
        let remaining = remaining_until(deadline.deadline);
        if remaining.is_zero() {
            return Err(self.timed_out_error(deadline.timeout));
        }
        match self.stdout_rx.recv_timeout(remaining) {
            Ok(Ok(Some(line))) => Ok(Some(line)),
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => {
                self.handle_eof(deadline.deadline, deadline.timeout)
            }
            Ok(Err(message)) => {
                self.terminate_and_collect()?;
                Err(ProcessError::Io {
                    message,
                    stderr: self.captured_stderr.clone(),
                })
            }
            Err(RecvTimeoutError::Timeout) => Err(self.timed_out_error(deadline.timeout)),
        }
    }

    pub fn poll_line_before(
        &mut self,
        wait: Duration,
        deadline: CallDeadline,
    ) -> Result<LinePoll, ProcessError> {
        let remaining = remaining_until(deadline.deadline);
        if remaining.is_zero() {
            return Err(self.timed_out_error(deadline.timeout));
        }
        match self.stdout_rx.recv_timeout(remaining.min(wait)) {
            Ok(Ok(Some(line))) => Ok(LinePoll::Line(line)),
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => {
                self.handle_eof(deadline.deadline, deadline.timeout)?;
                Ok(LinePoll::Eof)
            }
            Ok(Err(message)) => {
                self.terminate_and_collect()?;
                Err(ProcessError::Io {
                    message,
                    stderr: self.captured_stderr.clone(),
                })
            }
            Err(RecvTimeoutError::Timeout) => {
                if remaining_until(deadline.deadline).is_zero() {
                    Err(self.timed_out_error(deadline.timeout))
                } else {
                    Ok(LinePoll::Pending)
                }
            }
        }
    }

    pub fn close_stdin_and_wait(self) -> Result<ProcessShutdown, ProcessError> {
        self.close_stdin_and_wait_timeout(DEFAULT_CALL_TIMEOUT)
    }

    pub fn close_stdin_and_wait_timeout(
        mut self,
        timeout: Duration,
    ) -> Result<ProcessShutdown, ProcessError> {
        self.stdin_tx = None;
        let deadline = Instant::now().checked_add(timeout);
        let trailing_stdout = match self.drain_stdout_until(deadline) {
            DrainStatus::Done(lines) => lines,
            DrainStatus::IoError(message) => {
                self.terminate_and_collect()?;
                return Err(ProcessError::Io {
                    message,
                    stderr: self.captured_stderr.clone(),
                });
            }
            DrainStatus::TimedOut => return Err(self.timed_out_error(timeout)),
        };
        if !self.collect_stderr_until(deadline) {
            return Err(self.timed_out_error(timeout));
        }
        let Ok(status) = self.wait_child_until(deadline) else {
            return Err(self.timed_out_error(timeout));
        };
        let grace = remaining_until(deadline).min(PGID_TERM_GRACE);
        reap_process_group(self.pgid, grace)?;
        self.pgid = None;
        match status {
            Some(st) if st.success() => Ok(ProcessShutdown {
                exit_code: st.code().unwrap_or(0),
                trailing_stdout,
            }),
            Some(st) => Err(ProcessError::Crashed {
                exit_code: st.code(),
                stderr: self.captured_stderr.clone(),
            }),
            None => Ok(ProcessShutdown {
                exit_code: 0,
                trailing_stdout,
            }),
        }
    }

    #[must_use]
    pub fn stderr_output(&self) -> &str {
        &self.captured_stderr
    }

    fn timed_out_error(&mut self, timeout: Duration) -> ProcessError {
        if let Err(err) = self.terminate_and_collect() {
            return err;
        }
        ProcessError::TimedOut {
            timeout_ms: timeout_ms(timeout),
            stderr: self.captured_stderr.clone(),
        }
    }

    fn io_error(&mut self, message: String) -> ProcessError {
        if let Err(err) = self.terminate_and_collect() {
            return err;
        }
        ProcessError::Io {
            message,
            stderr: self.captured_stderr.clone(),
        }
    }

    fn drain_stdout_until(&self, deadline: Option<Instant>) -> DrainStatus {
        let mut lines = Vec::new();
        loop {
            match self.stdout_rx.recv_timeout(remaining_until(deadline)) {
                Ok(Ok(Some(line))) => lines.push(line),
                Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => {
                    return DrainStatus::Done(lines);
                }
                Ok(Err(message)) => return DrainStatus::IoError(message),
                Err(RecvTimeoutError::Timeout) => return DrainStatus::TimedOut,
            }
        }
    }

    fn collect_stderr_until(&mut self, deadline: Option<Instant>) -> bool {
        let finished = if let Some(rx) = self.stderr_eof_rx.take() {
            match rx.recv_timeout(remaining_until(deadline)) {
                Ok(()) | Err(RecvTimeoutError::Disconnected) => true,
                Err(RecvTimeoutError::Timeout) => {
                    self.stderr_eof_rx = Some(rx);
                    false
                }
            }
        } else {
            true
        };
        if let Ok(guard) = self.stderr_buf.lock() {
            self.captured_stderr = String::from_utf8_lossy(&guard).into_owned();
        }
        finished
    }

    fn handle_eof(
        &mut self,
        deadline: Option<Instant>,
        timeout: Duration,
    ) -> Result<Option<String>, ProcessError> {
        if !self.collect_stderr_until(deadline) {
            return Err(self.timed_out_error(timeout));
        }
        let Ok(status) = self.wait_child_until(deadline) else {
            return Err(self.timed_out_error(timeout));
        };
        let grace = remaining_until(deadline).min(PGID_TERM_GRACE);
        reap_process_group(self.pgid, grace)?;
        self.pgid = None;
        match status {
            Some(st) if !st.success() => Err(ProcessError::Crashed {
                exit_code: st.code(),
                stderr: self.captured_stderr.clone(),
            }),
            _ => Ok(None),
        }
    }

    fn wait_child_until(&mut self, deadline: Option<Instant>) -> Result<Option<ExitStatus>, ()> {
        let Some(child) = self.child.as_mut() else {
            return Ok(None);
        };
        let (_tx, rx) = mpsc::channel::<()>();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    return Ok(Some(status));
                }
                Ok(None) => {}
                Err(_) => {
                    self.child = None;
                    return Ok(None);
                }
            }
            let rem = remaining_until(deadline);
            if rem.is_zero() {
                return Err(());
            }
            match rx.recv_timeout(rem.min(WAIT_POLL_STEP)) {
                Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
            }
        }
    }

    fn terminate_and_collect(&mut self) -> Result<Option<ExitStatus>, ProcessError> {
        self.stdin_tx = None;
        let pgid = self.pgid;
        if let Some(group) = pgid {
            signal_process_group(group, Signal::KILL);
        }
        let status = self.child.take().and_then(|mut child| {
            drop(child.kill());
            child.wait().ok()
        });
        let reaped = reap_process_group(pgid, Duration::ZERO);
        if reaped.is_ok() {
            self.pgid = None;
        }
        let _ = self.collect_stderr_until(Instant::now().checked_add(TERMINATE_STDERR_WAIT));
        reaped.map(|()| status)
    }
}

const fn pgid_exited(probe_result: Result<(), Errno>) -> bool {
    matches!(probe_result, Err(Errno::SRCH))
}

fn wait_pgid_gone_with<P>(
    pgid: Pid,
    deadline: Option<Instant>,
    probe: &mut P,
) -> Result<(), ProcessError>
where
    P: FnMut(Pid) -> Result<(), Errno>,
{
    let (_tx, rx) = mpsc::channel::<()>();
    loop {
        let status = probe(pgid);
        if pgid_exited(status) {
            return Ok(());
        }
        let rem = remaining_until(deadline);
        if rem.is_zero() {
            let message = match status {
                Ok(()) => String::from("process group still alive after SIGKILL"),
                Err(errno) => format!("failed to confirm exit ({errno})"),
            };
            return Err(ProcessError::ProcessGroupNotExited {
                pgid: u32::try_from(pgid.as_raw_nonzero().get()).unwrap_or(0),
                message,
            });
        }
        match rx.recv_timeout(rem.min(WAIT_POLL_STEP)) {
            Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
    }
}

fn signal_process_group(pgid: Pid, signal: Signal) {
    match kill_process_group(pgid, signal) {
        Ok(()) | Err(_) => {}
    }
}

fn reap_process_group_with<P, S>(
    pgid: Pid,
    (term_grace, kill_wait): (Duration, Duration),
    mut probe: P,
    mut signal: S,
) -> Result<(), ProcessError>
where
    P: FnMut(Pid) -> Result<(), Errno>,
    S: FnMut(Pid, Signal),
{
    if pgid_exited(probe(pgid)) {
        return Ok(());
    }
    if !term_grace.is_zero() {
        signal(pgid, Signal::TERM);
        if wait_pgid_gone_with(pgid, Instant::now().checked_add(term_grace), &mut probe).is_ok() {
            return Ok(());
        }
    }
    signal(pgid, Signal::KILL);
    wait_pgid_gone_with(pgid, Instant::now().checked_add(kill_wait), &mut probe)
}

fn reap_process_group(pgid: Option<Pid>, term_grace: Duration) -> Result<(), ProcessError> {
    let Some(pgid) = pgid else {
        return Ok(());
    };
    reap_process_group_with(
        pgid,
        (term_grace, PGID_KILL_WAIT),
        test_kill_process_group,
        signal_process_group,
    )
}

pub fn confirm_process_group_exited(pgid: u32) -> Result<(), ProcessError> {
    let Some(group) = i32::try_from(pgid).ok().and_then(Pid::from_raw) else {
        return Err(ProcessError::ProcessGroupNotExited {
            pgid,
            message: String::from("invalid process group id"),
        });
    };
    reap_process_group(Some(group), PGID_TERM_GRACE)
}

pub(super) fn spawn_error(executable: &str, err: &io::Error) -> ProcessError {
    if err.kind() == ErrorKind::NotFound {
        ProcessError::NotFound {
            executable: executable.to_owned(),
        }
    } else {
        ProcessError::Spawn {
            executable: executable.to_owned(),
            message: err.to_string(),
        }
    }
}

fn spawn_verified(
    executable: &str,
    args: &[String],
    env: &[(String, String)],
    cwd: Option<&Path>,
) -> Result<GrantedStdioProcess, ProcessError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "ProcessPower is the sole A3 process execution boundary"
    )]
    let mut cmd = Command::new(executable);
    cmd.envs(env.iter().map(|(k, v)| (k, v)));
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.process_group(0);
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| spawn_error(executable, &err))?;
    let pgid = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
    let stdin_tx = child.stdin.take().map(|pipe| {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || write_stdin_loop(pipe, &rx));
        tx
    });
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (stdout_tx, stdout_rx) = mpsc::channel();
    if let Some(out) = stdout {
        thread::spawn(move || read_stdout_lines(out, &stdout_tx));
    }
    let stderr_buf = Arc::new(Mutex::new(Vec::new()));
    let (stderr_eof_tx, stderr_eof_rx) = mpsc::channel();
    if let Some(err_pipe) = stderr {
        let shared = Arc::clone(&stderr_buf);
        thread::spawn(move || {
            read_bounded_stderr(err_pipe, &shared);
            match stderr_eof_tx.send(()) {
                Ok(()) | Err(_) => {}
            }
        });
    }
    Ok(GrantedStdioProcess {
        child: Some(child),
        pgid,
        stdin_tx,
        stdout_rx,
        stderr_eof_rx: Some(stderr_eof_rx),
        stderr_buf,
        captured_stderr: String::new(),
    })
}

fn write_stdin_loop(mut pipe: ChildStdin, rx: &Receiver<StdinWrite>) {
    for req in rx {
        let res = pipe
            .write_all(&req.payload)
            .and_then(|()| pipe.flush())
            .map_err(|err| err.to_string());
        let failed = res.is_err();
        drop(req.done_tx.send(res));
        if failed {
            return;
        }
    }
}

fn read_stdout_lines(pipe: impl Read, tx: &mpsc::Sender<LineMessage>) {
    let mut reader = BufReader::new(pipe);
    let mut buf = String::new();
    loop {
        buf.clear();
        match reader.read_line(&mut buf) {
            Ok(0) => {
                drop(tx.send(Ok(None)));
                return;
            }
            Ok(_) => {
                let Some(no_lf) = buf.strip_suffix('\n') else {
                    drop(tx.send(Err(String::from(
                        "unterminated stdout frame (missing trailing LF)",
                    ))));
                    return;
                };
                let trimmed = no_lf.strip_suffix('\r').unwrap_or(no_lf).to_owned();
                if tx.send(Ok(Some(trimmed))).is_err() {
                    return;
                }
            }
            Err(err) => {
                drop(tx.send(Err(err.to_string())));
                return;
            }
        }
    }
}

fn read_bounded_stderr(mut pipe: impl Read, shared: &Mutex<Vec<u8>>) {
    let mut chunk = [0_u8; 4096];
    while let Ok(n) = pipe.read(&mut chunk) {
        if n == 0 {
            return;
        }
        let Ok(mut guard) = shared.lock() else {
            return;
        };
        let rem = MAX_STDERR_BYTES.saturating_sub(guard.len());
        if let Some(slice) = chunk.get(..n.min(rem)) {
            guard.extend_from_slice(slice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ProcessError, confirm_process_group_exited, reap_process_group_with};
    use core::time::Duration;
    use rustix::io::Errno;
    use rustix::process::{Pid, Signal};

    #[test]
    fn reap_process_group_returns_err_when_exit_is_unconfirmed() {
        let pid = Pid::from_raw(42_424).unwrap();
        let mut signals = Vec::new();
        let err = reap_process_group_with(
            pid,
            (Duration::ZERO, Duration::ZERO),
            |_| Ok(()),
            |_, sig| signals.push(sig),
        )
        .unwrap_err();
        assert_eq!(signals, vec![Signal::KILL]);
        assert!(matches!(
            err,
            ProcessError::ProcessGroupNotExited { pgid: 42_424, .. }
        ));
    }

    #[test]
    fn reap_process_group_returns_err_on_permission_error() {
        let pid = Pid::from_raw(42_425).unwrap();
        let err = reap_process_group_with(
            pid,
            (Duration::ZERO, Duration::ZERO),
            |_| Err(Errno::PERM),
            |_, _| {},
        )
        .unwrap_err();
        assert!(matches!(
            err,
            ProcessError::ProcessGroupNotExited { pgid: 42_425, .. }
        ));
    }

    #[test]
    fn reap_process_group_succeeds_when_term_reaches_esrch() {
        let pid = Pid::from_raw(42_426).unwrap();
        let mut checks = 0_u32;
        let mut signals = Vec::new();
        reap_process_group_with(
            pid,
            (Duration::from_secs(1), Duration::ZERO),
            |_| {
                checks = checks.saturating_add(1);
                if checks == 1 {
                    Ok(())
                } else {
                    Err(Errno::SRCH)
                }
            },
            |_, sig| signals.push(sig),
        )
        .unwrap();
        assert_eq!(signals, vec![Signal::TERM]);
        assert!(matches!(
            confirm_process_group_exited(0),
            Err(ProcessError::ProcessGroupNotExited { pgid: 0, .. })
        ));
    }
}
