use super::answer::{AdmittedAnswer, check_answer};
use super::computed::{Evaluated, Memo, evaluate_step_computed};
use super::effects::{AuthorizationProof, authorize_seat, resolve_auth_class};
use super::engine::{Engine, EngineError, StagedBatch};
use super::queries::{DebtReason, OpenDebt};
use super::reducer::has_open_children;
use super::steps::{NeedInputs, children_need_met, eval_step_needs, select_message_step};
use super::{
    AnswerEvidence, BatchAuthorization, BatchMessage, CasePhase, CaseRecord, CaseTable,
    PendingBound, join_display,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, CaseId, CasesSpec, ChildrenCondition, DataMap, ExactJson,
    FieldProblem, FieldProblems, JsonInteger, JsonPointer, MessageKindName, NeedSpec,
    NonEmptyString, ProblemCode, ProtocolName, ProtocolSpec, RoleName, StateName, StepSpec,
    ValidatorRegistry, validate_data_map,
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
    let rec = table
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
    check_receipt_case_and_seat(table, case_id, seat_id)
}

pub(super) fn check_receipt_case_and_seat<'a>(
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

pub(super) fn run_admit_answer<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    case_id: &CaseId,
    seat_id: &SeatId,
    payload: &DataMap,
) -> Result<AdmittedAnswer, EngineError> {
    let table = engine.reducer().table();
    let (rec, eligible) = check_case_and_seat(table, case_id, seat_id)?;
    let role = eligible.role();
    let debts = answer_debts(engine.spec_cases(), rec, case_id);
    let (own, others): (Vec<&OpenDebt>, Vec<&OpenDebt>) =
        debts.iter().partition(|d| d.role() == role);
    let ctx = (rec, engine.spec_cases(), engine.validators());
    let own_err = match own.first() {
        Some(debt) => match admit_against(ctx, debt, payload) {
            Ok(admitted) => {
                if !admitted.debt().shape().is_bound_resolution() {
                    let (_, step) = admitted_step(engine.spec_cases(), rec, &admitted)?;
                    check_seat_label(&step, eligible.record())?;
                }
                return Ok(admitted);
            }
            Err(problems) => Some(problems),
        },
        None => None,
    };
    let mut fallback = None;
    for debt in others {
        match admit_against(ctx, debt, payload) {
            Ok(_) => {
                return Err(EngineError::WrongRole {
                    role: role.as_str().to_owned(),
                });
            }
            Err(problems) => {
                fallback.get_or_insert(problems);
            }
        }
    }
    let problems = own_err
        .or(fallback)
        .unwrap_or_else(|| no_shape_problem(rec.snapshot.state()));
    Err(EngineError::InvalidAnswerShape { problems })
}

fn answer_debts(spec: &CasesSpec, rec: &CaseRecord, case_id: &CaseId) -> Vec<OpenDebt> {
    if let Some(pb) = &rec.pending_bound {
        return vec![OpenDebt {
            case_id: case_id.clone(),
            role: pb.owner_role.clone(),
            shape: AnswerShape::bound_resolution(),
            variants: Some(vec![String::from("Abort"), String::from("Hold")]),
            reason: Some(DebtReason::BoundReached {
                step: pb.step.clone(),
                limit: pb.limit,
            }),
        }];
    }
    let Some(proto) = spec.protocols().get(rec.snapshot.protocol()) else {
        return Vec::new();
    };
    proto
        .role_answer_shapes
        .iter()
        .filter(|((st, _), _)| st == rec.snapshot.state())
        .filter_map(|((_, role), info)| {
            Some(OpenDebt {
                case_id: case_id.clone(),
                role: role.clone(),
                shape: AnswerShape::schema(info.shape().clone()).ok()?,
                variants: info
                    .catch_all_step()
                    .is_none()
                    .then(|| info.variant_steps().keys().cloned().collect()),
                reason: None,
            })
        })
        .collect()
}

