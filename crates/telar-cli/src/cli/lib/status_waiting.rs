use super::home::{ErrorRecord, WaitingCheckMap};
use super::show::{append_missing_note, transient_retry_note, waiting_check_note};
use super::status_view::TrailEngine;
use std::collections::BTreeMap;
use telar_core::case::MissingNeed;
use telar_core::protocol::CaseId;
use telar_core::trail::WaitTarget;
use telar_view::build::{StatusCaseKind, format_missing_need_with};

pub(super) fn classify(
    engine: &TrailEngine,
    cid: &CaseId,
    need: &MissingNeed,
    waiting: &WaitingCheckMap,
    transient: &BTreeMap<String, ErrorRecord>,
) -> StatusCaseKind {
    let mut missing = format_missing_need_with(need, |id| engine.snapshot(id), None);
    let wait_note = waiting_check_note(engine, cid, waiting);
    let retry_note = transient_retry_note(engine, cid, transient);
    if wait_note.is_none()
        && retry_note.is_none()
        && let Some(targets) = case_targets(need)
    {
        return StatusCaseKind::Waiting { missing, targets };
    }
    append_missing_note(&mut missing, wait_note.as_deref());
    append_missing_note(&mut missing, retry_note.as_deref());
    StatusCaseKind::waiting(missing)
}

fn case_targets(need: &MissingNeed) -> Option<Vec<String>> {
    let cases = match need {
        MissingNeed::CaseWait { targets, .. } => {
            return targets
                .iter()
                .map(|target| match target {
                    WaitTarget::Case { case_id } => Some(case_id.as_str().to_owned()),
                    WaitTarget::Check { .. } => None,
                })
                .collect();
        }
        MissingNeed::CasesEnded { pending, .. } => pending,
        MissingNeed::Children {
            open, cancelled, ..
        } if cancelled.is_empty() => open,
        MissingNeed::Slot { .. }
        | MissingNeed::Children { .. }
        | MissingNeed::Check { .. }
        | MissingNeed::Parent { .. }
        | MissingNeed::Deadline { .. }
        | MissingNeed::BoundReached { .. }
        | MissingNeed::Authorization { .. }
        | MissingNeed::Message { .. }
        | MissingNeed::NoExit => return None,
    };
    Some(cases.iter().map(|id| id.as_str().to_owned()).collect())
}
