use super::computed::{Selector, evaluate_step_computed, select_step};
use super::digest::digest_effects;
use super::effects::{EffectContext, EffectProblem, PendingEffect, recompute_step_effects};
use super::queries::bound_opens_owner_step;
use super::read::AwaitedCase;
use super::reducer::has_open_children;
use super::reducer::map_open_data_problem;
use super::{
    AnswerEvidence, BatchAnswer, BatchAuthorization, BatchMessage, BoundRule, CasePhase,
    CaseRecord, CaseTable, ComputedHolds, ExactCheckArgs, PendingAction, PendingBound, ReplayError,
    Seams, StepMove, UNDECIDED_CHECKS, impossible_step, join_display, proto_for,
    require_pinned_case, resolve_args,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, AuthorizationTarget, BoundKey, BoundLimit, CaseId, CasesHash,
    CasesSpec, ChildFilter, ChildrenCondition, DataMap, ExactJson, FactId, FieldName, JsonInteger,
    NeedSpec, NonEmptyString, ProtocolName, ProtocolSpec, RecordMode, RoleName, SchemaName,
    SeatLabel, StateName, StepName, StepSpec, ValidatorRegistry, cmp_exact_json, validate_data_map,
};
use crate::trail::{
    BoundResolution, BoundResolutionKind, ChildEndOutcome, Fact, MessageOrigin, OpenOrigin,
    TrailError,
};
use core::cmp::Ordering;
use std::collections::{BTreeMap, VecDeque};

pub(super) const USED_ANS: u8 = 1;
pub(super) const USED_AUTH: u8 = 2;
pub(super) const USED_MSG: u8 = 4;

#[derive(Default, Clone, Copy)]
pub(super) struct UsedNeeds(pub u8);

#[derive(Clone, Copy, Default)]
pub(super) struct NeedInputs<'a> {
    pub answer: Option<&'a AnswerEvidence>,
    pub auth: Option<&'a BatchAuthorization>,
    pub message: Option<&'a BatchMessage>,
    pub computed: Option<&'a ComputedHolds>,
}

fn inv_bound(cid: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::InvalidBound {
        case_id: cid.as_str().to_owned(),
        reason: reason.into(),
    }
}

fn unj_eff(cid: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::UnjustifiedEffect {
        case_id: cid.as_str().to_owned(),
        reason: reason.into(),
    }
}

fn unj_auth(cid: &CaseId, reason: impl Into<String>) -> ReplayError {
    ReplayError::UnjustifiedAuthorization {
        case_id: cid.as_str().to_owned(),
        reason: reason.into(),
    }
}

pub(super) fn verify_child_effect_open(
    table: &mut CaseTable,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        origin:
            OpenOrigin::ChildEffect {
                parent_case_id,
                parent_step,
            },
        data,
        ..
    } = fact
    else {
        return Ok(());
    };
    let role = for_role
        .clone()
        .ok_or_else(|| ReplayError::UnjustifiedChildOpen {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("missing for_role"),
        })?;
    let expected = PendingEffect::OpenChild {
        parent_case_id: parent_case_id.clone(),
        parent_step: parent_step.clone(),
        protocol: protocol.clone(),
        for_role: role,
        scope: scope.clone(),
        data: data.clone(),
    };
    if parent.as_ref() != Some(parent_case_id)
        || table.pending_effects.pop_front().as_ref() != Some(&expected)
    {
        return Err(ReplayError::UnjustifiedChildOpen {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("does not match pending open-child effect"),
        });
    }
    Ok(())
}

