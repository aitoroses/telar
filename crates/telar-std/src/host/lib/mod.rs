mod answer;
mod granted;
mod held;
mod idle_retry;
mod process;
mod runner;
mod seat;
mod source;
mod turn;

pub use self::answer::{SeatAnswerError, admit_as_seat, gate_draft, resolve_seat_answer_target};
pub use self::granted::{
    Granted, GrantedBridge, NamedBridge, PieceId, PieceKind, exchange_granted,
};
pub use self::held::{seat_held_surface, set_seat_held};
pub use self::idle_retry::{
    IDLE_RETRY_DELAY_MS, IDLE_RETRY_LINE, IdleRetry, Relaunch, fresh_session_kind, idle_retry,
    relaunch_wake,
};
pub use self::process::{
    ARTIFACTS_ROOT, GRANTED_ROOTS_DIR, GrantedProcess, GrantedRequest, ProcessExecutor,
    ProcessFailure, ProcessRequest, ProcessRun, WorldProcess, WorldRoots, grant_refused,
};
pub use self::runner::{
    ActiveLease, FittedTrailSeat, HeldRef, LAST_REPLY_MAX_CHARS, MAX_RUNNER_BACKOFF_MS,
    MAX_SEAT_BOUND_PAYLOAD_BYTES, NormalizedRunnerFailure, PartitionedHolder, RecordedReport,
    RelayRefusal, RelayedAnswer, RunnerOp, RunnerReport, RunnerState, SeatRef, SeatRunnerState,
    SpillDelta, TRAIL_HOLDER_KEYS, TRAIL_HOLDER_VALUE_MAX_BYTES, cap_last_reply, fit_trail_seat,
    format_utc_iso, hold_ref, holder_rotations, is_trail_holder_key, merge_seat_holder,
    normalize_runner_failure, parse_runner_report, partition_holder, record_report, recorded_ref,
    report_changes_trail_seat, runner_backoff_ms,
};
pub use self::seat::{
    SeatAddress, SeatCli, TELAR_SEAT_ENV, start_prompt, stuck_notice_rendered, turn_prompt,
};
pub use self::source::{SourceInstance, SourcePoll, SourceProblem, parse_sources, poll_source};
pub use self::turn::{
    ActionableRoles, CaseSeatStatus, CaseStatus, PendingRead, SeatWork, StuckNotice,
    StuckNoticeToken, StuckReason, StuckTarget, ThreadSnapshot, ThreadStatus, Turn, TurnIdentity,
    TurnOutcome, TurnPhase, TurnRecord, WakeFailure, WakeKind, classify_case_status, decide_turn,
    initial_turn_record, initial_wake_kind, pending_reads_summary, record_turn_wake_failure,
    resolve_stuck_role, runner_failure_episode, short_digest,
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
