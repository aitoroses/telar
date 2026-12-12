use super::{CaseTable, ReplayError};
use crate::protocol::{ExactJson, FactId};
use crate::seat::{SeatId, SeatPhase};
use crate::trail::{Entry, ExtensionObservation, ExtensionPoint, StepIndex};
use std::collections::BTreeMap;

pub const ASK_INPUT: &str = "telar.ask";
pub const REPLY_INPUT: &str = "telar.reply";
pub const REPLY_READ_INPUT: &str = "telar.reply-read";

pub(super) type UnreadReply = (String, String, u64, u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatReply {
    pub id: FactId,
    pub ask_id: FactId,
    pub question: String,
    pub answer: String,
}

pub(super) enum SeatInput {
    Ask(SeatId),
    Reply(SeatId, usize),
    ReplyRead(SeatId, usize),
    Other,
}

fn refused(reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidReply {
        reason: reason.into(),
    }
}

fn payload<'a>(obs: &'a ExtensionObservation, key: &str) -> Option<&'a ExactJson> {
    let ExtensionPoint::Input(name) = obs.point() else {
        return None;
    };
    obs.extensions()?.exact_entries().get(name)?.get(key)
}

fn text<'a>(obs: &'a ExtensionObservation, key: &str) -> Result<&'a str, ReplayError> {
    payload(obs, key)
        .and_then(ExactJson::as_str)
        .ok_or_else(|| refused(format!("payload needs a string {key}")))
}

fn seat_of(obs: &ExtensionObservation) -> Result<SeatId, ReplayError> {
    SeatId::new(text(obs, "seat")?).map_err(|e| refused(e.to_string()))
}

fn active_seat(table: &CaseTable, obs: &ExtensionObservation) -> Result<SeatId, ReplayError> {
    let seat = seat_of(obs)?;
    let active = table
        .seats
        .get(&seat)
        .is_some_and(|s| s.phase() == SeatPhase::Active);
    active
        .then_some(seat)
        .ok_or_else(|| refused("the asking seat is not bound and active"))
}

fn filled<'a>(obs: &'a ExtensionObservation, key: &str) -> Result<&'a str, ReplayError> {
    let value = text(obs, key)?;
    (!value.trim().is_empty())
        .then_some(value)
        .ok_or_else(|| refused(format!("{key} must not be blank")))
}

pub(super) fn check_seat_input(
    table: &CaseTable,
    obs: &ExtensionObservation,
    provenance: Option<&str>,
) -> Result<SeatInput, ReplayError> {
    let ExtensionPoint::Input(name) = obs.point() else {
        return Ok(SeatInput::Other);
    };
    match name.as_str() {
        ASK_INPUT => {
            filled(obs, "question")?;
            Ok(SeatInput::Ask(active_seat(table, obs)?))
        }
        REPLY_INPUT => {
            let (seat, ask) = (active_seat(table, obs)?, text(obs, "askId")?);
            FactId::new(ask).map_err(|e| refused(e.to_string()))?;
            filled(obs, "answer")?;
            if provenance != Some(format!("{REPLY_INPUT}:{ask}").as_str()) {
                return Err(refused(format!("reply to {ask} has a foreign provenance")));
            }
            let asks = table.open_asks.get(seat.as_str());
            let pos = (asks.and_then(|a| a.iter().position(|(id, _, _)| id == ask)))
                .ok_or_else(|| refused(format!("question {ask} is not open for seat {seat}")))?;
            Ok(SeatInput::Reply(seat, pos))
        }
        REPLY_READ_INPUT => {
            let (seat, reply) = (seat_of(obs)?, text(obs, "replyId")?);
            if provenance != Some(seat.as_str()) {
                return Err(refused(format!("read of {reply} has a foreign provenance")));
            }
            let unread = table.unread_replies.get(&seat);
            let pos = (unread.and_then(|r| r.iter().position(|(id, ..)| id == reply)))
                .ok_or_else(|| refused(format!("reply {reply} is not unread for seat {seat}")))?;
            Ok(SeatInput::ReplyRead(seat, pos))
        }
        _ => Ok(SeatInput::Other),
    }
}

pub(super) fn apply_seat_input(table: &mut CaseTable, entry: &Entry, step: u64, input: SeatInput) {
    let id = entry.id().as_str().to_owned();
    match input {
        SeatInput::Ask(seat) => {
            let ask = (id, entry.at().as_i64(), step);
            table
                .open_asks
                .entry(seat.as_str().to_owned())
                .or_default()
                .push(ask);
        }
        SeatInput::Reply(seat, pos) => {
            let asks = table.open_asks.get_mut(seat.as_str());
            if let Some((ask_id, _, ask_step)) = asks.map(|a| a.remove(pos)) {
                let unread = table.unread_replies.entry(seat.clone()).or_default();
                unread.push((id, ask_id, ask_step, step));
            }
            table.open_asks.retain(|_, asks| !asks.is_empty());
        }
        SeatInput::ReplyRead(seat, pos) => {
            if let Some(unread) = table.unread_replies.get_mut(&seat) {
                unread.remove(pos);
            }
            table.unread_replies.retain(|_, unread| !unread.is_empty());
        }
        SeatInput::Other => {}
    }
}

pub(super) fn seat_replies(
    table: &CaseTable,
    observations: &BTreeMap<StepIndex, ExtensionObservation>,
    seat: &SeatId,
) -> Vec<SeatReply> {
    let field = |step: u64, key: &str| {
        let obs = StepIndex::new(step).and_then(|s| observations.get(&s))?;
        payload(obs, key)?.as_str().map(ToOwned::to_owned)
    };
    let rows = table.unread_replies.get(seat).into_iter().flatten();
    rows.filter_map(|(id, ask_id, ask_step, step)| {
        Some(SeatReply {
            id: FactId::new(id).ok()?,
            ask_id: FactId::new(ask_id).ok()?,
            question: field(*ask_step, "question")?,
            answer: field(*step, "answer")?,
        })
    })
    .collect()
}
