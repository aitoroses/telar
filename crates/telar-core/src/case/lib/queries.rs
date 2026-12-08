use super::acks::ack_deadline;
use super::admission::{
    Candidate, admit_seated, admit_unseated, message_kinds, role_labels, step_seat_label,
};
use super::delivery::{AckStatus, RecordedMessage};
use super::engine_commit::{BoundOutcome, bound_outcome};
use super::engine_ops::{answer_debts, variant_step};
use super::needs::{
    awaits_open_case, awaits_open_parent, bound_reached_met, cases_ended_met, children_need_met,
    parent_awaits_child, parent_need_met,
};
use super::steps::step_bound_blocked;
use super::table_apply::{
    any_need_already_met, awaited_checks_for_record, resolve_args, std_computed_unless_ruled_out,
};
use super::{CasePhase, CaseRecord, CaseTable, ComputedHolds, ExactCheckArgs, Seams};
use crate::protocol::{
    AckDecl, ArgValue, BoundLimit, CaseId, CasesHash, CasesSpec, CheckId, ExactJson, FactId,
    MessageKindName, NeedSpec, ProtocolSpec, RoleName, SeatLabel, StateName, StepName, StepSpec,
};
use crate::seat::{
    EligibleSeat, SeatId, SeatLabels, SeatRecord, SeatView, ViewCaseNode, compute_seat_view,
    seat_eligible_for_case,
};
use crate::trail::AnswerShape;
use crate::world::TimestampMs;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebtReason {
    BoundReached { step: StepName, limit: BoundLimit },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DebtSubject {
    State,
    Message(FactId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::case) enum DebtCadence {
    Blocking,
    Standing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDebt {
    pub(in crate::case) case_id: CaseId,
    pub(in crate::case) role: RoleName,
    pub(in crate::case) shape: AnswerShape,
    pub(in crate::case) variants: Option<Vec<String>>,
    pub(in crate::case) seat_label: Option<SeatLabel>,
    pub(in crate::case) reason: Option<DebtReason>,
    pub(in crate::case) subject: DebtSubject,
    pub(in crate::case) waiting: bool,
    pub(in crate::case) cadence: DebtCadence,
    pub(in crate::case) listing: Listing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::case) enum Listing {
    Owed,
    Answerable,
}

impl OpenDebt {
    #[must_use]
    pub const fn case_id(&self) -> &CaseId {
        &self.case_id
    }

    #[must_use]
    pub const fn role(&self) -> &RoleName {
        &self.role
    }

    #[must_use]
    pub const fn shape(&self) -> &AnswerShape {
        &self.shape
    }

    #[must_use]
    pub fn variants(&self) -> Option<&[String]> {
        self.variants.as_deref()
    }

    #[must_use]
    pub const fn seat_label(&self) -> Option<&SeatLabel> {
        self.seat_label.as_ref()
    }

    #[must_use]
    pub const fn reason(&self) -> Option<&DebtReason> {
        self.reason.as_ref()
    }

    #[must_use]
    pub const fn subject(&self) -> &DebtSubject {
        &self.subject
    }

    #[must_use]
    pub const fn is_waiting(&self) -> bool {
        self.waiting
    }

    #[must_use]
    pub const fn is_standing(&self) -> bool {
        matches!(self.cadence, DebtCadence::Standing)
    }

    #[must_use]
    pub const fn is_optional(&self) -> bool {
        matches!(self.listing, Listing::Answerable)
    }

    #[must_use]
    pub fn merged_with(mut self, other: &Self) -> Self {
        self.variants = match (self.variants, other.variants()) {
            (Some(mut mine), Some(theirs)) => {
                mine.extend(theirs.iter().cloned());
                mine.sort();
                mine.dedup();
                Some(mine)
            }
            _ => None,
        };
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerNeed {
    role: RoleName,
    variants: Option<Vec<String>>,
    labels: SeatLabels,
}

impl AnswerNeed {
    #[must_use]
    pub const fn role(&self) -> &RoleName {
        &self.role
    }

    #[must_use]
    pub fn variants(&self) -> Option<&[String]> {
        self.variants.as_deref()
    }

    #[must_use]
    pub const fn labels(&self) -> &SeatLabels {
        &self.labels
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageMove {
    pub(in crate::case) seat_id: SeatId,
    pub(in crate::case) message_kind: MessageKindName,
}

impl MessageMove {
    #[must_use]
    pub const fn seat_id(&self) -> &SeatId {
        &self.seat_id
    }

    #[must_use]
    pub const fn message_kind(&self) -> &MessageKindName {
        &self.message_kind
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ReceiptKind {
    Read,
    Answer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenReceipt {
    case_id: CaseId,
    message: FactId,
    to_role: RoleName,
    kind: ReceiptKind,
    delivered_seats: BTreeSet<SeatId>,
    deadline_at: Option<TimestampMs>,
}

impl OpenReceipt {
    #[must_use]
    pub const fn case_id(&self) -> &CaseId {
        &self.case_id
    }

    #[must_use]
    pub const fn message(&self) -> &FactId {
        &self.message
    }

    #[must_use]
    pub const fn to_role(&self) -> &RoleName {
        &self.to_role
    }

    #[must_use]
    pub const fn kind(&self) -> ReceiptKind {
        self.kind
    }

    #[must_use]
    pub const fn delivered_seats(&self) -> &BTreeSet<SeatId> {
        &self.delivered_seats
    }

    #[must_use]
    pub const fn deadline_at(&self) -> Option<TimestampMs> {
        self.deadline_at
    }
}

pub(super) fn compute_open_receipts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
) -> Vec<OpenReceipt> {
    let messages = table
        .cases
        .values()
        .flat_map(|rec| rec.messages.iter().map(move |msg| (rec, msg)));
    let open = messages.filter_map(|(rec, msg)| open_receipt(artifacts, table, rec, msg));
    open.collect()
}

fn open_receipt(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    rec: &CaseRecord,
    msg: &RecordedMessage,
) -> Option<OpenReceipt> {
    let spec = artifacts.get(rec.snapshot.spec_version())?;
    let ack = spec.effective_ack(rec.snapshot.protocol(), &msg.message_kind);
    let kind = match ack {
        AckDecl::Read { .. } => ReceiptKind::Read,
        AckDecl::Answer { .. } => ReceiptKind::Answer,
        AckDecl::None => return None,
    };
    let deadline_at = match msg.ack_status {
        AckStatus::Open => ack_deadline(ack, msg).map(|(at, _)| at),
        AckStatus::Withheld => None,
        AckStatus::None | AckStatus::Met | AckStatus::Exhausted => return None,
    };
    let active = |seat: &&SeatId| {
        table
            .seats
            .get(*seat)
            .and_then(SeatRecord::as_active)
            .is_some()
    };
    let delivered_seats = msg.delivered_seats.iter().filter(active);
    Some(OpenReceipt {
        case_id: rec.snapshot.id.clone(),
        message: msg.fact_id.clone(),
        to_role: msg.to_role.clone(),
        kind,
        delivered_seats: delivered_seats.cloned().collect(),
        deadline_at,
    })
}

pub(super) fn compute_case_debts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (case_id, viewer, listing): (&CaseId, Option<EligibleSeat<'_>>, Listing),
    seams: Seams<'_>,
) -> Vec<OpenDebt> {
    let Some(rec) = table.cases.get(case_id) else {
        return Vec::new();
    };
    let mut debts = compute_state_debts(artifacts, table, rec, viewer, seams);
    debts.retain(|d| listing == Listing::Answerable || d.listing == Listing::Owed);
    debts.extend(compute_ack_debts(
        artifacts,
        rec,
        viewer.map(EligibleSeat::record),
    ));
    debts
}

pub(super) fn ack_debt<'a>(
    artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    rec: &CaseRecord,
    msg: &RecordedMessage,
) -> Option<(&'a CasesSpec, OpenDebt)> {
    let spec = artifacts.get(rec.snapshot.spec_version())?;
    let AckDecl::Answer { shape, .. } =
        spec.effective_ack(rec.snapshot.protocol(), &msg.message_kind)
    else {
        return None;
    };
    (msg.ack_status == AckStatus::Open).then(|| {
        let debt = OpenDebt {
            case_id: rec.snapshot.id.clone(),
            role: msg.to_role.clone(),
            shape: AnswerShape::from_ack_schema(shape),
            variants: None,
            seat_label: None,
            reason: None,
            subject: DebtSubject::Message(msg.fact_id.clone()),
            waiting: true,
            cadence: DebtCadence::Blocking,
            listing: Listing::Owed,
        };
        (spec, debt)
    })
}

fn compute_ack_debts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    rec: &CaseRecord,
    viewer: Option<&SeatRecord>,
) -> Vec<OpenDebt> {
    let delivered = rec
        .messages
        .iter()
        .filter(|msg| viewer.is_none_or(|seat| msg.delivered_seats.contains(seat.id())));
    let debts = delivered.map(|msg| ack_debt(artifacts, rec, msg));
    debts.flatten().map(|(_, debt)| debt).collect()
}

fn compute_state_debts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    rec: &CaseRecord,
    viewer: Option<EligibleSeat<'_>>,
    (validators, evaluators): Seams<'_>,
) -> Vec<OpenDebt> {
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Vec::new();
    };
    if rec.snapshot.phase != CasePhase::Open {
        return Vec::new();
    }
    let mut out = Vec::new();
    for mut debt in answer_debts(spec, rec, &rec.snapshot.id) {
        if viewer.is_some_and(|seat| seat.role() != debt.role()) {
            continue;
        }
        let mut admits = |variant: Option<&str>| {
            let candidate = Candidate::Answer {
                variant: variant.map(str::to_owned),
            };
            let seams: Seams<'_> = (validators, &mut *evaluators);
            let admitted = if let Some(seat) = viewer {
                let ids = (&rec.snapshot.id, seat.id());
                admit_seated(spec, table, ids, &candidate, seams)
            } else {
                let labels = role_labels(spec, rec, (debt.role(), variant));
                let role = (debt.role(), labels);
                admit_unseated((spec, table), rec, role, &candidate, seams)
            };
            admitted.is_ok_and(|a| a.moves())
        };
        let kept: Vec<Option<&str>> = candidates(debt.variants.as_deref())
            .into_iter()
            .filter(|v| admits(*v))
            .collect();
        let (optional, required): (Vec<_>, Vec<_>) =
            (kept.into_iter()).partition(|v| step_is_optional(spec, rec, &debt, *v));
        if !required.is_empty() {
            let seams: Seams<'_> = (validators, &mut *evaluators);
            debt.waiting = case_waits_on(spec, (artifacts, table), rec, &debt.role, seams);
            push_grouped_debts(&mut out, spec, rec, &debt, &required);
        }
        let optional_debt = OpenDebt {
            listing: Listing::Answerable,
            waiting: false,
            ..debt.clone()
        };
        push_grouped_debts(&mut out, spec, rec, &optional_debt, &optional);
    }
    out
}

fn step_is_optional(
    spec: &CasesSpec,
    rec: &CaseRecord,
    debt: &OpenDebt,
    variant: Option<&str>,
) -> bool {
    !debt.shape().is_bound_resolution()
        && variant_step(spec, rec, debt.role(), variant).is_ok_and(|(_, step)| step.optional)
}

type LabelGroup = (Option<SeatLabel>, Vec<String>);

type Tables<'a> = (&'a BTreeMap<CasesHash, CasesSpec>, &'a CaseTable);

fn push_grouped_debts(
    out: &mut Vec<OpenDebt>,
    spec: &CasesSpec,
    rec: &CaseRecord,
    debt: &OpenDebt,
    kept: &[Option<&str>],
) {
    let mut groups: Vec<LabelGroup> = Vec::new();
    for &variant in kept {
        let label = (!debt.shape().is_bound_resolution())
            .then(|| step_seat_label(spec, rec, (debt.role(), variant)))
            .flatten();
        if let Some((_, vars)) = groups.iter_mut().find(|(l, _)| l == &label) {
            if let Some(name) = variant {
                vars.push(name.to_owned());
            }
        } else {
            groups.push((label, variant.map(str::to_owned).into_iter().collect()));
        }
    }
    for (seat_label, vars) in groups {
        out.push(OpenDebt {
            variants: debt.variants().map(|_| vars),
            seat_label,
            ..debt.clone()
        });
    }
}

fn case_waits_on(
    spec: &CasesSpec,
    tables: Tables<'_>,
    rec: &CaseRecord,
    role: &RoleName,
    (validators, evaluators): Seams<'_>,
) -> bool {
    if rec.snapshot.phase != CasePhase::Open {
        return false;
    }
    if let Some(pb) = &rec.pending_bound {
        return &pb.owner_role == role && !clock_can_move(spec, rec, role);
    }
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return false;
    };
    let (_, table) = tables;
    !check_can_move((spec, proto), table, rec, (validators, &mut *evaluators))
        && !child_can_move((spec, proto), table, rec, (validators, &mut *evaluators))
        && !cases_can_move((spec, proto), tables, rec, (validators, &mut *evaluators))
        && !clock_can_move(spec, rec, role)
}

fn check_can_move(
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    table: &CaseTable,
    rec: &CaseRecord,
    seams: Seams<'_>,
) -> bool {
    !awaited_checks_for_record((spec, proto), table, rec, seams).is_empty()
}

fn child_can_move(
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    table: &CaseTable,
    rec: &CaseRecord,
    (validators, evaluators): Seams<'_>,
) -> bool {
    let open_children: Vec<&CaseRecord> = rec
        .children
        .iter()
        .filter_map(|cid| table.cases.get(cid))
        .filter(|c| {
            matches!(
                c.snapshot.phase,
                CasePhase::Open | CasePhase::FinalPendingEffects
            )
        })
        .collect();
    if open_children.is_empty() {
        return false;
    }
    proto
        .steps
        .iter()
        .filter(|s| s.from == rec.snapshot.state && !step_bound_blocked(rec, s))
        .any(|step| {
            let seams: Seams<'_> = (validators, &mut *evaluators);
            let Some(computed) = std_computed_unless_ruled_out(seams, spec, rec, step) else {
                return false;
            };
            proto.is_final(&step.to)
                || needs_open_child(
                    (proto, &step.from),
                    table,
                    (rec, &computed),
                    &open_children,
                    &step.needs,
                )
        })
}

fn cases_can_move(
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    tables: Tables<'_>,
    rec: &CaseRecord,
    (validators, evaluators): Seams<'_>,
) -> bool {
    proto
        .steps
        .iter()
        .filter(|s| s.from == rec.snapshot.state && !step_bound_blocked(rec, s))
        .any(|step| {
            let seams: Seams<'_> = (validators, &mut *evaluators);
            let Some(computed) = std_computed_unless_ruled_out(seams, spec, rec, step) else {
                return false;
            };
            needs_open_case((proto, &step.from), tables, (rec, &computed), &step.needs)
        })
}

fn needs_open_case(
    ctx: (&ProtocolSpec, &StateName),
    (artifacts, table): Tables<'_>,
    (rec, computed): (&CaseRecord, &ComputedHolds),
    needs: &[NeedSpec],
) -> bool {
    needs.iter().any(|need| match need {
        NeedSpec::CasesEnded { field } => awaits_open_case(table, rec, field),
        NeedSpec::Parent(need) => {
            awaits_open_parent(table, rec, need) && !parent_awaits_child(artifacts, table, rec)
        }
        NeedSpec::Any { of } => {
            !any_need_already_met(ctx, need, table, rec, computed)
                && needs_open_case(ctx, (artifacts, table), (rec, computed), of)
        }
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => false,
    })
}

fn needs_open_child(
    ctx: (&ProtocolSpec, &StateName),
    table: &CaseTable,
    (rec, computed): (&CaseRecord, &ComputedHolds),
    open_children: &[&CaseRecord],
    needs: &[NeedSpec],
) -> bool {
    needs.iter().any(|need| match need {
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } => {
            let matching = open_children
                .iter()
                .any(|c| protocol.as_ref().is_none_or(|p| &c.snapshot.protocol == p));
            matching
                && !children_need_met(
                    table,
                    rec,
                    (protocol.as_ref(), condition, filter.as_ref(), *allow_empty),
                )
        }
        NeedSpec::Any { of } => {
            !any_need_already_met(ctx, need, table, rec, computed)
                && needs_open_child(ctx, table, (rec, computed), open_children, of)
        }
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::BoundReached { .. } => false,
    })
}

fn clock_can_move(spec: &CasesSpec, rec: &CaseRecord, role: &RoleName) -> bool {
    rec.messages.iter().any(|msg| {
        if &msg.to_role == role || msg.ack_status != AckStatus::Open {
            return false;
        }
        let ack = spec.effective_ack(rec.snapshot.protocol(), &msg.message_kind);
        ack_deadline(ack, msg).is_some()
    })
}

fn candidates(listed: Option<&[String]>) -> Vec<Option<&str>> {
    listed.map_or_else(
        || vec![None],
        |vs| vs.iter().map(|v| Some(v.as_str())).collect(),
    )
}

pub(super) fn compute_spent_steps(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    debt: &OpenDebt,
) -> Option<Vec<StepName>> {
    if matches!(debt.subject, DebtSubject::Message(_)) || debt.shape.is_bound_resolution() {
        return None;
    }
    let rec = table.cases.get(&debt.case_id)?;
    let spec = artifacts.get(&rec.snapshot.spec_version)?;
    let mut steps = Vec::new();
    for variant in candidates(debt.variants()) {
        let (proto, step) = variant_step(spec, rec, debt.role(), variant).ok()?;
        let first_hit = matches!(
            bound_outcome(rec, proto, &step),
            BoundOutcome::FirstHit { .. }
        );
        if first_hit || !rec.spent_loops.contains(&step.name) {
            return None;
        }
        if !steps.contains(&step.name) {
            steps.push(step.name);
        }
    }
    Some(steps)
}

pub(super) fn compute_answer_needs(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
    (validators, evaluators): Seams<'_>,
) -> Vec<AnswerNeed> {
    let Some(rec) = table.cases.get(case_id) else {
        return Vec::new();
    };
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Vec::new();
    };
    let mut out: Vec<AnswerNeed> = Vec::new();
    for debt in answer_debts(spec, rec, case_id) {
        let role = debt.role();
        for variant in candidates(debt.variants()) {
            let labels = role_labels(spec, rec, (role, variant));
            let candidate = Candidate::Answer {
                variant: variant.map(str::to_owned),
            };
            let seat = (role, labels.clone());
            let seams: Seams<'_> = (validators, &mut *evaluators);
            let admitted = admit_unseated((spec, table), rec, seat, &candidate, seams);
            if admitted.is_ok_and(|a| a.moves()) {
                add_need(&mut out, (role, labels), variant);
            }
        }
    }
    out
}

fn add_need(out: &mut Vec<AnswerNeed>, (role, labels): (&RoleName, SeatLabels), v: Option<&str>) {
    let same = |n: &&mut AnswerNeed| &n.role == role && n.labels == labels;
    match (out.iter_mut().find(same), v) {
        (Some(need), Some(v)) => {
            if let Some(vs) = need.variants.as_mut() {
                vs.push(v.to_owned());
            }
        }
        (Some(_), None) => {}
        (None, v) => out.push(AnswerNeed {
            role: role.clone(),
            variants: v.map(|v| vec![v.to_owned()]),
            labels,
        }),
    }
}

pub(super) fn compute_message_moves(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
    (validators, evaluators): Seams<'_>,
) -> Vec<MessageMove> {
    let Some(rec) = table.cases.get(case_id) else {
        return Vec::new();
    };
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Vec::new();
    };
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return Vec::new();
    };
    let kinds = message_kinds(proto.steps.iter().filter(|s| s.from == rec.snapshot.state));
    let mut out = Vec::new();
    for seat_id in table.seats.keys() {
        for kind in &kinds {
            let candidate = Candidate::Message { kind: kind.clone() };
            let seams: Seams<'_> = (validators, &mut *evaluators);
            let admitted = admit_seated(spec, table, (case_id, seat_id), &candidate, seams);
            if admitted.is_ok_and(|a| a.moves()) {
                out.push(MessageMove {
                    seat_id: seat_id.clone(),
                    message_kind: kind.clone(),
                });
            }
        }
    }
    out
}

