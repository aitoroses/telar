use super::computed::{Evaluated, Memo, evaluate_step_computed};
use super::effects::{AuthorizationProof, authorize_seat, resolve_auth_class};
use super::engine::{Engine, EngineError, StagedBatch};
use super::reducer::has_open_children;
use super::steps::{NeedInputs, children_need_met, eval_step_needs, select_message_step};
use super::{
    AnswerEvidence, BatchAuthorization, BatchMessage, CasePhase, CaseRecord, CaseTable,
    PendingBound, join_display,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, CaseId, CasesSpec, ChildrenCondition, DataMap, ExactJson, JsonInteger,
    MessageKindName, NeedSpec, ProtocolSpec, RoleName, SchemaName, StepSpec, ValidatorRegistry,
    validate_data_map,
};
use crate::seat::{EligibleSeat, SeatId, SeatRecord, seat_eligible_for_case};
use crate::trail::{
    AnswerShape, BoundResolution, BoundResolutionKind, Entry, Fact, MessageOrigin, TrailStore,
};
use crate::world::Clock;

fn check_case_and_seat<'a>(
    table: &'a CaseTable,
    case_id: &CaseId,
    seat_id: &SeatId,
) -> Result<(&'a CaseRecord, EligibleSeat<'a>), EngineError> {
    let cid = || case_id.as_str().to_owned();
    let sid = || seat_id.as_str().to_owned();
    let rec = table
        .cases
        .get(case_id)
        .ok_or_else(|| EngineError::UnknownCase { case_id: cid() })?;
    if rec.snapshot.phase() != CasePhase::Open {
        return Err(EngineError::CaseNotOpen { case_id: cid() });
    }
    let seat = table
        .seats
        .get(seat_id)
        .ok_or_else(|| EngineError::UnknownSeat { seat_id: sid() })?;
    let active = seat
        .as_active()
        .ok_or_else(|| EngineError::SeatClosed { seat_id: sid() })?;
    let eligible =
        seat_eligible_for_case(active, case_id, rec.snapshot.scope()).ok_or_else(|| {
            EngineError::SeatNotEligible {
                seat_id: sid(),
                case_id: cid(),
            }
        })?;
    Ok((rec, eligible))
}

pub(super) fn run_submit_answer<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    case_id: &CaseId,
    seat_id: &SeatId,
    payload: DataMap,
) -> Result<Vec<Entry>, EngineError> {
    let (rec, eligible) = check_case_and_seat(engine.reducer().table(), case_id, seat_id)?;
    let role = eligible.role().clone();
    if let Some(pb) = rec.pending_bound.clone() {
        return handle_pending_bound_answer(engine, (case_id, seat_id, &role), &pb, payload);
    }
    let proto = engine
        .spec_cases()
        .protocols()
        .get(rec.snapshot.protocol())
        .ok_or_else(|| EngineError::UnknownProtocol {
            protocol: rec.snapshot.protocol().as_str().to_owned(),
        })?
        .clone();
    let (step, shape) = match_answer_step(
        (&proto, rec),
        (&role, &payload),
        (engine.spec_cases(), engine.validators()),
    )?;
    check_seat_label(&step, eligible.record())?;
    let answer_shape = AnswerShape::schema(shape).map_err(|e| EngineError::InvalidAnswerShape {
        reason: e.to_string(),
    })?;
    check_step_bound(engine, case_id, &proto, &step)?;
    let auth_proof = check_step_auth(engine, case_id, seat_id, &step)?;
    let mut memo = Memo::new();
    let evaluated = engine.with_selector(&mut memo, |sel| {
        evaluate_step_computed(
            (engine.spec_cases(), engine.reducer().table()),
            case_id,
            &step,
            sel,
        )
    })?;
    verify_answer_step_needs(
        engine.reducer().table(),
        (&proto, &step),
        (case_id, seat_id, &role),
        (&answer_shape, &payload, auth_proof.as_ref()),
        evaluated.as_ref(),
    )?;
    commit_answer_step(
        engine,
        (case_id, seat_id, &role),
        (&proto, &step, answer_shape),
        (payload, auth_proof),
        (evaluated.map_or_default(|e| e.facts), memo),
    )
}