pub(super) fn verify_step_effect_message(
    table: &mut CaseTable,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::MessageRecorded {
        case_id,
        origin: MessageOrigin::StepEffect { step },
        from_role,
        to_role,
        message_kind,
        payload,
        rendered,
    } = fact
    else {
        return Ok(());
    };
    let expected = PendingEffect::EmitMessage {
        case_id: case_id.clone(),
        step: step.clone(),
        from_role: from_role.clone(),
        to_role: to_role.clone(),
        message_kind: message_kind.clone(),
        payload: payload.clone(),
        rendered: rendered.clone(),
    };
    if table.pending_effects.pop_front().as_ref() != Some(&expected) {
        return Err(unj_eff(case_id, "message does not match pending effect"));
    }
    Ok(())
}

pub(super) fn apply_action_requested(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (fact, fact_id): (&Fact, &FactId),
) -> Result<(), ReplayError> {
    let Fact::ActionRequested {
        case_id,
        step,
        action,
        args,
    } = fact
    else {
        return Ok(());
    };
    let _ = require_pinned_case(table, case_id, spec.cases_hash())?;
    let expected = PendingEffect::CallAction {
        case_id: case_id.clone(),
        step: step.clone(),
        action: action.clone(),
        args: args.clone(),
    };
    if table.pending_effects.pop_front().as_ref() != Some(&expected) {
        return Err(unj_eff(case_id, "action does not match pending effect"));
    }
    table.pending_actions.insert(
        fact_id.clone(),
        PendingAction::new(
            case_id.clone(),
            fact_id.clone(),
            step.clone(),
            action.clone(),
            args.clone(),
        ),
    );
    Ok(())
}

pub(super) fn apply_action_completed(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::ActionCompleted {
        case_id,
        request,
        action,
        ..
    } = fact
    else {
        return Ok(());
    };
    let _ = require_pinned_case(table, case_id, spec.cases_hash())?;
    let Some(pending) = table.pending_actions.remove(request) else {
        return Err(unj_eff(
            case_id,
            "action-completed does not match a pending action",
        ));
    };
    if pending.case_id() != case_id || pending.action() != action {
        return Err(unj_eff(
            case_id,
            "action-completed disagrees with pending action",
        ));
    }
    Ok(())
}

pub(super) fn apply_data_recorded(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let Fact::CaseDataRecorded {
        case_id,
        field,
        mode,
        value,
    } = fact
    else {
        return Ok(());
    };
    let expected = PendingEffect::RecordData {
        case_id: case_id.clone(),
        field: field.clone(),
        mode: *mode,
        value: value.clone(),
    };
    if table.pending_effects.pop_front().as_ref() != Some(&expected) {
        return Err(unj_eff(case_id, "data does not match pending effect"));
    }
    let rec = require_pinned_case(table, case_id, spec.cases_hash())?;
    let proto = proto_for(spec, &rec.snapshot.protocol)?;
    mutate_case_data(case_id, &mut rec.snapshot.data, field, *mode, value)?;
    let errs = validate_data_map(
        &proto.data_schema,
        &rec.snapshot.data,
        spec.schemas(),
        validators,
    );
    if !errs.is_empty() {
        return Err(ReplayError::InvalidCaseData {
            case_id: case_id.as_str().to_owned(),
            message: join_display(errs),
        });
    }
    let digests = digest_effects(proto, (case_id, field), &rec.snapshot.data).map_err(|err| {
        ReplayError::InvalidCaseData {
            case_id: case_id.as_str().to_owned(),
            message: err.to_string(),
        }
    })?;
    for effect in digests.into_iter().rev() {
        table.pending_effects.push_front(effect);
    }
    Ok(())
}

fn mutate_case_data(
    case_id: &CaseId,
    data: &mut DataMap,
    field: &str,
    mode: RecordMode,
    value: &ExactJson,
) -> Result<(), ReplayError> {
    if mode == RecordMode::Set {
        data.insert(field.to_owned(), value.clone());
        return Ok(());
    }
    let entry = data
        .entry(field.to_owned())
        .or_insert_with(|| ExactJson::Array(Vec::new()));
    let ExactJson::Array(arr) = entry else {
        return Err(ReplayError::InvalidCaseData {
            case_id: case_id.as_str().to_owned(),
            message: format!("non-array field {field:?}"),
        });
    };
    arr.push(value.clone());
    Ok(())
}

