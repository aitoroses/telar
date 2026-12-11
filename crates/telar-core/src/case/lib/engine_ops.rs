use super::acks::{admit_message_ack, stage_message_ack};
use super::answer::{AdmittedAnswer, check_answer};
use super::computed::{Memo, evaluate_step_computed};
use super::effects::{AuthorizationProof, OpenChildInput};
use super::engine::Engine;
use super::engine_commit::{
    check_step_auth, check_step_bound, commit_answer_step, verify_answer_step_needs_with,
};
use super::engine_errors::EngineError;
use super::engine_stager::{StagedBatch, Stager};
use super::needs::{BoundEval, ComputedOverlay, NeedInputs, PeerEval};
use super::queries::{DebtCadence, DebtReason, DebtSubject, Listing, OpenDebt};
use super::refusal::{answer_shape_guide, attach_step_guide, role_guide, seat_label_guide};
use super::{
    AnswerEvidence, BatchAuthorization, CasePhase, CaseRecord, CaseTable, ComputedHolds,
    PendingBound,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, CaseId, CasesHash, CasesSpec, DataMap, ExactJson, FieldProblem,
    FieldProblems, JsonPointer, NeedSpec, NonEmptyString, ProblemCode, ProtocolName, ProtocolSpec,
    RoleName, StateName, StepSpec, ValidatorRegistry,
};
use crate::seat::{EligibleSeat, SeatId, SeatRecord, seat_eligible_for_case};
use crate::trail::{AnswerShape, BoundResolution, BoundResolutionKind, Entry, Fact, TrailStore};
use crate::world::Clock;
use std::collections::BTreeMap;

pub(super) fn check_case_and_seat<'a>(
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
    let eligible = seat_eligible_for_case(active, rec.seating()).ok_or_else(|| {
        EngineError::SeatNotEligible {
            seat_id: sid(),
            case_id: cid(),
        }
    })?;
    Ok((rec, eligible))
}

pub(super) fn run_admit_answer<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    subject: DebtSubject,
    payload: &DataMap,
) -> Result<AdmittedAnswer, EngineError> {
    let DebtSubject::Message(message) = subject else {
        return admit_state_answer(engine, (case_id, seat_id), payload);
    };
    let seams = (engine.reducer().artifacts(), engine.validators());
    let target = (case_id, &message, seat_id);
    admit_message_ack(seams, engine.reducer().table(), target, payload)
        .map(|(admitted, _)| admitted)
}

pub(super) fn pinned_spec<'a, S: TrailStore, C: Clock>(
    engine: &'a Engine<S, C>,
    rec: &CaseRecord,
) -> &'a CasesSpec {
    engine
        .reducer()
        .artifacts()
        .get(rec.snapshot.spec_version())
        .unwrap_or_else(|| engine.spec_cases())
}

fn admit_state_answer<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    (case_id, seat_id): (&CaseId, &SeatId),
    payload: &DataMap,
) -> Result<AdmittedAnswer, EngineError> {
    let table = engine.reducer().table();
    let (rec, eligible) = check_case_and_seat(table, case_id, seat_id)?;
    let spec = pinned_spec(engine, rec);
    let role = eligible.role();
    let debts = answer_debts(spec, rec, case_id);
    let (own, others): (Vec<&OpenDebt>, Vec<&OpenDebt>) =
        debts.iter().partition(|d| d.role() == role);
    let ctx = (rec, spec, engine.validators());
    let own_err = match own.first() {
        Some(debt) => match admit_against(ctx, debt, payload) {
            Ok(admitted) => {
                if !admitted.debt().shape().is_bound_resolution() {
                    let answer = (admitted.role(), admitted.payload());
                    let (_, step) = admitted_step(spec, rec, answer)?;
                    check_seat_label_with_guide(step, eligible.record(), rec)?;
                }
                return Ok(admitted);
            }
            Err(problems) => Some(problems),
        },
        None => None,
    };
    let mut fallback = None;
    for debt in &others {
        match admit_against(ctx, debt, payload) {
            Ok(_) => {
                return Err(EngineError::WrongRole {
                    role: role.as_str().to_owned(),
                    guide: role_guide(spec, debt.role()).or_else(|| role_guide(spec, role)),
                });
            }
            Err(problems) => {
                fallback.get_or_insert(problems);
            }
        }
    }
    let guide = own
        .first()
        .or_else(|| others.first())
        .and_then(|d| answer_shape_guide(spec, d, payload, None));
    let problems = own_err
        .or(fallback)
        .unwrap_or_else(|| no_shape_problem(rec.snapshot.state()));
    Err(EngineError::InvalidAnswerShape {
        problems: Box::new(problems),
        guide,
    })
}

