mod run;

pub use self::run::{CommandOutput, CommandRequest};

use core::fmt;
use core::time::Duration;
use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, kill_process_group, test_kill_process,
    test_kill_process_group, waitid,
};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
pub use std::process::ExitCode;
use std::process::{self, Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;
use telar_core::world::{AllowedCommand, Grant, GrantError, PowerKind};
use thiserror::Error;

pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);
const ESRCH: Errno = Errno::SRCH;
const GROUP_TERM_GRACE: Duration = Duration::from_millis(20);
const GROUP_EXIT_WAIT: Duration = Duration::from_millis(200);
const MAX_STDERR_BYTES: usize = 65_536;
const TERMINATE_STDERR_WAIT: Duration = Duration::from_millis(200);
const WAIT_POLL_STEP: Duration = Duration::from_millis(5);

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
    group_gone: bool,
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

    #[must_use]
    pub const fn group_gone(&self) -> bool {
        self.group_gone
    }
}

fn raw_pgid(pgid: u32) -> Option<Pid> {
    i32::try_from(pgid).ok().and_then(Pid::from_raw)
}

#[must_use]
pub fn is_pgid_gone(pgid: u32) -> bool {
    raw_pgid(pgid).is_some_and(|raw| matches!(test_kill_process_group(raw), Err(ESRCH)))
}

fn wait_step(step: Duration) {
    let (_tx, rx) = mpsc::channel::<()>();
    match rx.recv_timeout(step) {
        Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
    }
}