fn check_seat_label(step: &StepSpec, seat: &SeatRecord) -> Result<(), EngineError> {
    for need in &step.needs {
        if let NeedSpec::Answer {
            roles,
            seat_label: Some(label),
            ..
        } = need
            && roles.contains(seat.role())
            && !seat.holds(label)
        {
            return Err(EngineError::WrongSeatLabel {
                seat_id: seat.id().as_str().to_owned(),
                key: label.key().as_str().to_owned(),
            });
        }
    }
    Ok(())
}

fn handle_pending_bound_answer<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    pb: &PendingBound,
    payload: DataMap,
) -> Result<Vec<Entry>, EngineError> {
    let res = BoundResolution::from_exact(&ExactJson::Object(payload.clone())).map_err(|e| {
        EngineError::InvalidAnswerShape {
            reason: e.to_string(),
        }
    })?;
    if role != &pb.owner_role {
        return Err(EngineError::WrongRole {
            role: role.as_str().to_owned(),
        });
    }
    let mut staged = engine.begin_batch();
    engine.stage(
        &mut staged,
        "answer",
        Fact::AnswerRecorded {
            case_id: case_id.clone(),
            seat_id: seat_id.clone(),
            role: role.clone(),
            shape: AnswerShape::bound_resolution(),
            payload,
        },
    )?;
    engine.stage(
        &mut staged,
        "bound-resolve",
        Fact::BoundResolved {
            case_id: case_id.clone(),
            bound: pb.bound.clone(),
            step: pb.step.clone(),
            resolution: res.kind(),
            note: res.note().clone(),
        },
    )?;
    match res.kind() {
        BoundResolutionKind::Hold => engine.advance_ready_steps(&mut staged)?,
        BoundResolutionKind::Abort => {
            engine.stage_cascading_cancel(&mut staged, case_id, res.note())?;
            engine.advance_ready_steps(&mut staged)?;
        }
    }
    engine.commit_batch(staged)
}

