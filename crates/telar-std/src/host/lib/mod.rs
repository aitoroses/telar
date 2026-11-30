mod nudge;
mod seat;

pub use self::nudge::{
    NudgePhase, PassOutcome, SeatWork, TellKind, ThreadSnapshot, ThreadStatus, ToldRecord,
    decide_pass, short_digest,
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