pub(super) fn answer_debts(spec: &CasesSpec, rec: &CaseRecord, case_id: &CaseId) -> Vec<OpenDebt> {
    if let Some(pb) = &rec.pending_bound {
        return vec![OpenDebt {
            case_id: case_id.clone(),
            role: pb.owner_role.clone(),
            shape: AnswerShape::bound_resolution(),
            variants: Some(vec![String::from("Abort"), String::from("Hold")]),
            seat_label: None,
            reason: Some(DebtReason::BoundReached {
                step: pb.step.clone(),
                limit: pb.limit,
            }),
            subject: DebtSubject::State,
            waiting: false,
            cadence: DebtCadence::Blocking,
            listing: Listing::Owed,
        }];
    }
    let Some(proto) = spec.protocols().get(rec.snapshot.protocol()) else {
        return Vec::new();
    };
    let cadence = if proto.is_standing(rec.snapshot.state()) {
        DebtCadence::Standing
    } else {
        DebtCadence::Blocking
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
                seat_label: None,
                reason: None,
                subject: DebtSubject::State,
                waiting: false,
                cadence,
                listing: Listing::Owed,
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
    if let DebtSubject::Message(message) = admitted.debt().subject() {
        let mut staged = engine.begin_batch()?;
        let target = (admitted.case_id(), message, seat_id);
        stage_message_ack(&engine.stager(), &mut staged, target, admitted.payload())?;
        return engine.commit_batch(staged);
    }
    let table = engine.reducer().table();
    let (rec, eligible) = check_case_and_seat(table, admitted.case_id(), seat_id)?;
    let spec = pinned_spec(engine, rec).clone();
    if eligible.role() != admitted.role() {
        return Err(EngineError::WrongRole {
            role: eligible.role().as_str().to_owned(),
            guide: role_guide(&spec, admitted.role()),
        });
    }
    if !answer_debts(&spec, rec, admitted.case_id()).contains(admitted.debt()) {
        return Err(EngineError::InvalidAnswerShape {
            problems: Box::new(root_problem(
                "the debt this answer was admitted against is no longer open",
                "admit the answer again against the case's current debts",
            )),
            guide: None,
        });
    }
    if let Some(pb) = rec.pending_bound.clone() {
        return handle_pending_bound_admitted(engine, seat_id, &pb, admitted);
    }
    let answer = (admitted.role(), admitted.payload());
    let (proto, step) = admitted_step(&spec, rec, answer)?;
    check_seat_label_with_guide(step, eligible.record(), rec)?;
    commit_checked_answer(engine, &spec, seat_id, (proto, step), admitted)
}

pub(super) fn admitted_step<'a>(
    spec: &'a CasesSpec,
    rec: &CaseRecord,
    (role, payload): (&RoleName, &DataMap),
) -> Result<(&'a ProtocolSpec, &'a StepSpec), EngineError> {
    let key = (rec.snapshot.state().clone(), role.clone());
    let shape = (spec.protocols().get(rec.snapshot.protocol()))
        .and_then(|proto| proto.role_answer_shapes.get(&key));
    let tag = shape.and_then(AdmittedRoleAnswerShape::tag);
    let variant = tag.and_then(|tag| payload.get(tag)?.as_str());
    variant_step(spec, rec, role, variant)
}

pub(super) fn variant_step<'a>(
    spec: &'a CasesSpec,
    rec: &CaseRecord,
    role: &RoleName,
    variant: Option<&str>,
) -> Result<(&'a ProtocolSpec, &'a StepSpec), EngineError> {
    let proto = lookup_proto(spec, rec.snapshot.protocol())?;
    let key = (rec.snapshot.state().clone(), role.clone());
    let Some(shape_info) = proto.role_answer_shapes.get(&key) else {
        return Err(EngineError::InvalidAnswerShape {
            problems: Box::new(no_shape_problem(rec.snapshot.state())),
            guide: None,
        });
    };
    let step = resolve_step_for_variant(proto, shape_info, variant)?;
    Ok((proto, step))
}