pub(super) fn apply_bound_limit(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::BoundLimitReached {
        case_id,
        bound,
        step,
        limit,
        owner_role,
    } = fact
    else {
        return Ok(());
    };
    let rec = require_pinned_case(table, case_id, spec.cases_hash())?;
    let proto = proto_for(spec, &rec.snapshot.protocol)?;
    let Some(step_spec) = proto.step_by_name(step) else {
        return Err(inv_bound(case_id, format!("step {step} is not bounded")));
    };
    let Some((resolved_key, bspec)) = proto.resolve_bound(step_spec) else {
        return Err(inv_bound(case_id, format!("step {step} is not bounded")));
    };
    let count = rec.bound_counts.get(bound).copied().unwrap_or(0);
    if rec.snapshot.phase != CasePhase::Open
        || rec.pending_bound.is_some()
        || step_spec.from != rec.snapshot.state
        || &resolved_key != bound
        || rec.effective_bounds.get(bound) != Some(limit)
        || count != limit.get()
        || &bspec.on_limit != owner_role
        || rec.locked_bounds.contains(bound)
        || rec.reached_bounds.contains(bound)
    {
        return Err(inv_bound(
            case_id,
            "bound-limit-reached does not match case bound state",
        ));
    }
    let before = rec.clone();
    let linked = links_at_limit(proto, table, &before, (bound, owner_role));
    let rec = require_pinned_case(table, case_id, spec.cases_hash())?;
    if linked {
        rec.reached_bounds.insert(bound.clone());
    } else {
        rec.pending_bound = Some(PendingBound {
            bound: bound.clone(),
            step: step.clone(),
            limit: *limit,
            owner_role: owner_role.clone(),
        });
    }
    Ok(())
}

fn links_at_limit(
    proto: &ProtocolSpec,
    table: &CaseTable,
    before: &CaseRecord,
    (bound, owner): (&BoundKey, &RoleName),
) -> bool {
    let mut after = before.clone();
    after.reached_bounds.insert(bound.clone());
    before.rules.bound_rule == BoundRule::Linked
        && bound_opens_owner_step(proto, table, (before, &after), owner)
}

pub(super) fn apply_bound_resolved(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::BoundResolved {
        case_id,
        bound,
        step,
        resolution,
        note,
    } = fact
    else {
        return Ok(());
    };
    let ans = table.batch_answers.remove(case_id).ok_or_else(|| {
        inv_bound(
            case_id,
            "bound-resolved requires causal answer-recorded in batch",
        )
    })?;
    let rec = require_pinned_case(table, case_id, spec.cases_hash())?;
    let Some(pb) = rec.pending_bound.clone() else {
        return Err(inv_bound(case_id, "no pending bound limit on case"));
    };
    let parsed = BoundResolution::from_exact(&ExactJson::Object(ans.payload.clone()))
        .map_err(|e| inv_bound(case_id, e.to_string()))?;
    if &pb.bound != bound
        || &pb.step != step
        || ans.role != pb.owner_role
        || !ans.shape.is_bound_resolution()
        || parsed.kind() != *resolution
        || parsed.note() != note
    {
        return Err(inv_bound(
            case_id,
            "bound-resolved disagrees with pending bound or causal answer",
        ));
    }
    rec.pending_bound = None;
    match resolution {
        BoundResolutionKind::Hold => {
            rec.locked_bounds.insert(bound.clone());
        }
        BoundResolutionKind::Abort => {
            queue_abort_tree(table, case_id, note);
        }
    }
    Ok(())
}

