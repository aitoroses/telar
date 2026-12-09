use super::read::AwaitedCase;
use super::reducer::has_open_children;
use super::steps::step_bound_blocked;
use super::table_apply::resolve_args;
use super::{
    AnswerEvidence, BatchAuthorization, BatchMessage, BoundRule, CasePhase, CaseRecord, CaseTable,
    ComputedHolds, ExactCheckArgs, ReplayError,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, ArgValue, AuthorizationTarget, CaseId, CasesHash, CasesSpec, CheckId,
    ChildFilter, ChildrenCondition, ExactJson, FieldName, MessageKindName, NeedSpec, ParentNeed,
    ParentOp, ProtocolName, ProtocolSpec, RoleName, SchemaName, SeatLabel, SlotName, StateName,
    StepName, StepSpec, cmp_exact_json,
};
use crate::trail::{Fact, WaitTarget};
use core::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const USED_ANS: u8 = 1;
pub(super) const USED_AUTH: u8 = 2;
pub(super) const USED_MSG: u8 = 4;

pub(super) type PossibleComputed = BTreeSet<(CheckId, ExactCheckArgs)>;

#[derive(Clone, Copy)]
pub(super) enum ComputedOverlay<'a> {
    Evaluated(&'a ComputedHolds),
    Possible(&'a PossibleComputed),
}

#[derive(Default, Clone, Copy)]
pub(super) struct UsedNeeds(pub u8);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum BoundEval {
    #[default]
    Rule,
    OrBlocked,
}

#[derive(Clone, Copy, Default)]
pub(super) struct NeedInputs<'a> {
    pub answer: Option<&'a AnswerEvidence>,
    pub auth: Option<&'a BatchAuthorization>,
    pub message: Option<&'a BatchMessage>,
    pub computed: Option<&'a ComputedHolds>,
    pub possible_computed: Option<&'a PossibleComputed>,
    pub bound_eval: BoundEval,
}

impl<'a> NeedInputs<'a> {
    pub(super) const fn with_overlay(mut self, overlay: Option<ComputedOverlay<'a>>) -> Self {
        match overlay {
            Some(ComputedOverlay::Evaluated(c)) => self.computed = Some(c),
            Some(ComputedOverlay::Possible(p)) => self.possible_computed = Some(p),
            None => {}
        }
        self
    }
}

fn unj_auth(cid: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::UnjustifiedAuthorization {
        case_id: cid.as_str().to_owned(),
        reason: reason.into(),
    }
}

pub(super) type NeedWorld<'a> = (&'a BTreeMap<CasesHash, CasesSpec>, &'a CaseTable);

pub(super) fn eval_step_needs(
    world: NeedWorld<'_>,
    (proto, step): (&ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    inputs: NeedInputs<'_>,
) -> Result<Option<UsedNeeds>, ReplayError> {
    let mut used = UsedNeeds::default();
    for need in &step.needs {
        if !eval_need(
            world,
            (proto, &step.from),
            need,
            (case_id, inputs),
            &mut used,
        )? {
            return Ok(None);
        }
    }
    Ok(Some(used))
}

pub(super) fn eval_need(
    world @ (artifacts, table): NeedWorld<'_>,
    ctx @ (proto, _): (&ProtocolSpec, &StateName),
    need: &NeedSpec,
    target @ (case_id, inputs): (&CaseId, NeedInputs<'_>),
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(false);
    };
    match need {
        NeedSpec::Check {
            check,
            args,
            expect,
        } => Ok(eval_check_need(rec, inputs, (check, args, *expect))),
        NeedSpec::Any { of } => eval_any_with_bound(world, ctx, of, target, used),
        NeedSpec::Answer {
            roles,
            shape,
            variants,
            seat_label,
        } => Ok(eval_answer_need(
            ctx,
            inputs.answer,
            (roles, shape, variants.as_deref(), seat_label.as_ref()),
            used,
        )),
        NeedSpec::Authorization(target_auth) => eval_auth_need(target_auth, target, rec, used),
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } => Ok(children_need_met(
            table,
            rec,
            (protocol.as_ref(), condition, filter.as_ref(), *allow_empty),
        )),
        NeedSpec::Message {
            message_kind,
            from_roles,
        } => Ok(eval_message_need(
            inputs.message,
            (message_kind, from_roles),
            used,
        )),
        NeedSpec::BoundReached { step } => Ok(bound_reached_met(proto, rec, step, inputs)),
        NeedSpec::CasesEnded { field } => Ok(cases_ended_met(table, rec, field)),
        NeedSpec::Parent(need) => Ok(parent_need_met(table, rec, need)),
        NeedSpec::Slot { slot } => Ok(slot_met(artifacts, table, rec, slot)),
    }
}

