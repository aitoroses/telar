use super::answer::{AdmittedAnswer, check_answer, check_answer_owned};
use super::effects::{AuthorizationProof, authorize_seat, resolve_auth_class};
use super::engine::{Engine, EngineError, StagedBatch};
use super::queries::{DebtReason, OpenDebt};
use super::reducer::has_open_children;
use super::steps::{NeedInputs, children_need_met, eval_step_needs, select_message_step};
use super::{
    BatchAnswer, BatchAuthorization, BatchMessage, CasePhase, CaseRecord, CaseTable, PendingBound,
    join_display,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, CaseId, CasesSpec, ChildrenCondition, DataMap, ExactJson,
    FieldProblem, FieldProblems, JsonInteger, JsonPointer, MessageKindName, NeedSpec,
    NonEmptyString, ProblemCode, ProtocolName, ProtocolSpec, RoleName, StateName, StepSpec,
    ValidatorRegistry, validate_data_map,
};
use crate::seat::{EligibleSeat, SeatId, seat_eligible_for_case};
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
        let debt = bound_debt(case_id, &pb);
        let admitted = check_answer_owned(engine.spec_cases(), &debt, payload, engine.validators())
            .map_err(|problems| EngineError::InvalidAnswerShape { problems })?;
        if role != pb.owner_role {
            return Err(EngineError::WrongRole {
                role: role.as_str().to_owned(),
            });
        }
        return handle_pending_bound_admitted(engine, seat_id, &pb, admitted);
    }
    let proto = lookup_proto(engine.spec_cases(), rec.snapshot.protocol())?;
    let (admitted, step) = match_answer_step(
        (&proto, rec),
        (case_id, &role, &payload),
        (engine.spec_cases(), engine.validators()),
    )?;
    commit_checked_answer(engine, seat_id, (&proto, &step), admitted)
}

pub(super) fn run_submit_admitted_answer<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    admitted: AdmittedAnswer,
) -> Result<Vec<Entry>, EngineError> {
    let (rec, eligible) =
        check_case_and_seat(engine.reducer().table(), admitted.case_id(), seat_id)?;
    if eligible.role() != admitted.role() {
        return Err(EngineError::WrongRole {
            role: eligible.role().as_str().to_owned(),
        });
    }
    if let Some(pb) = rec.pending_bound.clone() {
        if admitted.shape() != &AnswerShape::bound_resolution() {
            return Err(EngineError::InvalidAnswerShape {
                problems: root_problem("expected bound-resolution answer", "provide Hold or Abort"),
            });
        }
        if admitted.role() != &pb.owner_role {
            return Err(EngineError::WrongRole {
                role: admitted.role().as_str().to_owned(),
            });
        }
        return handle_pending_bound_admitted(engine, seat_id, &pb, admitted);
    }
    let proto = lookup_proto(engine.spec_cases(), rec.snapshot.protocol())?;
    let key = (rec.snapshot.state().clone(), admitted.role().clone());
    let Some(shape_info) = proto.role_answer_shapes.get(&key) else {
        return Err(EngineError::InvalidAnswerShape {
            problems: no_shape_problem(rec.snapshot.state()),
        });
    };
    if shape_info.shape().as_str() != admitted.shape().as_str() {
        return Err(EngineError::InvalidAnswerShape {
            problems: root_problem(
                &format!(
                    "answer shape {} does not match open debt",
                    admitted.shape().as_str()
                ),
                &format!("submit an answer matching {}", shape_info.shape()),
            ),
        });
    }
    let step = resolve_step_for_admitted(&proto, shape_info, admitted.payload())?;
    commit_checked_answer(engine, seat_id, (&proto, &step), admitted)
}

fn lookup_proto(spec: &CasesSpec, name: &ProtocolName) -> Result<ProtocolSpec, EngineError> {
    spec.protocols()
        .get(name)
        .cloned()
        .ok_or_else(|| EngineError::UnknownProtocol {
            protocol: name.as_str().to_owned(),
        })
}

fn commit_checked_answer<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    (proto, step): (&ProtocolSpec, &StepSpec),
    admitted: AdmittedAnswer,
) -> Result<Vec<Entry>, EngineError> {
    let (case_id, role, answer_shape, payload) = admitted.into_parts();
    check_step_bound(engine, &case_id, proto, step)?;
    let auth_proof = check_step_auth(engine, &case_id, seat_id, step)?;
    verify_answer_step_needs(
        engine.reducer().table(),
        (proto, step),
        (&case_id, seat_id, &role),
        (&answer_shape, &payload, auth_proof.as_ref()),
    )?;
    commit_answer_step(
        engine,
        (&case_id, seat_id, &role),
        (proto, step, answer_shape),
        (payload, auth_proof),
    )
}

fn bound_debt(case_id: &CaseId, pb: &PendingBound) -> OpenDebt {
    OpenDebt {
        case_id: case_id.clone(),
        role: pb.owner_role.clone(),
        shape: AnswerShape::bound_resolution(),
        variants: Some(vec![String::from("Abort"), String::from("Hold")]),
        reason: Some(DebtReason::BoundReached {
            step: pb.step.clone(),
            limit: pb.limit,
        }),
    }
}

