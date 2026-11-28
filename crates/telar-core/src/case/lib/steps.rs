use super::effects::{EffectContext, PendingEffect, recompute_step_effects, resolve_auth_class};
use super::{
    CasePhase, CaseRecord, CaseTable, PendingBound, ReplayError, StepMove, canonical_data_map,
    impossible_step, join_display, proto_for, require_pinned_case, resolve_args,
};
use crate::protocol::{
    ArgValue, AuthorizationTarget, BoundLimit, CaseId, CasesSpec, CheckId, ChildrenCondition,
    DataMap, MessageKindName, NeedSpec, ProtocolName, ProtocolSpec, RecordMode, RoleName,
    SchemaName, StepName, StepSpec, ValidatorRegistry, validate_data_map,
};
use crate::trail::{
    AnswerShape, BoundResolution, BoundResolutionKind, ChildEndOutcome, Fact, MessageOrigin,
    OpenOrigin,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const USED_ANS: u8 = 1;
const USED_AUTH: u8 = 2;
const USED_MSG: u8 = 4;

#[derive(Default, Clone, Copy)]
struct UsedNeeds(u8);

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
        origin,
        data,
    } = fact
    else {
        return Ok(());
    };
    let OpenOrigin::ChildEffect {
        parent_case_id,
        parent_step,
    } = origin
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
        origin,
        from_role,
        to_role,
        message_kind,
        payload,
        rendered,
    } = fact
    else {
        return Ok(());
    };
    let MessageOrigin::StepEffect { step } = origin else {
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
        return Err(unj_eff(
            case_id,
            "message-recorded does not match pending step effect",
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
        return Err(unj_eff(
            case_id,
            "case-data-recorded does not match pending step effect",
        ));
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
    Ok(())
}

fn mutate_case_data(
    case_id: &CaseId,
    data: &mut DataMap,
    field: &str,
    mode: RecordMode,
    value: &Value,
) -> Result<(), ReplayError> {
    match mode {
        RecordMode::Set => {
            data.insert(field.to_owned(), value.clone());
        }
        RecordMode::Append => {
            let entry = data
                .entry(field.to_owned())
                .or_insert_with(|| Value::Array(Vec::new()));
            let Some(arr) = entry.as_array_mut() else {
                return Err(ReplayError::InvalidCaseData {
                    case_id: case_id.as_str().to_owned(),
                    message: format!("non-array field {field:?}"),
                });
            };
            arr.push(value.clone());
        }
    }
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
    let Some((resolved_key, bspec)) = proto
        .step_by_name(step)
        .and_then(|s| proto.resolve_bound(s))
    else {
        return Err(inv_bound(case_id, format!("step {step} is not bounded")));
    };
    let count = rec.bound_counts.get(bound).copied().unwrap_or(0);
    if rec.snapshot.phase != CasePhase::Open
        || &resolved_key != bound
        || rec.effective_bounds.get(bound) != Some(limit)
        || count != limit.get()
        || &bspec.on_limit != owner_role
        || rec.locked_bounds.contains(bound)
    {
        return Err(inv_bound(
            case_id,
            "bound-limit-reached does not match case bound state",
        ));
    }
    rec.pending_bound = Some(PendingBound {
        bound: bound.clone(),
        step: step.clone(),
        limit: *limit,
        owner_role: owner_role.clone(),
    });
    Ok(())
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
    let obj: Map<String, Value> = ans
        .payload
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let parsed = BoundResolution::from_value(&Value::Object(obj))
        .map_err(|e| inv_bound(case_id, e.to_string()))?;
    if &pb.bound != bound
        || &pb.step != step
        || ans.role != pb.owner_role
        || ans.shape != AnswerShape::BoundResolution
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
            table.pending_aborts.insert(case_id.clone());
        }
    }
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
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let proto = verify_step_preconditions(table, spec, case_id, mv)?;
    let Some(step_spec) = proto.step_by_name(mv.step) else {
        return Err(impossible_step(case_id, mv));
    };
    let used = check_step_needs(proto, step_spec, table, case_id)?;
    let ans = (used.0 & USED_ANS != 0)
        .then(|| table.batch_answers.remove(case_id))
        .flatten();
    if used.0 & USED_AUTH != 0 {
        table.batch_authorizations.remove(case_id);
    }
    let msg = (used.0 & USED_MSG != 0)
        .then(|| table.batch_messages.remove(case_id))
        .flatten();
    let rec_ref = table
        .cases
        .get(case_id)
        .ok_or_else(|| ReplayError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        })?;
    let ctx = EffectContext {
        case_id,
        case_data: &rec_ref.snapshot.data,
        case_for_role: rec_ref.snapshot.for_role.as_ref(),
        batch_answer: ans.as_ref(),
        batch_message: msg.as_ref(),
    };
    let effects = recompute_step_effects(step_spec, &ctx, spec, validators)
        .map_err(|r| unj_eff(case_id, r))?;
    table.pending_effects.extend(effects);
    if let Some(rec_mut) = table.cases.get_mut(case_id) {
        if let Some(key) = step_spec.bound_key() {
            let c = rec_mut.bound_counts.entry(key).or_insert(0);
            *c = c.saturating_add(1);
        }
        rec_mut.snapshot.state = mv.to.clone();
        rec_mut.snapshot.visit = rec_mut.snapshot.visit.saturating_add(1);
        rec_mut.observations.clear();
        if proto.is_final(mv.to) {
            rec_mut.snapshot.phase = CasePhase::FinalPendingEffects;
        }
    }
    Ok(())
}