pub(super) fn bound_opens_owner_step(
    proto: &ProtocolSpec,
    table: &CaseTable,
    (before, after): (&CaseRecord, &CaseRecord),
    owner: &RoleName,
) -> bool {
    proto
        .steps
        .iter()
        .filter(|s| s.from == after.snapshot.state)
        .filter(|s| {
            s.answer_needs()
                .iter()
                .any(|(roles, _, _)| roles.contains(owner))
        })
        .any(|s| {
            step_reachable_for_debt(proto, s, table, after)
                && !step_reachable_for_debt(proto, s, table, before)
        })
}

fn step_reachable_for_debt(
    proto: &ProtocolSpec,
    step: &StepSpec,
    table: &CaseTable,
    rec: &CaseRecord,
) -> bool {
    !bound_spent(step, rec)
        && step
            .needs
            .iter()
            .all(|n| need_reachable_for_debt(proto, n, table, rec))
}

fn bound_spent(step: &StepSpec, rec: &CaseRecord) -> bool {
    step.bound_key()
        .is_some_and(|key| rec.locked_bounds.contains(&key) || rec.reached_bounds.contains(&key))
}

fn need_reachable_for_debt(
    proto: &ProtocolSpec,
    need: &NeedSpec,
    table: &CaseTable,
    rec: &CaseRecord,
) -> bool {
    match need {
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } => children_need_met(
            table,
            rec,
            (protocol.as_ref(), condition, filter.as_ref(), *allow_empty),
        ),
        NeedSpec::BoundReached { step } => bound_reached_met(proto, rec, step),
        NeedSpec::CasesEnded { field } => cases_ended_met(table, rec, field),
        NeedSpec::Parent(need) => parent_need_met(table, rec, need),
        NeedSpec::Any { of } => of
            .iter()
            .any(|sub| need_reachable_for_debt(proto, sub, table, rec)),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. } => true,
    }
}