fn match_answer_step(
    (proto, rec): (&ProtocolSpec, &CaseRecord),
    (role, payload): (&RoleName, &DataMap),
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<(StepSpec, SchemaName), EngineError> {
    let state = rec.snapshot.state();
    let own_reason = match proto.role_answer_shapes.get(&(state.clone(), role.clone())) {
        Some(admitted) => {
            match resolve_admitted_step(proto, admitted, payload, (spec, validators)) {
                Ok(hit) => return Ok(hit),
                Err(reason) => Some(reason),
            }
        }
        None => None,
    };
    let mut fallback = None;
    for ((st, other_role), admitted) in &proto.role_answer_shapes {
        if st != state || other_role == role {
            continue;
        }
        match resolve_admitted_step(proto, admitted, payload, (spec, validators)) {
            Ok(_) => {
                return Err(EngineError::WrongRole {
                    role: role.as_str().to_owned(),
                });
            }
            Err(reason) => {
                if fallback.is_none() {
                    fallback = Some(reason);
                }
            }
        }
    }
    let reason = own_reason
        .or(fallback)
        .unwrap_or_else(|| format!("payload matches no outgoing answer shape from state {state}"));
    Err(EngineError::InvalidAnswerShape { reason })
}

fn resolve_admitted_step(
    proto: &ProtocolSpec,
    admitted: &AdmittedRoleAnswerShape,
    payload: &DataMap,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<(StepSpec, SchemaName), String> {
    let errs = validate_data_map(admitted.shape(), payload, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(join_display(errs));
    }
    let Some(step_name) = admitted.resolve_step(payload) else {
        let tag = admitted.tag().unwrap_or("_tag");
        let got = payload
            .get(tag)
            .and_then(ExactJson::as_str)
            .unwrap_or("<missing>");
        return Err(format!("{tag}: variant {got:?} is not accepted for role"));
    };
    let step = proto
        .step_by_name(step_name)
        .cloned()
        .ok_or_else(|| format!("unknown step {step_name}"))?;
    Ok((step, admitted.shape().clone()))
}

fn check_step_bound<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    case_id: &CaseId,
    proto: &ProtocolSpec,
    step: &StepSpec,
) -> Result<(), EngineError> {
    let Some((key, bspec)) = proto.resolve_bound(step) else {
        return Ok(());
    };
    let Some(rec) = engine.reducer().table().cases.get(case_id) else {
        return Ok(());
    };
    let count = rec.bound_counts.get(&key).copied().unwrap_or(0);
    let limit = rec.effective_bounds.get(&key).copied().unwrap_or(bspec.max);
    let locked = rec.locked_bounds.contains(&key);
    if !locked && count < limit.get() {
        return Ok(());
    }
    let reached = rec.reached_bounds.contains(&key);
    let entries = if !locked && !reached && rec.pending_bound.is_none() {
        let mut staged = engine.begin_batch();
        let fact = Fact::BoundLimitReached {
            case_id: case_id.clone(),
            bound: key,
            step: step.name.clone(),
            limit,
            owner_role: bspec.on_limit.clone(),
        };
        engine.stage(&mut staged, "bound-limit", fact)?;
        engine.commit_batch(staged)?
    } else {
        Vec::new()
    };
    Err(EngineError::BoundReached {
        step: step.name.as_str().to_owned(),
        limit,
        entries,
    })
}

fn check_step_auth<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    case_id: &CaseId,
    seat_id: &SeatId,
    step: &StepSpec,
) -> Result<Option<AuthorizationProof>, EngineError> {
    let target = step.needs.iter().find_map(|n| match n {
        NeedSpec::Authorization(t) => Some(t),
        NeedSpec::Check { .. }
        | NeedSpec::Any { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => None,
    });
    let Some(target) = target else {
        return Ok(None);
    };
    let (rec, eligible) = check_case_and_seat(engine.reducer().table(), case_id, seat_id)?;
    let class = resolve_auth_class(target, rec.snapshot.data())
        .map_err(|reason| EngineError::UnsatisfiedNeed { reason })?;
    let proof = authorize_seat(
        eligible,
        &class,
        &engine.reducer().table().role_availability,
        engine.spec_cases(),
    )
    .map_err(|_err| EngineError::UnauthorizedClass {
        class: class.as_str().to_owned(),
        role: eligible.role().as_str().to_owned(),
    })?;
    Ok(Some(proof))
}

fn verify_answer_step_needs(
    table: &CaseTable,
    (proto, step): (&ProtocolSpec, &StepSpec),
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    (shape, payload, auth_proof): (&AnswerShape, &DataMap, Option<&AuthorizationProof>),
    computed: Option<&Evaluated>,
) -> Result<(), EngineError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    if proto.is_final(&step.to) && has_open_children(table, rec) {
        return Err(EngineError::OpenChildrenRemain {
            case_id: case_id.as_str().to_owned(),
        });
    }
    let ans = AnswerEvidence {
        seat_id: seat_id.clone(),
        role: role.clone(),
        labels: table
            .seats
            .get(seat_id)
            .map_or_default(|seat| seat.labels().clone()),
        shape: shape.clone(),
        payload: payload.clone(),
    };
    let auth = auth_proof.map(|p| BatchAuthorization {
        class: p.class.clone(),
        by_seat: p.by_seat.clone(),
        by_role: p.by_role.clone(),
        on_behalf_of: p.on_behalf_of.clone(),
    });
    let inputs = NeedInputs {
        answer: Some(&ans),
        auth: auth.as_ref(),
        message: None,
        computed: computed.map(|e| &e.holds),
    };
    if eval_step_needs(proto, step, table, case_id, inputs)?.is_some() {
        return Ok(());
    }
    if ended_children_blocking(table, rec, step) {
        return Err(EngineError::OpenChildrenRemain {
            case_id: case_id.as_str().to_owned(),
        });
    }
    Err(EngineError::UnsatisfiedNeed {
        reason: format!("step {} needs are not satisfied", step.name),
    })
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

fn commit_answer_step<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    (proto, step, shape): (&ProtocolSpec, &StepSpec, AnswerShape),
    (payload, auth_proof): (DataMap, Option<AuthorizationProof>),
    (computed_facts, memo): (Vec<Fact>, Memo),
) -> Result<Vec<Entry>, EngineError> {
    let visit = engine
        .reducer()
        .table()
        .cases
        .get(case_id)
        .map_or(JsonInteger::ONE, |r| r.snapshot.visit_int());
    let mut staged = engine.begin_batch();
    staged.memo = memo;
    for fact in computed_facts {
        engine.stage(&mut staged, "computed-check", fact)?;
    }
    engine.stage(
        &mut staged,
        "answer",
        Fact::AnswerRecorded {
            case_id: case_id.clone(),
            seat_id: seat_id.clone(),
            role: role.clone(),
            shape,
            payload,
        },
    )?;
    if let Some(proof) = auth_proof {
        engine.stage(
            &mut staged,
            "authorize",
            Fact::AuthorizationRecorded {
                case_id: case_id.clone(),
                class: proof.class,
                by_seat: proof.by_seat,
                by_role: proof.by_role,
                on_behalf_of: proof.on_behalf_of,
            },
        )?;
    }
    stage_step_and_close(engine, &mut staged, case_id, (proto, step), visit)?;
    engine.advance_ready_steps(&mut staged)?;
    engine.commit_batch(staged)
}

