use super::effects::{AuthorizationProof, authorize_seat, resolve_auth_class};
use super::engine::{Engine, EngineError, StagedBatch};
use super::reducer::has_open_children;
use super::steps::children_need_met;
use super::{CasePhase, CaseRecord, CaseTable, PendingBound, canonical_data_map, resolve_args};
use crate::protocol::{
    BoundLimit, CaseId, CasesSpec, ChildrenCondition, DataMap, MessageKindName, NeedSpec,
    ProtocolSpec, RoleName, SchemaName, StepName, StepSpec, ValidatorRegistry, validate_data_map,
};
use crate::seat::{EligibleSeat, SeatId, seat_eligible_for_case};
use crate::trail::{
    AnswerShape, BoundResolution, BoundResolutionKind, Entry, Fact, MessageOrigin, TrailStore,
};
use crate::world::Clock;
use serde_json::{Map, Value};

fn check_case_and_seat<'a>(
    table: &'a CaseTable,
    case_id: &CaseId,
    seat_id: &SeatId,
) -> Result<(&'a CaseRecord, EligibleSeat<'a>), EngineError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Err(EngineError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        });
    };
    if rec.snapshot.phase() != CasePhase::Open {
        return Err(EngineError::CaseNotOpen {
            case_id: case_id.as_str().to_owned(),
        });
    }
    let Some(seat) = table.seats.get(seat_id) else {
        return Err(EngineError::UnknownSeat {
            seat_id: seat_id.as_str().to_owned(),
        });
    };
    let Some(active) = seat.as_active() else {
        return Err(EngineError::SeatClosed {
            seat_id: seat_id.as_str().to_owned(),
        });
    };
    let Some(eligible) = seat_eligible_for_case(active, case_id, rec.snapshot.scope()) else {
        return Err(EngineError::SeatNotEligible {
            seat_id: seat_id.as_str().to_owned(),
            case_id: case_id.as_str().to_owned(),
        });
    };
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
        let obj: Map<String, Value> = payload
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        if let Ok(res) = BoundResolution::from_value(&Value::Object(obj)) {
            return resolve_pending_bound(engine, (case_id, seat_id, &role), &pb, (res, payload));
        }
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
    check_step_bound(engine, case_id, &proto, &step)?;
    let auth_proof = check_step_auth(engine, case_id, seat_id, &step)?;
    check_remaining_needs(engine.reducer().table(), case_id, &proto, &step)?;
    commit_answer_step(
        engine,
        (case_id, seat_id, &role),
        (&proto, &step, shape),
        (payload, auth_proof),
    )
}

fn resolve_pending_bound<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    pb: &PendingBound,
    (res, payload): (BoundResolution, DataMap),
) -> Result<Vec<Entry>, EngineError> {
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
            shape: AnswerShape::BoundResolution,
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
    let mut shape_matched = false;
    for step in proto
        .steps
        .iter()
        .filter(|s| &s.from == rec.snapshot.state())
    {
        for need in &step.needs {
            let NeedSpec::Answer {
                roles,
                shape,
                variants,
            } = need
            else {
                continue;
            };
            let v_ok = variants.as_ref().is_none_or(|vs| {
                payload
                    .get("_tag")
                    .and_then(Value::as_str)
                    .is_some_and(|t| vs.iter().any(|v| v == t))
            });
            if !v_ok || !validate_data_map(shape, payload, spec.schemas(), validators).is_empty() {
                continue;
            }
            shape_matched = true;
            if roles.contains(role) {
                return Ok((step.clone(), shape.clone()));
            }
        }
    }
    if shape_matched {
        Err(EngineError::WrongRole {
            role: role.as_str().to_owned(),
        })
    } else {
        Err(EngineError::InvalidAnswerShape {
            reason: format!(
                "payload matches no outgoing answer shape from state {}",
                rec.snapshot.state()
            ),
        })
    }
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
    if rec.locked_bounds.contains(&key) {
        return Err(EngineError::BoundReached {
            step: step.name.as_str().to_owned(),
            limit,
            entries: Vec::new(),
        });
    }
    if count >= limit.get() {
        let entries = if rec.pending_bound.is_none() {
            let mut staged = engine.begin_batch();
            engine.stage(
                &mut staged,
                "bound-limit",
                Fact::BoundLimitReached {
                    case_id: case_id.clone(),
                    bound: key,
                    step: step.name.clone(),
                    limit,
                    owner_role: bspec.on_limit.clone(),
                },
            )?;
            engine.commit_batch(staged)?
        } else {
            Vec::new()
        };
        return Err(EngineError::BoundReached {
            step: step.name.as_str().to_owned(),
            limit,
            entries,
        });
    }
    Ok(())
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

fn check_remaining_needs(
    table: &CaseTable,
    case_id: &CaseId,
    proto: &ProtocolSpec,
    step: &StepSpec,
) -> Result<(), EngineError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(());
    };
    for need in &step.needs {
        check_one_need(table, rec, proto, need)?;
    }
    if proto.is_final(&step.to) && has_open_children(table, rec) {
        return Err(EngineError::OpenChildrenRemain {
            case_id: case_id.as_str().to_owned(),
        });
    }
    Ok(())
}

