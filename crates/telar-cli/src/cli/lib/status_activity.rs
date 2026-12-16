use super::{CaseSeatStatus, CaseStatus, StatusCaseInput, StatusCaseKind, TrailEngine};
use telar_std::host::TurnPhase;
pub(super) fn can_wait(status: &CaseStatus, seats: &[CaseSeatStatus<'_>]) -> bool {
    !matches!(status, CaseStatus::YourTurn(_))
        && !seats
            .iter()
            .any(|s| s.turn.is_some_and(|t| t.phase == TurnPhase::Woken))
}
pub(super) fn has_work(engine: &TrailEngine, cases: &[StatusCaseInput]) -> bool {
    cases
        .iter()
        .any(|c| !matches!(c.kind, StatusCaseKind::Idle))
        || engine.awaited_checks().iter().any(|c| !c.advisory())
        || !engine.pending_actions().is_empty()
        || engine.next_deadline().is_some()
}
pub(super) fn status_runner_error_code(code: &str) -> &'static str {
    match code {
        "HANDLER_ERROR" => "HANDLER_ERROR",
        "INVALID_RUNNER_OUTPUT" => "INVALID_RUNNER_OUTPUT",
        "RUNNER_NOT_FOUND" => "RUNNER_NOT_FOUND",
        "GRANT_REFUSED" => "GRANT_REFUSED",
        "FILES_ERROR" => "FILES_ERROR",
        "SECRET_NOT_GRANTED" => "SECRET_NOT_GRANTED",
        "SECRET_NOT_FOUND" => "SECRET_NOT_FOUND",
        "SECRET_ERROR" => "SECRET_ERROR",
        "GITHUB_AUTH_MISSING" => "GITHUB_AUTH_MISSING",
        "INVALID_NETWORK_REQUEST" => "INVALID_NETWORK_REQUEST",
        "NETWORK_ERROR" => "NETWORK_ERROR",
        "PROCESS_ERROR" => "PROCESS_ERROR",
        "INVALID_INPUT" => "INVALID_INPUT",
        "INVALID_SEATING" => "INVALID_SEATING",
        "INVALID_RUNNER" => "INVALID_RUNNER",
        "UNKNOWN_RUNNER" => "UNKNOWN_RUNNER",
        _ => "RUNNER_ERROR",
    }
}
