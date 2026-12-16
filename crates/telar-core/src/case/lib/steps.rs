use super::computed::{CaseSeams, Selector, evaluate_step_computed, select_step};
use super::digest::digest_effects;
use super::effects::{
    ChildOpenPolicy, EffectContext, EffectProblem, OpenChildInput, PendingEffect,
    recompute_step_effects,
};
use super::needs::{
    BoundEval, NeedInputs, PeerEval, USED_ANS, USED_AUTH, USED_MSG, UsedNeeds,
    closes_over_open_children, eval_step_needs,
};
use super::queries::bound_opens_owner_step;
use super::reducer::map_open_data_problem;
use super::table_apply::{
    UNDECIDED_CHECKS, impossible_step, join_display, proto_for, require_pinned_case, resolve_args,
};
use super::{
    BatchAnswer, BatchMessage, BoundRule, CasePhase, CaseRecord, CaseTable, ExactCheckArgs,
    LateAdvisory, PendingAction, PendingBound, ReplayError, StepMove,
};
use crate::protocol::{
    BoundKey, BoundLimit, CaseId, CasesHash, CasesSpec, CheckKind, DataMap, EffectSpec, ExactJson,
    FactId, JsonInteger, NeedSpec, NonEmptyString, ProtocolName, ProtocolSpec, RecordMode,
    RoleName, StateName, StepName, StepSpec, ValidatorRegistry, validate_data_map,
};
use crate::trail::{
    BoundResolution, BoundResolutionKind, ChildEndOutcome, Fact, MessageOrigin, OpenOrigin,
    TrailError, WaitClearCause,
};
use crate::world::TimestampMs;
use std::collections::{BTreeMap, VecDeque};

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