fn verify_step_preconditions<'a>(
    table: &CaseTable,
    spec: &'a CasesSpec,
    case_id: &CaseId,
    mv: &StepMove<'_>,
) -> Result<&'a ProtocolSpec, ReplayError> {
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
    if let Some(key) = step_spec.bound_key() {
        let count = rec.bound_counts.get(&key).copied().unwrap_or(0);
        let max = rec
            .effective_bounds
            .get(&key)
            .copied()
            .map_or(0, BoundLimit::get);
        if rec.locked_bounds.contains(&key) || count >= max {
            return Err(inv_bound(
                case_id,
                format!("bound exhausted or locked for step {}", mv.step),
            ));
        }
    }
    Ok(proto)
}

fn check_step_needs(
    proto: &ProtocolSpec,
    step: &StepSpec,
    table: &CaseTable,
    case_id: &CaseId,
) -> Result<UsedNeeds, ReplayError> {
    let mut used = UsedNeeds::default();
    for need in &step.needs {
        if !eval_need(proto, need, table, case_id, &mut used)? {
            return Err(ReplayError::UnjustifiedTransition {
                case_id: case_id.as_str().to_owned(),
                step: step.name.as_str().to_owned(),
            });
        }
    }
    Ok(used)
}

fn eval_need(
    proto: &ProtocolSpec,
    need: &NeedSpec,
    table: &CaseTable,
    case_id: &CaseId,
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(false);
    };
    match need {
        NeedSpec::Check { check, args } => Ok(check_need_met(rec, check, args)),
        NeedSpec::Any { of } => {
            for b in of {
                if eval_need(proto, b, table, case_id, used)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        NeedSpec::Answer {
            roles,
            shape,
            variants,
        } => Ok(eval_answer_need(
            table,
            case_id,
            (roles, shape, variants.as_deref()),
            used,
        )),
        NeedSpec::Authorization(target) => eval_auth_need(target, table, case_id, rec, used),
        NeedSpec::Children {
            protocol,
            condition,
            allow_empty,
        } => Ok(children_need_met(
            table,
            rec,
            (protocol.as_ref(), condition, *allow_empty),
        )),
        NeedSpec::Message {
            message_kind,
            from_roles,
        } => Ok(eval_msg_need(
            table,
            case_id,
            message_kind,
            from_roles,
            used,
        )),
        NeedSpec::BoundReached { step } => Ok(bound_reached_met(proto, rec, step)),
    }
}

fn check_need_met(rec: &CaseRecord, check: &CheckId, args: &BTreeMap<String, ArgValue>) -> bool {
    resolve_args(args, &rec.snapshot.data).is_some_and(|r| {
        rec.observations
            .get(&(check.clone(), canonical_data_map(&r)))
            == Some(&true)
    })
}

fn eval_msg_need(
    table: &CaseTable,
    case_id: &CaseId,
    kind: &MessageKindName,
    from_roles: &[RoleName],
    used: &mut UsedNeeds,
) -> bool {
    let ok = table.batch_messages.get(case_id).is_some_and(|m| {
        &m.message_kind == kind && m.from_role.as_ref().is_some_and(|r| from_roles.contains(r))
    });
    if ok {
        used.0 |= USED_MSG;
    }
    ok
}

type AnswerExpect<'a> = (&'a [RoleName], &'a SchemaName, Option<&'a [String]>);

