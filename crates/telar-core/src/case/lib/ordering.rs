use super::needs::NeedWorld;
use super::{CaseRecord, CaseTable, ReplayError};
use crate::protocol::{CaseId, JsonInteger, StepSpec};
use crate::world::TimestampMs;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(in crate::case) enum Position {
    Lasting(String),
    Temporary {
        target: String,
        expires: TimestampMs,
    },
}

impl Position {
    fn target(&self) -> &str {
        match self {
            Self::Lasting(target) | Self::Temporary { target, .. } => target,
        }
    }

    pub(super) const fn expiry(&self) -> Option<TimestampMs> {
        match self {
            Self::Lasting(_) => None,
            Self::Temporary { expires, .. } => Some(*expires),
        }
    }
}

pub(super) fn next_expiry(table: &CaseTable) -> Option<TimestampMs> {
    table.order.iter().filter_map(Position::expiry).min()
}

pub(super) fn expire(table: &mut CaseTable, at: TimestampMs) -> bool {
    let count = table.order.len();
    table
        .order
        .retain(|p| p.expiry().is_none_or(|expires| expires > at));
    table.order.len() != count
}

fn position(table: &CaseTable, id: &CaseId, target: &str, at: TimestampMs) -> Option<Position> {
    let answer = table.batch_answers.get(id)?;
    let Some(value) = answer.payload.get("expiresAtMs") else {
        return Some(Position::Lasting(target.to_owned()));
    };
    let raw = value.as_number()?.as_str().parse::<i64>().ok()?;
    let expires = TimestampMs::new(JsonInteger::from_i64(raw)?.as_i64());
    (expires > at).then(|| Position::Temporary {
        target: target.to_owned(),
        expires,
    })
}

fn valid_target(value: &str) -> bool {
    value
        .split_once(':')
        .is_some_and(|(kind, id)| matches!(kind, "case" | "group") && !id.trim().is_empty())
}

pub(super) fn apply_order(
    table: &mut CaseTable,
    id: &CaseId,
    step: &StepSpec,
    at: TimestampMs,
) -> Result<(), ReplayError> {
    let Some(field) = &step.order else {
        return Ok(());
    };
    let invalid = |reason: &str| ReplayError::UnjustifiedEffect {
        case_id: id.as_str().to_owned(),
        reason: reason.to_owned(),
    };
    let value = |key: &str| {
        table
            .batch_answers
            .get(id)?
            .payload
            .get(key)?
            .as_str()
            .filter(|s| !s.trim().is_empty())
    };
    let target = value(field.as_str())
        .filter(|s| valid_target(s))
        .ok_or_else(|| invalid("order target must be case:<id> or group:<key>"))?;
    value("reason").ok_or_else(|| invalid("order requires a reason"))?;
    let change = position(table, id, target, at)
        .ok_or_else(|| invalid("expiresAtMs must be a future integer timestamp"))?;
    let mut order = table.order.clone();
    order.retain(|v| v.target() != target);
    match value("position") {
        Some("clear") if change.expiry().is_none() => (),
        Some("clear") => return Err(invalid("clear cannot have an expiry")),
        Some("first") => order.insert(0, change),
        Some("before") => {
            let before =
                value("before").ok_or_else(|| invalid("order requires a before target"))?;
            let at = order
                .iter()
                .position(|v| v.target() == before)
                .ok_or_else(|| invalid("before target must be another ranked item"))?;
            order.insert(at, change);
        }
        _ => return Err(invalid("order position must be first, before or clear")),
    }
    table.order = order;
    Ok(())
}

pub(super) fn rank((artifacts, table): NeedWorld<'_>, rec: &CaseRecord) -> usize {
    if table.order.is_empty() {
        return usize::MAX;
    }
    let snapshot = &rec.snapshot;
    let group = artifacts
        .get(&snapshot.spec_version)
        .and_then(|spec| spec.protocols().get(&snapshot.protocol))
        .and_then(|proto| proto.order_by.as_ref())
        .and_then(|key| snapshot.data.get(key))
        .and_then(|val| val.as_str());
    table
        .order
        .iter()
        .position(|item| item.target().strip_prefix("case:") == Some(snapshot.id.as_str()))
        .or_else(|| {
            group.and_then(|key| {
                table
                    .order
                    .iter()
                    .position(|item| item.target().strip_prefix("group:") == Some(key))
            })
        })
        .unwrap_or(usize::MAX)
}
