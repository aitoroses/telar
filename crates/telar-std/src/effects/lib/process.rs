use super::{CommandExecutor, EffectExecError, StdCommand};
use serde::Serialize;
use telar_core::world::AllowedCommand;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProcessEffectError {
    #[error("invalid executable {value:?}")]
    InvalidExecutable { value: String },
    #[error("{code}: {detail}")]
    Refused { code: &'static str, detail: String },
    #[error("process effect failed: {detail}")]
    Failed { detail: String },
}

impl ProcessEffectError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidExecutable { .. } => "INVALID_INPUT",
            Self::Refused { code, .. } => code,
            Self::Failed { .. } => "PROCESS_EFFECT_FAILED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessEffectRequest {
    pub executable: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub stdin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProcessEffectOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub fn run_process_effect(
    exec: &dyn CommandExecutor,
    req: &ProcessEffectRequest,
) -> Result<ProcessEffectOutput, ProcessEffectError> {
    if AllowedCommand::new(&req.executable, Vec::new()).is_err() {
        return Err(ProcessEffectError::InvalidExecutable {
            value: req.executable.clone(),
        });
    }
    let cmd = StdCommand {
        executable: req.executable.clone(),
        args: req.args.clone(),
        cwd: req.cwd.clone(),
        stdin: req.stdin.clone(),
    };
    let out = exec.run(&cmd).map_err(|err| match err {
        EffectExecError::NotGranted { detail } => ProcessEffectError::Refused {
            code: "GRANT_REFUSED",
            detail,
        },
        EffectExecError::Transport { detail } => ProcessEffectError::Failed { detail },
    })?;
    Ok(ProcessEffectOutput {
        exit_code: out.exit_code,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}
