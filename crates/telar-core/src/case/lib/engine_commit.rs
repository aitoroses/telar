use super::computed::Memo;
use super::effects::{
    AuthorizationFailure, AuthorizationProof, AuthorizationWithEvidence, EffectProblem,
    OpenChildInput, OpenDataProblem, authorize_seat, authorize_seat_with_evidence,
    step_open_child_problem,
};
use super::engine::Engine;
use super::engine_errors::{EngineError, MissingEvidenceDetail};
use super::engine_ops::{attach_case_guide, check_case_and_seat, pinned_spec};
use super::engine_stager::{StagedBatch, Stager};
use super::needs::{
    BoundEval, ComputedOverlay, NeedInputs, PeerEval, children_need_met, closes_over_open_children,
    eval_step_needs, slot_met,
};
use super::next_steps::format_slot_detail;
use super::reducer::has_open_children;
use super::replacement::unreplaced_refusal;
use super::steps::select_message_step;
use super::table_apply::join_display;
use super::{AnswerEvidence, BatchAuthorization, BatchMessage, CasePhase, CaseRecord, CaseTable};
use crate::protocol::{
    AuthorizationTarget, BoundKey, BoundLimit, CaseId, CasesHash, CasesSpec, ChildrenCondition,
    DataMap, JsonInteger, MessageDecl, MessageKindName, NeedSpec, ProtocolSpec, RoleName, StepSpec,
    ValidatorRegistry, validate_data_map,
};
use crate::seat::{EligibleSeat, SeatId};
use crate::trail::{AnswerShape, Entry, Fact, MessageOrigin, TrailStore};
use crate::world::Clock;
use std::collections::BTreeMap;

pub(super) enum BoundOutcome {
    Free,
    FirstHit {
        key: BoundKey,
        limit: BoundLimit,
        owner: RoleName,
    },
    Spent {
        limit: BoundLimit,
    },
}

pub(super) fn bound_outcome(
    rec: &CaseRecord,
    proto: &ProtocolSpec,
    step: &StepSpec,
) -> BoundOutcome {
    let Some((key, bspec)) = proto.resolve_bound(step) else {
        return BoundOutcome::Free;
    };
    let count = rec.bound_counts.get(&key).copied().unwrap_or(0);
    let limit = rec.effective_bounds.get(&key).copied().unwrap_or(bspec.max);
    let locked = rec.locked_bounds.contains(&key);
    if !locked && count < limit.get() {
        return BoundOutcome::Free;
    }
    let reached = rec.reached_bounds.contains(&key);
    if !locked && !reached && rec.pending_bound.is_none() {
        let owner = bspec.on_limit.clone();
        return BoundOutcome::FirstHit { key, limit, owner };
    }
    BoundOutcome::Spent { limit }
}

pub(super) fn bound_reached(
    step: &StepSpec,
    limit: BoundLimit,
    entries: Vec<Entry>,
) -> EngineError {
    EngineError::BoundReached {
        step: step.name.as_str().to_owned(),
        limit,
        entries,
        guide: None,
    }
}

pub(super) fn check_step_bound<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    case_id: &CaseId,
    proto: &ProtocolSpec,
    step: &StepSpec,
) -> Result<(), EngineError> {
    let Some(rec) = engine.reducer().table().cases.get(case_id) else {
        return Ok(());
    };
    let (limit, entries) = match bound_outcome(rec, proto, step) {
        BoundOutcome::Free => return Ok(()),
        BoundOutcome::Spent { limit } => (limit, Vec::new()),
        BoundOutcome::FirstHit { key, limit, owner } => {
            let mut staged = engine.begin_batch()?;
            let fact = Fact::BoundLimitReached {
                case_id: case_id.clone(),
                bound: key,
                step: step.name.clone(),
                limit,
                owner_role: owner,
            };
            engine.stage(&mut staged, "bound-limit", fact)?;
            (limit, engine.commit_batch(staged)?)
        }
    };
    Err(bound_reached(step, limit, entries))
}

