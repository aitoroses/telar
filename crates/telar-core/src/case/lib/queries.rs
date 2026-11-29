use super::delivery::{AckStatus, RecordedMessage};
use super::effects::{resolve_auth_class, role_authority};
use super::steps::{bound_reached_met, children_need_met};
use super::{CasePhase, CaseRecord, CaseTable, ExactCheckArgs, resolve_args};
use crate::protocol::{
    AckDecl, BoundLimit, CaseId, CasesHash, CasesSpec, CheckKind, ExactJson, FactId, NeedSpec,
    NonEmptyString, ProtocolSpec, RoleName, StepName, StepSpec,
};
use crate::seat::{
    SeatId, SeatRecord, SeatView, ViewCaseNode, compute_seat_view, seat_eligible_for_case,
};
use crate::trail::AnswerShape;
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

fn reachable_role(
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    (table, rec): (&CaseTable, &CaseRecord),
    (role, viewer): (&RoleName, Option<&SeatRecord>),
) -> ReachableRole {
    let (mut reachable, mut catch_all, mut variants) = (false, false, BTreeSet::new());
    for step in proto.steps.iter().filter(|s| s.from == rec.snapshot.state) {
        if !step_payable_by((spec, proto), step, (table, rec), role) {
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
    if let Some(key) = step.bound_key()
        && (rec.locked_bounds.contains(&key) || rec.reached_bounds.contains(&key))
    {
        return false;
    }
    step.needs
        .iter()
        .all(|n| need_reachable_for_debt(proto, n, table, rec))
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
    role: &RoleName,
) -> bool {
    step_reachable_for_debt(proto, step, table, rec)
        && step
            .needs
            .iter()
            .all(|n| need_payable_by((spec, proto), n, (table, rec), role))
}

fn need_payable_by(
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    need: &NeedSpec,
    (table, rec): (&CaseTable, &CaseRecord),
    role: &RoleName,
) -> bool {
    match need {
        NeedSpec::Authorization(target) => resolve_auth_class(target, &rec.snapshot.data)
            .ok()
            .and_then(|class| spec.classes().get(&class))
            .and_then(|decl| role_authority(decl, role, &table.role_availability))
            .is_some(),
        NeedSpec::Check { check, args } => {
            spec.checks()
                .get(check)
                .is_none_or(|decl| decl.kind != CheckKind::Observed)
                || resolve_args(args, &rec.snapshot.data).is_some_and(|data| {
                    let key = (check.clone(), ExactCheckArgs(data));
                    rec.observations.get(&key) == Some(&true)
                })
        }
        NeedSpec::Any { of } => of
            .iter()
            .any(|sub| need_payable_by((spec, proto), sub, (table, rec), role)),
        NeedSpec::Children { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => need_reachable_for_debt(proto, need, table, rec),
    }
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