fn handle_pending_bound_admitted<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    pb: &PendingBound,
    admitted: AdmittedAnswer,
) -> Result<Vec<Entry>, EngineError> {
    let (case_id, role, shape, payload) = admitted.into_parts();
    let res = BoundResolution::from_exact(&ExactJson::Object(payload.clone())).map_err(|e| {
        EngineError::InvalidAnswerShape {
            problems: root_problem(&e.to_string(), "provide Hold or Abort"),
        }
    })?;
    let mut staged = engine.begin_batch();
    engine.stage(
        &mut staged,
        "answer",
        Fact::AnswerRecorded {
            case_id: case_id.clone(),
            seat_id: seat_id.clone(),
            role,
            shape,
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
            engine.stage_cascading_cancel(&mut staged, &case_id, res.note())?;
            engine.advance_ready_steps(&mut staged)?;
        }
    }
    engine.commit_batch(staged)
}

fn synth_debt(
    case_id: &CaseId,
    role: &RoleName,
    admitted: &AdmittedRoleAnswerShape,
) -> Option<OpenDebt> {
    let shape = AnswerShape::schema(admitted.shape().clone()).ok()?;
    let variants = if admitted.catch_all_step().is_some() {
        None
    } else {
        Some(admitted.variant_steps().keys().cloned().collect())
    };
    Some(OpenDebt {
        case_id: case_id.clone(),
        role: role.clone(),
        shape,
        variants,
        reason: None,
    })
}

fn match_answer_step(
    (proto, rec): (&ProtocolSpec, &CaseRecord),
    (case_id, role, payload): (&CaseId, &RoleName, &DataMap),
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<(AdmittedAnswer, StepSpec), EngineError> {
    let state = rec.snapshot.state();
    let own_err = match proto.role_answer_shapes.get(&(state.clone(), role.clone())) {
        Some(info) => {
            match check_role_shape((proto, info), (case_id, role, payload), (spec, validators)) {
                Ok(hit) => return Ok(hit),
                Err(problems) => Some(problems),
            }
        }
        None => None,
    };
    let mut fallback = None;
    for ((st, other_role), info) in &proto.role_answer_shapes {
        if st != state || other_role == role {
            continue;
        }
        match check_role_shape(
            (proto, info),
            (case_id, other_role, payload),
            (spec, validators),
        ) {
            Ok(_) => {
                return Err(EngineError::WrongRole {
                    role: role.as_str().to_owned(),
                });
            }
            Err(problems) => {
                if fallback.is_none() {
                    fallback = Some(problems);
                }
            }
        }
    }
    let problems = own_err
        .or(fallback)
        .unwrap_or_else(|| no_shape_problem(state));
    Err(EngineError::InvalidAnswerShape { problems })
}

fn check_role_shape(
    (proto, info): (&ProtocolSpec, &AdmittedRoleAnswerShape),
    (case_id, role, payload): (&CaseId, &RoleName, &DataMap),
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<(AdmittedAnswer, StepSpec), FieldProblems> {
    let debt = synth_debt(case_id, role, info)
        .ok_or_else(|| root_problem("invalid debt answer shape", "fix debt shape"))?;
    let admitted = check_answer(spec, &debt, payload, validators)?;
    let step = resolve_step_for_admitted(proto, info, admitted.payload()).map_err(|_err| {
        let tag = info.tag().unwrap_or("_tag");
        let allowed: Vec<&str> = info.variant_steps().keys().map(String::as_str).collect();
        FieldProblems::single(FieldProblem::new(
            JsonPointer::root().child(tag),
            ProblemCode::WrongVariant,
            NonEmptyString::fallback_non_empty("variant is not accepted for role", "wrong variant"),
            NonEmptyString::fallback_non_empty(
                &format!("set {tag:?} to one of: {}", allowed.join(", ")),
                "choose an allowed variant",
            ),
        ))
    })?;
    Ok((admitted, step))
}

fn resolve_step_for_admitted(
    proto: &ProtocolSpec,
    info: &AdmittedRoleAnswerShape,
    payload: &DataMap,
) -> Result<StepSpec, EngineError> {
    let Some(step_name) = info.resolve_step(payload) else {
        return Err(EngineError::InvalidAnswerShape {
            problems: root_problem(
                "variant is not accepted for role",
                "choose an allowed variant",
            ),
        });
    };
    proto
        .step_by_name(step_name)
        .cloned()
        .ok_or_else(|| EngineError::InvalidAnswerShape {
            problems: root_problem(&format!("unknown step {step_name}"), "check protocol steps"),
        })
}

fn no_shape_problem(state: &StateName) -> FieldProblems {
    root_problem(
        &format!("payload matches no outgoing answer shape from state {state}"),
        "check open debts for this case",
    )
}

fn root_problem(message: &str, fix: &str) -> FieldProblems {
    FieldProblems::single(FieldProblem::new(
        JsonPointer::root(),
        ProblemCode::WrongType,
        NonEmptyString::fallback_non_empty(message, "invalid answer"),
        NonEmptyString::fallback_non_empty(fix, "provide a valid answer"),
    ))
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
) -> Result<(), EngineError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    if proto.is_final(&step.to) && has_open_children(table, rec) {
        return Err(EngineError::OpenChildrenRemain {
            case_id: case_id.as_str().to_owned(),
        });
    }
    let ans = BatchAnswer {
        seat_id: seat_id.clone(),
        role: role.clone(),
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
) -> Result<Vec<Entry>, EngineError> {
    let visit = engine
        .reducer()
        .table()
        .cases
        .get(case_id)
        .map_or(JsonInteger::ONE, |r| r.snapshot.visit_int());
    let mut staged = engine.begin_batch();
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
        .render_with_validators(payload, &decl.payload_schema, spec.schemas(), validators)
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