pub(super) fn run_send_message<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    (to_role, message_kind, payload): (&RoleName, &MessageKindName, DataMap),
) -> Result<Vec<Entry>, EngineError> {
    let (rec, eligible) = check_case_and_seat(engine.reducer().table(), case_id, seat_id)?;
    let from_role = eligible.role().clone();
    let rendered = validate_direct_message(
        engine.spec_cases(),
        engine.validators(),
        to_role,
        message_kind,
        &payload,
    )?;
    let proto = engine
        .spec_cases()
        .protocols()
        .get(rec.snapshot.protocol())
        .cloned();
    let msg_step = proto.as_ref().and_then(|p| {
        direct_message_step(engine.reducer().table(), p, rec, &from_role, message_kind)
    });
    let visit = rec.snapshot.visit_int();
    if let (Some(p), Some(step)) = (proto.as_ref(), msg_step.as_ref()) {
        check_step_bound(engine, case_id, p, step)?;
    }
    let mut staged = engine.begin_batch();
    let origin = MessageOrigin::DirectSeat {
        from_seat: seat_id.clone(),
    };
    engine.stage(
        &mut staged,
        "message",
        Fact::MessageRecorded {
            case_id: case_id.clone(),
            origin,
            from_role: Some(from_role),
            to_role: to_role.clone(),
            message_kind: message_kind.clone(),
            payload,
            rendered,
        },
    )?;
    if let (Some(p), Some(step)) = (proto.as_ref(), msg_step.as_ref()) {
        stage_step_and_close(engine, &mut staged, case_id, (p, step), visit)?;
    }
    engine.advance_ready_steps(&mut staged)?;
    engine.commit_batch(staged)
}

fn stage_step_and_close<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    staged: &mut StagedBatch,
    case_id: &CaseId,
    (proto, step): (&ProtocolSpec, &StepSpec),
    visit: JsonInteger,
) -> Result<(), EngineError> {
    engine.stage(
        staged,
        "step",
        Fact::StepTaken {
            case_id: case_id.clone(),
            step: step.name.clone(),
            from: step.from.clone(),
            to: step.to.clone(),
            visit,
        },
    )?;
    engine.drain_pending_effects(staged)?;
    if proto.is_final(&step.to) {
        engine.close_case_and_notify(staged, case_id, step.to.clone())?;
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
    let Some(decl) = spec.messages().get(message_kind) else {
        return Err(EngineError::InvalidMessage {
            reason: format!("unknown message kind {message_kind}"),
        });
    };
    let errs = validate_data_map(&decl.payload_schema, payload, spec.schemas(), validators);
    if !errs.is_empty() {
        return Err(EngineError::InvalidMessage {
            reason: join_display(errs),
        });
    }
    decl.parsed_template
        .render(payload)
        .map_err(|reason| EngineError::InvalidMessage { reason })
}

fn direct_message_step(
    table: &CaseTable,
    proto: &ProtocolSpec,
    rec: &CaseRecord,
    from_role: &RoleName,
    kind: &MessageKindName,
) -> Option<StepSpec> {
    if rec.pending_bound.is_some() {
        return None;
    }
    let msg = BatchMessage {
        from_role: Some(from_role.clone()),
        message_kind: kind.clone(),
    };
    let inputs = NeedInputs {
        message: Some(&msg),
        ..NeedInputs::default()
    };
    select_message_step(table, proto, rec, inputs).cloned()
}
