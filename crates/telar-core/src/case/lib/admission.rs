use super::computed::{possible_computed, std_computed_refusal};
use super::engine_commit::{
    BoundOutcome, bound_outcome, bound_reached, direct_message_step, message_decl,
    step_authorization, unsatisfied_step, verify_answer_step_needs,
};
use super::engine_errors::EngineError;
use super::engine_ops::{
    answer_debts, check_case_and_seat, check_seat_label, no_shape_problem, variant_step,
};
use super::needs::{ComputedOverlay, PeerEval};
use super::queries::OpenDebt;
use super::table_apply::std_computed_unless_ruled_out;
use super::{AnswerEvidence, CasePhase, CaseRecord, CaseTable, Seams};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, DataMap, ExactJson, MessageKindName, RoleName, SeatLabel,
    StepName, StepSpec,
};
use crate::seat::{
    EligibleSeat, SeatId, SeatKey, SeatLabels, SeatRecord, ValidatedSeatKey, seat_eligible_for_case,
};
use std::collections::BTreeMap;

type AdmitWorld<'a> = (
    &'a BTreeMap<CasesHash, CasesSpec>,
    &'a CasesSpec,
    &'a CaseTable,
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Candidate {
    Answer { variant: Option<String> },
    Message { kind: MessageKindName },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    Step(StepName),
    BoundLimit(StepName),
    BoundResolution,
    MessageOnly,
}

impl Admission {
    #[must_use]
    pub const fn moves(&self) -> bool {
        !matches!(self, Self::MessageOnly)
    }
}

pub(super) fn admit_seated(
    world @ (_, _, table): AdmitWorld<'_>,
    (case_id, seat_id): (&CaseId, &SeatId),
    candidate: &Candidate,
    seams: Seams<'_>,
) -> Result<Admission, EngineError> {
    let seat = check_case_and_seat(table, case_id, seat_id)?;
    admit_candidate(world, seat, candidate, seams)
}

pub(super) fn admit_unseated(
    (artifacts, spec, table): AdmitWorld<'_>,
    rec: &CaseRecord,
    (role, labels): (&RoleName, SeatLabels),
    candidate: &Candidate,
    seams: Seams<'_>,
) -> Result<Admission, EngineError> {
    let case_id = rec.snapshot.id();
    if rec.snapshot.phase() != CasePhase::Open {
        return Err(EngineError::CaseNotOpen {
            case_id: case_id.as_str().to_owned(),
        });
    }
    let binding = SeatKey::Case {
        case_id: case_id.clone(),
    };
    let validated = ValidatedSeatKey::new(role, binding, labels, spec).map_err(|e| {
        EngineError::InvalidSeatBinding {
            reason: e.to_string(),
        }
    })?;
    let record = SeatRecord::new(SeatId::from_counter(0), role.clone(), validated);
    let active = record.as_active();
    let seat = active.and_then(|seat| seat_eligible_for_case(seat, rec.seating()));
    let seat = seat.ok_or_else(|| EngineError::SeatNotEligible {
        seat_id: record.id().as_str().to_owned(),
        case_id: case_id.as_str().to_owned(),
    })?;
    admit_candidate((artifacts, spec, table), (rec, seat), candidate, seams)
}

pub(super) fn step_seat_label(
    spec: &CasesSpec,
    rec: &CaseRecord,
    (role, variant): (&RoleName, Option<&str>),
) -> Option<SeatLabel> {
    let Ok((_, step)) = variant_step(spec, rec, role, variant) else {
        return None;
    };
    step.answer_needs()
        .into_iter()
        .find_map(|(roles, vars, label)| {
            let matches = roles.contains(role)
                && vars.is_none_or(|vs| variant.is_some_and(|v| vs.iter().any(|nv| nv == v)));
            matches.then_some(label).flatten().cloned()
        })
}

pub(super) fn role_labels(
    spec: &CasesSpec,
    rec: &CaseRecord,
    (role, variant): (&RoleName, Option<&str>),
) -> SeatLabels {
    let Ok((_, step)) = variant_step(spec, rec, role, variant) else {
        return SeatLabels::new();
    };
    let wanted: Vec<_> = (step.answer_needs().into_iter())
        .filter(|(roles, ..)| roles.contains(role))
        .filter_map(|(.., label)| label)
        .collect();
    let mut out = SeatLabels::new();
    for label in &wanted {
        let same_key = || wanted.iter().filter(|w| w.key() == label.key());
        let shared = (label.values().iter()).find(|v| same_key().all(|w| w.values().contains(*v)));
        if let Some(value) = shared {
            out.entry(label.key().clone())
                .or_insert_with(|| value.clone());
        }
    }
    out
}