pub(super) fn compute_seat_debts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (seat_id, listing): (&SeatId, Listing),
    (validators, evaluators): Seams<'_>,
) -> Vec<OpenDebt> {
    let Some(active) = table.seats.get(seat_id).and_then(SeatRecord::as_active) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (case_id, rec) in &table.cases {
        let Some(seat) = seat_eligible_for_case(active, rec.seating()) else {
            continue;
        };
        for debt in compute_case_debts(
            artifacts,
            table,
            (case_id, Some(seat), listing),
            (validators, &mut *evaluators),
        ) {
            if &debt.role == active.role() {
                out.push(debt);
            }
        }
    }
    out
}

pub(super) fn compute_table_seat_view(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    seat_id: &SeatId,
) -> Option<SeatView> {
    let seat = table.seats.get(seat_id)?;
    let mut preds: BTreeMap<CaseId, CaseId> = BTreeMap::new();
    for (cid, rec) in &table.cases {
        if let Some(proto) = artifacts
            .get(&rec.snapshot.spec_version)
            .and_then(|s| s.protocols().get(&rec.snapshot.protocol))
            && let Some(pf) = &proto.predecessor_field
            && let Some(ExactJson::String(pid)) = rec.snapshot.data.get(pf)
            && let Ok(parsed) = CaseId::new(pid)
        {
            preds.insert(cid.clone(), parsed);
        }
    }
    let mut nodes = BTreeMap::new();
    for (cid, rec) in &table.cases {
        let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
            continue;
        };
        let Some(policy) = spec.effective_role_view(&rec.snapshot.protocol, seat.role()) else {
            continue;
        };
        nodes.insert(
            cid.clone(),
            ViewCaseNode {
                seating: rec.seating(),
                protocol: &rec.snapshot.protocol,
                parent: rec.snapshot.parent.as_ref(),
                is_closed: rec.snapshot.phase == CasePhase::Closed,
                predecessor: preds.get(cid),
                policy,
            },
        );
    }
    Some(compute_seat_view(seat, &nodes))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NeedStatus {
    Met,
    Pending,
    Failed,
    Blocked,
}

