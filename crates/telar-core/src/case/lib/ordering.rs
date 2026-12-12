use super::needs::NeedWorld;
use super::{CaseRecord, CaseTable, ReplayError};
use crate::protocol::{CaseId, StepSpec};

fn valid_target(value: &str) -> bool {
    value
        .split_once(':')
        .is_some_and(|(kind, id)| matches!(kind, "case" | "group") && !id.trim().is_empty())
}

pub(super) fn apply_order(
    table: &mut CaseTable,
    id: &CaseId,
    step: &StepSpec,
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
    let mut order = table.order.clone();
    order.retain(|v| v != target);
    match value("position") {
        Some("clear") => (),
        Some("first") => order.insert(0, target.to_owned()),
        Some("before") => {
            let before =
                value("before").ok_or_else(|| invalid("order requires a before target"))?;
            let at = order
                .iter()
                .position(|v| v == before)
                .ok_or_else(|| invalid("before target must be another ranked item"))?;
            order.insert(at, target.to_owned());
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
        .position(|item| item.strip_prefix("case:") == Some(snapshot.id.as_str()))
        .or_else(|| {
            group.and_then(|key| {
                table
                    .order
                    .iter()
                    .position(|item| item.strip_prefix("group:") == Some(key))
            })
        })
        .unwrap_or(usize::MAX)
}