fn queue_abort_tree(table: &mut CaseTable, root: &CaseId, note: &NonEmptyString) {
    let mut queue = VecDeque::from([root.clone()]);
    while let Some(id) = queue.pop_front() {
        let Some(rec) = table.cases.get(&id) else {
            continue;
        };
        if !matches!(
            rec.snapshot.phase,
            CasePhase::Open | CasePhase::FinalPendingEffects
        ) {
            continue;
        }
        if table.pending_aborts.insert(id, note.clone()).is_none() {
            queue.extend(rec.children.iter().cloned());
        }
    }
}

pub(super) fn apply_child_ended(
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::ChildEnded {
        parent_case_id: parent_id,
        child_case_id: child_id,
        protocol,
        outcome,
    } = fact
    else {
        return Ok(());
    };
    let _ = require_pinned_case(table, parent_id, spec.cases_hash())?;
    let Some(child) = table.cases.get(child_id) else {
        return Err(ReplayError::InvalidChildEnded {
            case_id: parent_id.as_str().to_owned(),
            reason: format!("unknown child {child_id}"),
        });
    };
    let expected = match outcome {
        ChildEndOutcome::Closed => CasePhase::Closed,
        ChildEndOutcome::Cancelled => CasePhase::Cancelled,
    };
    if child.snapshot.parent.as_ref() != Some(parent_id)
        || &child.snapshot.protocol != protocol
        || child.snapshot.phase != expected
        || table.pending_child_ended.remove(child_id)
            != Some((parent_id.clone(), protocol.clone(), *outcome))
    {
        return Err(ReplayError::InvalidChildEnded {
            case_id: parent_id.as_str().to_owned(),
            reason: String::from("child-ended disagrees with child case state"),
        });
    }
    Ok(())
}

pub(super) fn apply_step_taken_t5a(
    table: &mut CaseTable,
    spec: &CasesSpec,
    case_id: &CaseId,
    mv: &StepMove<'_>,
    (validators, evaluators): Seams<'_>,
) -> Result<(), ReplayError> {
    let (proto, step_spec) = verify_step_preconditions(table, spec, case_id, mv)?;
    let recorded = table.batch_checks.remove(case_id).unwrap_or_default();
    let mut sel = Selector {
        validators,
        evaluators,
    };
    let used = verify_step_decision(
        table,
        (spec, proto, step_spec),
        case_id,
        &recorded,
        &mut sel,
    )?;
    let (ans, msg) = consume_batch_inputs(table, case_id, used);
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    let ctx = EffectContext {
        case_id,
        case_data: &rec.snapshot.data,
        case_for_role: rec.snapshot.for_role.as_ref(),
        batch_answer: ans.as_ref(),
        batch_message: msg.as_ref(),
    };
    let effects = recompute_step_effects(step_spec, &ctx, &table.cases, (spec, validators))
        .map_err(|p| match p {
            EffectProblem::ChildOpen(err) => map_open_data_problem(case_id, err),
            EffectProblem::Unjustified(reason) => unj_eff(case_id, reason),
        })?;
    let Some(rec) = table.cases.get_mut(case_id) else {
        return Ok(());
    };
    if let Some(key) = step_spec.bound_key() {
        let c = rec.bound_counts.entry(key).or_insert(0);
        *c = c.saturating_add(1);
    }
    rec.snapshot.state = mv.to.clone();
    rec.snapshot.visit = next_visit(rec.snapshot.visit())?;
    rec.observations.clear();
    if proto.is_final(mv.to) {
        rec.snapshot.phase = CasePhase::FinalPendingEffects;
    }
    table.pending_effects.extend(effects);
    Ok(())
}

