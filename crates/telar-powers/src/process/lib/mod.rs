use core::fmt;
use core::time::Duration;
use std::io::{BufRead, BufReader, Read, Write};
pub use std::process::ExitCode;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Instant;
use telar_core::world::{AllowedCommand, Grant, GrantError, PowerKind};
use thiserror::Error;

pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STDERR_BYTES: usize = 65_536;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProcessError {
    #[error("process command not granted: {executable} {args:?}")]
    CommandNotGranted {
        executable: String,
        args: Vec<String>,
    },
    #[error("invalid stdio frame line: {message}")]
    InvalidLine { message: String },
    #[error("failed to spawn {executable}: {message}")]
    Spawn { executable: String, message: String },
    #[error(
        "process timed out after {timeout_ms}ms{}",
        format_stderr_suffix(stderr)
    )]
    TimedOut { timeout_ms: u64, stderr: String },
    #[error("process crashed (exit={exit_code:?}){}", format_stderr_suffix(stderr))]
    Crashed {
        exit_code: Option<i32>,
        stderr: String,
    },
    #[error("process I/O failed: {message}{}", format_stderr_suffix(stderr))]
    Io { message: String, stderr: String },
}

fn format_stderr_suffix(stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("; stderr: {trimmed}")
    }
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
            PowerKind::Files { .. } | PowerKind::Network | PowerKind::Clock => {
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
        if !self
            .allowed_execs
            .iter()
            .any(|cmd| cmd.matches(executable, args))
        {
            return Err(ProcessError::CommandNotGranted {
                executable: executable.to_owned(),
                args: args.to_vec(),
            });
        }
        spawn_verified(executable, args)
    }
}

type LineMessage = Result<Option<String>, String>;

pub struct GrantedStdioProcess {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    stdout_rx: Receiver<LineMessage>,
    stderr_rx: Option<Receiver<String>>,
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
        self.stdin = None;
        if let Some(mut child) = self.child.take() {
            drop(child.kill());
            drop(child.wait());
        }
        self.collect_stderr();
    }
}