type CheckNeed<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>, bool);

fn eval_check_need(
    rec: &CaseRecord,
    inputs: NeedInputs<'_>,
    (check, args, expect): CheckNeed<'_>,
) -> bool {
    resolve_args(args, &rec.snapshot.data).is_some_and(|r| {
        let key = (check.clone(), ExactCheckArgs(r));
        rec.observations.get(&key) == Some(&expect)
            || inputs
                .computed
                .is_some_and(|c| c.get(&key) == Some(&expect))
            || inputs.possible_computed.is_some_and(|p| p.contains(&key))
    })
}

fn eval_message_need(
    message: Option<&BatchMessage>,
    (message_kind, from_roles): (&MessageKindName, &[RoleName]),
    used: &mut UsedNeeds,
) -> bool {
    let ok = message.is_some_and(|m| {
        &m.message_kind == message_kind
            && m.from_role.as_ref().is_some_and(|r| from_roles.contains(r))
    });
    used.0 |= if ok { USED_MSG } else { 0 };
    ok
}

fn eval_any_with_bound(
    world: NeedWorld<'_>,
    ctx: (&ProtocolSpec, &StateName),
    of: &[NeedSpec],
    (case_id, mut inner): (&CaseId, NeedInputs<'_>),
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    if any_matches_answer(ctx, of, inner.answer) {
        inner.bound_eval = BoundEval::Rule;
    }
    eval_any_need(world, ctx, of, (case_id, inner), used)
}

fn eval_any_need(
    world: NeedWorld<'_>,
    ctx: (&ProtocolSpec, &StateName),
    of: &[NeedSpec],
    target: (&CaseId, NeedInputs<'_>),
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    for b in of {
        let mut branch = *used;
        if eval_need(world, ctx, b, target, &mut branch)? {
            *used = branch;
            return Ok(true);
        }
    }
    Ok(false)
}

fn any_matches_answer(
    ctx: (&ProtocolSpec, &StateName),
    of: &[NeedSpec],
    answer: Option<&AnswerEvidence>,
) -> bool {
    of.iter().any(|need| match need {
        NeedSpec::Answer {
            roles,
            shape,
            variants,
            seat_label,
        } => {
            let mut ignored = UsedNeeds::default();
            eval_answer_need(
                ctx,
                answer,
                (roles, shape, variants.as_deref(), seat_label.as_ref()),
                &mut ignored,
            )
        }
        NeedSpec::Any { of } => any_matches_answer(ctx, of, answer),
        NeedSpec::Check { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. } => false,
    })
}

type AnswerExpect<'a> = (
    &'a [RoleName],
    &'a SchemaName,
    Option<&'a [String]>,
    Option<&'a SeatLabel>,
);

fn eval_answer_need(
    (proto, step_from): (&ProtocolSpec, &StateName),
    answer: Option<&AnswerEvidence>,
    (roles, shape, variants, seat_label): AnswerExpect<'_>,
    used: &mut UsedNeeds,
) -> bool {
    let Some(a) = answer else {
        return false;
    };
    let v_ok = variants.is_none_or(|vs| {
        proto
            .role_answer_shapes
            .get(&(step_from.clone(), a.role.clone()))
            .and_then(AdmittedRoleAnswerShape::tag)
            .and_then(|tag| a.payload.get(tag))
            .and_then(ExactJson::as_str)
            .is_some_and(|t| vs.iter().any(|v| v == t))
    });
    let label_ok = seat_label.is_none_or(|label| label.is_held_by(&a.labels));
    let ok = roles.contains(&a.role) && a.shape.as_schema() == Some(shape) && v_ok && label_ok;
    if ok {
        used.0 |= USED_ANS;
    }
    ok
}

fn eval_auth_need(
    target: &AuthorizationTarget,
    (case_id, inputs): (&CaseId, NeedInputs<'_>),
    rec: &CaseRecord,
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    let Some(auth) = inputs.auth else {
        return Ok(false);
    };
    let class = &auth.class;
    let expected = target
        .resolve_class(&rec.snapshot.data)
        .map_err(|r| unj_auth(case_id, r))?;
    if class != &expected {
        return Err(unj_auth(
            case_id,
            format!("expected {expected}, got {class}"),
        ));
    }
    if let Some(a) = inputs.answer
        && (auth.by_seat != a.seat_id || auth.by_role != a.role)
    {
        return Err(unj_auth(
            case_id,
            "authorization seat/role disagrees with causal answer",
        ));
    }
    used.0 |= USED_AUTH;
    Ok(true)
}

pub(super) fn bound_reached_marked(
    proto: &ProtocolSpec,
    rec: &CaseRecord,
    step: &StepName,
) -> bool {
    proto
        .step_by_name(step)
        .and_then(StepSpec::bound_key)
        .is_some_and(|k| rec.reached_bounds.contains(&k))
}

pub(super) fn bound_reached_met(
    proto: &ProtocolSpec,
    rec: &CaseRecord,
    step: &StepName,
    inputs: NeedInputs<'_>,
) -> bool {
    if matches!(inputs.bound_eval, BoundEval::OrBlocked) {
        return proto
            .step_by_name(step)
            .is_some_and(|s| bound_reached_marked(proto, rec, step) || step_bound_blocked(rec, s));
    }
    if rec.rules.bound_rule == BoundRule::Linked {
        return bound_reached_marked(proto, rec, step);
    }
    proto
        .step_by_name(step)
        .and_then(StepSpec::bound_key)
        .is_some_and(|k| {
            let c = rec.bound_counts.get(&k).copied().unwrap_or(0);
            rec.effective_bounds
                .get(&k)
                .is_some_and(|lim| c >= lim.get())
        })
}

pub(super) type ChildrenQuery<'a> = (
    Option<&'a ProtocolName>,
    &'a ChildrenCondition,
    Option<&'a ChildFilter>,
    bool,
);

pub(super) fn children_need_met(
    table: &CaseTable,
    parent: &CaseRecord,
    (protocol, condition, filter, allow_empty): ChildrenQuery<'_>,
) -> bool {
    let mut matched = 0_usize;
    for child in parent
        .children
        .iter()
        .filter_map(|cid| table.cases.get(cid))
    {
        if protocol.is_some_and(|p| &child.snapshot.protocol != p) {
            continue;
        }
        if let Some(f) = filter
            && !child_matches_filter(parent, child, f)
        {
            continue;
        }
        matched = matched.saturating_add(1);
        if !child_meets(child, condition) {
            return false;
        }
    }
    matched > 0 || allow_empty
}

fn child_meets(child: &CaseRecord, condition: &ChildrenCondition) -> bool {
    match condition {
        ChildrenCondition::Ended => matches!(
            child.snapshot.phase,
            CasePhase::Closed | CasePhase::Cancelled
        ),
        ChildrenCondition::State(st) => {
            child.snapshot.phase == CasePhase::Open && &child.snapshot.state == st
        }
        ChildrenCondition::EndedIn(fs) => {
            child.snapshot.phase == CasePhase::Closed && &child.snapshot.state == fs.as_state()
        }
    }
}

pub(super) fn cases_ended_met(table: &CaseTable, rec: &CaseRecord, field: &FieldName) -> bool {
    let Some(ExactJson::Array(refs)) = rec.snapshot.data.get(field.as_str()) else {
        return false;
    };
    refs.iter().all(|listed| {
        referenced_case(table, listed).is_some_and(|case| {
            matches!(
                case.snapshot.phase,
                CasePhase::Closed | CasePhase::Cancelled
            )
        })
    })
}

pub(super) fn parent_need_met(table: &CaseTable, rec: &CaseRecord, need: &ParentNeed) -> bool {
    let Some(parent) = (rec.snapshot.parent.as_ref()).and_then(|pid| table.cases.get(pid)) else {
        return false;
    };
    let pval = parent.snapshot.data.get(need.parent_field().as_str());
    let cval = rec.snapshot.data.get(need.child_field().as_str());
    let (Some(pval), Some(cval)) = (pval, cval) else {
        return false;
    };
    let equal = cmp_exact_json(cval, pval) == Ordering::Equal;
    match need.op() {
        ParentOp::Eq => equal,
        ParentOp::Ne => !equal,
    }
}

pub(super) fn awaits_open_parent(table: &CaseTable, rec: &CaseRecord, need: &ParentNeed) -> bool {
    let parent = (rec.snapshot.parent.as_ref()).and_then(|pid| table.cases.get(pid));
    parent.is_some_and(|p| p.snapshot.phase == CasePhase::Open)
        && !parent_need_met(table, rec, need)
}

pub(super) fn parent_awaits_child(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    child: &CaseRecord,
) -> bool {
    let parent = (child.snapshot.parent.as_ref()).and_then(|pid| table.cases.get(pid));
    parent.is_some_and(|parent| {
        open_steps(artifacts, parent)
            .filter(|step| !step_bound_blocked(parent, step))
            .any(|step| child_blocks_children_need((parent, child), &step.needs))
    })
}

fn child_blocks_children_need(
    (parent, child): (&CaseRecord, &CaseRecord),
    needs: &[NeedSpec],
) -> bool {
    needs.iter().any(|need| match need {
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            ..
        } => {
            protocol
                .as_ref()
                .is_none_or(|p| &child.snapshot.protocol == p)
                && filter
                    .as_ref()
                    .is_none_or(|f| child_matches_filter(parent, child, f))
                && !child_meets(child, condition)
        }
        NeedSpec::Any { of } => child_blocks_children_need((parent, child), of),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. } => false,
    })
}