fn verify_step_decision(
    table: &CaseTable,
    (spec, proto, step): (&CasesSpec, &ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    recorded: &[Fact],
    sel: &mut Selector<'_>,
) -> Result<UsedNeeds, ReplayError> {
    let undecided = |reason: String| ReplayError::UndecidedStep {
        case_id: case_id.as_str().to_owned(),
        step: step.name.as_str().to_owned(),
        reason,
    };
    let evaluated = evaluate_step_computed((spec, table), case_id, step, sel)
        .map_err(|e| undecided(e.to_string()))?
        .unwrap_or_default();
    let inputs = NeedInputs {
        answer: table.batch_answers.get(case_id).map(|b| &b.evidence),
        auth: table.batch_authorizations.get(case_id),
        message: table.batch_messages.get(case_id),
        computed: Some(&evaluated.holds),
    };
    let Some(used) = eval_step_needs(proto, step, table, case_id, inputs)? else {
        return Err(ReplayError::UnjustifiedTransition {
            case_id: case_id.as_str().to_owned(),
            step: step.name.as_str().to_owned(),
        });
    };
    let mut expected = evaluated.facts;
    if used.0 & USED_ANS == 0 && used.0 & USED_MSG != 0 {
        verify_first_message_step(proto, step, table, case_id, inputs)?;
    } else if used.0 & USED_ANS == 0 {
        let decision = select_step(table, (spec, proto), case_id, sel)
            .map_err(|e| undecided(e.to_string()))?;
        if decision.step.map(|s| &s.name) != Some(&step.name) {
            let chosen = decision.step.map_or("no step", |s| s.name.as_str());
            return Err(undecided(format!("live takes {chosen}")));
        }
        expected = decision.facts;
    }
    if expected != recorded {
        return Err(undecided(String::from(UNDECIDED_CHECKS)));
    }
    Ok(used)
}

fn consume_batch_inputs(
    table: &mut CaseTable,
    case_id: &CaseId,
    used: UsedNeeds,
) -> (Option<BatchAnswer>, Option<BatchMessage>) {
    let ans = (used.0 & USED_ANS != 0)
        .then(|| table.batch_answers.remove(case_id))
        .flatten();
    if used.0 & USED_AUTH != 0 {
        table.batch_authorizations.remove(case_id);
    }
    let msg = (used.0 & USED_MSG != 0)
        .then(|| table.batch_messages.remove(case_id))
        .flatten();
    (ans, msg)
}

fn next_visit(current: u64) -> Result<JsonInteger, ReplayError> {
    JsonInteger::from_u64(current.saturating_add(1)).ok_or_else(|| {
        ReplayError::InvalidTrailEntry(TrailError::MalformedPayload {
            kind: String::from("step-taken"),
            message: String::from("visit exceeds safe integer range"),
        })
    })
}

pub(super) fn select_message_step<'a>(
    table: &CaseTable,
    proto: &'a ProtocolSpec,
    rec: &CaseRecord,
    inputs: NeedInputs<'_>,
) -> Option<&'a StepSpec> {
    let mut locked_match = None;
    for step in proto.steps.iter().filter(|s| {
        s.from == rec.snapshot.state && !closes_over_open_children(proto, s, table, rec)
    }) {
        if !matches!(
            eval_step_needs(proto, step, table, &rec.snapshot.id, inputs),
            Ok(Some(u)) if u.0 & USED_MSG != 0
        ) {
            continue;
        }
        if !step
            .bound_key()
            .is_some_and(|k| rec.locked_bounds.contains(&k))
        {
            return Some(step);
        }
        locked_match.get_or_insert(step);
    }
    locked_match
}

fn verify_first_message_step(
    proto: &ProtocolSpec,
    step_spec: &StepSpec,
    table: &CaseTable,
    case_id: &CaseId,
    inputs: NeedInputs<'_>,
) -> Result<(), ReplayError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    let mi = NeedInputs {
        answer: None,
        auth: inputs.auth,
        message: inputs.message,
        computed: None,
    };
    if select_message_step(table, proto, rec, mi).map(|s| &s.name) != Some(&step_spec.name) {
        return Err(ReplayError::UnjustifiedTransition {
            case_id: case_id.as_str().to_owned(),
            step: step_spec.name.as_str().to_owned(),
        });
    }
    Ok(())
}

