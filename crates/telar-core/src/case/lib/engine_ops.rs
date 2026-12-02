use super::acks::{admit_message_ack, stage_message_ack};
use super::answer::{AdmittedAnswer, check_answer};
use super::computed::{Memo, evaluate_step_computed};
use super::effects::{AuthorizationProof, authorize_seat};
use super::engine::Engine;
use super::engine_errors::EngineError;
use super::engine_stager::{StagedBatch, Stager};
use super::needs::{NeedInputs, children_need_met, closes_over_open_children, eval_step_needs};
use super::queries::{DebtCadence, DebtReason, DebtSubject, OpenDebt};
use super::reducer::has_open_children;
use super::refusal::{answer_shape_guide, attach_step_guide, role_guide, seat_label_guide};
use super::steps::select_message_step;
use super::table_apply::join_display;
use super::{
    AnswerEvidence, BatchAuthorization, BatchMessage, CasePhase, CaseRecord, CaseTable,
    ComputedHolds, PendingBound,
};
use crate::protocol::{
    AdmittedRoleAnswerShape, AuthorizationTarget, BoundKey, BoundLimit, CaseId, CasesSpec,
    ChildrenCondition, DataMap, ExactJson, FieldProblem, FieldProblems, JsonInteger, JsonPointer,
    MessageDecl, MessageKindName, NeedSpec, NonEmptyString, ProblemCode, ProtocolName,
    ProtocolSpec, RoleName, StateName, StepSpec, ValidatorRegistry, validate_data_map,
};
use crate::seat::{EligibleSeat, SeatId, SeatRecord, seat_eligible_for_case};
use crate::trail::{
    AnswerShape, BoundResolution, BoundResolutionKind, Entry, Fact, MessageOrigin, TrailStore,
};
use crate::world::Clock;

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

fn pinned_spec<'a, S: TrailStore, C: Clock>(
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
                    check_seat_label_with_guide(&step, eligible.record(), rec)?;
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
    check_seat_label_with_guide(&step, eligible.record(), rec)?;
    commit_checked_answer(engine, &spec, seat_id, (&proto, &step), admitted)
}

pub(super) fn admitted_step(
    spec: &CasesSpec,
    rec: &CaseRecord,
    (role, payload): (&RoleName, &DataMap),
) -> Result<(ProtocolSpec, StepSpec), EngineError> {
    let key = (rec.snapshot.state().clone(), role.clone());
    let shape = (spec.protocols().get(rec.snapshot.protocol()))
        .and_then(|proto| proto.role_answer_shapes.get(&key));
    let tag = shape.and_then(AdmittedRoleAnswerShape::tag);
    let variant = tag.and_then(|tag| payload.get(tag)?.as_str());
    variant_step(spec, rec, role, variant)
}

pub(super) fn variant_step(
    spec: &CasesSpec,
    rec: &CaseRecord,
    role: &RoleName,
    variant: Option<&str>,
) -> Result<(ProtocolSpec, StepSpec), EngineError> {
    let proto = lookup_proto(spec, rec.snapshot.protocol())?;
    let key = (rec.snapshot.state().clone(), role.clone());
    let Some(shape_info) = proto.role_answer_shapes.get(&key) else {
        return Err(EngineError::InvalidAnswerShape {
            problems: Box::new(no_shape_problem(rec.snapshot.state())),
            guide: None,
        });
    };
    let step = resolve_step_for_variant(&proto, shape_info, variant)?;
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
    let wrap = |table: &CaseTable, err| {
        attach_case_guide(
            spec,
            (proto, step),
            (table, &case_id),
            NeedInputs::default(),
            err,
        )
    };
    check_step_bound(engine, &case_id, proto, step)
        .map_err(|err| wrap(engine.reducer().table(), err))?;
    let auth_proof = check_step_auth(engine, spec, &case_id, seat_id, step)
        .map_err(|err| wrap(engine.reducer().table(), err))?;
    let mut memo = Memo::new();
    let evaluated = engine.with_selector(&mut memo, |sel| {
        evaluate_step_computed((spec, engine.reducer().table()), &case_id, step, sel)
    })?;
    let table = engine.reducer().table();
    let evidence = AnswerEvidence {
        seat_id: seat_id.clone(),
        role: role.clone(),
        labels: (table.seats.get(seat_id)).map_or_default(|seat| seat.labels().clone()),
        shape: answer_shape.clone(),
        payload: payload.clone(),
    };
    let computed = evaluated.as_ref().map(|e| &e.holds);
    verify_needs_with_guide(
        (spec, proto, step),
        (table, &case_id),
        (&evidence, auth_proof.as_ref(), computed),
    )?;
    commit_answer_step(
        engine,
        (&case_id, seat_id, &role),
        (proto, step, answer_shape),
        (payload, auth_proof),
        (evaluated.map_or_default(|e| e.facts), memo),
    )
}