pub(super) fn awaits_open_case(table: &CaseTable, rec: &CaseRecord, field: &FieldName) -> bool {
    !cases_ended_met(table, rec, field) && open_listed(table, rec, field).next().is_some()
}

fn open_listed<'a>(
    table: &'a CaseTable,
    rec: &'a CaseRecord,
    field: &FieldName,
) -> impl Iterator<Item = &'a CaseId> {
    let refs = match rec.snapshot.data.get(field.as_str()) {
        Some(ExactJson::Array(refs)) => refs.as_slice(),
        Some(_) | None => &[],
    };
    refs.iter()
        .filter_map(|listed| referenced_case(table, listed))
        .filter(|case| {
            matches!(
                case.snapshot.phase,
                CasePhase::Open | CasePhase::FinalPendingEffects
            )
        })
        .map(|case| &case.snapshot.id)
}

pub(super) fn listed_cases(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    rec: &CaseRecord,
) -> Vec<AwaitedCase> {
    let proto = (rec.snapshot.phase == CasePhase::Open)
        .then(|| artifacts.get(rec.snapshot.spec_version()))
        .flatten()
        .and_then(|spec| spec.protocols().get(rec.snapshot.protocol()));
    let mut fields = Vec::new();
    let steps = proto.map_or(&[][..], |proto| proto.steps.as_slice());
    for step in steps.iter().filter(|step| step.from == rec.snapshot.state) {
        collect_ended_fields(&step.needs, &mut fields);
    }
    let listed =
        fields
            .into_iter()
            .filter_map(|field| match rec.snapshot.data.get(field.as_str()) {
                Some(ExactJson::Array(refs)) => Some(refs.iter()),
                _ => None,
            });
    let mut out: Vec<AwaitedCase> = Vec::new();
    for item in listed.flatten() {
        let phase = referenced_case(table, item).map(|case| case.snapshot.phase);
        let id = item
            .as_str()
            .filter(|id| !out.iter().any(|seen| seen.case == *id));
        if let Some(id) = id {
            out.push(AwaitedCase {
                case: id.to_owned(),
                phase,
            });
        }
    }
    if let Some(wait) = &rec.active_wait {
        for target in &wait.targets {
            if let WaitTarget::Case { case_id } = target
                && !out.iter().any(|seen| seen.case == case_id.as_str())
            {
                let phase = table.cases.get(case_id).map(|case| case.snapshot.phase);
                out.push(AwaitedCase {
                    case: case_id.as_str().to_owned(),
                    phase,
                });
            }
        }
    }
    out
}

