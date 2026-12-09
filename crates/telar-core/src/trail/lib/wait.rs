use super::{Fact, TrailError, check_allowed_fields, malformed, opt_str, req_data_map, req_str};
use crate::protocol::{CaseId, CheckId, DataMap, ExactJson, NonEmptyString, RoleName};
use crate::seat::SeatId;
use core::fmt::Display;
use std::collections::BTreeMap;

type Obj = BTreeMap<String, ExactJson>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitTarget {
    Case { case_id: CaseId },
    Check { check: CheckId, args: DataMap },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitClearCause {
    Settled,
    Replaced,
    StepTaken,
    SpecMoved,
    BoundLimit,
}

impl WaitClearCause {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Settled => "settled",
            Self::Replaced => "replaced",
            Self::StepTaken => "step-taken",
            Self::SpecMoved => "spec-moved",
            Self::BoundLimit => "bound-limit",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, TrailError> {
        match raw {
            "settled" => Ok(Self::Settled),
            "replaced" => Ok(Self::Replaced),
            "step-taken" => Ok(Self::StepTaken),
            "spec-moved" => Ok(Self::SpecMoved),
            "bound-limit" => Ok(Self::BoundLimit),
            other => Err(malformed(
                "case-wait-cleared",
                format!("unknown cause {other:?}"),
            )),
        }
    }
}

fn text(v: &str) -> ExactJson {
    ExactJson::String(v.to_owned())
}

fn id<'a, T, E: Display>(
    obj: &'a Obj,
    key: &str,
    kind: &str,
    f: impl FnOnce(&'a str) -> Result<T, E>,
) -> Result<T, TrailError> {
    f(req_str(obj, key, kind)?).map_err(|e| malformed(kind, e.to_string()))
}

pub(super) fn parse_wait_fact(kind: &str, obj: &Obj) -> Option<Result<Fact, TrailError>> {
    let parsed = match kind {
        "case-wait-recorded" => parse_wait_recorded(obj),
        "case-wait-cleared" => parse_wait_cleared(obj),
        "case-withdrawn" => parse_case_withdrawn(obj),
        _ => return None,
    };
    Some(parsed)
}

fn parse_wait_recorded(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "case-wait-recorded";
    check_allowed_fields(
        obj,
        &["case_id", "by_seat", "by_role", "targets", "reason"],
        KIND,
    )?;
    let items = obj
        .get("targets")
        .and_then(ExactJson::as_array)
        .ok_or_else(|| malformed(KIND, "missing array field targets"))?;
    if items.is_empty() {
        return Err(malformed(KIND, "targets must not be empty"));
    }
    let targets = items
        .iter()
        .map(parse_wait_target)
        .collect::<Result<Vec<_>, _>>()?;
    let reason = opt_str(obj, "reason", KIND)?
        .map(|s| NonEmptyString::new(s).map_err(|e| malformed(KIND, e.to_string())))
        .transpose()?;
    Ok(Fact::CaseWaitRecorded {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        by_seat: id(obj, "by_seat", KIND, SeatId::new)?,
        by_role: id(obj, "by_role", KIND, RoleName::new)?,
        targets,
        reason,
    })
}

fn parse_wait_target(raw: &ExactJson) -> Result<WaitTarget, TrailError> {
    const KIND: &str = "case-wait-recorded";
    let obj = raw
        .as_object()
        .ok_or_else(|| malformed(KIND, "wait target must be an object"))?;
    match req_str(obj, "kind", KIND)? {
        "case" => {
            check_allowed_fields(obj, &["kind", "case_id"], KIND)?;
            Ok(WaitTarget::Case {
                case_id: id(obj, "case_id", KIND, CaseId::new)?,
            })
        }
        "check" => {
            check_allowed_fields(obj, &["kind", "check", "args"], KIND)?;
            Ok(WaitTarget::Check {
                check: id(obj, "check", KIND, CheckId::new)?,
                args: req_data_map(obj, "args", KIND)?,
            })
        }
        other => Err(malformed(KIND, format!("unknown target kind {other:?}"))),
    }
}

fn parse_wait_cleared(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "case-wait-cleared";
    check_allowed_fields(obj, &["case_id", "cause"], KIND)?;
    Ok(Fact::CaseWaitCleared {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        cause: WaitClearCause::parse(req_str(obj, "cause", KIND)?)?,
    })
}

fn parse_case_withdrawn(obj: &Obj) -> Result<Fact, TrailError> {
    const KIND: &str = "case-withdrawn";
    check_allowed_fields(obj, &["case_id", "by_seat", "by_role", "reason"], KIND)?;
    Ok(Fact::CaseWithdrawn {
        case_id: id(obj, "case_id", KIND, CaseId::new)?,
        by_seat: id(obj, "by_seat", KIND, SeatId::new)?,
        by_role: id(obj, "by_role", KIND, RoleName::new)?,
        reason: id(obj, "reason", KIND, NonEmptyString::new)?,
    })
}

fn encode_wait_target(target: &WaitTarget) -> ExactJson {
    match target {
        WaitTarget::Case { case_id } => ExactJson::Object(BTreeMap::from([
            (String::from("kind"), text("case")),
            (String::from("case_id"), text(case_id.as_str())),
        ])),
        WaitTarget::Check { check, args } => ExactJson::Object(BTreeMap::from([
            (String::from("kind"), text("check")),
            (String::from("check"), text(check.as_str())),
            (String::from("args"), ExactJson::Object(args.clone())),
        ])),
    }
}

pub(super) fn write_wait_fields(fact: &Fact, map: &mut Obj) {
    if let Fact::CaseWaitRecorded {
        case_id,
        by_seat,
        by_role,
        targets,
        reason,
    } = fact
    {
        map.insert("case_id".to_owned(), text(case_id.as_str()));
        map.insert("by_seat".to_owned(), text(by_seat.as_str()));
        map.insert("by_role".to_owned(), text(by_role.as_str()));
        let encoded = targets.iter().map(encode_wait_target).collect();
        map.insert("targets".to_owned(), ExactJson::Array(encoded));
        if let Some(reason) = reason {
            map.insert("reason".to_owned(), text(reason.as_str()));
        }
        return;
    }
    if let Fact::CaseWaitCleared { case_id, cause } = fact {
        map.insert("case_id".to_owned(), text(case_id.as_str()));
        map.insert("cause".to_owned(), text(cause.as_str()));
        return;
    }
    if let Fact::CaseWithdrawn {
        case_id,
        by_seat,
        by_role,
        reason,
    } = fact
    {
        map.insert("case_id".to_owned(), text(case_id.as_str()));
        map.insert("by_seat".to_owned(), text(by_seat.as_str()));
        map.insert("by_role".to_owned(), text(by_role.as_str()));
        map.insert("reason".to_owned(), text(reason.as_str()));
    }
}
