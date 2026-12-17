use super::{
    MAX_CALLBACKS_PER_CALL, PluginError, StdioFrame, decode_wire_frame, encode_wire_frame,
};
use core::fmt;
use serde_json::Value;
use std::panic::{RefUnwindSafe, UnwindSafe};
use std::sync::Arc;
use telar_core::case::ReadSnapshot;
use telar_core::seat::Principal;
use telar_core::world::AllowedCommand;
use telar_powers::process::{CallDeadline, GrantedStdioProcess, ProcessPower};
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug)]
pub struct CallReadView {
    pub principal: Principal,
    pub snapshot: ReadSnapshot,
    pub store: SqliteTrailStore,
    pub rules: Value,
    pub now_ms: i64,
}

pub trait PluginTransport: Send + UnwindSafe + RefUnwindSafe {
    fn declare(&mut self, deadline: CallDeadline) -> Result<StdioFrame, PluginError>;
    fn exchange(
        &mut self,
        call: &StdioFrame,
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError>;
    fn shutdown(self: Box<Self>) -> Result<(), PluginError>;
    fn refused_by(&self) -> Option<&'static str> {
        None
    }
    fn set_read_view(&mut self, view: Option<CallReadView>) {
        drop(view);
    }
}

pub trait TransportFactory: Send + Sync + UnwindSafe + RefUnwindSafe {
    fn admitted_declaration(&self) -> Option<&StdioFrame> {
        None
    }

    fn open(&self, deadline: CallDeadline) -> Result<Box<dyn PluginTransport>, PluginError>;
}

#[derive(Clone)]
pub enum PluginSource {
    Command(AllowedCommand),
    Module(Arc<dyn TransportFactory>),
}

impl fmt::Debug for PluginSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Command(cmd) => f.debug_tuple("Command").field(cmd).finish(),
            Self::Module(_) => f.debug_tuple("Module").finish_non_exhaustive(),
        }
    }
}

pub struct StdioTransport {
    process: GrantedStdioProcess,
}

impl fmt::Debug for StdioTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StdioTransport").finish_non_exhaustive()
    }
}

impl StdioTransport {
    pub fn spawn(process: &ProcessPower, command: &AllowedCommand) -> Result<Self, PluginError> {
        let process = process.spawn_stdio(command.executable(), command.args())?;
        Ok(Self { process })
    }
}

impl PluginTransport for StdioTransport {
    fn declare(&mut self, deadline: CallDeadline) -> Result<StdioFrame, PluginError> {
        let _ = deadline;
        let first_line = self
            .process
            .read_line()?
            .ok_or_else(|| PluginError::PrematureEof {
                stderr: self.process.stderr_output().to_owned(),
            })?;
        decode_wire_frame(&first_line)
    }

    fn exchange(
        &mut self,
        call: &StdioFrame,
        deadline: CallDeadline,
    ) -> Result<StdioFrame, PluginError> {
        let point = match call {
            StdioFrame::Call { point, .. } => point.as_str(),
            StdioFrame::Declare { .. } | StdioFrame::Answer { .. } | StdioFrame::Error { .. } => "",
        };
        self.process
            .write_line_before(&encode_wire_frame(call)?, deadline)?;
        read_reply_handling_callbacks(&mut self.process, point, deadline)
    }

    fn shutdown(self: Box<Self>) -> Result<(), PluginError> {
        let shutdown = self.process.close_stdin_and_wait()?;
        check_trailing_stdout(shutdown.trailing_stdout()).map_or(Ok(()), Err)
    }
}

fn check_trailing_stdout(lines: &[String]) -> Option<PluginError> {
    let mut first_err = None;
    for line in lines {
        let err = match decode_wire_frame(line) {
            Err(wire_err) => wire_err,
            Ok(_) => PluginError::InvalidAnswer {
                message: String::from(
                    "unexpected trailing frame after shutdown with no active call",
                ),
            },
        };
        if first_err.is_none() {
            first_err = Some(err);
        }
    }
    first_err
}

fn read_reply_handling_callbacks(
    proc_handle: &mut GrantedStdioProcess,
    active_point: &str,
    deadline: CallDeadline,
) -> Result<StdioFrame, PluginError> {
    for _ in 0..MAX_CALLBACKS_PER_CALL {
        let line =
            proc_handle
                .read_line_before(deadline)?
                .ok_or_else(|| PluginError::PrematureEof {
                    stderr: proc_handle.stderr_output().to_owned(),
                })?;
        let frame = decode_wire_frame(&line)?;
        match frame {
            StdioFrame::Call {
                id, point, wrap, ..
            } => {
                let err_frame = callback_refusal(id, &point, wrap);
                proc_handle.write_line_before(&encode_wire_frame(&err_frame)?, deadline)?;
            }
            other @ (StdioFrame::Answer { .. }
            | StdioFrame::Error { .. }
            | StdioFrame::Declare { .. }) => return Ok(other),
        }
    }
    Err(PluginError::CallbackLimit {
        point: active_point.to_owned(),
    })
}

fn callback_refusal(id: String, point: &str, wrap: Option<bool>) -> StdioFrame {
    if wrap == Some(true) {
        return StdioFrame::Error {
            id,
            code: String::from("unsupported_wrap"),
            message: String::from("wrap calls are not supported in scenario hook"),
        };
    }
    if point.starts_with("cap:") {
        return StdioFrame::Error {
            id,
            code: String::from("capability_refused"),
            message: format!("capability {point} is not granted"),
        };
    }
    StdioFrame::Error {
        id,
        code: String::from("unsupported_callback"),
        message: format!("callback {point} is not supported in scenario hook"),
    }
}