fn collect_ended_fields<'a>(needs: &'a [NeedSpec], out: &mut Vec<&'a FieldName>) {
    for need in needs {
        match need {
            NeedSpec::CasesEnded { field } if !out.contains(&field) => out.push(field),
            NeedSpec::Any { of } => collect_ended_fields(of, out),
            NeedSpec::CasesEnded { .. }
            | NeedSpec::Check { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. } => {}
        }
    }
}

pub(super) fn cases_awaiting(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    fact: &Fact,
) -> Vec<CaseId> {
    let (Fact::CaseClosed { case_id, .. } | Fact::CaseCancelled { case_id, .. }) = fact else {
        return Vec::new();
    };
    let waits = |rec: &&CaseRecord| {
        open_step_needs_any(artifacts, rec, |needs| names_case(needs, rec, case_id))
    };
    let waiting = table.cases.values().filter(waits);
    waiting.map(|rec| rec.snapshot.id.clone()).collect()
}

pub(super) fn children_awaiting_parent(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    fact: &Fact,
) -> Vec<CaseId> {
    let Fact::CaseDataRecorded { case_id, .. } = fact else {
        return Vec::new();
    };
    let children = table.cases.get(case_id).map(|rec| &rec.children);
    let children = children.into_iter().flatten();
    let awaiting = children
        .filter_map(|cid| table.cases.get(cid))
        .filter(|rec| open_step_needs_any(artifacts, rec, needs_parent));
    awaiting.map(|rec| rec.snapshot.id.clone()).collect()
}

