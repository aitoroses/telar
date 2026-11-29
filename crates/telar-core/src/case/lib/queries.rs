use super::acks::ack_deadline;
use super::computed::possible_computed;
use super::delivery::{AckStatus, RecordedMessage};
use super::steps::{
    AnswerInput, NeedInputs, Payer, bound_reached_met, children_need_met,
    closes_over_open_children, eval_step_needs,
};
use super::{CasePhase, CaseRecord, CaseTable};
use crate::protocol::{
    AckDecl, AuthorizationTarget, BoundLimit, CaseId, CasesHash, CasesSpec, ClassName, ExactJson,
    FactId, MessageKindName, NeedSpec, NonEmptyString, ProtocolSpec, RoleName, SeatLabel, StepName,
    StepSpec,
};
use crate::seat::{
    SeatId, SeatLabels, SeatRecord, SeatView, ViewCaseNode, compute_seat_view,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenDebt {
    pub(in crate::case) case_id: CaseId,
    pub(in crate::case) role: RoleName,
    pub(in crate::case) shape: AnswerShape,
    pub(in crate::case) variants: Option<Vec<String>>,
    pub(in crate::case) reason: Option<DebtReason>,
    pub(in crate::case) subject: DebtSubject,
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
    pub const fn reason(&self) -> Option<&DebtReason> {
        self.reason.as_ref()
    }

    #[must_use]
    pub const fn subject(&self) -> &DebtSubject {
        &self.subject
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerNeed {
    role: RoleName,
    variants: Option<Vec<String>>,
    label: Option<SeatLabel>,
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
    pub const fn label(&self) -> Option<&SeatLabel> {
        self.label.as_ref()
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

enum ReachableRole {
    Unreachable,
    CatchAll,
    Variants(Vec<String>),
}

pub(super) fn compute_case_debts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (case_id, viewer): (&CaseId, Option<&SeatRecord>),
) -> Vec<OpenDebt> {
    let Some(rec) = table.cases.get(case_id) else {
        return Vec::new();
    };
    let mut debts = compute_state_debts(artifacts, table, rec, viewer);
    debts.extend(compute_ack_debts(artifacts, rec, viewer));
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
            reason: None,
            subject: DebtSubject::Message(msg.fact_id.clone()),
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
    viewer: Option<&SeatRecord>,
) -> Vec<OpenDebt> {
    if rec.snapshot.phase != CasePhase::Open {
        return Vec::new();
    }
    let case_id = &rec.snapshot.id;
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
            subject: DebtSubject::State,
        }];
    }
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Vec::new();
    };
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ((st, role), admitted) in &proto.role_answer_shapes {
        if st != &rec.snapshot.state {
            continue;
        }
        let variants = match reachable_role((spec, proto), (table, rec), (role, viewer)) {
            ReachableRole::Unreachable => continue,
            ReachableRole::CatchAll => None,
            ReachableRole::Variants(vs) => Some(vs),
        };
        let Ok(shape) = AnswerShape::schema(admitted.shape().clone()) else {
            continue;
        };
        out.push(OpenDebt {
            case_id: case_id.clone(),
            role: role.clone(),
            shape,
            variants,
            reason: None,
            subject: DebtSubject::State,
        });
    }
    out
}

pub(super) fn compute_answer_needs(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
) -> Vec<AnswerNeed> {
    let Some(rec) = table.cases.get(case_id) else {
        return Vec::new();
    };
    if rec.snapshot.phase != CasePhase::Open {
        return Vec::new();
    }
    if let Some(pb) = &rec.pending_bound {
        return vec![AnswerNeed {
            role: pb.owner_role.clone(),
            variants: Some(vec![String::from("Abort"), String::from("Hold")]),
            label: None,
        }];
    }
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Vec::new();
    };
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return Vec::new();
    };
    let steps = proto.steps.iter().filter(|s| s.from == rec.snapshot.state);
    let pairs = steps.flat_map(|step| {
        let needs = step.answer_needs().into_iter();
        needs.flat_map(move |(roles, variants, label)| {
            roles.iter().map(move |role| (step, role, variants, label))
        })
    });
    let mut out = Vec::new();
    for (step, role, variants, label) in pairs {
        let need = AnswerNeed {
            role: role.clone(),
            variants: variants.map(<[String]>::to_vec),
            label: label.cloned(),
        };
        if !out.contains(&need) && step_payable_by((spec, proto), step, (table, rec), (role, None))
        {
            out.push(need);
        }
    }
    out
}