fn lookup_proto<'a>(
    spec: &'a CasesSpec,
    name: &ProtocolName,
) -> Result<&'a ProtocolSpec, EngineError> {
    spec.protocols()
        .get(name)
        .ok_or_else(|| EngineError::UnknownProtocol {
            protocol: name.as_str().to_owned(),
        })
}

type AnswerCheckInputs<'a> = (
    &'a AnswerEvidence,
    Option<&'a AuthorizationProof>,
    Option<&'a ComputedHolds>,
);

fn commit_checked_answer<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    spec: &CasesSpec,
    seat_id: &SeatId,
    (proto, step): (&ProtocolSpec, &StepSpec),
    admitted: AdmittedAnswer,
) -> Result<Vec<Entry>, EngineError> {
    let (case_id, role, answer_shape, payload) = admitted.into_parts();
    let wrap = |engine: &Engine<S, C>, err| {
        engine.with_peer_eval(|eval| {
            attach_case_guide(
                (engine.reducer().artifacts(), spec),
                (proto, step),
                (engine.reducer().table(), &case_id),
                (NeedInputs::default(), eval),
                err,
            )
        })
    };
    check_step_bound(engine, &case_id, proto, step).map_err(|err| wrap(engine, err))?;
    let auth_proof = check_step_auth(engine, spec, (&case_id, seat_id), step, &payload)
        .map_err(|err| wrap(engine, err))?;
    let mut memo = Memo::new();
    let evaluated = engine.with_selector(&mut memo, |sel| {
        evaluate_step_computed((spec, engine.reducer().table()), &case_id, step, sel)
    })?;
    let artifacts = engine.reducer().artifacts();
    let table = engine.reducer().table();
    let evidence = AnswerEvidence {
        seat_id: seat_id.clone(),
        role: role.clone(),
        labels: (table.seats.get(seat_id)).map_or_default(|seat| seat.labels().clone()),
        shape: answer_shape.clone(),
        payload: payload.clone(),
    };
    let computed = evaluated.as_ref().map(|e| &e.holds);
    engine.with_peer_eval(|eval| {
        verify_needs_with_guide(
            (artifacts, spec, proto, step),
            (table, &case_id),
            (
                &evidence,
                auth_proof.as_ref().map(|entry| &entry.proof),
                computed,
            ),
            eval,
        )
    })?;
    commit_answer_step(
        engine,
        (&case_id, seat_id, &role),
        (proto, step, answer_shape),
        (payload, auth_proof),
        (evaluated.map_or_default(|e| e.facts), memo),
    )
}

type NeedGuideSpec<'a> = (
    &'a BTreeMap<CasesHash, CasesSpec>,
    &'a CasesSpec,
    &'a ProtocolSpec,
    &'a StepSpec,
);

fn verify_needs_with_guide(
    (artifacts, spec, proto, step): NeedGuideSpec<'_>,
    (table, case_id): (&CaseTable, &CaseId),
    (evidence, auth_proof, computed): AnswerCheckInputs<'_>,
    eval: &mut PeerEval<'_>,
) -> Result<(), EngineError> {
    verify_answer_step_needs_with(
        (artifacts, table),
        (proto, step),
        case_id,
        (evidence, auth_proof, OpenChildInput::Answer(evidence)),
        (computed.map(ComputedOverlay::Evaluated), eval),
    )
    .map_err(|err| {
        let auth = auth_proof.map(|p| BatchAuthorization {
            class: p.class.clone(),
            by_seat: p.by_seat.clone(),
            by_role: p.by_role.clone(),
            on_behalf_of: p.on_behalf_of.clone(),
        });
        let inputs = NeedInputs {
            answer: Some(evidence),
            auth: auth.as_ref(),
            computed,
            bound_eval: BoundEval::OrBlocked,
            ..NeedInputs::default()
        };
        attach_case_guide(
            (artifacts, spec),
            (proto, step),
            (table, case_id),
            (inputs, eval),
            err,
        )
    })
}