fn check_one_need(
    table: &CaseTable,
    rec: &CaseRecord,
    proto: &ProtocolSpec,
    need: &NeedSpec,
) -> Result<(), EngineError> {
    match need {
        NeedSpec::Children {
            protocol,
            condition,
            allow_empty,
        } => {
            if children_need_met(table, rec, (protocol.as_ref(), condition, *allow_empty)) {
                return Ok(());
            }
            if matches!(condition, ChildrenCondition::Ended) && has_open_children(table, rec) {
                return Err(EngineError::OpenChildrenRemain {
                    case_id: rec.snapshot.id().as_str().to_owned(),
                });
            }
            Err(EngineError::UnsatisfiedNeed {
                reason: String::from("children condition not met"),
            })
        }
        NeedSpec::Check { check, args } => {
            let ok = resolve_args(args, rec.snapshot.data()).is_some_and(|r| {
                rec.observations
                    .get(&(check.clone(), canonical_data_map(&r)))
                    == Some(&true)
            });
            ok.then_some(())
                .ok_or_else(|| EngineError::UnsatisfiedNeed {
                    reason: format!("check {check} not passed"),
                })
        }
        NeedSpec::BoundReached { step: target } => check_bound_reached_need(rec, proto, target),
        NeedSpec::Any { of } => of
            .iter()
            .any(|sub| check_one_need(table, rec, proto, sub).is_ok())
            .then_some(())
            .ok_or_else(|| EngineError::UnsatisfiedNeed {
                reason: String::from("no branch of any need satisfied"),
            }),
        NeedSpec::Answer { .. } | NeedSpec::Authorization(_) | NeedSpec::Message { .. } => Ok(()),
    }
}

fn check_bound_reached_need(
    rec: &CaseRecord,
    proto: &ProtocolSpec,
    target: &StepName,
) -> Result<(), EngineError> {
    let ok = proto
        .step_by_name(target)
        .and_then(StepSpec::bound_key)
        .is_some_and(|k| {
            let c = rec.bound_counts.get(&k).copied().unwrap_or(0);
            rec.effective_bounds
                .get(&k)
                .copied()
                .is_some_and(|lim: BoundLimit| c >= lim.get())
        });
    ok.then_some(())
        .ok_or_else(|| EngineError::UnsatisfiedNeed {
            reason: format!("bound not reached on {target}"),
        })
}

fn commit_answer_step<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    (proto, step, shape): (&ProtocolSpec, &StepSpec, SchemaName),
    (payload, auth_proof): (DataMap, Option<AuthorizationProof>),
) -> Result<Vec<Entry>, EngineError> {
    let visit = engine
        .reducer()
        .table()
        .cases
        .get(case_id)
        .map_or(1, |r| r.snapshot.visit());
    let mut staged = engine.begin_batch();
    engine.stage(
        &mut staged,
        "answer",
        Fact::AnswerRecorded {
            case_id: case_id.clone(),
            seat_id: seat_id.clone(),
            role: role.clone(),
            shape: AnswerShape::Schema(shape),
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
    engine.stage(
        &mut staged,
        "step",
        Fact::StepTaken {
            case_id: case_id.clone(),
            step: step.name.clone(),
            from: step.from.clone(),
            to: step.to.clone(),
            visit,
        },
    )?;
    engine.drain_pending_effects(&mut staged)?;
    if proto.is_final(&step.to) {
        engine.close_case_and_notify(&mut staged, case_id, step.to.clone())?;
    }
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
        find_message_step(engine.reducer().table(), p, rec, &from_role, message_kind)
    });
    let visit = rec.snapshot.visit();
    let mut staged = engine.begin_batch();
    engine.stage(
        &mut staged,
        "message",
        Fact::MessageRecorded {
            case_id: case_id.clone(),
            origin: MessageOrigin::DirectSeat {
                from_seat: seat_id.clone(),
            },
            from_role: Some(from_role),
            to_role: to_role.clone(),
            message_kind: message_kind.clone(),
            payload,
            rendered,
        },
    )?;
    if let (Some(p), Some(step)) = (proto, msg_step) {
        stage_message_step(engine, &mut staged, case_id, (&p, step), visit)?;
    }
    engine.advance_ready_steps(&mut staged)?;
    engine.commit_batch(staged)
}

fn stage_message_step<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    staged: &mut StagedBatch,
    case_id: &CaseId,
    (proto, step): (&ProtocolSpec, StepSpec),
    visit: u64,
) -> Result<(), EngineError> {
    let to = step.to;
    engine.stage(
        staged,
        "step",
        Fact::StepTaken {
            case_id: case_id.clone(),
            step: step.name,
            from: step.from,
            to: to.clone(),
            visit,
        },
    )?;
    engine.drain_pending_effects(staged)?;
    if proto.is_final(&to) {
        engine.close_case_and_notify(staged, case_id, to)?;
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
            reason: errs
                .into_iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; "),
        });
    }
    decl.parsed_template
        .render(payload)
        .map_err(|reason| EngineError::InvalidMessage { reason })
}

fn find_message_step(
    table: &CaseTable,
    proto: &ProtocolSpec,
    rec: &CaseRecord,
    from_role: &RoleName,
    kind: &MessageKindName,
) -> Option<StepSpec> {
    proto
        .steps
        .iter()
        .find(|s| {
            &s.from == rec.snapshot.state()
                && s.needs.iter().any(|n| {
                    matches!(
                        n,
                        NeedSpec::Message { message_kind, from_roles }
                            if message_kind == kind && from_roles.contains(from_role)
                    )
                })
                && check_remaining_needs(table, rec.snapshot.id(), proto, s).is_ok()
        })
        .cloned()
}
