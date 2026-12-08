mod answer;
mod granted;
mod nudge;
mod process;
mod runner;
mod seat;
mod source;

pub use self::answer::{SeatAnswerError, admit_as_seat, gate_draft, resolve_seat_answer_target};
pub use self::granted::{Granted, GrantedBridge, NamedBridge, PieceId, exchange_granted};
pub use self::nudge::{BackoffClock, InitialWakeOutcome, StuckBackoff, decide_initial_wake};
pub use self::nudge::{
    NudgePhase, PassOutcome, SeatWork, TellKind, ThreadSnapshot, ThreadStatus, ToldRecord,
    WAKE_FAILURE_LIMIT, clear_wake_failure_streak, decide_pass, initial_told_record,
    record_wake_failure, short_digest,
};
pub use self::process::{
    ARTIFACTS_ROOT, GRANTED_ROOTS_DIR, GrantedProcess, GrantedRequest, ProcessExecutor,
    ProcessFailure, ProcessRequest, ProcessRun, WorldProcess, WorldRoots, grant_refused,
};
pub use self::runner::{
    RecordedReport, RelayRefusal, RelayedAnswer, RunnerReport, RunnerState, SeatRef,
    SeatRunnerState, format_utc_iso, hold_ref, holder_rotations, parse_runner_report,
    record_report, recorded_ref,
};
pub use self::seat::{SeatAddress, SeatCli, TELAR_SEAT_ENV, nudge_prompt, start_prompt};
pub use self::seat::{StuckSeatNotice, stuck_notice_prompt};
pub use self::source::{SourceInstance, SourcePoll, SourceProblem, parse_sources, poll_source};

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