pub(super) fn verify_child_effect_open(
    table: &mut CaseTable,
    spec: &CasesSpec,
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
    let attach_parent_id = parent
        .clone()
        .ok_or_else(|| ReplayError::UnjustifiedChildOpen {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("missing parent"),
        })?;
    let expected = PendingEffect::OpenChild {
        spec_version: spec.cases_hash().clone(),
        parent_case_id: parent_case_id.clone(),
        attach_parent_id,
        parent_step: parent_step.clone(),
        protocol: protocol.clone(),
        for_role: role,
        scope: scope.clone(),
        data: data.clone(),
    };
    if table.pending_effects.pop_front().as_ref() != Some(&expected) {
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

pub(super) fn mutate_case_data(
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

fn bound_limit_matches(
    rec: &CaseRecord,
    step_from: &StateName,
    (resolved_key, on_limit): (&BoundKey, &RoleName),
    (bound, limit, owner_role): (&BoundKey, BoundLimit, &RoleName),
) -> bool {
    let count = rec.bound_counts.get(bound).copied().unwrap_or(0);
    rec.snapshot.phase == CasePhase::Open
        && rec.pending_bound.is_none()
        && step_from == &rec.snapshot.state
        && resolved_key == bound
        && rec.effective_bounds.get(bound) == Some(&limit)
        && count >= limit.get()
        && on_limit == owner_role
        && !rec.locked_bounds.contains(bound)
        && !rec.reached_bounds.contains(bound)
}

pub(super) fn apply_bound_limit(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    spec: &CasesSpec,
    fact: &Fact,
    seams: CaseSeams<'_>,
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
    verify_bound_limit_step(case_id, proto, rec, (step, bound, *limit, owner_role))?;
    let before = rec.clone();
    let linked = links_at_limit(
        (artifacts, table),
        proto,
        &before,
        (bound, owner_role),
        seams,
    );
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
    if rec.active_wait.is_some() {
        let cause = bound_wait_clear_cause(table.wait_clear_mode);
        table.batch_bound_with_wait.insert(case_id.clone());
        table.pending_wait_clears.insert(case_id.clone(), cause);
    }
    Ok(())
}

const fn bound_wait_clear_cause(mode: super::WaitClearMode) -> WaitClearCause {
    match mode {
        super::WaitClearMode::Current => WaitClearCause::BoundLimit,
        super::WaitClearMode::LegacyStepTaken => WaitClearCause::StepTaken,
    }
}

fn verify_bound_limit_step(
    case_id: &CaseId,
    proto: &ProtocolSpec,
    rec: &CaseRecord,
    (step, bound, limit, owner_role): (&StepName, &BoundKey, BoundLimit, &RoleName),
) -> Result<(), ReplayError> {
    let Some(step_spec) = proto.step_by_name(step) else {
        return Err(inv_bound(case_id, format!("step {step} is not bounded")));
    };
    let Some((resolved_key, bspec)) = proto.resolve_bound(step_spec) else {
        return Err(inv_bound(case_id, format!("step {step} is not bounded")));
    };
    if !bound_limit_matches(
        rec,
        &step_spec.from,
        (&resolved_key, &bspec.on_limit),
        (bound, limit, owner_role),
    ) {
        return Err(inv_bound(
            case_id,
            "bound-limit-reached does not match case bound state",
        ));
    }
    Ok(())
}

fn links_at_limit(
    world: (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    proto: &ProtocolSpec,
    before: &CaseRecord,
    (bound, owner): (&BoundKey, &RoleName),
    (validators, evaluators): CaseSeams<'_>,
) -> bool {
    let mut after = before.clone();
    after.reached_bounds.insert(bound.clone());
    let mut eval = PeerEval::Case(validators, evaluators);
    before.rules.bound_rule == BoundRule::Linked
        && bound_opens_owner_step(world, (proto, owner), (before, &after), &mut eval)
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

fn consume_pending_cancel_child_ended(
    table: &mut CaseTable,
    (parent_id, parent_phase): (&CaseId, CasePhase),
    (child_id, protocol, outcome): (&CaseId, &ProtocolName, ChildEndOutcome),
) -> Result<(), ReplayError> {
    if table.pending_effects.is_empty() {
        return Ok(());
    }
    let Some(PendingEffect::CancelChildEnded {
        parent_case_id,
        child_case_id,
        protocol: expected_proto,
        ..
    }) = table.pending_effects.front()
    else {
        return Err(ReplayError::InvalidChildEnded {
            case_id: parent_id.as_str().to_owned(),
            reason: String::from("child-ended does not match pending effect"),
        });
    };
    if parent_case_id != parent_id
        || child_case_id != child_id
        || expected_proto != protocol
        || outcome != ChildEndOutcome::Cancelled
        || matches!(parent_phase, CasePhase::Closed | CasePhase::Cancelled)
    {
        return Err(ReplayError::InvalidChildEnded {
            case_id: parent_id.as_str().to_owned(),
            reason: String::from("child-ended disagrees with pending cancel-children effect"),
        });
    }
    table.pending_effects.pop_front();
    Ok(())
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
    let parent_phase = require_pinned_case(table, parent_id, spec.cases_hash())?
        .snapshot
        .phase;
    consume_pending_cancel_child_ended(
        table,
        (parent_id, parent_phase),
        (child_id, protocol, *outcome),
    )?;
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
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &mut CaseTable),
    (spec, at, policy): (&CasesSpec, TimestampMs, ChildOpenPolicy<'_>),
    case_id: &CaseId,
    mv: &StepMove<'_>,
    (validators, evaluators): CaseSeams<'_>,
) -> Result<(), ReplayError> {
    let (proto, step_spec) = verify_step_preconditions(table, spec, case_id, mv)?;
    let recorded = table.batch_checks.remove(case_id).unwrap_or_default();
    let mut sel = Selector {
        validators,
        evaluators,
    };
    let used = verify_step_decision(
        (artifacts, table),
        (spec, proto, step_spec),
        (case_id, policy),
        &recorded,
        &mut sel,
    )?;
    super::ordering::apply_order(table, case_id, step_spec, at)?;
    let (ans, msg) = consume_batch_inputs(table, case_id, used);
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    let ctx = EffectContext {
        case_id,
        proto,
        case_data: &rec.snapshot.data,
        case_for_role: rec.snapshot.for_role.as_ref(),
        batch_answer: ans.as_ref(),
        batch_message: msg.as_ref(),
    };
    let effects = recompute_step_effects(
        step_spec,
        &ctx,
        (artifacts, &table.cases),
        (spec, validators),
        policy,
    )
    .map_err(|p| match p {
        EffectProblem::ChildOpen(err) => map_open_data_problem(case_id, err),
        EffectProblem::Unjustified(reason) => unj_eff(case_id, reason),
    })?;
    record_state_entry(table, case_id, (spec, proto, step_spec, mv), at)?;
    table.pending_effects.extend(effects);
    Ok(())
}

fn retain_step_advisory_checks(spec: &CasesSpec, rec: &mut CaseRecord, needs: &[NeedSpec]) {
    for need in needs {
        match need {
            NeedSpec::Check { check, args, .. } => {
                if !spec
                    .checks()
                    .get(check)
                    .is_some_and(|d| d.advisory && d.kind == CheckKind::Observed)
                {
                    continue;
                }
                let Some(resolved) = resolve_args(args, &rec.snapshot.id, &rec.snapshot.data)
                else {
                    continue;
                };
                let key = (check.clone(), ExactCheckArgs(resolved));
                let state = if rec.observations.contains_key(&key) {
                    LateAdvisory::Observed
                } else {
                    LateAdvisory::Pending
                };
                rec.late_advisory_checks.insert(key, state);
            }
            NeedSpec::Any { of } => retain_step_advisory_checks(spec, rec, of),
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

pub(super) fn record_state_entry(
    table: &mut CaseTable,
    case_id: &CaseId,
    (spec, proto, step_spec, mv): (&CasesSpec, &ProtocolSpec, &StepSpec, &StepMove<'_>),
    at: TimestampMs,
) -> Result<(), ReplayError> {
    let entered = (mv.from != mv.to).then(|| {
        table.state_seq = table.state_seq.saturating_add(1);
        table.state_seq
    });
    let Some(rec) = table.cases.get_mut(case_id) else {
        return Ok(());
    };
    retain_step_advisory_checks(spec, rec, &step_spec.needs);
    count_step(rec, step_spec, mv);
    rec.snapshot.state = mv.to.clone();
    rec.snapshot.visit = next_visit(rec.snapshot.visit())?;
    rec.observations.clear();
    rec.state_entered_at = at;
    if let Some(order) = entered {
        rec.state_entered_order = order;
        rec.state_since = at;
        for (slot, states) in &proto.slots {
            if !states.contains(mv.from) && states.contains(mv.to) {
                let count = rec.slot_visits.entry(slot.clone()).or_insert(0);
                *count = count.saturating_add(1);
            }
        }
    }
    let had_wait = rec.active_wait.is_some();
    if proto.is_final(mv.to) {
        rec.late_advisory_checks.clear();
        rec.snapshot.phase = CasePhase::FinalPendingEffects;
    }
    if had_wait {
        table
            .pending_wait_clears
            .entry(case_id.clone())
            .or_insert(WaitClearCause::StepTaken);
    }
    Ok(())
}

fn count_step(rec: &mut CaseRecord, step: &StepSpec, mv: &StepMove<'_>) {
    if let Some(key) = step.bound_key() {
        let c = rec.bound_counts.entry(key).or_insert(0);
        *c = c.saturating_add(1);
    }
    let opens_only = (step.then.iter()).all(|e| matches!(e, EffectSpec::OpenChild { .. }));
    if mv.from == mv.to && opens_only {
        rec.spent_loops.insert(step.name.clone());
    } else {
        rec.spent_loops.clear();
    }
}

fn verify_step_decision(
    (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (spec, proto, step): (&CasesSpec, &ProtocolSpec, &StepSpec),
    (case_id, policy): (&CaseId, ChildOpenPolicy<'_>),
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
    let answer = table.batch_answers.get(case_id);
    let inputs = batch_need_inputs(table, (case_id, policy), answer, &evaluated.holds);
    let mut eval = PeerEval::Case(sel.validators, sel.evaluators);
    let Some(used) = eval_step_needs(
        (artifacts, table),
        (proto, step),
        case_id,
        inputs,
        &mut eval,
    )?
    else {
        return Err(ReplayError::UnjustifiedTransition {
            case_id: case_id.as_str().to_owned(),
            step: step.name.as_str().to_owned(),
        });
    };
    let mut expected = evaluated.facts;
    if used.0 & USED_ANS == 0 && used.0 & USED_MSG != 0 {
        verify_first_message_step(
            (artifacts, table),
            (proto, step),
            case_id,
            inputs,
            &mut eval,
        )?;
    } else if used.0 & USED_ANS == 0 {
        let decision = select_step(artifacts, table, (spec, proto), case_id, sel)
            .map_err(|e| undecided(e.to_string()))?;
        if decision.step.map(|s| &s.name) != Some(&step.name) {
            let chosen = decision.step.map_or("no step", |s| s.name.as_str());
            return Err(undecided(format!("live takes {chosen}")));
        }
        expected = decision.facts;
    }
    if evaluated.missing_plugins || expected != recorded {
        return Err(undecided(String::from(UNDECIDED_CHECKS)));
    }
    Ok(used)
}

fn batch_need_inputs<'a>(
    table: &'a CaseTable,
    (case_id, policy): (&CaseId, ChildOpenPolicy<'a>),
    answer: Option<&'a BatchAnswer>,
    holds: &'a super::ComputedHolds,
) -> NeedInputs<'a> {
    NeedInputs {
        answer: answer.map(|b| &b.evidence),
        auth: table.batch_authorizations.get(case_id),
        message: table.batch_messages.get(case_id),
        computed: Some(holds),
        bound_eval: answer.map_or(BoundEval::Rule, |_| BoundEval::OrBlocked),
        child_input: OpenChildInput::Full(answer),
        child_policy: Some(policy),
        ..NeedInputs::default()
    }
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
    world @ (_, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    proto: &'a ProtocolSpec,
    rec: &CaseRecord,
    inputs: NeedInputs<'_>,
    eval: &mut PeerEval<'_>,
) -> Option<&'a StepSpec> {
    let mut locked_match = None;
    for step in proto.steps.iter().filter(|s| {
        s.from == rec.snapshot.state && !closes_over_open_children(proto, s, table, rec)
    }) {
        if !matches!(
            eval_step_needs(world, (proto, step), &rec.snapshot.id, inputs, eval),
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
    world @ (_, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (proto, step_spec): (&ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    inputs: NeedInputs<'_>,
    eval: &mut PeerEval<'_>,
) -> Result<(), ReplayError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    let mi = NeedInputs {
        auth: inputs.auth,
        message: inputs.message,
        child_input: OpenChildInput::Full(None),
        child_policy: inputs.child_policy,
        ..NeedInputs::default()
    };
    if select_message_step(world, proto, rec, mi, eval).map(|s| &s.name) != Some(&step_spec.name) {
        return Err(ReplayError::UnjustifiedTransition {
            case_id: case_id.as_str().to_owned(),
            step: step_spec.name.as_str().to_owned(),
        });
    }
    Ok(())
}

pub(super) fn step_bound_blocked(rec: &CaseRecord, step: &StepSpec) -> bool {
    blocked_bound(rec, step).is_some()
}

pub(super) fn blocked_bound(rec: &CaseRecord, step: &StepSpec) -> Option<super::BoundUsage> {
    let key = step.bound_key()?;
    let count = rec.bound_counts.get(&key).copied().unwrap_or(0);
    let max = rec
        .effective_bounds
        .get(&key)
        .copied()
        .map_or(0, BoundLimit::get);
    (rec.locked_bounds.contains(&key) || count >= max).then_some(super::BoundUsage {
        used: count,
        limit: max,
    })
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