fn admit_against(
    (rec, spec, validators): (&CaseRecord, &CasesSpec, &ValidatorRegistry),
    debt: &OpenDebt,
    payload: &DataMap,
) -> Result<AdmittedAnswer, FieldProblems> {
    let admitted = check_answer(spec, debt, payload.clone(), validators)?;
    if debt.shape().is_bound_resolution() {
        return Ok(admitted);
    }
    let Some(info) = spec.protocols().get(rec.snapshot.protocol()).and_then(|p| {
        p.role_answer_shapes
            .get(&(rec.snapshot.state().clone(), debt.role().clone()))
    }) else {
        return Err(no_shape_problem(rec.snapshot.state()));
    };
    if info.resolve_step(admitted.payload()).is_some() {
        return Ok(admitted);
    }
    let tag = info.tag().unwrap_or("_tag");
    let allowed: Vec<&str> = info.variant_steps().keys().map(String::as_str).collect();
    Err(FieldProblems::single(FieldProblem::new(
        JsonPointer::root().child(tag),
        ProblemCode::WrongVariant,
        NonEmptyString::fallback_non_empty("variant is not accepted for role", "wrong variant"),
        NonEmptyString::fallback_non_empty(
            &format!("set {tag:?} to one of: {}", allowed.join(", ")),
            "choose an allowed variant",
        ),
    )))
}

pub(super) fn run_submit_answer<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    admitted: AdmittedAnswer,
) -> Result<Vec<Entry>, EngineError> {
    let table = engine.reducer().table();
    let (rec, eligible) = check_case_and_seat(table, admitted.case_id(), seat_id)?;
    if eligible.role() != admitted.role() {
        return Err(EngineError::WrongRole {
            role: eligible.role().as_str().to_owned(),
        });
    }
    if !answer_debts(engine.spec_cases(), rec, admitted.case_id()).contains(admitted.debt()) {
        return Err(EngineError::InvalidAnswerShape {
            problems: root_problem(
                "the debt this answer was admitted against is no longer open",
                "admit the answer again against the case's current debts",
            ),
        });
    }
    if let Some(pb) = rec.pending_bound.clone() {
        return handle_pending_bound_admitted(engine, seat_id, &pb, admitted);
    }
    let (proto, step) = admitted_step(engine.spec_cases(), rec, &admitted)?;
    check_seat_label(&step, eligible.record())?;
    commit_checked_answer(engine, seat_id, (&proto, &step), admitted)
}

fn admitted_step(
    spec: &CasesSpec,
    rec: &CaseRecord,
    admitted: &AdmittedAnswer,
) -> Result<(ProtocolSpec, StepSpec), EngineError> {
    let proto = lookup_proto(spec, rec.snapshot.protocol())?;
    let key = (rec.snapshot.state().clone(), admitted.role().clone());
    let Some(shape_info) = proto.role_answer_shapes.get(&key) else {
        return Err(EngineError::InvalidAnswerShape {
            problems: no_shape_problem(rec.snapshot.state()),
        });
    };
    let step = resolve_step_for_admitted(&proto, shape_info, admitted.payload())?;
    Ok((proto, step))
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
    let mut memo = Memo::new();
    let evaluated = engine.with_selector(&mut memo, |sel| {
        evaluate_step_computed(
            (engine.spec_cases(), engine.reducer().table()),
            &case_id,
            step,
            sel,
        )
    })?;
    verify_answer_step_needs(
        engine.reducer().table(),
        (proto, step),
        (&case_id, seat_id, &role),
        (&answer_shape, &payload, auth_proof.as_ref()),
        evaluated.as_ref(),
    )?;
    commit_answer_step(
        engine,
        (&case_id, seat_id, &role),
        (proto, step, answer_shape),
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
    let mut staged = engine.begin_batch()?;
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
        let mut staged = engine.begin_batch()?;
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
    let mut staged = engine.begin_batch()?;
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
    let mut staged = engine.begin_batch()?;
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
    engine: &mut Engine<S, C>,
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