fn admit_candidate(
    world: AdmitWorld<'_>,
    seat: (&CaseRecord, EligibleSeat<'_>),
    candidate: &Candidate,
    seams: Seams<'_>,
) -> Result<Admission, EngineError> {
    match candidate {
        Candidate::Answer { variant } => admit_answer(world, seat, variant.as_deref(), seams),
        Candidate::Message { kind } => admit_message(world, seat, kind, seams),
    }
}

fn admit_answer(
    (artifacts, spec, table): AdmitWorld<'_>,
    (rec, seat): (&CaseRecord, EligibleSeat<'_>),
    variant: Option<&str>,
    (validators, evaluators): Seams<'_>,
) -> Result<Admission, EngineError> {
    let case_id = rec.snapshot.id();
    let debt = select_role_debt(spec, rec, seat.role(), variant)?;
    if debt.shape().is_bound_resolution() {
        return Ok(Admission::BoundResolution);
    }
    let (proto, step) = variant_step(spec, rec, seat.role(), variant)?;
    check_seat_label(step, seat.record())?;
    match bound_outcome(rec, proto, step) {
        BoundOutcome::Free => {}
        BoundOutcome::FirstHit { .. } => return Ok(Admission::BoundLimit(step.name.clone())),
        BoundOutcome::Spent { limit } => return Err(bound_reached(step, limit, Vec::new())),
    }
    let target = step.authorization();
    let proof = target
        .map(|t| step_authorization((spec, table), (rec, seat), t))
        .transpose()?;
    let computed = possible_computed(spec, rec, step);
    let tag = (proto
        .role_answer_shapes
        .get(&(rec.snapshot.state().clone(), seat.role().clone())))
    .and_then(|info| info.tag());
    let evidence = AnswerEvidence {
        seat_id: seat.id().clone(),
        role: seat.role().clone(),
        labels: seat.labels().clone(),
        shape: debt.shape().clone(),
        payload: variant_payload(tag, variant),
    };
    let needs = (&evidence, proof.as_ref());
    let mut eval = PeerEval::Check(validators, &mut *evaluators);
    verify_answer_step_needs(
        (artifacts, table),
        (proto, step),
        case_id,
        needs,
        (Some(ComputedOverlay::Possible(&computed)), &mut eval),
    )?;
    refuse_ruled_out((validators, evaluators), spec, rec, step)?;
    Ok(Admission::Step(step.name.clone()))
}

fn select_role_debt(
    spec: &CasesSpec,
    rec: &CaseRecord,
    role: &RoleName,
    variant: Option<&str>,
) -> Result<OpenDebt, EngineError> {
    let debts = answer_debts(spec, rec, rec.snapshot.id());
    let takes = |d: &&OpenDebt| debt_takes(spec, rec, d, variant);
    let (own, others): (Vec<&OpenDebt>, Vec<&OpenDebt>) =
        debts.iter().partition(|d| d.role() == role);
    if let Some(debt) = own.into_iter().find(takes) {
        return Ok(debt.clone());
    }
    if others.iter().any(takes) {
        return Err(EngineError::WrongRole {
            role: role.as_str().to_owned(),
            guide: None,
        });
    }
    Err(EngineError::InvalidAnswerShape {
        problems: Box::new(no_shape_problem(rec.snapshot.state())),
        guide: None,
    })
}

fn refuse_ruled_out(
    (validators, evaluators): Seams<'_>,
    spec: &CasesSpec,
    rec: &CaseRecord,
    step: &StepSpec,
) -> Result<(), EngineError> {
    if std_computed_unless_ruled_out((validators, &mut *evaluators), spec, rec, step).is_some() {
        return Ok(());
    }
    let refusal = std_computed_refusal((validators, evaluators), spec, rec, step);
    Err(refusal.unwrap_or_else(|| unsatisfied_step(step)))
}

fn debt_takes(spec: &CasesSpec, rec: &CaseRecord, debt: &OpenDebt, variant: Option<&str>) -> bool {
    if debt.shape().is_bound_resolution() {
        return matches!(variant, Some("Hold" | "Abort"));
    }
    let key = (rec.snapshot.state().clone(), debt.role().clone());
    let proto = spec.protocols().get(rec.snapshot.protocol());
    let info = proto.and_then(|p| p.role_answer_shapes.get(&key));
    info.is_some_and(|info| info.resolve_variant(variant).is_some())
}

fn variant_payload(tag: Option<&str>, variant: Option<&str>) -> DataMap {
    let pair = tag.zip(variant);
    let entry = pair.map(|(tag, v)| (tag.to_owned(), ExactJson::String(v.to_owned())));
    entry.into_iter().collect()
}

fn admit_message(
    (artifacts, spec, table): AdmitWorld<'_>,
    (rec, seat): (&CaseRecord, EligibleSeat<'_>),
    kind: &MessageKindName,
    (validators, evaluators): Seams<'_>,
) -> Result<Admission, EngineError> {
    message_decl(spec, kind)?;
    let Some(proto) = spec.protocols().get(rec.snapshot.protocol()) else {
        return Ok(Admission::MessageOnly);
    };
    let mut eval = PeerEval::Check(validators, evaluators);
    let Some(step) = direct_message_step(
        (artifacts, table),
        proto,
        rec,
        (Some(seat.role()), kind),
        &mut eval,
    ) else {
        return Ok(Admission::MessageOnly);
    };
    match bound_outcome(rec, proto, &step) {
        BoundOutcome::Free => Ok(Admission::Step(step.name)),
        BoundOutcome::FirstHit { .. } => Ok(Admission::BoundLimit(step.name)),
        BoundOutcome::Spent { limit } => Err(bound_reached(&step, limit, Vec::new())),
    }
}

pub(super) fn message_kinds<'a>(steps: impl Iterator<Item = &'a StepSpec>) -> Vec<MessageKindName> {
    let mut out: Vec<MessageKindName> = Vec::new();
    for (kind, _) in steps.flat_map(StepSpec::message_needs) {
        if !out.contains(kind) {
            out.push(kind.clone());
        }
    }
    out
}
