use super::codec::{Obj as Fields, encode_attempt, parse_attempt};
use super::{Fact, FactId, TrailError, check_allowed_fields, malformed, req_str};
use crate::protocol::{CaseId, ExactJson, JsonInteger, JsonNumber, NonEmptyString, RoleName};
use crate::seat::SeatId;
use core::fmt::Display;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissActionKind {
    Redeliver,
    Open,
}

impl MissActionKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Redeliver => "redeliver",
            Self::Open => "open",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "redeliver" => Some(Self::Redeliver),
            "open" => Some(Self::Open),
            _ => None,
        }
    }
}

type Obj = BTreeMap<String, ExactJson>;

fn text(v: &str) -> ExactJson {
    ExactJson::String(v.to_owned())
}

fn int(v: JsonInteger) -> ExactJson {
    ExactJson::Number(JsonNumber::from_json_integer(v))
}

fn id<'a, T, E: Display>(
    obj: &'a Obj,
    key: &str,
    kind: &str,
    f: impl FnOnce(&'a str) -> Result<T, E>,
) -> Result<T, TrailError> {
    f(req_str(obj, key, kind)?).map_err(|e| malformed(kind, e.to_string()))
}

pub(super) fn parse_ack_fact(kind: &str, obj: &Obj) -> Option<Result<Fact, TrailError>> {
    let parsed = match kind {
        "clock-advanced" => parse_clock(obj),
        "message-read" => check_allowed_fields(obj, &["case_id", "message", "seat_id"], kind)
            .and_then(|()| {
                Ok(Fact::MessageRead {
                    case_id: id(obj, "case_id", kind, CaseId::new)?,
                    message: id(obj, "message", kind, FactId::new)?,
                    seat_id: id(obj, "seat_id", kind, SeatId::new)?,
                })
            }),
        "message-acked" => parse_acked(obj),
        "ack-missed" => parse_missed(obj),
        "ack-miss-open-refused" => parse_open_refused(obj),
        _ => return None,
    };
    Some(parsed)
}

fn parse_clock(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "clock-advanced";
    check_allowed_fields(obj, &["at_ms"], KIND)?;
    let at = obj
        .get("at_ms")
        .and_then(JsonInteger::from_exact)
        .ok_or_else(|| malformed(KIND, "at_ms must be an integer"))?;
    Ok(Fact::ClockAdvanced { at_ms: at })
}

fn parse_acked(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "message-acked";
    check_allowed_fields(
        obj,
        &["case_id", "message", "seat_id", "role", "payload"],
        KIND,
    )?;
    let payload = obj
        .get("payload")
        .and_then(ExactJson::as_object)
        .cloned()
        .ok_or_else(|| malformed(KIND, "missing object field payload"))?;
    Ok(Fact::MessageAcked {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        message: id(obj, "message", KIND, FactId::new)?,
        seat_id: id(obj, "seat_id", KIND, SeatId::new)?,
        role: id(obj, "role", KIND, RoleName::new)?,
        payload,
    })
}

fn parse_missed(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "ack-missed";
    check_allowed_fields(obj, &["case_id", "message", "attempt", "action"], KIND)?;
    let action = MissActionKind::parse(req_str(obj, "action", KIND)?)
        .ok_or_else(|| malformed(KIND, "action must be redeliver or open"))?;
    Ok(Fact::AckMissed {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        message: id(obj, "message", KIND, FactId::new)?,
        attempt: parse_attempt(Fields(obj, KIND))?,
        action,
    })
}

fn parse_open_refused(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "ack-miss-open-refused";
    let fields = ["case_id", "message", "attempt", "code", "problems"];
    check_allowed_fields(obj, &fields, KIND)?;
    let problems = (obj.get("problems").and_then(ExactJson::as_array))
        .ok_or_else(|| malformed(KIND, "missing array field problems"))?
        .iter()
        .map(|p| {
            let text = p
                .as_str()
                .ok_or_else(|| malformed(KIND, "a problem is text"))?;
            NonEmptyString::new(text).map_err(|e| malformed(KIND, e.to_string()))
        })
        .collect::<Result<_, _>>()?;
    Ok(Fact::AckMissOpenRefused {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        message: id(obj, "message", KIND, FactId::new)?,
        attempt: parse_attempt(Fields(obj, KIND))?,
        code: id(obj, "code", KIND, NonEmptyString::new)?,
        problems,
    })
}

const fn ack_subject(fact: &Fact) -> Option<(&CaseId, &FactId)> {
    if let Fact::MessageRead {
        case_id, message, ..
    }
    | Fact::MessageAcked {
        case_id, message, ..
    }
    | Fact::AckMissed {
        case_id, message, ..
    }
    | Fact::AckMissOpenRefused {
        case_id, message, ..
    } = fact
    {
        Some((case_id, message))
    } else {
        None
    }
}

pub(super) fn write_ack_fields(fact: &Fact, map: &mut Obj) {
    let mut put = |k: &str, v: ExactJson| {
        map.insert(k.to_owned(), v);
    };
    if let Fact::ClockAdvanced { at_ms } = fact {
        put("at_ms", int(*at_ms));
        return;
    }
    let Some((case_id, message)) = ack_subject(fact) else {
        return;
    };
    put("case_id", text(case_id.as_str()));
    put("message", text(message.as_str()));
    if let Fact::MessageRead { seat_id, .. } = fact {
        put("seat_id", text(seat_id.as_str()));
    }
    if let Fact::MessageAcked {
        seat_id,
        role,
        payload,
        ..
    } = fact
    {
        put("seat_id", text(seat_id.as_str()));
        put("role", text(role.as_str()));
        put("payload", ExactJson::Object(payload.clone()));
    }
    if let Fact::AckMissed {
        attempt, action, ..
    } = fact
    {
        put("attempt", encode_attempt(*attempt));
        put("action", text(action.as_str()));
    }
    if let Fact::AckMissOpenRefused {
        attempt,
        code,
        problems,
        ..
    } = fact
    {
        put("attempt", encode_attempt(*attempt));
        put("code", text(code.as_str()));
        let problems = problems.iter().map(|p| text(p.as_str()));
        put("problems", ExactJson::Array(problems.collect()));
    }
}
