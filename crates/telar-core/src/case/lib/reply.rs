use super::{CaseTable, ReplayError};
use crate::protocol::{CaseId, ExactJson, FactId, JsonInteger, RoleName};
use crate::seat::{SeatId, SeatPhase};
use crate::trail::{Entry, ExtensionObservation, ExtensionOutput, ExtensionPoint, Fact, StepIndex};
use std::collections::BTreeMap;

pub const ASK_INPUT: &str = "telar.ask";
pub const REPLY_INPUT: &str = "telar.reply";
pub const REPLY_READ_INPUT: &str = "telar.reply-read";
const RESERVED: [&str; 3] = [ASK_INPUT, REPLY_INPUT, REPLY_READ_INPUT];

pub(super) type UnreadReply = (String, String, u64, u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatReply {
    pub id: FactId,
    pub ask_id: FactId,
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatQuestion {
    pub id: FactId,
    pub seat: SeatId,
    pub role: RoleName,
    pub cases: Vec<String>,
    pub question: String,
    pub asked_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatInput {
    Ask {
        seat: SeatId,
        question: String,
        cases: Vec<String>,
        asked_at_ms: Option<i64>,
    },
    Reply {
        seat: SeatId,
        ask: FactId,
        answer: String,
    },
    ReplyRead {
        seat: SeatId,
        reply: FactId,
    },
}

pub(super) enum Applied {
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

impl SeatInput {
    pub fn from_entry(entry: &Entry) -> Result<Option<Self>, ReplayError> {
        let Fact::ExtensionObserved(obs) = entry.fact() else {
            return Ok(None);
        };
        Self::from_observation(obs, entry.provenance().reference())
    }

    pub fn from_observation(
        obs: &ExtensionObservation,
        provenance: Option<&str>,
    ) -> Result<Option<Self>, ReplayError> {
        let Some(input) = Self::read(obs)? else {
            return Ok(None);
        };
        let owner = match &input {
            Self::Reply { ask, .. } => format!("{REPLY_INPUT}:{ask}"),
            Self::Ask { seat, .. } | Self::ReplyRead { seat, .. } => seat.to_string(),
        };
        if provenance != Some(owner.as_str()) {
            return Err(refused(format!("input provenance must be {owner}")));
        }
        Ok(Some(input))
    }

    fn read(obs: &ExtensionObservation) -> Result<Option<Self>, ReplayError> {
        let ExtensionPoint::Input(name) = obs.point() else {
            return Ok(None);
        };
        if !RESERVED.contains(&name.as_str()) {
            return Ok(None);
        }
        let entries = obs.extensions().map(ExtensionOutput::exact_entries);
        let entries = entries.ok_or_else(|| refused(format!("{name} needs a payload")))?;
        if (entries.keys()).any(|k| k != name && RESERVED.contains(&k.as_str())) {
            return Err(refused(format!("{name} carries another reserved payload")));
        }
        let p = entries
            .get(name)
            .ok_or_else(|| refused(format!("{name} needs a payload")))?;
        let text = |key: &str| {
            let value = p.get(key).and_then(ExactJson::as_str);
            value.ok_or_else(|| refused(format!("payload needs a string {key}")))
        };
        let filled = |key: &str| {
            let value = text(key)?;
            let blank = value.trim().is_empty();
            (!blank)
                .then(|| value.to_owned())
                .ok_or_else(|| refused(format!("{key} must not be blank")))
        };
        let id = |key: &str| FactId::new(text(key)?).map_err(|e| refused(e.to_string()));
        let seat = SeatId::new(text("seat")?).map_err(|e| refused(e.to_string()))?;
        Ok(Some(match name.as_str() {
            ASK_INPUT => Self::Ask {
                seat,
                question: filled("question")?,
                cases: cases_of(p.get("cases"))?,
                asked_at_ms: asked_at_of(p.get("askedAtMs"))?,
            },
            REPLY_INPUT => Self::Reply {
                seat,
                ask: id("askId")?,
                answer: filled("answer")?,
            },
            _ => Self::ReplyRead {
                seat,
                reply: id("replyId")?,
            },
        }))
    }

    #[must_use]
    pub const fn seat(&self) -> &SeatId {
        match self {
            Self::Ask { seat, .. } | Self::Reply { seat, .. } | Self::ReplyRead { seat, .. } => {
                seat
            }
        }
    }
}

fn cases_of(value: Option<&ExactJson>) -> Result<Vec<String>, ReplayError> {
    let items = value.map_or(Some(&[][..]), ExactJson::as_array);
    let items = items.ok_or_else(|| refused("cases must be an array"))?;
    let id = |v: &ExactJson| Some(CaseId::new(v.as_str()?).ok()?.to_string());
    let cases = items.iter().map(id).collect::<Option<Vec<_>>>();
    cases.ok_or_else(|| refused("cases must hold case ids"))
}

fn asked_at_of(value: Option<&ExactJson>) -> Result<Option<i64>, ReplayError> {
    let Some(value) = value else { return Ok(None) };
    let at = JsonInteger::from_exact(value).map(JsonInteger::as_i64);
    at.map(Some)
        .ok_or_else(|| refused("askedAtMs must be an integer"))
}

fn active(table: &CaseTable, seat: SeatId) -> Result<SeatId, ReplayError> {
    let active = (table.seats.get(&seat)).is_some_and(|s| s.phase() == SeatPhase::Active);
    active
        .then_some(seat)
        .ok_or_else(|| refused("the asking seat is not bound and active"))
}

pub(super) fn check_seat_input(
    table: &CaseTable,
    obs: &ExtensionObservation,
    provenance: Option<&str>,
) -> Result<Applied, ReplayError> {
    match SeatInput::from_observation(obs, provenance)? {
        None => Ok(Applied::Other),
        Some(SeatInput::Ask { seat, .. }) => Ok(Applied::Ask(active(table, seat)?)),
        Some(SeatInput::Reply { seat, ask, .. }) => {
            let seat = active(table, seat)?;
            let asks = table.open_asks.get(seat.as_str());
            let pos = (asks.and_then(|a| a.iter().position(|(id, _, _)| id == ask.as_str())))
                .ok_or_else(|| refused(format!("question {ask} is not open for seat {seat}")))?;
            Ok(Applied::Reply(seat, pos))
        }
        Some(SeatInput::ReplyRead { seat, reply }) => {
            let unread = table.unread_replies.get(&seat);
            let pos = (unread.and_then(|r| r.iter().position(|(id, ..)| id == reply.as_str())))
                .ok_or_else(|| refused(format!("reply {reply} is not unread for seat {seat}")))?;
            Ok(Applied::ReplyRead(seat, pos))
        }
    }
}

pub(super) fn apply_seat_input(table: &mut CaseTable, entry: &Entry, step: u64, input: Applied) {
    let id = entry.id().as_str().to_owned();
    match input {
        Applied::Ask(seat) => {
            let ask = (id, entry.at().as_i64(), step);
            table
                .open_asks
                .entry(seat.as_str().to_owned())
                .or_default()
                .push(ask);
        }
        Applied::Reply(seat, pos) => {
            let asks = table.open_asks.get_mut(seat.as_str());
            if let Some((ask_id, _, ask_step)) = asks.map(|a| a.remove(pos)) {
                let unread = table.unread_replies.entry(seat.clone()).or_default();
                unread.push((id, ask_id, ask_step, step));
            }
            table.open_asks.retain(|_, asks| !asks.is_empty());
        }
        Applied::ReplyRead(seat, pos) => {
            if let Some(unread) = table.unread_replies.get_mut(&seat) {
                unread.remove(pos);
            }
            table.unread_replies.retain(|_, unread| !unread.is_empty());
        }
        Applied::Other => {}
    }
}

fn indexed(
    observations: &BTreeMap<StepIndex, ExtensionObservation>,
    step: u64,
) -> Option<SeatInput> {
    let obs = StepIndex::new(step).and_then(|s| observations.get(&s))?;
    SeatInput::read(obs).ok().flatten()
}

pub(super) fn seat_replies(
    table: &CaseTable,
    observations: &BTreeMap<StepIndex, ExtensionObservation>,
    seat: &SeatId,
) -> Vec<SeatReply> {
    let rows = table.unread_replies.get(seat).into_iter().flatten();
    rows.filter_map(|(id, ask_id, ask_step, step)| {
        let Some(SeatInput::Ask { question, .. }) = indexed(observations, *ask_step) else {
            return None;
        };
        let Some(SeatInput::Reply { answer, .. }) = indexed(observations, *step) else {
            return None;
        };
        let (id, ask_id) = (FactId::new(id).ok()?, FactId::new(ask_id).ok()?);
        Some(SeatReply {
            id,
            ask_id,
            question,
            answer,
        })
    })
    .collect()
}

pub(super) fn open_questions(
    table: &CaseTable,
    observations: &BTreeMap<StepIndex, ExtensionObservation>,
) -> Vec<SeatQuestion> {
    let mut out = Vec::new();
    for (seat, asks) in &table.open_asks {
        let Some(rec) = SeatId::new(seat).ok().and_then(|s| table.seats.get(&s)) else {
            continue;
        };
        for (id, at, step) in asks {
            let Some(SeatInput::Ask {
                seat,
                question,
                cases,
                asked_at_ms,
            }) = indexed(observations, *step)
            else {
                continue;
            };
            out.extend(FactId::new(id).ok().map(|id| SeatQuestion {
                id,
                seat,
                role: rec.role().clone(),
                cases,
                question,
                asked_at_ms: asked_at_ms.unwrap_or(*at),
            }));
        }
    }
    out.sort_by(|a, b| (a.asked_at_ms, a.id.as_str()).cmp(&(b.asked_at_ms, b.id.as_str())));
    out
}