pub(super) fn attach_case_guide(
    (artifacts, spec): (&BTreeMap<CasesHash, CasesSpec>, &CasesSpec),
    (proto, step): (&ProtocolSpec, &StepSpec),
    (table, case_id): (&CaseTable, &CaseId),
    inputs: (NeedInputs<'_>, &mut PeerEval<'_>),
    err: EngineError,
) -> EngineError {
    let Some(rec) = table.cases.get(case_id) else {
        return err;
    };
    attach_step_guide((artifacts, spec), (proto, step), (table, rec), inputs, err)
}

fn check_seat_label_with_guide(
    step: &StepSpec,
    seat: &SeatRecord,
    rec: &CaseRecord,
) -> Result<(), EngineError> {
    check_seat_label(step, seat).map_err(|err| {
        if let EngineError::WrongSeatLabel { seat_id, key, .. } = err {
            return EngineError::WrongSeatLabel {
                seat_id,
                key,
                guide: seat_label_guide(step, seat.role(), rec.snapshot.data()),
            };
        }
        err
    })
}

pub(super) fn check_seat_label(step: &StepSpec, seat: &SeatRecord) -> Result<(), EngineError> {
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
                guide: None,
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
    let res = parse_bound_resolution(&payload)?;
    let mut staged = engine.begin_batch()?;
    let answer = Fact::AnswerRecorded {
        case_id: case_id.clone(),
        seat_id: seat_id.clone(),
        role,
        shape,
        payload,
    };
    stage_bound_answer(
        &mut engine.stager(),
        &mut staged,
        (&case_id, pb),
        (answer, &res),
    )?;
    engine.commit_batch(staged)
}

pub(super) fn parse_bound_resolution(payload: &DataMap) -> Result<BoundResolution, EngineError> {
    BoundResolution::from_exact(&ExactJson::Object(payload.clone())).map_err(|e| {
        EngineError::InvalidAnswerShape {
            problems: Box::new(root_problem(&e.to_string(), "provide Hold or Abort")),
            guide: None,
        }
    })
}

pub(super) fn stage_bound_answer(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    (case_id, pb): (&CaseId, &PendingBound),
    (answer, res): (Fact, &BoundResolution),
) -> Result<(), EngineError> {
    writer.stage(staged, "answer", answer)?;
    let resolved = Fact::BoundResolved {
        case_id: case_id.clone(),
        bound: pb.bound.clone(),
        step: pb.step.clone(),
        resolution: res.kind(),
        note: res.note().clone(),
    };
    writer.stage(staged, "bound-resolve", resolved)?;
    match res.kind() {
        BoundResolutionKind::Hold => Ok(()),
        BoundResolutionKind::Abort => writer.stage_cascading_cancel(staged, case_id, res.note()),
    }
}

fn resolve_step_for_variant<'a>(
    proto: &'a ProtocolSpec,
    info: &AdmittedRoleAnswerShape,
    variant: Option<&str>,
) -> Result<&'a StepSpec, EngineError> {
    let Some(step_name) = info.resolve_variant(variant) else {
        return Err(EngineError::InvalidAnswerShape {
            problems: Box::new(root_problem(
                "variant is not accepted for role",
                "choose an allowed variant",
            )),
            guide: None,
        });
    };
    proto
        .step_by_name(step_name)
        .ok_or_else(|| EngineError::InvalidAnswerShape {
            problems: Box::new(root_problem(
                &format!("unknown step {step_name}"),
                "check protocol steps",
            )),
            guide: None,
        })
}

pub(super) fn no_shape_problem(state: &StateName) -> FieldProblems {
    root_problem(
        &format!("payload matches no outgoing answer shape from state {state}"),
        "check open debts for this case",
    )
}

pub(super) fn root_problem(message: &str, fix: &str) -> FieldProblems {
    FieldProblems::single(FieldProblem::new(
        JsonPointer::root(),
        ProblemCode::WrongType,
        NonEmptyString::fallback_non_empty(message, "invalid answer"),
        NonEmptyString::fallback_non_empty(fix, "provide a valid answer"),
    ))
}
