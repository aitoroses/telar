mod nudge;
mod runner;
mod seat;

pub use self::nudge::{
    NudgePhase, PassOutcome, SeatWork, TellKind, ThreadSnapshot, ThreadStatus, ToldRecord,
    decide_pass, short_digest,
};
pub use self::runner::{
    CLAUDE_CODE_RUNNER_ID, CaseContext, CaseSeatRef, ClaudeOptions, ClaudeTurnTiming, RunnerReport,
    RunnerState, RunnerWork, SeatContext, SeatContextBinding, SeatRunnerState, format_utc_iso,
    parse_claude_options, parse_claude_report, parse_runner_report,
};
pub use self::seat::{
    BbProjection, BbSpawnSpec, ClaudeCodeRunner, ClaudeTurnResult, ClaudeTurnSpec, LocalSeatState,
    SeatAddress, SeatCli, SeatRunnerKind, TELAR_SEAT_ENV, nudge_prompt, start_prompt,
};

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostStdError {
    #[error("failed to canonicalize work digest: {message}")]
    Digest { message: String },
    #[error("invalid TELAR_SEAT value {raw:?}: expected <installation>/<seat>")]
    InvalidSeatAddress { raw: String },
    #[error("invalid runner output: {message}")]
    InvalidRunnerOutput { message: String },
}