impl GrantedStdioProcess {
    pub fn write_line(&mut self, line: &str) -> Result<(), ProcessError> {
        if line.contains('\n') || line.contains('\r') {
            return Err(ProcessError::InvalidLine {
                message: String::from("frame line must not contain CR or LF"),
            });
        }
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(ProcessError::Io {
                message: String::from("stdin is already closed"),
                stderr: self.captured_stderr.clone(),
            });
        };
        if let Err(err) = stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
        {
            let _ = self.terminate_and_collect();
            return Err(ProcessError::Io {
                message: err.to_string(),
                stderr: self.captured_stderr.clone(),
            });
        }
        Ok(())
    }

    pub fn read_line(&mut self) -> Result<Option<String>, ProcessError> {
        self.read_line_timeout(DEFAULT_CALL_TIMEOUT)
    }

    pub fn read_line_timeout(&mut self, timeout: Duration) -> Result<Option<String>, ProcessError> {
        match self.stdout_rx.recv_timeout(timeout) {
            Ok(Ok(Some(line))) => Ok(Some(line)),
            Ok(Ok(None)) | Err(RecvTimeoutError::Disconnected) => self.handle_eof(),
            Ok(Err(message)) => {
                let _ = self.terminate_and_collect();
                Err(ProcessError::Io {
                    message,
                    stderr: self.captured_stderr.clone(),
                })
            }
            Err(RecvTimeoutError::Timeout) => {
                let _ = self.terminate_and_collect();
                Err(ProcessError::TimedOut {
                    timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                    stderr: self.captured_stderr.clone(),
                })
            }
        }
    }

    pub fn close_stdin_and_wait(self) -> Result<i32, ProcessError> {
        self.close_stdin_and_wait_timeout(DEFAULT_CALL_TIMEOUT)
    }

    pub fn close_stdin_and_wait_timeout(mut self, timeout: Duration) -> Result<i32, ProcessError> {
        self.stdin = None;
        let deadline = Instant::now().checked_add(timeout);
        if !self.drain_pipes_until(deadline) {
            let _ = self.terminate_and_collect();
            return Err(ProcessError::TimedOut {
                timeout_ms: u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX),
                stderr: self.captured_stderr.clone(),
            });
        }
        let status = self.wait_existing_child();
        self.collect_stderr();
        match status {
            Some(st) if st.success() => Ok(st.code().unwrap_or(0)),
            Some(st) => Err(ProcessError::Crashed {
                exit_code: st.code(),
                stderr: self.captured_stderr.clone(),
            }),
            None => Ok(0),
        }
    }

    #[must_use]
    pub fn stderr_output(&self) -> &str {
        &self.captured_stderr
    }

    fn drain_pipes_until(&mut self, deadline: Option<Instant>) -> bool {
        loop {
            let rem = deadline.map_or(Duration::ZERO, |d| {
                d.saturating_duration_since(Instant::now())
            });
            match self.stdout_rx.recv_timeout(rem) {
                Ok(Ok(Some(_))) => {}
                Ok(Ok(None) | Err(_)) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => return false,
            }
        }
        if let Some(rx) = self.stderr_rx.take() {
            let rem = deadline.map_or(Duration::ZERO, |d| {
                d.saturating_duration_since(Instant::now())
            });
            match rx.recv_timeout(rem) {
                Ok(text) => self.captured_stderr = text,
                Err(RecvTimeoutError::Disconnected) => {}
                Err(RecvTimeoutError::Timeout) => {
                    self.stderr_rx = Some(rx);
                    return false;
                }
            }
        }
        true
    }

    fn handle_eof(&mut self) -> Result<Option<String>, ProcessError> {
        let status = self.wait_existing_child();
        self.collect_stderr();
        match status {
            Some(st) if !st.success() => Err(ProcessError::Crashed {
                exit_code: st.code(),
                stderr: self.captured_stderr.clone(),
            }),
            _ => Ok(None),
        }
    }

    fn wait_existing_child(&mut self) -> Option<ExitStatus> {
        let mut child = self.child.take()?;
        child.wait().ok()
    }

    fn terminate_and_collect(&mut self) -> Option<ExitStatus> {
        self.stdin = None;
        let status = self.child.take().and_then(|mut child| {
            drop(child.kill());
            child.wait().ok()
        });
        self.collect_stderr();
        status
    }

    fn collect_stderr(&mut self) {
        if let Some(rx) = self.stderr_rx.take()
            && let Ok(text) = rx.recv()
        {
            self.captured_stderr = text;
        }
    }
}

fn spawn_verified(executable: &str, args: &[String]) -> Result<GrantedStdioProcess, ProcessError> {
    #[expect(
        clippy::disallowed_methods,
        reason = "ProcessPower is the sole A3 process execution boundary"
    )]
    let mut cmd = Command::new(executable);
    let mut child = cmd
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| ProcessError::Spawn {
            executable: executable.to_owned(),
            message: err.to_string(),
        })?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (stdout_tx, stdout_rx) = mpsc::channel();
    if let Some(out) = stdout {
        thread::spawn(move || read_stdout_lines(out, &stdout_tx));
    }
    let (stderr_tx, stderr_rx) = mpsc::channel();
    if let Some(err_pipe) = stderr {
        thread::spawn(move || {
            drop(stderr_tx.send(read_bounded_stderr(err_pipe)));
        });
    }
    Ok(GrantedStdioProcess {
        child: Some(child),
        stdin,
        stdout_rx,
        stderr_rx: Some(stderr_rx),
        captured_stderr: String::new(),
    })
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
                let no_lf = buf.strip_suffix('\n').unwrap_or(&buf);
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

fn read_bounded_stderr(pipe: impl Read) -> String {
    let mut buf = Vec::new();
    drop(
        pipe.take(u64::try_from(MAX_STDERR_BYTES).unwrap_or(u64::MAX))
            .read_to_end(&mut buf),
    );
    String::from_utf8_lossy(&buf).into_owned()
}