pub(super) fn step_bound_blocked(rec: &CaseRecord, step: &StepSpec) -> bool {
    let Some(key) = step.bound_key() else {
        return false;
    };
    let count = rec.bound_counts.get(&key).copied().unwrap_or(0);
    let max = rec
        .effective_bounds
        .get(&key)
        .copied()
        .map_or(0, BoundLimit::get);
    rec.locked_bounds.contains(&key) || count >= max
}

fn verify_step_preconditions<'a>(
    table: &CaseTable,
    spec: &'a CasesSpec,
    case_id: &CaseId,
    mv: &StepMove<'_>,
) -> Result<(&'a ProtocolSpec, &'a StepSpec), ReplayError> {
    let rec = table
        .cases
        .get(case_id)
        .ok_or_else(|| ReplayError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        })?;
    if &rec.snapshot.spec_version != spec.cases_hash() {
        return Err(ReplayError::PinnedVersionMismatch {
            case_id: case_id.as_str().to_owned(),
            expected: rec.snapshot.spec_version.as_str().to_owned(),
            actual: spec.cases_hash().as_str().to_owned(),
        });
    }
    let proto = proto_for(spec, &rec.snapshot.protocol)?;
    let Some(step_spec) = proto.step_by_name(mv.step) else {
        return Err(impossible_step(case_id, mv));
    };
    if rec.snapshot.phase != CasePhase::Open
        || &rec.snapshot.state != mv.from
        || rec.snapshot.visit != mv.visit
        || &step_spec.from != mv.from
        || &step_spec.to != mv.to
    {
        return Err(impossible_step(case_id, mv));
    }
    if rec.pending_bound.is_some() {
        return Err(inv_bound(
            case_id,
            format!("pending bound blocks step {}", mv.step),
        ));
    }
    if step_bound_blocked(rec, step_spec) {
        return Err(inv_bound(
            case_id,
            format!("bound exhausted or locked for step {}", mv.step),
        ));
    }
    Ok((proto, step_spec))
}

pub(super) fn eval_step_needs(
    proto: &ProtocolSpec,
    step: &StepSpec,
    table: &CaseTable,
    case_id: &CaseId,
    inputs: NeedInputs<'_>,
) -> Result<Option<UsedNeeds>, ReplayError> {
    let mut used = UsedNeeds::default();
    for need in &step.needs {
        if !eval_need(
            (proto, &step.from),
            need,
            table,
            (case_id, inputs),
            &mut used,
        )? {
            return Ok(None);
        }
    }
    Ok(Some(used))
}

pub(super) fn eval_need(
    (proto, step_from): (&ProtocolSpec, &StateName),
    need: &NeedSpec,
    table: &CaseTable,
    (case_id, inputs): (&CaseId, NeedInputs<'_>),
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(false);
    };
    match need {
        NeedSpec::Check { check, args } => {
            Ok(resolve_args(args, &rec.snapshot.data).is_some_and(|r| {
                let key = (check.clone(), ExactCheckArgs(r));
                rec.observations.get(&key) == Some(&true)
                    || inputs.computed.is_some_and(|c| c.get(&key) == Some(&true))
            }))
        }
        NeedSpec::Any { of } => {
            eval_any_need((proto, step_from), of, table, (case_id, inputs), used)
        }
        NeedSpec::Answer {
            roles,
            shape,
            variants,
            seat_label,
        } => Ok(eval_answer_need(
            (proto, step_from),
            inputs.answer,
            (roles, shape, variants.as_deref(), seat_label.as_ref()),
            used,
        )),
        NeedSpec::Authorization(target) => eval_auth_need(target, (case_id, inputs), rec, used),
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
        } => {
            let ok = inputs.message.is_some_and(|m| {
                &m.message_kind == message_kind
                    && m.from_role.as_ref().is_some_and(|r| from_roles.contains(r))
            });
            used.0 |= if ok { USED_MSG } else { 0 };
            Ok(ok)
        }
        NeedSpec::BoundReached { step } => Ok(bound_reached_met(proto, rec, step)),
        NeedSpec::CasesEnded { field } => Ok(cases_ended_met(table, rec, field)),
    }
}