fn reachable_role(
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    (table, rec): (&CaseTable, &CaseRecord),
    (role, viewer): (&RoleName, Option<&SeatRecord>),
) -> ReachableRole {
    let (mut reachable, mut catch_all, mut variants) = (false, false, BTreeSet::new());
    for step in proto.steps.iter().filter(|s| s.from == rec.snapshot.state) {
        let payer = (role, viewer.map(SeatRecord::labels));
        if !step_payable_by((spec, proto), step, (table, rec), payer) {
            continue;
        }
        for (roles, vs, seat_label) in step.answer_needs() {
            if roles.contains(role)
                && viewer.is_none_or(|seat| seat_label.is_none_or(|l| seat.holds(l)))
            {
                reachable = true;
                match vs {
                    Some(list) => variants.extend(list.iter().cloned()),
                    None => catch_all = true,
                }
            }
        }
    }
    if !reachable {
        ReachableRole::Unreachable
    } else if catch_all || variants.is_empty() {
        ReachableRole::CatchAll
    } else {
        ReachableRole::Variants(variants.into_iter().collect())
    }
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
        NeedSpec::Any { of } => of
            .iter()
            .any(|sub| need_reachable_for_debt(proto, sub, table, rec)),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. } => true,
    }
}

fn step_payable_by(
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    step: &StepSpec,
    (table, rec): (&CaseTable, &CaseRecord),
    (role, labels): (&RoleName, Option<&SeatLabels>),
) -> bool {
    if bound_spent(step, rec) || closes_over_open_children(proto, step, table, rec) {
        return false;
    }
    let authorization = step.authorization();
    let class = authorization.and_then(|t| authorized_class(spec, t, (table, rec), role));
    if authorization.is_some() && class.is_none() {
        return false;
    }
    let payer = Payer {
        role,
        labels,
        class,
    };
    let computed = possible_computed(spec, rec, step);
    let inputs = NeedInputs {
        answer: Some(AnswerInput::Possible(&payer)),
        auth: None,
        message: None,
        computed: Some(&computed),
    };
    matches!(
        eval_step_needs(proto, step, table, &rec.snapshot.id, inputs),
        Ok(Some(_))
    )
}

fn authorized_class(
    spec: &CasesSpec,
    target: &AuthorizationTarget,
    (table, rec): (&CaseTable, &CaseRecord),
    role: &RoleName,
) -> Option<ClassName> {
    let class = target.resolve_class(&rec.snapshot.data).ok()?;
    let decl = spec.classes().get(&class)?;
    decl.role_authority(role, |r| table.role_available(r))?;
    Some(class)
}

pub(super) fn compute_seat_debts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    seat_id: &SeatId,
) -> Vec<OpenDebt> {
    let Some(active) = table.seats.get(seat_id).and_then(SeatRecord::as_active) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (case_id, rec) in &table.cases {
        if seat_eligible_for_case(active, rec.seating()).is_none() {
            continue;
        }
        for debt in compute_case_debts(artifacts, table, (case_id, Some(active.record()))) {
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
                id: &rec.snapshot.id,
                protocol: &rec.snapshot.protocol,
                parent: rec.snapshot.parent.as_ref(),
                scope: rec.snapshot.scope.as_ref().map(NonEmptyString::as_str),
                is_closed: rec.snapshot.phase == CasePhase::Closed,
                predecessor: preds.get(cid),
                data: &rec.snapshot.data,
                policy,
                case_bound_roles: &rec.rules.case_bound_roles,
            },
        );
    }
    Some(compute_seat_view(seat, &nodes))
}
