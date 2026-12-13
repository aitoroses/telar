use super::computed::CaseEvaluator;
use super::effects::{ChildOpenPolicy, OpenChildInput, step_open_child_problem};
use super::read::AwaitedCase;
use super::reducer::has_open_children;
use super::replacement::{ended_in, names_replacement, replaced};
use super::steps::step_bound_blocked;
use super::table_apply::resolve_args;
use super::{
    AnswerEvidence, BatchAuthorization, BatchMessage, BoundRule, CasePhase, CaseRecord, CaseTable,
    ComputedHolds, ExactCheckArgs, ReplayError,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, ArgValue, AuthorizationTarget, CaseId, CasesHash, CasesSpec,
    CheckDecl, CheckId, CheckKind, ChildFilter, ChildrenCondition, DataMap, EvaluatorId, ExactJson,
    FieldName, MessageKindName, NeedSpec, ParentNeed, ParentOp, ProtocolName, ProtocolSpec,
    RoleName, SchemaName, SeatLabel, SlotName, StateName, StepName, StepSpec, ValidatorRegistry,
    cmp_exact_json, validate_data_map,
};
use crate::trail::{CheckMethod, Fact, WaitTarget};
use crate::world::CheckEvaluator;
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
    pub child_input: OpenChildInput<'a>,
    pub child_policy: Option<ChildOpenPolicy<'a>>,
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

pub(super) enum PeerEval<'a> {
    Check(&'a ValidatorRegistry, &'a mut dyn CheckEvaluator),
    Case(&'a ValidatorRegistry, &'a mut dyn CaseEvaluator),
}

impl PeerEval<'_> {
    pub(super) const fn validators(&self) -> &ValidatorRegistry {
        let (Self::Check(validators, _) | Self::Case(validators, _)) = self;
        validators
    }

    fn validate_args(&self, spec: &CasesSpec, decl: &CheckDecl, resolved: &DataMap) -> bool {
        let (Self::Check(validators, _) | Self::Case(validators, _)) = self;
        validate_data_map(&decl.input_schema, resolved, spec.schemas(), validators).is_empty()
    }

    fn eval_std(&mut self, evaluator: &EvaluatorId, resolved: &DataMap) -> Option<bool> {
        match self {
            Self::Check(_, evals) => evals.evaluate(evaluator, resolved).ok().map(|e| e.holds()),
            Self::Case(_, evals) => evals
                .evaluate_case(evaluator, resolved)
                .ok()
                .flatten()
                .map(|e| e.holds()),
        }
    }
}

pub(super) type NeedWorld<'a> = (&'a BTreeMap<CasesHash, CasesSpec>, &'a CaseTable);

