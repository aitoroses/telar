use super::engine_errors::EngineError;
use super::needs::{
    ChildrenQuery, NeedInputs, NeedWorld, PeerEval, UsedNeeds, child_matches_need, eval_need,
};
use super::{CasePhase, CaseRecord, CaseTable};
use crate::protocol::{
    CaseId, ChildrenCondition, ExactJson, FieldName, FinalStateName, NeedSpec, ProtocolName,
    ProtocolSpec, StepSpec,
};
use std::collections::{BTreeMap, BTreeSet};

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
    child.snapshot.phase == CasePhase::Cancelled
        && replacements_of(table, (parent, child), protocol, field).any(|by| ended_in(by, states))
}

pub(super) fn unreplaced(
    table: &CaseTable,
    parent: &CaseRecord,
    query: ChildrenQuery<'_>,
) -> Vec<CaseId> {
    let parts = unreplaced_children(table, parent, query);
    parts.map(|child| child.snapshot.id.clone()).collect()
}

pub(super) fn awaits_open_replacement(
    table: &CaseTable,
    parent: &CaseRecord,
    query @ (protocol, condition, _, _): ChildrenQuery<'_>,
) -> bool {
    let ChildrenCondition::EndedIn(_, field) = condition else {
        return false;
    };
    let mut pending = unreplaced_children(table, parent, query).peekable();
    pending.peek().is_some()
        && pending.all(|child| {
            replacements_of(table, (parent, child), protocol, field.as_ref()).any(|by| {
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
    world @ (_, table): NeedWorld<'_>,
    (proto, step): (&ProtocolSpec, &StepSpec),
    (rec, inputs): (&CaseRecord, NeedInputs<'_>),
    eval: &mut PeerEval<'_>,
) -> Option<EngineError> {
    let target = (&rec.snapshot.id, inputs);
    let mut met = |need: &NeedSpec| {
        let used = &mut UsedNeeds::default();
        eval_need(world, (proto, &step.from), need, target, (used, eval)).is_ok_and(|m| m)
    };
    let mut blocking: BTreeMap<&FieldName, BTreeSet<CaseId>> = BTreeMap::new();
    collect_unreplaced(table, rec, &step.needs, &mut met, &mut blocking);
    let reasons: Vec<String> = blocking
        .iter()
        .map(|(field, parts)| {
            let ids: Vec<&str> = parts.iter().map(CaseId::as_str).collect();
            format!(
                "children {} ended cancelled with no closed replacement in {field}",
                ids.join(", ")
            )
        })
        .collect();
    (!reasons.is_empty()).then(|| EngineError::UnsatisfiedNeed {
        reason: reasons.join("; "),
        guide: None,
    })
}

fn collect_unreplaced<'a>(
    table: &CaseTable,
    rec: &CaseRecord,
    needs: &'a [NeedSpec],
    met: &mut impl FnMut(&NeedSpec) -> bool,
    out: &mut BTreeMap<&'a FieldName, BTreeSet<CaseId>>,
) {
    for need in needs {
        if let NeedSpec::Any { of } = need {
            if !met(need) {
                collect_unreplaced(table, rec, of, met, out);
            }
            continue;
        }
        let NeedSpec::Children {
            protocol,
            condition: condition @ ChildrenCondition::EndedIn(_, Some(field)),
            filter,
            allow_empty,
        } = need
        else {
            continue;
        };
        let query = (protocol.as_ref(), condition, filter.as_ref(), *allow_empty);
        let parts = unreplaced(table, rec, query);
        if !parts.is_empty() {
            out.entry(field).or_default().extend(parts);
        }
    }
}

fn unreplaced_children<'a>(
    table: &'a CaseTable,
    parent: &'a CaseRecord,
    (protocol, condition, filter, _): ChildrenQuery<'a>,
) -> impl Iterator<Item = &'a CaseRecord> {
    let replaceable = match condition {
        ChildrenCondition::EndedIn(states, field @ Some(_)) => Some((states, field.as_ref())),
        ChildrenCondition::EndedIn(_, None)
        | ChildrenCondition::Ended
        | ChildrenCondition::State(_)
        | ChildrenCondition::AnyEndedIn(_) => None,
    };
    replaceable.into_iter().flat_map(move |(states, field)| {
        let children = parent.children.iter().filter_map(|id| table.cases.get(id));
        children.filter(move |child| {
            child.snapshot.phase == CasePhase::Cancelled
                && child_matches_need(parent, child, protocol, filter)
                && !replaced(table, (parent, child), protocol, (states, field))
        })
    })
}

fn replacements_of<'a>(
    table: &'a CaseTable,
    (parent, child): (&'a CaseRecord, &'a CaseRecord),
    protocol: Option<&'a ProtocolName>,
    field: Option<&FieldName>,
) -> impl Iterator<Item = &'a CaseRecord> {
    let protocol = protocol.unwrap_or(&child.snapshot.protocol);
    let part = child.snapshot.id.as_str();
    pairs(parent, field)
        .filter(move |(listed, _)| listed.as_str() == Some(part))
        .filter_map(|(_, by)| CaseId::new(by.as_str()?).ok())
        .filter_map(|by| table.cases.get(&by))
        .filter(move |by| &by.snapshot.protocol == protocol)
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