impl NeedStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Met => "met",
            Self::Pending => "pending",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextNeed {
    pub kind: &'static str,
    pub detail: String,
    pub status: NeedStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStep {
    pub step: StepName,
    pub to: StateName,
    pub blocked_by_bound: bool,
    pub needs: Vec<NextNeed>,
}

pub(super) fn compute_next_steps(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
) -> Vec<NextStep> {
    let Some(rec) = table
        .cases
        .get(case_id)
        .filter(|r| r.snapshot.phase == CasePhase::Open)
    else {
        return Vec::new();
    };
    let Some(proto) = artifacts
        .get(&rec.snapshot.spec_version)
        .and_then(|s| s.protocols().get(&rec.snapshot.protocol))
    else {
        return Vec::new();
    };
    proto
        .steps
        .iter()
        .filter(|s| s.from == rec.snapshot.state)
        .map(|step| NextStep {
            step: step.name.clone(),
            to: step.to.clone(),
            blocked_by_bound: rec.pending_bound.is_some() || step_bound_blocked(rec, step),
            needs: step
                .needs
                .iter()
                .map(|n| next_need(proto, table, rec, n))
                .collect(),
        })
        .collect()
}

fn next_need(
    proto: &ProtocolSpec,
    table: &CaseTable,
    rec: &CaseRecord,
    need: &NeedSpec,
) -> NextNeed {
    let mk = |kind, detail, status| NextNeed {
        kind,
        detail,
        status,
    };
    match need {
        NeedSpec::Check {
            check,
            args,
            expect,
        } => next_check_need(rec, (check, args, *expect)),
        NeedSpec::Answer { roles, shape, .. } => {
            let who: Vec<_> = roles.iter().map(RoleName::as_str).collect();
            mk(
                "answer",
                format!("{} {}", who.join("/"), shape.as_str()),
                NeedStatus::Pending,
            )
        }
        NeedSpec::Authorization(t) => t.resolve_class(&rec.snapshot.data).map_or_else(
            |_| {
                mk(
                    "authorization",
                    String::from("unresolved"),
                    NeedStatus::Blocked,
                )
            },
            |c| mk("authorization", c.as_str().to_owned(), NeedStatus::Pending),
        ),
        NeedSpec::Message { message_kind, .. } => mk(
            "message",
            message_kind.as_str().to_owned(),
            NeedStatus::Pending,
        ),
        NeedSpec::Any { of } => next_any_need(proto, table, rec, of),
        NeedSpec::Children { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_) => next_state_need(proto, table, rec, need),
    }
}

fn next_state_need(
    proto: &ProtocolSpec,
    table: &CaseTable,
    rec: &CaseRecord,
    need: &NeedSpec,
) -> NextNeed {
    let mk = |kind, detail, ok| NextNeed {
        kind,
        detail,
        status: if ok {
            NeedStatus::Met
        } else {
            NeedStatus::Pending
        },
    };
    match need {
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } => mk(
            "children",
            protocol.as_ref().map_or("all", |p| p.as_str()).to_owned(),
            children_need_met(
                table,
                rec,
                (protocol.as_ref(), condition, filter.as_ref(), *allow_empty),
            ),
        ),
        NeedSpec::BoundReached { step } => mk(
            "bound-reached",
            step.as_str().to_owned(),
            bound_reached_met(proto, rec, step),
        ),
        NeedSpec::CasesEnded { field } => mk(
            "cases-ended",
            field.as_str().to_owned(),
            cases_ended_met(table, rec, field),
        ),
        NeedSpec::Parent(p) => mk(
            "parent",
            format!(
                "{} {} {}",
                p.child_field(),
                p.op().as_str(),
                p.parent_field()
            ),
            parent_need_met(table, rec, p),
        ),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. }
        | NeedSpec::Any { .. } => mk("unknown", String::new(), false),
    }
}