pub(super) fn case_awaited_cases(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
) -> BTreeSet<CaseId> {
    let mut out = BTreeSet::new();
    let Some(rec) = table.cases.get(case_id) else {
        return out;
    };
    for step in open_steps(artifacts, rec) {
        awaited_by(artifacts, table, rec, &step.needs, &mut out);
    }
    if rec.snapshot.phase == CasePhase::Open {
        awaited_by_active_wait(table, rec, &mut out);
    }
    out
}

fn awaited_by_active_wait(table: &CaseTable, rec: &CaseRecord, out: &mut BTreeSet<CaseId>) {
    let Some(wait) = &rec.active_wait else {
        return;
    };
    for target in &wait.targets {
        let WaitTarget::Case { case_id: target_id } = target else {
            continue;
        };
        let open = table.cases.get(target_id).is_some_and(|c| {
            matches!(
                c.snapshot.phase,
                CasePhase::Open | CasePhase::FinalPendingEffects
            )
        });
        if open {
            out.insert(target_id.clone());
        }
    }
}

fn awaited_by(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    rec: &CaseRecord,
    needs: &[NeedSpec],
    out: &mut BTreeSet<CaseId>,
) {
    for need in needs {
        match need {
            NeedSpec::Parent(need) => {
                if awaits_open_parent(table, rec, need) {
                    out.extend(rec.snapshot.parent.iter().cloned());
                }
            }
            NeedSpec::CasesEnded { field } => {
                if !cases_ended_met(table, rec, field) {
                    out.extend(open_listed(table, rec, field).cloned());
                }
            }
            NeedSpec::Slot { slot } => slot_awaited_cases(artifacts, table, rec, slot, out),
            NeedSpec::Any { of } => awaited_by(artifacts, table, rec, of, out),
            NeedSpec::Check { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn open_steps<'a>(
    artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    rec: &'a CaseRecord,
) -> impl Iterator<Item = &'a StepSpec> {
    let proto = (rec.snapshot.phase == CasePhase::Open)
        .then(|| artifacts.get(rec.snapshot.spec_version()))
        .flatten()
        .and_then(|spec| spec.protocols().get(rec.snapshot.protocol()));
    (proto.into_iter())
        .flat_map(|proto| proto.steps.iter())
        .filter(|step| step.from == rec.snapshot.state)
}

fn open_step_needs_any(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    rec: &CaseRecord,
    pred: impl Fn(&[NeedSpec]) -> bool,
) -> bool {
    open_steps(artifacts, rec).any(|step| pred(&step.needs))
}

fn needs_parent(needs: &[NeedSpec]) -> bool {
    needs.iter().any(|need| match need {
        NeedSpec::Parent(_) => true,
        NeedSpec::Any { of } => needs_parent(of),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Slot { .. } => false,
    })
}

fn names_case(needs: &[NeedSpec], rec: &CaseRecord, ended: &CaseId) -> bool {
    needs.iter().any(|need| match need {
        NeedSpec::CasesEnded { field } => matches!(
            rec.snapshot.data.get(field.as_str()),
            Some(ExactJson::Array(refs)) if refs.iter().any(|r| r.as_str() == Some(ended.as_str()))
        ),
        NeedSpec::Any { of } => names_case(of, rec, ended),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. } => false,
    })
}

pub(super) fn referenced_case<'a>(
    table: &'a CaseTable,
    listed: &ExactJson,
) -> Option<&'a CaseRecord> {
    let id = CaseId::new(listed.as_str()?).ok()?;
    table.cases.get(&id)
}