fn poll_pgid_gone(pgid: u32, limit: Duration) -> bool {
    if is_pgid_gone(pgid) {
        return true;
    }
    let deadline = Instant::now().checked_add(limit);
    loop {
        let rem = remaining_until(deadline);
        if rem.is_zero() {
            return is_pgid_gone(pgid);
        }
        wait_step(rem.min(WAIT_POLL_STEP));
        if is_pgid_gone(pgid) {
            return true;
        }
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

#[must_use]
pub fn current_pid() -> u32 {
    process::id()
}

#[must_use]
pub fn is_pid_alive(pid: u32) -> bool {
    i32::try_from(pid)
        .ok()
        .and_then(Pid::from_raw)
        .is_some_and(|p| matches!(test_kill_process(p), Ok(()) | Err(Errno::PERM)))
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

    pub fn attach_to_inherited(
        &self,
        req: &CommandRequest,
        on_spawn: &mut dyn FnMut(u32) -> Result<(), String>,
    ) -> Result<ExitCode, ProcessError> {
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
        run::attach_inherited_verified(req, on_spawn)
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
    stdin_tx: Option<mpsc::Sender<StdinWrite>>,
    stdout_rx: Receiver<LineMessage>,
    stderr_eof_rx: Option<Receiver<()>>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    captured_stderr: String,
    group_gone: bool,
}

impl fmt::Debug for GrantedStdioProcess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GrantedStdioProcess")
            .finish_non_exhaustive()
    }
}

impl Drop for GrantedStdioProcess {
    fn drop(&mut self) {
        let _ = self.terminate_and_collect();
    }
}

impl GrantedStdioProcess {
    #[must_use]
    pub fn pgid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    #[must_use]
    pub const fn is_group_gone(&self) -> bool {
        self.group_gone
    }

    pub fn terminate_group(&mut self) -> bool {
        let _ = self.terminate_and_collect();
        self.group_gone
    }

    pub fn shutdown_group(&mut self, timeout: Duration) -> bool {
        if self.child.is_none() {
            return self.group_gone;
        }
        drop(self.close_and_collect_timeout(timeout));
        self.group_gone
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
                let _ = self.terminate_and_collect();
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
                let _ = self.terminate_and_collect();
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
        self.close_and_collect_timeout(timeout)
    }

    fn close_and_collect_timeout(
        &mut self,
        timeout: Duration,
    ) -> Result<ProcessShutdown, ProcessError> {
        self.stdin_tx = None;
        let deadline = Instant::now().checked_add(timeout);
        let trailing_stdout = match self.drain_stdout_until(deadline) {
            DrainStatus::Done(lines) => lines,
            DrainStatus::IoError(message) => {
                let _ = self.terminate_and_collect();
                return Err(ProcessError::Io {
                    message,
                    stderr: self.captured_stderr.clone(),
                });
            }
            DrainStatus::TimedOut => return Err(self.timed_out_error(timeout)),
        };
        if !self.collect_stderr_until(deadline) || self.wait_leader_unreaped(deadline).is_err() {
            return Err(self.timed_out_error(timeout));
        }
        match self.finish_group_shutdown() {
            Some(st) if st.success() => Ok(ProcessShutdown {
                exit_code: st.code().unwrap_or(0),
                trailing_stdout,
                group_gone: self.group_gone,
            }),
            Some(st) => Err(ProcessError::Crashed {
                exit_code: st.code(),
                stderr: self.captured_stderr.clone(),
            }),
            None => Ok(ProcessShutdown {
                exit_code: 0,
                trailing_stdout,
                group_gone: self.group_gone,
            }),
        }
    }

    #[must_use]
    pub fn stderr_output(&self) -> &str {
        &self.captured_stderr
    }

    fn timed_out_error(&mut self, timeout: Duration) -> ProcessError {
        let _ = self.terminate_and_collect();
        ProcessError::TimedOut {
            timeout_ms: timeout_ms(timeout),
            stderr: self.captured_stderr.clone(),
        }
    }

    fn io_error(&mut self, message: String) -> ProcessError {
        let _ = self.terminate_and_collect();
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
        if !self.collect_stderr_until(deadline) || self.wait_leader_unreaped(deadline).is_err() {
            return Err(self.timed_out_error(timeout));
        }
        match self.finish_group_shutdown() {
            Some(st) if !st.success() => Err(ProcessError::Crashed {
                exit_code: st.code(),
                stderr: self.captured_stderr.clone(),
            }),
            _ => Ok(None),
        }
    }

    fn leader_exited_unreaped(&self) -> Option<bool> {
        let pid = self.child.as_ref().and_then(|c| raw_pgid(c.id()))?;
        let opts = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        match waitid(WaitId::Pid(pid), opts) {
            Ok(Some(_)) | Err(_) => Some(true),
            Ok(None) => Some(false),
        }
    }

    fn wait_leader_unreaped(&self, deadline: Option<Instant>) -> Result<(), ()> {
        loop {
            match self.leader_exited_unreaped() {
                None | Some(true) => return Ok(()),
                Some(false) => {}
            }
            let rem = remaining_until(deadline);
            if rem.is_zero() {
                return Err(());
            }
            wait_step(rem.min(WAIT_POLL_STEP));
        }
    }

    fn send_live_group(&self, sig: Signal) {
        if let Some(pid) = self.child.as_ref().and_then(|c| raw_pgid(c.id())) {
            match kill_process_group(pid, sig) {
                Ok(()) | Err(_) => {}
            }
        }
    }

    fn finish_group_shutdown(&mut self) -> Option<ExitStatus> {
        let pgid = self.child.as_ref()?.id();
        self.send_live_group(Signal::TERM);
        let grace_end = Instant::now().checked_add(GROUP_TERM_GRACE);
        match self.wait_leader_unreaped(grace_end) {
            Ok(()) | Err(()) => {}
        }
        let rem = remaining_until(grace_end);
        if !rem.is_zero() {
            wait_step(rem);
        }
        self.send_live_group(Signal::KILL);
        let status = self.child.take().and_then(|mut child| child.wait().ok());
        self.group_gone = poll_pgid_gone(pgid, GROUP_EXIT_WAIT);
        status
    }

    fn terminate_and_collect(&mut self) -> Option<ExitStatus> {
        self.stdin_tx = None;
        let status = self.finish_group_shutdown();
        let _ = self.collect_stderr_until(Instant::now().checked_add(TERMINATE_STDERR_WAIT));
        status
    }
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
        stdin_tx,
        stdout_rx,
        stderr_eof_rx: Some(stderr_eof_rx),
        stderr_buf,
        captured_stderr: String::new(),
        group_gone: false,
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