fn eval_any_need(
    ctx: (&ProtocolSpec, &StateName),
    of: &[NeedSpec],
    table: &CaseTable,
    target: (&CaseId, NeedInputs<'_>),
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    for b in of {
        let mut branch = *used;
        if eval_need(ctx, b, table, target, &mut branch)? {
            *used = branch;
            return Ok(true);
        }
    }
    Ok(false)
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

pub(super) fn bound_reached_met(proto: &ProtocolSpec, rec: &CaseRecord, step: &StepName) -> bool {
    proto
        .step_by_name(step)
        .and_then(StepSpec::bound_key)
        .is_some_and(|k| {
            if rec.rules.bound_rule == BoundRule::Linked {
                return rec.reached_bounds.contains(&k);
            }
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
        let ok = match condition {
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
        };
        if !ok {
            return false;
        }
    }
    matched > 0 || allow_empty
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

pub(super) fn awaits_open_case(table: &CaseTable, rec: &CaseRecord, field: &FieldName) -> bool {
    let Some(ExactJson::Array(refs)) = rec.snapshot.data.get(field.as_str()) else {
        return false;
    };
    !cases_ended_met(table, rec, field)
        && refs.iter().any(|listed| {
            referenced_case(table, listed).is_some_and(|case| {
                matches!(
                    case.snapshot.phase,
                    CasePhase::Open | CasePhase::FinalPendingEffects
                )
            })
        })
}

pub(super) fn listed_unended_cases(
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
    let unmet = fields
        .into_iter()
        .filter(|f| !cases_ended_met(table, rec, f));
    let listed = unmet.filter_map(|field| match rec.snapshot.data.get(field.as_str()) {
        Some(ExactJson::Array(refs)) => Some(refs.iter()),
        _ => None,
    });
    let mut out: Vec<AwaitedCase> = Vec::new();
    for item in listed.flatten() {
        let phase = referenced_case(table, item).map(|case| case.snapshot.phase);
        let ended = matches!(phase, Some(CasePhase::Closed | CasePhase::Cancelled));
        let id = item
            .as_str()
            .filter(|id| !out.iter().any(|seen| seen.case == *id));
        if let Some(id) = id.filter(|_| !ended) {
            out.push(AwaitedCase {
                case: id.to_owned(),
                phase,
            });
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
            | NeedSpec::BoundReached { .. } => {}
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
    let waits = |rec: &CaseRecord| {
        rec.snapshot.phase == CasePhase::Open
            && artifacts
                .get(rec.snapshot.spec_version())
                .and_then(|spec| spec.protocols().get(rec.snapshot.protocol()))
                .is_some_and(|proto| {
                    (proto.steps.iter())
                        .filter(|step| step.from == rec.snapshot.state)
                        .any(|step| names_case(&step.needs, rec, case_id))
                })
    };
    let waiting = table.cases.values().filter(|rec| waits(rec));
    waiting.map(|rec| rec.snapshot.id.clone()).collect()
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
        | NeedSpec::BoundReached { .. } => false,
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
    proto.is_final(&step.to) && has_open_children(table, rec)
}

pub(super) fn step_needs_hold(
    (proto, step): (&ProtocolSpec, &StepSpec),
    table: &CaseTable,
    case_id: &CaseId,
    computed: Option<&ComputedHolds>,
) -> bool {
    let inputs = NeedInputs {
        answer: None,
        auth: None,
        message: table.batch_messages.get(case_id),
        computed,
    };
    matches!(
        eval_step_needs(proto, step, table, case_id, inputs),
        Ok(Some(_))
    )
}