fn child_matches_filter(parent: &CaseRecord, child: &CaseRecord, filter: &ChildFilter) -> bool {
    let Some(pval) = parent.snapshot.data.get(filter.parent_field().as_str()) else {
        return false;
    };
    let Some(cval) = child.snapshot.data.get(filter.child_field().as_str()) else {
        return false;
    };
    cmp_exact_json(cval, pval) == Ordering::Equal
}

pub(super) fn step_blocked(
    proto: &ProtocolSpec,
    step: &StepSpec,
    table: &CaseTable,
    case_id: &CaseId,
) -> bool {
    table.cases.get(case_id).is_none_or(|rec| {
        rec.pending_bound.is_some()
            || closes_over_open_children(proto, step, table, rec)
            || step_bound_blocked(rec, step)
    })
}

pub(super) fn closes_over_open_children(
    proto: &ProtocolSpec,
    step: &StepSpec,
    table: &CaseTable,
    rec: &CaseRecord,
) -> bool {
    proto.is_final(&step.to) && !step.cancels_children() && has_open_children(table, rec)
}

pub(super) fn step_needs_hold(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    (proto, step): (&ProtocolSpec, &StepSpec),
    table: &CaseTable,
    case_id: &CaseId,
    computed: Option<ComputedOverlay<'_>>,
) -> bool {
    let inputs = NeedInputs {
        message: table.batch_messages.get(case_id),
        ..NeedInputs::default()
    }
    .with_overlay(computed);
    matches!(
        eval_step_needs((artifacts, table), (proto, step), case_id, inputs),
        Ok(Some(_))
    )
}

pub(super) fn case_occupies_slot(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    rec: &CaseRecord,
    slot: &SlotName,
) -> bool {
    matches!(
        rec.snapshot.phase,
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) && artifacts
        .get(&rec.snapshot.spec_version)
        .and_then(|spec| spec.protocols().get(&rec.snapshot.protocol))
        .is_some_and(|proto| proto.slot_contains(slot, &rec.snapshot.state))
}

pub(super) fn slot_occupancy(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    slot: &SlotName,
) -> u64 {
    table
        .cases
        .values()
        .filter(|rec| case_occupies_slot(artifacts, rec, slot))
        .fold(0_u64, |acc, _| acc.saturating_add(1))
}

pub(super) fn slot_priority_key<'a>(
    rec: &'a CaseRecord,
    slot: &SlotName,
) -> (bool, u64, &'a CaseId) {
    let is_new = rec.slot_visits.get(slot).copied().unwrap_or(0) == 0;
    (is_new, rec.state_entered_order, &rec.snapshot.id)
}

pub(super) fn case_slot_sort_key<'a>(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    rec: &'a CaseRecord,
) -> (u8, bool, u64, &'a CaseId) {
    let min_slot = open_steps(artifacts, rec)
        .flat_map(StepSpec::slot_needs)
        .map(|slot| slot_priority_key(rec, slot))
        .min();
    match min_slot {
        Some((is_new, order, id)) => (0, is_new, order, id),
        None => (1, false, 0, &rec.snapshot.id),
    }
}

pub(super) fn slot_met(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    rec: &CaseRecord,
    slot: &SlotName,
) -> bool {
    if case_occupies_slot(artifacts, rec, slot) {
        return true;
    }
    let Some(limit) = table.slot_limits.get(slot) else {
        return true;
    };
    let used = slot_occupancy(artifacts, table, slot);
    if used >= limit.get() {
        return false;
    }
    let my_key = slot_priority_key(rec, slot);
    let peers = table
        .cases
        .values()
        .filter(|peer| is_higher_priority_ready_peer(artifacts, table, (rec, peer), slot, my_key))
        .fold(0_u64, |acc, _| acc.saturating_add(1));
    used.saturating_add(peers) < limit.get()
}

