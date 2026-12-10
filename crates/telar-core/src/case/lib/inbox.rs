use super::delivery::{AckStatus, RecordedMessage};
use super::queries::OpenDebt;
use super::{CasePhase, CaseRecord, CaseTable};
use crate::protocol::{CaseId, FactId, MessageKindName};
use crate::seat::{SeatId, SeatRecord, seat_eligible_for_case};
use crate::trail::Fact;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatDelivery {
    Delivered { rendered: String, read: bool },
    Withheld,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatMessage {
    pub case_id: CaseId,
    pub case_phase: CasePhase,
    pub parent_phase: Option<CasePhase>,
    pub message: FactId,
    pub message_kind: MessageKindName,
    pub delivery: SeatDelivery,
    pub ack: AckStatus,
}

impl SeatMessage {
    #[must_use]
    pub const fn is_unread(&self) -> bool {
        matches!(self.delivery, SeatDelivery::Delivered { read: false, .. })
    }

    #[must_use]
    pub const fn is_open_unread(&self) -> bool {
        self.is_unread() && matches!(self.case_phase, CasePhase::Open)
    }

    #[must_use]
    pub const fn is_actionable_unread(&self) -> bool {
        if !self.is_unread() {
            return false;
        }
        if matches!(self.case_phase, CasePhase::Open) {
            return true;
        }
        matches!(self.parent_phase, Some(CasePhase::Open))
    }
}

#[must_use]
pub fn seat_is_actionable(debts: &[OpenDebt], messages: &[SeatMessage]) -> bool {
    debts.iter().any(OpenDebt::is_waiting) || messages.iter().any(SeatMessage::is_actionable_unread)
}

fn seat_message(
    case_id: &CaseId,
    case_phase: CasePhase,
    parent_phase: Option<CasePhase>,
    msg: &RecordedMessage,
    seat_id: &SeatId,
) -> Option<SeatMessage> {
    let delivery = if msg.delivered_seats.contains(seat_id) {
        let read = msg.read_seats.contains(seat_id);
        SeatDelivery::Delivered {
            rendered: msg.rendered.clone(),
            read,
        }
    } else if msg.withheld_from.contains(seat_id) {
        SeatDelivery::Withheld
    } else {
        return None;
    };
    Some(SeatMessage {
        case_id: case_id.clone(),
        case_phase,
        parent_phase,
        message: msg.fact_id.clone(),
        message_kind: msg.message_kind.clone(),
        delivery,
        ack: msg.ack_status,
    })
}

pub(super) fn compute_seat_messages(table: &CaseTable, seat_id: &SeatId) -> Vec<SeatMessage> {
    let mut out = Vec::new();
    for (case_id, rec) in &table.cases {
        let phase = rec.snapshot.phase;
        let parent_phase = rec
            .snapshot
            .parent
            .as_ref()
            .and_then(|parent_id| table.cases.get(parent_id))
            .map(|parent_rec| parent_rec.snapshot.phase);
        out.extend(
            (rec.messages.iter())
                .filter_map(|msg| seat_message(case_id, phase, parent_phase, msg, seat_id)),
        );
    }
    out
}

pub(super) fn compute_seat_cases(table: &CaseTable, seat_id: &SeatId) -> Vec<CaseId> {
    let Some(active) = table.seats.get(seat_id).and_then(SeatRecord::as_active) else {
        return Vec::new();
    };
    let admits = |rec: &&CaseRecord| seat_eligible_for_case(active, rec.seating()).is_some();
    let cases = table.cases.values().filter(admits);
    cases.map(|rec| rec.snapshot.id().clone()).collect()
}

pub(super) fn record_withholding(table: &mut CaseTable, fact: &Fact) {
    let Fact::MessageWithheld {
        case_id,
        message,
        seat_id,
        ..
    } = fact
    else {
        return;
    };
    let rec = table.cases.get_mut(case_id);
    if let Some(msg) = rec.and_then(|rec| rec.messages.iter_mut().find(|m| &m.fact_id == message)) {
        msg.withheld_from.insert(seat_id.clone());
    }
}