fn verify_needs_with_guide(
    (spec, proto, step): (&CasesSpec, &ProtocolSpec, &StepSpec),
    (table, case_id): (&CaseTable, &CaseId),
    (evidence, auth_proof, computed): AnswerCheckInputs<'_>,
) -> Result<(), EngineError> {
    verify_answer_step_needs(
        table,
        (proto, step),
        case_id,
        (evidence, auth_proof),
        computed,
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
            message: None,
            computed,
        };
        attach_case_guide(spec, (proto, step), (table, case_id), inputs, err)
    })
}

fn attach_case_guide(
    spec: &CasesSpec,
    (proto, step): (&ProtocolSpec, &StepSpec),
    (table, case_id): (&CaseTable, &CaseId),
    inputs: NeedInputs<'_>,
    err: EngineError,
) -> EngineError {
    let Some(rec) = table.cases.get(case_id) else {
        return err;
    };
    attach_step_guide(spec, (proto, step), (table, rec), inputs, err)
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

fn resolve_step_for_variant(
    proto: &ProtocolSpec,
    info: &AdmittedRoleAnswerShape,
    variant: Option<&str>,
) -> Result<StepSpec, EngineError> {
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
        .cloned()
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

fn check_step_bound<S: TrailStore, C: Clock>(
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

fn check_step_auth<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    spec: &CasesSpec,
    case_id: &CaseId,
    seat_id: &SeatId,
    step: &StepSpec,
) -> Result<Option<AuthorizationProof>, EngineError> {
    let Some(target) = step.authorization() else {
        return Ok(None);
    };
    let table = engine.reducer().table();
    let seat = check_case_and_seat(table, case_id, seat_id)?;
    step_authorization((spec, table), seat, target).map(Some)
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

pub(super) fn verify_answer_step_needs(
    table: &CaseTable,
    (proto, step): (&ProtocolSpec, &StepSpec),
    case_id: &CaseId,
    (ans, auth_proof): (&AnswerEvidence, Option<&AuthorizationProof>),
    computed: Option<&ComputedHolds>,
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
    let auth = auth_proof.map(|p| BatchAuthorization {
        class: p.class.clone(),
        by_seat: p.by_seat.clone(),
        by_role: p.by_role.clone(),
        on_behalf_of: p.on_behalf_of.clone(),
    });
    let inputs = NeedInputs {
        answer: Some(ans),
        auth: auth.as_ref(),
        message: None,
        computed,
    };
    if eval_step_needs(proto, step, table, case_id, inputs)?.is_some() {
        return Ok(());
    }
    if ended_children_blocking(table, rec, step) {
        return Err(EngineError::OpenChildrenRemain {
            case_id: case_id.as_str().to_owned(),
            guide: None,
        });
    }
    Err(EngineError::UnsatisfiedNeed {
        reason: format!("step {} needs are not satisfied", step.name),
        guide: None,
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
    let authorization = auth_proof.map(|proof| Fact::AuthorizationRecorded {
        case_id: case_id.clone(),
        class: proof.class,
        by_seat: proof.by_seat,
        by_role: proof.by_role,
        on_behalf_of: proof.on_behalf_of,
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
        direct_message_step(
            engine.reducer().table(),
            p,
            rec,
            (Some(&from_role), message_kind),
        )
    });
    if let (Some(p), Some(step)) = (proto.as_ref(), msg_step.as_ref()) {
        check_step_bound(engine, case_id, p, step).map_err(|err| {
            attach_case_guide(
                &spec,
                (p, step),
                (engine.reducer().table(), case_id),
                NeedInputs::default(),
                err,
            )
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

pub(super) fn stage_direct_message(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    fact: Fact,
) -> Result<(), EngineError> {
    let Fact::MessageRecorded {
        case_id,
        from_role,
        message_kind,
        ..
    } = &fact
    else {
        return Err(EngineError::InvalidMessage {
            reason: String::from("only a recorded message can be staged as a direct message"),
        });
    };
    let case_id = case_id.clone();
    let step = staged.table.cases.get(&case_id).and_then(|rec| {
        let spec = writer
            .artifacts
            .get(rec.snapshot.spec_version())
            .unwrap_or(writer.cases);
        let proto = spec.protocols().get(rec.snapshot.protocol())?;
        let step = direct_message_step(
            &staged.table,
            proto,
            rec,
            (from_role.as_ref(), message_kind),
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
    table: &CaseTable,
    proto: &ProtocolSpec,
    rec: &CaseRecord,
    (from_role, kind): (Option<&RoleName>, &MessageKindName),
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
        ..NeedInputs::default()
    };
    select_message_step(table, proto, rec, inputs).cloned()
}