type NextCheckSpec<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>, bool);

fn next_check_need(rec: &CaseRecord, (check, args, expect): NextCheckSpec<'_>) -> NextNeed {
    let status = resolve_args(args, &rec.snapshot.data).map_or(NeedStatus::Blocked, |r| match rec
        .observations
        .get(&(check.clone(), ExactCheckArgs(r)))
    {
        Some(obs) if *obs == expect => NeedStatus::Met,
        Some(_) => NeedStatus::Failed,
        None => NeedStatus::Pending,
    });
    let want = if expect { "ok" } else { "failed" };
    NextNeed {
        kind: "check",
        detail: format!("{} {want}", check.as_str()),
        status,
    }
}

fn next_any_need(
    proto: &ProtocolSpec,
    table: &CaseTable,
    rec: &CaseRecord,
    of: &[NeedSpec],
) -> NextNeed {
    let subs: Vec<NextNeed> = of.iter().map(|n| next_need(proto, table, rec, n)).collect();
    let status = if subs.iter().any(|n| n.status == NeedStatus::Met) {
        NeedStatus::Met
    } else if !subs.is_empty() && subs.iter().all(|n| n.status == NeedStatus::Failed) {
        NeedStatus::Failed
    } else if !subs.is_empty() && subs.iter().all(|n| n.status == NeedStatus::Blocked) {
        NeedStatus::Blocked
    } else {
        NeedStatus::Pending
    };
    let detail = subs
        .iter()
        .map(|n| format!("{} {}", n.kind, n.detail))
        .collect::<Vec<_>>()
        .join(" | ");
    NextNeed {
        kind: "any",
        detail,
        status,
    }
}