fn is_higher_priority_ready_peer(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (rec, peer): (&CaseRecord, &CaseRecord),
    slot: &SlotName,
    my_key: (bool, u64, &CaseId),
) -> bool {
    peer.snapshot.id != rec.snapshot.id
        && peer.snapshot.phase == CasePhase::Open
        && peer.active_wait.is_none()
        && peer.pending_bound.is_none()
        && !case_occupies_slot(artifacts, peer, slot)
        && slot_priority_key(peer, slot) < my_key
        && peer_ready_for_slot(artifacts, table, peer, slot)
}

fn peer_ready_for_slot(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    peer: &CaseRecord,
    slot: &SlotName,
) -> bool {
    let Some(proto) = artifacts
        .get(&peer.snapshot.spec_version)
        .and_then(|spec| spec.protocols().get(&peer.snapshot.protocol))
    else {
        return false;
    };
    proto.steps.iter().any(|step| {
        step.from == peer.snapshot.state
            && !step.optional
            && !step_bound_blocked(peer, step)
            && !closes_over_open_children(proto, step, table, peer)
            && step.slot_needs().contains(&slot)
            && step
                .needs
                .iter()
                .all(|need| peer_need_met((artifacts, table), (proto, peer), need, slot))
    })
}

fn peer_need_met(
    (artifacts, table): NeedWorld<'_>,
    (proto, peer): (&ProtocolSpec, &CaseRecord),
    need: &NeedSpec,
    target_slot: &SlotName,
) -> bool {
    match need {
        NeedSpec::Slot { slot } => {
            slot == target_slot
                || case_occupies_slot(artifacts, peer, slot)
                || table
                    .slot_limits
                    .get(slot)
                    .is_none_or(|lim| slot_occupancy(artifacts, table, slot) < lim.get())
        }
        NeedSpec::Check {
            check,
            args,
            expect,
        } => eval_check_need(peer, NeedInputs::default(), (check, args, *expect)),
        NeedSpec::Answer { .. } => true,
        NeedSpec::Authorization(target) => target.resolve_class(&peer.snapshot.data).is_ok(),
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } => children_need_met(
            table,
            peer,
            (protocol.as_ref(), condition, filter.as_ref(), *allow_empty),
        ),
        NeedSpec::Message {
            message_kind,
            from_roles,
        } => eval_message_need(
            table.batch_messages.get(&peer.snapshot.id),
            (message_kind, from_roles),
            &mut UsedNeeds::default(),
        ),
        NeedSpec::BoundReached { step } => {
            bound_reached_met(proto, peer, step, NeedInputs::default())
        }
        NeedSpec::CasesEnded { field } => cases_ended_met(table, peer, field),
        NeedSpec::Parent(need) => parent_need_met(table, peer, need),
        NeedSpec::Any { of } => of
            .iter()
            .any(|b| peer_need_met((artifacts, table), (proto, peer), b, target_slot)),
    }
}

fn slot_awaited_cases(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    rec: &CaseRecord,
    slot: &SlotName,
    out: &mut BTreeSet<CaseId>,
) {
    if slot_met(artifacts, table, rec, slot) {
        return;
    }
    let my_key = slot_priority_key(rec, slot);
    for peer in table.cases.values() {
        if case_occupies_slot(artifacts, peer, slot)
            || is_higher_priority_ready_peer(artifacts, table, (rec, peer), slot, my_key)
        {
            out.insert(peer.snapshot.id.clone());
        }
    }
}

pub(super) fn cases_awaiting_slot(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    fact: &Fact,
) -> Vec<CaseId> {
    if !matches!(
        fact,
        Fact::StepTaken { .. }
            | Fact::CaseClosed { .. }
            | Fact::CaseCancelled { .. }
            | Fact::CaseMoved { .. }
            | Fact::CaseWaitRecorded { .. }
    ) {
        return Vec::new();
    }
    open_slot_waiters(artifacts, table)
}

pub(super) fn open_slot_waiters(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
) -> Vec<CaseId> {
    table
        .cases
        .values()
        .filter(|rec| {
            rec.snapshot.phase == CasePhase::Open
                && open_steps(artifacts, rec).any(|step| !step.slot_needs().is_empty())
        })
        .map(|rec| rec.snapshot.id.clone())
        .collect()
}
