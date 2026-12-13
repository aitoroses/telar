use super::lib::iso;
use crate::doc::Cancelled;
use telar_core::case::{CasePhase, CaseSnapshot};
use telar_core::world::TimestampMs;

pub(super) fn shown_state(snap: &CaseSnapshot) -> &str {
    match snap.phase() {
        CasePhase::Cancelled => CasePhase::Cancelled.as_str(),
        CasePhase::Open | CasePhase::FinalPendingEffects | CasePhase::Closed => {
            snap.state().as_str()
        }
    }
}

pub(super) fn cancelled(snap: &CaseSnapshot, ended_at: TimestampMs) -> Option<Cancelled> {
    (snap.phase() == CasePhase::Cancelled).then(|| Cancelled {
        at: iso(ended_at),
        reason: snap.cancel_reason().unwrap_or_default().to_owned(),
    })
}
