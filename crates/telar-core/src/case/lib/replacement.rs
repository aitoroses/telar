use super::engine_errors::EngineError;
use super::needs::{ChildrenQuery, child_matches_need};
use super::{CasePhase, CaseRecord, CaseTable};
use crate::protocol::{
    CaseId, ChildrenCondition, ExactJson, FieldName, FinalStateName, NeedSpec, ProtocolName,
    StepSpec,
};

pub(super) fn ended_in(case: &CaseRecord, states: &[FinalStateName]) -> bool {
    case.snapshot.phase == CasePhase::Closed
        && states
            .iter()
            .any(|fs| &case.snapshot.state == fs.as_state())
}

pub(super) fn replaced(
    table: &CaseTable,
    (parent, child): (&CaseRecord, &CaseRecord),
    protocol: Option<&ProtocolName>,
    (states, field): (&[FinalStateName], Option<&FieldName>),
) -> bool {
    let protocol = protocol.unwrap_or(&child.snapshot.protocol);
    child.snapshot.phase == CasePhase::Cancelled
        && replacements_of(table, parent, field, &child.snapshot.id)
            .any(|by| &by.snapshot.protocol == protocol && ended_in(by, states))
}

pub(super) fn unreplaced(
    table: &CaseTable,
    parent: &CaseRecord,
    (protocol, condition, filter, _): ChildrenQuery<'_>,
) -> Vec<CaseId> {
    let ChildrenCondition::EndedIn(states, field @ Some(_)) = condition else {
        return Vec::new();
    };
    let children = parent.children.iter().filter_map(|id| table.cases.get(id));
    children
        .filter(|child| {
            child.snapshot.phase == CasePhase::Cancelled
                && child_matches_need(parent, child, protocol, filter)
                && !replaced(table, (parent, child), protocol, (states, field.as_ref()))
        })
        .map(|child| child.snapshot.id.clone())
        .collect()
}

pub(super) fn awaits_open_replacement(
    table: &CaseTable,
    parent: &CaseRecord,
    query @ (_, condition, _, _): ChildrenQuery<'_>,
) -> bool {
    let ChildrenCondition::EndedIn(_, field) = condition else {
        return false;
    };
    let pending = unreplaced(table, parent, query);
    !pending.is_empty()
        && pending.iter().all(|part| {
            replacements_of(table, parent, field.as_ref(), part).any(|by| {
                matches!(
                    by.snapshot.phase,
                    CasePhase::Open | CasePhase::FinalPendingEffects
                )
            })
        })
}

pub(super) fn names_replacement(
    rec: &CaseRecord,
    condition: &ChildrenCondition,
    ended: &CaseId,
) -> bool {
    let ChildrenCondition::EndedIn(_, field) = condition else {
        return false;
    };
    pairs(rec, field.as_ref()).any(|(_, by)| by.as_str() == Some(ended.as_str()))
}

pub(super) fn unreplaced_refusal(
    table: &CaseTable,
    rec: &CaseRecord,
    step: &StepSpec,
) -> Option<EngineError> {
    step.needs.iter().find_map(|need| {
        let NeedSpec::Children {
            protocol,
            condition: condition @ ChildrenCondition::EndedIn(_, Some(field)),
            filter,
            allow_empty,
        } = need
        else {
            return None;
        };
        let query = (protocol.as_ref(), condition, filter.as_ref(), *allow_empty);
        let parts = unreplaced(table, rec, query);
        let ids: Vec<&str> = parts.iter().map(CaseId::as_str).collect();
        (!ids.is_empty()).then(|| EngineError::UnsatisfiedNeed {
            reason: format!(
                "children {} ended cancelled with no closed replacement in {field}",
                ids.join(", ")
            ),
            guide: None,
        })
    })
}

fn replacements_of<'a>(
    table: &'a CaseTable,
    parent: &'a CaseRecord,
    field: Option<&FieldName>,
    part: &'a CaseId,
) -> impl Iterator<Item = &'a CaseRecord> {
    pairs(parent, field)
        .filter(move |(listed, _)| listed.as_str() == Some(part.as_str()))
        .filter_map(|(_, by)| CaseId::new(by.as_str()?).ok())
        .filter_map(|by| table.cases.get(&by))
}

fn pairs<'a>(
    rec: &'a CaseRecord,
    field: Option<&FieldName>,
) -> impl Iterator<Item = (&'a ExactJson, &'a ExactJson)> {
    let items = match field.and_then(|f| rec.snapshot.data.get(f.as_str())) {
        Some(ExactJson::Array(items)) => items.as_slice(),
        Some(_) | None => &[],
    };
    items
        .iter()
        .filter_map(|item| Some((item.get("part")?, item.get("by")?)))
}