pub(super) fn check_step_auth<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    spec: &CasesSpec,
    (case_id, seat_id): (&CaseId, &SeatId),
    step: &StepSpec,
    payload: &DataMap,
) -> Result<Option<AuthorizationWithEvidence>, EngineError> {
    let Some(target) = step.authorization() else {
        return Ok(None);
    };
    let table = engine.reducer().table();
    let seat = check_case_and_seat(table, case_id, seat_id)?;
    step_authorization_with_evidence((spec, table), seat, target, payload).map(Some)
}

fn step_authorization_with_evidence(
    (spec, table): (&CasesSpec, &CaseTable),
    (rec, eligible): (&CaseRecord, EligibleSeat<'_>),
    target: &AuthorizationTarget,
    payload: &DataMap,
) -> Result<AuthorizationWithEvidence, EngineError> {
    let class = target
        .resolve_class(rec.snapshot.data())
        .map_err(|reason| EngineError::UnsatisfiedNeed {
            reason,
            guide: None,
        })?;
    authorize_seat_with_evidence(eligible, &class, table, spec, payload).map_err(|err| match err {
        AuthorizationFailure::Unauthorized => EngineError::UnauthorizedClass {
            class: class.as_str().to_owned(),
            role: eligible.role().as_str().to_owned(),
            guide: None,
        },
        AuthorizationFailure::MissingEvidence {
            for_role,
            field,
            kinds,
        } => EngineError::MissingAuthorizationEvidence {
            detail: Box::new(MissingEvidenceDetail {
                class: class.as_str().to_owned(),
                role: eligible.role().as_str().to_owned(),
                for_role: for_role.as_str().to_owned(),
                field: field.as_str().to_owned(),
                kinds: kinds.into_iter().map(|k| k.as_str().to_owned()).collect(),
            }),
            guide: None,
        },
    })
}

pub(super) fn step_authorization(
    (spec, table): (&CasesSpec, &CaseTable),
    (rec, eligible): (&CaseRecord, EligibleSeat<'_>),
    target: &AuthorizationTarget,
) -> Result<AuthorizationProof, EngineError> {
    let class = target
        .resolve_class(rec.snapshot.data())
        .map_err(|reason| EngineError::UnsatisfiedNeed {
            reason,
            guide: None,
        })?;
    authorize_seat(eligible, &class, table, spec).map_err(|_err| EngineError::UnauthorizedClass {
        class: class.as_str().to_owned(),
        role: eligible.role().as_str().to_owned(),
        guide: None,
    })
}

fn open_child_refusal(problem: EffectProblem) -> EngineError {
    match problem {
        EffectProblem::ChildOpen(OpenDataProblem::UnknownCase(case_id)) => {
            EngineError::UnknownCase { case_id }
        }
        EffectProblem::ChildOpen(OpenDataProblem::PredecessorNotClosed(case_id)) => {
            EngineError::PredecessorNotClosed { case_id }
        }
        EffectProblem::ChildOpen(OpenDataProblem::PredecessorProtocolMismatch {
            case_id,
            expected,
            actual,
        }) => EngineError::PredecessorProtocolMismatch {
            case_id,
            expected,
            actual,
        },
        EffectProblem::ChildOpen(OpenDataProblem::PredecessorFieldMissing { case_id, field }) => {
            EngineError::PredecessorFieldMissing { case_id, field }
        }
        EffectProblem::ChildOpen(OpenDataProblem::ForbiddenField(field)) => {
            EngineError::ForbiddenInitialField { field }
        }
        EffectProblem::ChildOpen(OpenDataProblem::InvalidData(reason))
        | EffectProblem::Unjustified(reason) => EngineError::UnsatisfiedNeed {
            reason,
            guide: None,
        },
    }
}

pub(super) type AnswerNeedContext<'a> = (
    &'a AnswerEvidence,
    Option<&'a AuthorizationProof>,
    OpenChildInput<'a>,
);

pub(super) fn verify_answer_step_needs(
    world: (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    step: (&ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    (ans, auth_proof): (&AnswerEvidence, Option<&AuthorizationProof>),
    eval: (Option<ComputedOverlay<'_>>, &mut PeerEval<'_>),
) -> Result<(), EngineError> {
    verify_answer_step_needs_with(
        world,
        step,
        case_id,
        (ans, auth_proof, OpenChildInput::PreAnswer),
        eval,
    )
}

pub(super) fn verify_answer_step_needs_with(
    world @ (_, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    (proto, step): (&ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    (ans, auth_proof, child_input): AnswerNeedContext<'_>,
    (computed, eval): (Option<ComputedOverlay<'_>>, &mut PeerEval<'_>),
) -> Result<(), EngineError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    if closes_over_open_children(proto, step, table, rec) {
        return Err(EngineError::OpenChildrenRemain {
            case_id: case_id.as_str().to_owned(),
            guide: None,
        });
    }
    if let Some(problem) =
        step_open_child_problem(world, (case_id, step), child_input, eval.validators(), None)
    {
        return Err(open_child_refusal(problem));
    }
    let auth = auth_proof.map(|p| BatchAuthorization {
        class: p.class.clone(),
        by_seat: p.by_seat.clone(),
        by_role: p.by_role.clone(),
        on_behalf_of: p.on_behalf_of.clone(),
    });
    let inputs = NeedInputs {
        answer: Some(ans),
        auth: auth.as_ref(),
        bound_eval: BoundEval::OrBlocked,
        child_input,
        ..NeedInputs::default()
    }
    .with_overlay(computed);
    if eval_step_needs(world, (proto, step), case_id, inputs, eval)?.is_some() {
        return Ok(());
    }
    if ended_children_blocking(table, rec, step) {
        return Err(EngineError::OpenChildrenRemain {
            case_id: case_id.as_str().to_owned(),
            guide: None,
        });
    }
    if let Some(err) = unmet_slot_error(world, rec, step, eval) {
        return Err(err);
    }
    let refusal = unreplaced_refusal(world, (proto, step), (rec, inputs), eval);
    Err(refusal.unwrap_or_else(|| unsatisfied_step(step)))
}

fn unmet_slot_error(
    world @ (artifacts, table): (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    rec: &CaseRecord,
    step: &StepSpec,
    eval: &mut PeerEval<'_>,
) -> Option<EngineError> {
    for slot in step.slot_needs() {
        if slot_met(world, rec, slot, eval) {
            continue;
        }
        let detail = format_slot_detail(artifacts, table, slot);
        return Some(EngineError::UnsatisfiedNeed {
            reason: format!("slot {detail} is unavailable"),
            guide: None,
        });
    }
    None
}

pub(super) fn unsatisfied_step(step: &StepSpec) -> EngineError {
    EngineError::UnsatisfiedNeed {
        reason: format!("step {} needs are not satisfied", step.name),
        guide: None,
    }
}

fn ended_children_blocking(table: &CaseTable, rec: &CaseRecord, step: &StepSpec) -> bool {
    has_open_children(table, rec)
        && step.needs.iter().any(|n| {
            matches!(
                n,
                NeedSpec::Children {
                    protocol,
                    condition: ChildrenCondition::Ended,
                    filter,
                    allow_empty,
                } if !children_need_met(
                    table,
                    rec,
                    (
                        protocol.as_ref(),
                        &ChildrenCondition::Ended,
                        filter.as_ref(),
                        *allow_empty,
                    ),
                )
            )
        })
}

pub(super) fn commit_answer_step<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    (proto, step, shape): (&ProtocolSpec, &StepSpec, AnswerShape),
    (payload, auth): (DataMap, Option<AuthorizationWithEvidence>),
    (computed, memo): (Vec<Fact>, Memo),
) -> Result<Vec<Entry>, EngineError> {
    let mut staged = engine.begin_batch()?;
    staged.memo = memo;
    let answer = Fact::AnswerRecorded {
        case_id: case_id.clone(),
        seat_id: seat_id.clone(),
        role: role.clone(),
        shape,
        payload,
    };
    let authorization = auth.map(|entry| Fact::AuthorizationRecorded {
        case_id: case_id.clone(),
        class: entry.proof.class,
        by_seat: entry.proof.by_seat,
        by_role: entry.proof.by_role,
        on_behalf_of: entry.proof.on_behalf_of,
        evidence: entry.evidence,
    });
    let facts = AnswerFacts {
        computed,
        answer,
        authorization,
    };
    stage_answer_step(
        &mut engine.stager(),
        &mut staged,
        (case_id, proto, step),
        facts,
    )?;
    engine.commit_batch(staged)
}

pub(super) struct AnswerFacts {
    pub computed: Vec<Fact>,
    pub answer: Fact,
    pub authorization: Option<Fact>,
}

pub(super) fn stage_answer_step(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    (case_id, proto, step): (&CaseId, &ProtocolSpec, &StepSpec),
    facts: AnswerFacts,
) -> Result<(), EngineError> {
    for fact in facts.computed {
        writer.stage(staged, "computed-check", fact)?;
    }
    writer.stage(staged, "answer", facts.answer)?;
    if let Some(authorization) = facts.authorization {
        writer.stage(staged, "authorize", authorization)?;
    }
    stage_step_and_close(writer, staged, case_id, (proto, step))
}

pub(super) fn run_send_message<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    (to_role, message_kind, payload): (&RoleName, &MessageKindName, DataMap),
) -> Result<Vec<Entry>, EngineError> {
    let (rec, eligible) = check_case_and_seat(engine.reducer().table(), case_id, seat_id)?;
    let spec = pinned_spec(engine, rec).clone();
    let from_role = eligible.role().clone();
    let rendered =
        validate_direct_message(&spec, engine.validators(), to_role, message_kind, &payload)?;
    let proto = spec.protocols().get(rec.snapshot.protocol()).cloned();
    let msg_step = proto.as_ref().and_then(|p| {
        engine.with_peer_eval(|eval| {
            direct_message_step(
                (engine.reducer().artifacts(), engine.reducer().table()),
                p,
                rec,
                (Some(&from_role), message_kind),
                eval,
            )
        })
    });
    if let (Some(p), Some(step)) = (proto.as_ref(), msg_step.as_ref()) {
        check_step_bound(engine, case_id, p, step).map_err(|err| {
            engine.with_peer_eval(|eval| {
                attach_case_guide(
                    (engine.reducer().artifacts(), &spec),
                    (p, step),
                    (engine.reducer().table(), case_id),
                    (NeedInputs::default(), eval),
                    err,
                )
            })
        })?;
    }
    let mut staged = engine.begin_batch()?;
    let fact = Fact::MessageRecorded {
        case_id: case_id.clone(),
        origin: MessageOrigin::DirectSeat {
            from_seat: seat_id.clone(),
        },
        from_role: Some(from_role),
        to_role: to_role.clone(),
        message_kind: message_kind.clone(),
        payload,
        rendered,
    };
    stage_direct_message(&mut engine.stager(), &mut staged, fact)?;
    engine.commit_batch(staged)
}

pub(super) fn run_record_notice<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, to_role, message_kind): (&CaseId, &RoleName, &MessageKindName),
    (payload, rendered): (DataMap, String),
) -> Result<Vec<Entry>, EngineError> {
    let rec =
        engine
            .reducer()
            .table()
            .cases
            .get(case_id)
            .ok_or_else(|| EngineError::UnknownCase {
                case_id: case_id.as_str().to_owned(),
            })?;
    if rec.snapshot.phase() != CasePhase::Open {
        return Err(EngineError::CaseNotOpen {
            case_id: case_id.as_str().to_owned(),
        });
    }
    let spec = pinned_spec(engine, rec).clone();
    if !spec.roles().contains_key(to_role) {
        return Err(EngineError::UnknownRole {
            role: to_role.as_str().to_owned(),
        });
    }
    let mut staged = engine.begin_batch()?;
    let fact = Fact::MessageRecorded {
        case_id: case_id.clone(),
        origin: MessageOrigin::System,
        from_role: None,
        to_role: to_role.clone(),
        message_kind: message_kind.clone(),
        payload,
        rendered,
    };
    stage_direct_message(&mut engine.stager(), &mut staged, fact)?;
    engine.commit_batch(staged)
}

pub(super) fn stage_direct_message(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    fact: Fact,
) -> Result<(), EngineError> {
    let Fact::MessageRecorded {
        case_id,
        origin,
        from_role,
        message_kind,
        ..
    } = &fact
    else {
        return Err(EngineError::InvalidMessage {
            reason: String::from("only a recorded message can be staged as a direct message"),
        });
    };
    if matches!(origin, MessageOrigin::System) {
        return writer.stage(staged, "notice", fact);
    }
    let case_id = case_id.clone();
    let step = staged.table.cases.get(&case_id).and_then(|rec| {
        let artifacts = writer.artifacts;
        let spec = artifacts
            .get(rec.snapshot.spec_version())
            .unwrap_or(writer.cases);
        let proto = spec.protocols().get(rec.snapshot.protocol())?;
        let mut eval = writer.peer_eval();
        let step = direct_message_step(
            (artifacts, &staged.table),
            proto,
            rec,
            (from_role.as_ref(), message_kind),
            &mut eval,
        )?;
        Some((proto, step))
    });
    writer.stage(staged, "message", fact)?;
    match step {
        Some((proto, step)) => stage_step_and_close(writer, staged, &case_id, (proto, &step)),
        None => Ok(()),
    }
}

fn stage_step_and_close(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    case_id: &CaseId,
    (proto, step): (&ProtocolSpec, &StepSpec),
) -> Result<(), EngineError> {
    let visit =
        (staged.table.cases.get(case_id)).map_or(JsonInteger::ONE, |r| r.snapshot.visit_int());
    let moved = Fact::StepTaken {
        case_id: case_id.clone(),
        step: step.name.clone(),
        from: step.from.clone(),
        to: step.to.clone(),
        visit,
    };
    writer.stage(staged, "step", moved)?;
    writer.drain_pending_effects(staged)?;
    writer.drain_pending_wait_clears(staged)?;
    if proto.is_final(&step.to) {
        writer.close_case_and_notify(staged, case_id, step.to.clone())?;
    }
    Ok(())
}

fn validate_direct_message(
    spec: &CasesSpec,
    validators: &ValidatorRegistry,
    to_role: &RoleName,
    message_kind: &MessageKindName,
    payload: &DataMap,
) -> Result<String, EngineError> {
    if !spec.roles().contains_key(to_role) {
        return Err(EngineError::UnknownRole {
            role: to_role.as_str().to_owned(),
        });
    }
    let decl = message_decl(spec, message_kind)?;
    let errs = validate_data_map(&decl.payload_schema, payload, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(EngineError::InvalidMessage {
            reason: join_display(errs),
        });
    }
    decl.parsed_template
        .render_with_validators(payload, &decl.payload_schema, spec.schemas(), validators)
        .map_err(|reason| EngineError::InvalidMessage { reason })
}

pub(super) fn message_decl<'a>(
    spec: &'a CasesSpec,
    message_kind: &MessageKindName,
) -> Result<&'a MessageDecl, EngineError> {
    spec.messages()
        .get(message_kind)
        .ok_or_else(|| EngineError::InvalidMessage {
            reason: format!("unknown message kind {message_kind}"),
        })
}

pub(super) fn direct_message_step(
    world: (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    proto: &ProtocolSpec,
    rec: &CaseRecord,
    (from_role, kind): (Option<&RoleName>, &MessageKindName),
    eval: &mut PeerEval<'_>,
) -> Option<StepSpec> {
    if rec.pending_bound.is_some() {
        return None;
    }
    let msg = BatchMessage {
        from_role: from_role.cloned(),
        message_kind: kind.clone(),
    };
    let inputs = NeedInputs {
        message: Some(&msg),
        child_input: OpenChildInput::Full(None),
        ..NeedInputs::default()
    };
    select_message_step(world, proto, rec, inputs, eval).cloned()
}
