mod answer;
mod granted;
mod process;
mod runner;
mod seat;
mod source;
mod turn;

pub use self::answer::{SeatAnswerError, admit_as_seat, gate_draft, resolve_seat_answer_target};
pub use self::granted::{Granted, GrantedBridge, NamedBridge, PieceId, exchange_granted};
pub use self::process::{
    ARTIFACTS_ROOT, GRANTED_ROOTS_DIR, GrantedProcess, GrantedRequest, ProcessExecutor,
    ProcessFailure, ProcessRequest, ProcessRun, WorldProcess, WorldRoots, grant_refused,
};
pub use self::runner::{
    LAST_REPLY_MAX_CHARS, RecordedReport, RelayRefusal, RelayedAnswer, RunnerReport, RunnerState,
    SeatRef, SeatRunnerState, cap_last_reply, format_utc_iso, hold_ref, holder_rotations,
    parse_runner_report, record_report, recorded_ref,
};
pub use self::seat::{
    SeatAddress, SeatCli, TELAR_SEAT_ENV, start_prompt, stuck_notice_rendered, turn_prompt,
};
pub use self::source::{SourceInstance, SourcePoll, SourceProblem, parse_sources, poll_source};
pub use self::turn::{
    ActionableRoles, CaseSeatStatus, CaseStatus, EscalationSeatState, SeatWork, StuckNotice,
    StuckNoticeToken, StuckReason, StuckTarget, ThreadSnapshot, ThreadStatus, Turn, TurnOutcome,
    TurnPhase, TurnRecord, WakeFailure, WakeKind, classify_case_status, decide_turn,
    initial_turn_record, initial_wake_kind, record_turn_wake_failure, resolve_stuck_target,
    short_digest,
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