pub(super) fn eval_step_needs(
    world: NeedWorld<'_>,
    (proto, step): (&ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    inputs: NeedInputs<'_>,
    eval: &mut PeerEval<'_>,
) -> Result<Option<UsedNeeds>, ReplayError> {
    if step_open_child_problem(
        world,
        (case_id, step),
        inputs.child_input,
        eval.validators(),
        inputs.child_policy,
    )
    .is_some()
    {
        return Ok(None);
    }
    let mut used = UsedNeeds::default();
    for need in &step.needs {
        if !eval_need(
            world,
            (proto, &step.from),
            need,
            (case_id, inputs),
            (&mut used, eval),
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
    (used, eval): (&mut UsedNeeds, &mut PeerEval<'_>),
) -> Result<bool, ReplayError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(false);
    };
    match need {
        NeedSpec::Check {
            check,
            args,
            expect,
        } => Ok(eval_check_need(
            artifacts.get(&rec.snapshot.spec_version),
            rec,
            inputs,
            (check, args, *expect),
        )),
        NeedSpec::Any { of } => eval_any_with_bound(world, ctx, of, target, (used, eval)),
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
        NeedSpec::Slot { slot } => Ok(slot_met(world, rec, slot, eval)),
    }
}

type CheckNeed<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>, bool);

fn eval_check_need(
    spec: Option<&CasesSpec>,
    rec: &CaseRecord,
    inputs: NeedInputs<'_>,
    (check, args, expect): CheckNeed<'_>,
) -> bool {
    if spec
        .and_then(|s| s.checks().get(check))
        .is_some_and(|decl| decl.advisory)
    {
        return true;
    }
    resolve_args(args, &rec.snapshot.id, &rec.snapshot.data).is_some_and(|r| {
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
    state: (&mut UsedNeeds, &mut PeerEval<'_>),
) -> Result<bool, ReplayError> {
    if any_matches_answer(ctx, of, inner.answer) {
        inner.bound_eval = BoundEval::Rule;
    }
    eval_any_need(world, ctx, of, (case_id, inner), state)
}

fn eval_any_need(
    world: NeedWorld<'_>,
    ctx: (&ProtocolSpec, &StateName),
    of: &[NeedSpec],
    target: (&CaseId, NeedInputs<'_>),
    (used, eval): (&mut UsedNeeds, &mut PeerEval<'_>),
) -> Result<bool, ReplayError> {
    for b in of {
        let mut branch = *used;
        if eval_need(world, ctx, b, target, (&mut branch, eval))? {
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

pub(super) fn child_matches_need(
    parent: &CaseRecord,
    child: &CaseRecord,
    protocol: Option<&ProtocolName>,
    filter: Option<&ChildFilter>,
) -> bool {
    protocol.is_none_or(|p| &child.snapshot.protocol == p)
        && filter.is_none_or(|f| child_matches_filter(parent, child, f))
}

pub(super) fn children_need_met(
    table: &CaseTable,
    parent: &CaseRecord,
    (protocol, condition, filter, allow_empty): ChildrenQuery<'_>,
) -> bool {
    let mut matched = 0_usize;
    let existential = matches!(condition, ChildrenCondition::AnyEndedIn(_));
    for child in parent
        .children
        .iter()
        .filter_map(|cid| table.cases.get(cid))
    {
        if !child_matches_need(parent, child, protocol, filter) {
            continue;
        }
        matched = matched.saturating_add(1);
        let ok = child_meets(table, (parent, child), protocol, condition);
        if existential && ok {
            return true;
        }
        if !existential && !ok {
            return false;
        }
    }
    !existential && (matched > 0 || allow_empty)
}

fn child_meets(
    table: &CaseTable,
    (parent, child): (&CaseRecord, &CaseRecord),
    protocol: Option<&ProtocolName>,
    condition: &ChildrenCondition,
) -> bool {
    match condition {
        ChildrenCondition::Ended => matches!(
            child.snapshot.phase,
            CasePhase::Closed | CasePhase::Cancelled
        ),
        ChildrenCondition::State(st) => {
            child.snapshot.phase == CasePhase::Open && &child.snapshot.state == st
        }
        ChildrenCondition::EndedIn(states, field) => {
            ended_in(child, states)
                || replaced(table, (parent, child), protocol, (states, field.as_ref()))
        }
        ChildrenCondition::AnyEndedIn(states) => ended_in(child, states),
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
            .any(|step| child_blocks_children_need(table, (parent, child), &step.needs))
    })
}

fn child_blocks_children_need(
    table: &CaseTable,
    (parent, child): (&CaseRecord, &CaseRecord),
    needs: &[NeedSpec],
) -> bool {
    needs.iter().any(|need| match need {
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } => {
            let query = (protocol.as_ref(), condition, filter.as_ref(), *allow_empty);
            child_matches_need(parent, child, query.0, query.2)
                && if matches!(condition, ChildrenCondition::AnyEndedIn(_)) {
                    !children_need_met(table, parent, query)
                } else {
                    !child_meets(table, (parent, child), query.0, condition)
                }
        }
        NeedSpec::Any { of } => child_blocks_children_need(table, (parent, child), of),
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
    world @ (artifacts, table): NeedWorld<'_>,
    case_id: &CaseId,
    eval: &mut PeerEval<'_>,
) -> BTreeSet<CaseId> {
    let mut out = BTreeSet::new();
    let Some(rec) = table.cases.get(case_id) else {
        return out;
    };
    for step in open_steps(artifacts, rec) {
        awaited_by(world, rec, &step.needs, &mut out, eval);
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
    world @ (_, table): NeedWorld<'_>,
    rec: &CaseRecord,
    needs: &[NeedSpec],
    out: &mut BTreeSet<CaseId>,
    eval: &mut PeerEval<'_>,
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
            NeedSpec::Slot { slot } => slot_awaited_cases(world, (rec, slot), out, eval),
            NeedSpec::Any { of } => awaited_by(world, rec, of, out, eval),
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
        NeedSpec::Children { condition, .. } => names_replacement(rec, condition, ended),
        NeedSpec::Any { of } => names_case(of, rec, ended),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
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
    world @ (_, table): NeedWorld<'_>,
    (proto, step): (&ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    computed: Option<ComputedOverlay<'_>>,
    eval: &mut PeerEval<'_>,
) -> bool {
    let inputs = NeedInputs {
        message: table.batch_messages.get(case_id),
        child_input: OpenChildInput::Full(None),
        ..NeedInputs::default()
    }
    .with_overlay(computed);
    matches!(
        eval_step_needs(world, (proto, step), case_id, inputs, eval),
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

fn slot_candidates<'a>(t: &'a CaseTable, slot: &SlotName) -> impl Iterator<Item = &'a CaseRecord> {
    let ids = t.slot_cases.get(slot).into_iter().flatten();
    ids.filter_map(|id| {
        #[cfg(test)]
        super::needs_test::note_slot_visit();
        t.cases.get(id)
    })
}

pub(super) fn slot_occupancy(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    slot: &SlotName,
) -> u64 {
    slot_candidates(table, slot)
        .filter(|rec| case_occupies_slot(artifacts, rec, slot))
        .fold(0_u64, |acc, _| acc.saturating_add(1))
}

type SlotPriorityKey<'a> = (usize, bool, u64, &'a CaseId);

pub(super) fn slot_priority_key<'a>(
    world: NeedWorld<'_>,
    rec: &'a CaseRecord,
    slot: &SlotName,
) -> SlotPriorityKey<'a> {
    let is_new = rec.slot_visits.get(slot).copied().unwrap_or(0) == 0;
    (
        super::ordering::rank(world, rec),
        is_new,
        rec.state_entered_order,
        &rec.snapshot.id,
    )
}

pub(super) fn case_slot_sort_key<'a>(
    world @ (artifacts, _): NeedWorld<'_>,
    rec: &'a CaseRecord,
) -> (u8, usize, bool, u64, &'a CaseId) {
    let min_slot = open_steps(artifacts, rec)
        .flat_map(StepSpec::slot_needs)
        .map(|slot| slot_priority_key(world, rec, slot))
        .min();
    match min_slot {
        Some((rank, is_new, order, id)) => (0, rank, is_new, order, id),
        None => (1, usize::MAX, false, 0, &rec.snapshot.id),
    }
}

pub(super) fn ordinary_occupancy(
    world @ (artifacts, table): NeedWorld<'_>,
    slot: &SlotName,
) -> u64 {
    slot_candidates(table, slot)
        .filter(|rec| {
            case_occupies_slot(artifacts, rec, slot)
                && super::ordering::rank(world, rec) == usize::MAX
        })
        .fold(0_u64, |acc, _| acc.saturating_add(1))
}

pub(super) fn slot_met(
    world @ (artifacts, table): NeedWorld<'_>,
    rec: &CaseRecord,
    slot: &SlotName,
    eval: &mut PeerEval<'_>,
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
    let my_key = slot_priority_key(world, rec, slot);
    let ordinary_limit = limit.get().saturating_sub(limit.reserved());
    let restricted = my_key.0 == usize::MAX && limit.reserved() > 0;
    let mut ordinary = if restricted {
        ordinary_occupancy(world, slot)
    } else {
        0
    };
    let mut peers = 0_u64;
    for peer in slot_candidates(table, slot) {
        if is_higher_priority_ready_peer(world, (rec, peer), (slot, my_key), eval) {
            peers = peers.saturating_add(1);
            if restricted && super::ordering::rank(world, peer) == usize::MAX {
                ordinary = ordinary.saturating_add(1);
            }
        }
    }
    used.saturating_add(peers) < limit.get() && (!restricted || ordinary < ordinary_limit)
}

fn is_higher_priority_ready_peer(
    world @ (artifacts, _): NeedWorld<'_>,
    (rec, peer): (&CaseRecord, &CaseRecord),
    (slot, my_key): (&SlotName, SlotPriorityKey<'_>),
    eval: &mut PeerEval<'_>,
) -> bool {
    peer.snapshot.id != rec.snapshot.id
        && peer.snapshot.phase == CasePhase::Open
        && peer.active_wait.is_none()
        && peer.pending_bound.is_none()
        && !case_occupies_slot(artifacts, peer, slot)
        && slot_priority_key(world, peer, slot) < my_key
        && peer_ready_for_slot(world, peer, slot, eval)
}

pub(super) fn peer_ready_for_slot(
    world @ (artifacts, table): NeedWorld<'_>,
    peer: &CaseRecord,
    slot: &SlotName,
    eval: &mut PeerEval<'_>,
) -> bool {
    let Some(spec) = artifacts.get(&peer.snapshot.spec_version) else {
        return false;
    };
    let Some(proto) = spec.protocols().get(&peer.snapshot.protocol) else {
        return false;
    };
    for step in &proto.steps {
        if step.from != peer.snapshot.state
            || step.optional
            || step_bound_blocked(peer, step)
            || closes_over_open_children(proto, step, table, peer)
            || step_open_child_problem(
                world,
                (&peer.snapshot.id, step),
                OpenChildInput::PreAnswer,
                eval.validators(),
                None,
            )
            .is_some()
            || !step.slot_needs().contains(&slot)
        {
            continue;
        }
        let mut all_met = true;
        for need in &step.needs {
            if !peer_need_met(world, (spec, proto, peer), (need, slot), eval) {
                all_met = false;
                break;
            }
        }
        if all_met {
            return true;
        }
    }
    false
}

fn peer_need_met(
    world @ (artifacts, table): NeedWorld<'_>,
    ctx @ (spec, proto, peer): (&CasesSpec, &ProtocolSpec, &CaseRecord),
    (need, target_slot): (&NeedSpec, &SlotName),
    eval: &mut PeerEval<'_>,
) -> bool {
    match need {
        NeedSpec::Slot { slot } => {
            slot == target_slot
                || case_occupies_slot(artifacts, peer, slot)
                || table.slot_limits.get(slot).is_none_or(|lim| {
                    slot_occupancy(artifacts, table, slot) < lim.get()
                        && (lim.reserved() == 0
                            || super::ordering::rank(world, peer) != usize::MAX
                            || ordinary_occupancy(world, slot)
                                < lim.get().saturating_sub(lim.reserved()))
                })
        }
        NeedSpec::Check {
            check,
            args,
            expect,
        } => peer_check_met((spec, peer), (check, args, *expect), eval),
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
            .any(|b| peer_need_met(world, ctx, (b, target_slot), eval)),
    }
}

fn peer_check_met(
    (spec, peer): (&CasesSpec, &CaseRecord),
    (check, args, expect): CheckNeed<'_>,
    eval: &mut PeerEval<'_>,
) -> bool {
    let Some(decl) = spec.checks().get(check) else {
        return false;
    };
    if decl.advisory {
        return true;
    }
    let CheckKind::Computed(evaluator) = &decl.kind else {
        return eval_check_need(
            Some(spec),
            peer,
            NeedInputs::default(),
            (check, args, expect),
        );
    };
    let Some(resolved) = resolve_args(args, &peer.snapshot.id, &peer.snapshot.data) else {
        return false;
    };
    if !eval.validate_args(spec, decl, &resolved) {
        return false;
    }
    if matches!(evaluator, EvaluatorId::Std(_))
        && let Some(holds) = eval.eval_std(evaluator, &resolved)
    {
        return holds == expect;
    }
    true
}

fn slot_awaited_cases(
    world @ (artifacts, table): NeedWorld<'_>,
    (rec, slot): (&CaseRecord, &SlotName),
    out: &mut BTreeSet<CaseId>,
    eval: &mut PeerEval<'_>,
) {
    if slot_met(world, rec, slot, eval) {
        return;
    }
    let my_key = slot_priority_key(world, rec, slot);
    for peer in slot_candidates(table, slot) {
        if case_occupies_slot(artifacts, peer, slot)
            || is_higher_priority_ready_peer(world, (rec, peer), (slot, my_key), eval)
        {
            out.insert(peer.snapshot.id.clone());
        }
    }
}

pub(super) fn is_waiter_advance_fact(fact: &Fact, waiters: &[CaseId]) -> bool {
    let (Fact::StepTaken { case_id, .. }
    | Fact::CheckObserved {
        case_id,
        method: CheckMethod::Computed { .. } | CheckMethod::ComputedInvalidArgs { .. },
        ..
    }) = fact
    else {
        return false;
    };
    waiters.contains(case_id)
}

pub(super) fn cases_awaiting_slot(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    fact: &Fact,
) -> Vec<CaseId> {
    if table.slot_limits.is_empty()
        || !matches!(
            fact,
            Fact::StepTaken { .. }
                | Fact::CaseClosed { .. }
                | Fact::CaseCancelled { .. }
                | Fact::CaseMoved { .. }
                | Fact::CaseWaitRecorded { .. }
                | Fact::CheckObserved {
                    method: CheckMethod::Observed,
                    ..
                }
                | Fact::BoundLimitReached { .. }
                | Fact::BoundResolved { .. }
                | Fact::CaseOpened { .. }
        )
    {
        return Vec::new();
    }
    open_slot_waiters(artifacts, table)
}

pub(super) fn open_slot_waiters(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
) -> Vec<CaseId> {
    let any_slots = artifacts
        .values()
        .any(|spec| spec.protocols().values().any(|p| !p.slots.is_empty()));
    if !any_slots {
        return Vec::new();
    }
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