fn eval_answer_need(
    table: &CaseTable,
    case_id: &CaseId,
    (roles, shape, variants): AnswerExpect<'_>,
    used: &mut UsedNeeds,
) -> bool {
    let Some(a) = table.batch_answers.get(case_id) else {
        return false;
    };
    let v_ok = variants.is_none_or(|vs| {
        a.payload
            .get("_tag")
            .and_then(Value::as_str)
            .is_some_and(|t| vs.iter().any(|v| v == t))
    });
    let ok = roles.contains(&a.role) && a.shape == AnswerShape::Schema(shape.clone()) && v_ok;
    if ok {
        used.0 |= USED_ANS;
    }
    ok
}

fn eval_auth_need(
    target: &AuthorizationTarget,
    table: &CaseTable,
    case_id: &CaseId,
    rec: &CaseRecord,
    used: &mut UsedNeeds,
) -> Result<bool, ReplayError> {
    let Some(auth) = table.batch_authorizations.get(case_id) else {
        return Ok(false);
    };
    let expected =
        resolve_auth_class(target, &rec.snapshot.data).map_err(|r| unj_auth(case_id, r))?;
    if auth.class != expected {
        return Err(unj_auth(
            case_id,
            format!("expected {expected}, got {}", auth.class),
        ));
    }
    if let Some(a) = table.batch_answers.get(case_id)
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

fn bound_reached_met(proto: &ProtocolSpec, rec: &CaseRecord, step: &StepName) -> bool {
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

pub(super) fn children_need_met(
    table: &CaseTable,
    parent: &CaseRecord,
    (protocol, condition, allow_empty): (Option<&ProtocolName>, &ChildrenCondition, bool),
) -> bool {
    let mut matched = 0_usize;
    for cid in &parent.children {
        let Some(child) = table.cases.get(cid) else {
            continue;
        };
        if let Some(p) = protocol
            && &child.snapshot.protocol != p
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
        };
        if !ok {
            return false;
        }
    }
    matched > 0 || allow_empty
}

pub(super) fn step_auto_enabled(
    proto: &ProtocolSpec,
    step: &StepSpec,
    table: &CaseTable,
    case_id: &CaseId,
) -> bool {
    let Some(rec) = table.cases.get(case_id) else {
        return false;
    };
    if rec.pending_bound.is_some() {
        return false;
    }
    if let Some(key) = step.bound_key() {
        let count = rec.bound_counts.get(&key).copied().unwrap_or(0);
        let max = rec
            .effective_bounds
            .get(&key)
            .copied()
            .map_or(0, BoundLimit::get);
        if rec.locked_bounds.contains(&key) || count >= max {
            return false;
        }
    }
    step.needs
        .iter()
        .all(|n| auto_need_met(proto, n, table, rec))
}

fn auto_need_met(
    proto: &ProtocolSpec,
    need: &NeedSpec,
    table: &CaseTable,
    rec: &CaseRecord,
) -> bool {
    match need {
        NeedSpec::Check { check, args } => {
            resolve_args(args, &rec.snapshot.data).is_some_and(|r| {
                rec.observations
                    .get(&(check.clone(), canonical_data_map(&r)))
                    == Some(&true)
            })
        }
        NeedSpec::Any { of } => of.iter().any(|b| auto_need_met(proto, b, table, rec)),
        NeedSpec::Children {
            protocol,
            condition,
            allow_empty,
        } => children_need_met(table, rec, (protocol.as_ref(), condition, *allow_empty)),
        NeedSpec::BoundReached { step } => bound_reached_met(proto, rec, step),
        NeedSpec::Answer { .. } | NeedSpec::Authorization(_) | NeedSpec::Message { .. } => false,
    }
}
