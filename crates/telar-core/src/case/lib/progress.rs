use super::acks::ack_deadline;
use super::computed::eval_std_computed;
use super::delivery::AckStatus;
use super::effects::step_open_child_blocked;
use super::needs::{PeerEval, slot_occupancy};
use super::queries::{Listing, OpenDebt, compute_case_debts};
use super::replacement::unreplaced;
use super::steps::step_bound_blocked;
use super::table_apply::{any_need_already_met, need_ruled_out, resolve_args};
use super::{CasePhase, CaseRecord, CaseTable, ComputedHolds, ExactCheckArgs, Seams};
use crate::protocol::{
    ArgValue, CaseId, CasesHash, CasesSpec, CheckId, ExactJson, FactId, FieldName, MessageKindName,
    NeedSpec, NonEmptyString, ProtocolName, ProtocolSpec, RoleName, SlotLimit, SlotName, StateName,
    StepName, StepSpec,
};
use crate::seat::{SeatId, SeatRecord};
use crate::trail::WaitTarget;
use crate::world::TimestampMs;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadCaseMessage {
    pub message: FactId,
    pub message_kind: MessageKindName,
    pub to_role: RoleName,
    pub unread_seats: BTreeSet<SeatId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissingNeed {
    CaseWait {
        targets: Vec<WaitTarget>,
        reason: Option<NonEmptyString>,
    },
    CasesEnded {
        field: FieldName,
        pending: Vec<CaseId>,
    },
    Slot {
        slot: SlotName,
        used: u64,
        limit: Option<SlotLimit>,
    },
    Children {
        protocol: Option<ProtocolName>,
        open: Vec<CaseId>,
        cancelled: Vec<CaseId>,
    },
    Check {
        check: CheckId,
        expect: bool,
        failed: bool,
    },
    Parent {
        detail: String,
    },
    Deadline {
        message: FactId,
        at: TimestampMs,
    },
    BoundReached {
        step: StepName,
    },
    Authorization {
        detail: String,
    },
    Message {
        message_kind: MessageKindName,
    },
    NoExit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseProgress {
    Actionable {
        roles: BTreeSet<RoleName>,
        debts: Vec<OpenDebt>,
        unread_messages: Vec<UnreadCaseMessage>,
        since_ms: TimestampMs,
    },
    Waiting {
        missing: MissingNeed,
        since_ms: TimestampMs,
    },
    Idle {
        since_ms: TimestampMs,
    },
}

const fn is_idle_missing(missing: &MissingNeed) -> bool {
    matches!(
        missing,
        MissingNeed::Authorization { .. } | MissingNeed::BoundReached { .. } | MissingNeed::NoExit
    )
}

struct ProgressCtx<'a> {
    artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    spec: &'a CasesSpec,
    proto: &'a ProtocolSpec,
    from: &'a StateName,
    table: &'a CaseTable,
    rec: &'a CaseRecord,
    computed: &'a ComputedHolds,
}

pub(super) fn compute_case_progress(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
    (validators, evaluators): Seams<'_>,
) -> Option<CaseProgress> {
    let rec = table.cases.get(case_id)?;
    if rec.snapshot.phase != CasePhase::Open {
        return None;
    }
    let owed = compute_case_debts(
        artifacts,
        table,
        (case_id, None, Listing::Owed),
        (validators, &mut *evaluators),
    );
    compute_case_progress_with_debts(artifacts, table, case_id, &owed, (validators, evaluators))
}

pub(super) fn compute_case_progress_with_debts(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
    owed: &[OpenDebt],
    (validators, evaluators): Seams<'_>,
) -> Option<CaseProgress> {
    let rec = table.cases.get(case_id)?;
    if rec.snapshot.phase != CasePhase::Open {
        return None;
    }
    let debts: Vec<OpenDebt> = owed.iter().filter(|d| d.is_waiting()).cloned().collect();
    let unread_messages = unread_case_messages(table, rec);
    if !debts.is_empty() || !unread_messages.is_empty() {
        let mut roles = BTreeSet::new();
        for debt in &debts {
            roles.insert(debt.role().clone());
        }
        for msg in &unread_messages {
            roles.insert(msg.to_role.clone());
        }
        return Some(CaseProgress::Actionable {
            roles,
            debts,
            unread_messages,
            since_ms: rec.state_entered_at,
        });
    }
    let missing = waiting_missing_need(artifacts, table, rec, (validators, evaluators));
    if is_idle_missing(&missing) {
        Some(CaseProgress::Idle {
            since_ms: rec.state_entered_at,
        })
    } else {
        Some(CaseProgress::Waiting {
            missing,
            since_ms: rec.state_entered_at,
        })
    }
}

fn unread_case_messages(table: &CaseTable, rec: &CaseRecord) -> Vec<UnreadCaseMessage> {
    let mut out = Vec::new();
    for msg in &rec.messages {
        let unread_seats: BTreeSet<SeatId> = msg
            .delivered_seats
            .iter()
            .filter(|sid| {
                !msg.read_seats.contains(*sid)
                    && table
                        .seats
                        .get(*sid)
                        .and_then(SeatRecord::as_active)
                        .is_some()
            })
            .cloned()
            .collect();
        if !unread_seats.is_empty() {
            out.push(UnreadCaseMessage {
                message: msg.fact_id.clone(),
                message_kind: msg.message_kind.clone(),
                to_role: msg.to_role.clone(),
                unread_seats,
            });
        }
    }
    out
}

fn waiting_missing_need(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    rec: &CaseRecord,
    (validators, evaluators): Seams<'_>,
) -> MissingNeed {
    if let Some(wait) = &rec.active_wait {
        return MissingNeed::CaseWait {
            targets: wait.targets.clone(),
            reason: wait.reason.clone(),
        };
    }
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return MissingNeed::NoExit;
    };
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return MissingNeed::NoExit;
    };
    let outgoing: Vec<&StepSpec> = proto
        .steps
        .iter()
        .filter(|s| s.from == rec.snapshot.state)
        .collect();
    let step_missing = nearest_step_missing(
        artifacts,
        (spec, proto),
        (table, rec),
        &outgoing,
        (validators, evaluators),
    );
    if let Some(missing) = step_missing.as_ref().filter(|m| !is_idle_missing(m)) {
        return missing.clone();
    }
    if let Some(deadline) = earliest_receipt_deadline(spec, rec) {
        return deadline;
    }
    if let Some(missing) = step_missing {
        return missing;
    }
    if let Some(step) = first_bound_blocked_step(rec, &outgoing) {
        return MissingNeed::BoundReached { step };
    }
    MissingNeed::NoExit
}

fn first_bound_blocked_step(rec: &CaseRecord, outgoing: &[&StepSpec]) -> Option<StepName> {
    if let Some(pb) = &rec.pending_bound {
        return Some(pb.step.clone());
    }
    outgoing
        .iter()
        .find(|s| step_bound_blocked(rec, s))
        .map(|s| s.name.clone())
}

fn earliest_receipt_deadline(spec: &CasesSpec, rec: &CaseRecord) -> Option<MissingNeed> {
    rec.messages
        .iter()
        .filter(|msg| msg.ack_status == AckStatus::Open)
        .filter_map(|msg| {
            let ack = spec.effective_ack(rec.snapshot.protocol(), &msg.message_kind);
            let (at, _) = ack_deadline(ack, msg)?;
            Some((at, msg.fact_id.clone()))
        })
        .min_by_key(|(at, _)| *at)
        .map(|(at, message)| MissingNeed::Deadline { message, at })
}

struct StepCandidate {
    ruled_out: bool,
    unmet_count: usize,
    missing: MissingNeed,
}

fn nearest_step_missing(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    (table, rec): (&CaseTable, &CaseRecord),
    outgoing: &[&StepSpec],
    (validators, evaluators): Seams<'_>,
) -> Option<MissingNeed> {
    if rec.pending_bound.is_some() {
        return None;
    }
    let mut best: Option<StepCandidate> = None;
    for step in outgoing {
        if step_bound_blocked(rec, step)
            || step_open_child_blocked((artifacts, table), (&rec.snapshot.id, step), validators)
        {
            continue;
        }
        let Some(candidate) = step_missing_candidate(
            artifacts,
            (spec, proto),
            (table, rec),
            step,
            (validators, &mut *evaluators),
        ) else {
            continue;
        };
        let better = best.as_ref().is_none_or(|cur| {
            (
                is_idle_missing(&candidate.missing),
                candidate.ruled_out,
                candidate.unmet_count,
            ) < (
                is_idle_missing(&cur.missing),
                cur.ruled_out,
                cur.unmet_count,
            )
        });
        if better {
            best = Some(candidate);
        }
    }
    best.map(|c| c.missing)
}

fn step_missing_candidate(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    (table, rec): (&CaseTable, &CaseRecord),
    step: &StepSpec,
    (validators, evaluators): Seams<'_>,
) -> Option<StepCandidate> {
    let computed = eval_std_computed((validators, &mut *evaluators), spec, rec, &step.needs);
    let ctx = ProgressCtx {
        artifacts,
        spec,
        proto,
        from: &step.from,
        table,
        rec,
        computed: &computed,
    };
    let mut eval = PeerEval::Check(validators, &mut *evaluators);
    let mut unmet = Vec::new();
    let mut ruled_out = false;
    for need in &step.needs {
        if let Some((missing, failed)) = missing_for_need(&ctx, need, &mut eval) {
            ruled_out |= failed;
            unmet.push(missing);
        }
    }
    if proto.is_final(&step.to) && !step.cancels_children() {
        let open = open_children_for(table, rec, None);
        if !open.is_empty() {
            unmet.push(MissingNeed::Children {
                protocol: None,
                open,
                cancelled: Vec::new(),
            });
        }
    }
    let unmet_count = unmet.len();
    let missing = unmet.into_iter().next()?;
    Some(StepCandidate {
        ruled_out,
        unmet_count,
        missing,
    })
}

fn missing_for_need(
    ctx: &ProgressCtx<'_>,
    need: &NeedSpec,
    eval: &mut PeerEval<'_>,
) -> Option<(MissingNeed, bool)> {
    if any_need_already_met(
        (ctx.artifacts, ctx.table),
        (ctx.proto, ctx.from),
        need,
        (ctx.rec, ctx.computed),
        eval,
    ) {
        return None;
    }
    match need {
        NeedSpec::Answer { .. } => None,
        NeedSpec::Check {
            check,
            args,
            expect,
        } => {
            let failed = check_failed(ctx, need, (check, args, *expect));
            Some((
                MissingNeed::Check {
                    check: check.clone(),
                    expect: *expect,
                    failed,
                },
                failed,
            ))
        }
        NeedSpec::Any { of } => missing_for_any(ctx, of, eval),
        NeedSpec::CasesEnded { .. }
        | NeedSpec::Slot { .. }
        | NeedSpec::Children { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::BoundReached { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. } => Some((missing_state_need(ctx, need), false)),
    }
}

fn missing_state_need(ctx: &ProgressCtx<'_>, need: &NeedSpec) -> MissingNeed {
    match need {
        NeedSpec::CasesEnded { field } => MissingNeed::CasesEnded {
            field: field.clone(),
            pending: pending_cases_ended(ctx.table, ctx.rec, field),
        },
        NeedSpec::Slot { slot } => MissingNeed::Slot {
            slot: slot.clone(),
            used: slot_occupancy(ctx.artifacts, ctx.table, slot),
            limit: ctx.table.slot_limits.get(slot).copied(),
        },
        NeedSpec::Children {
            protocol,
            condition,
            filter,
            allow_empty,
        } => MissingNeed::Children {
            protocol: protocol.clone(),
            open: open_children_for(ctx.table, ctx.rec, protocol.as_ref()),
            cancelled: unreplaced(
                ctx.table,
                ctx.rec,
                (protocol.as_ref(), condition, filter.as_ref(), *allow_empty),
            ),
        },
        NeedSpec::Parent(parent) => MissingNeed::Parent {
            detail: format!(
                "{} {} {}",
                parent.child_field(),
                parent.op().as_str(),
                parent.parent_field()
            ),
        },
        NeedSpec::BoundReached { step } => MissingNeed::BoundReached { step: step.clone() },
        NeedSpec::Authorization(target) => MissingNeed::Authorization {
            detail: target
                .resolve_class(&ctx.rec.snapshot.data)
                .map_or_else(|_| String::from("unresolved"), |c| c.as_str().to_owned()),
        },
        NeedSpec::Message { message_kind, .. } => MissingNeed::Message {
            message_kind: message_kind.clone(),
        },
        NeedSpec::Answer { .. } | NeedSpec::Check { .. } | NeedSpec::Any { .. } => {
            MissingNeed::NoExit
        }
    }
}

fn missing_for_any(
    ctx: &ProgressCtx<'_>,
    of: &[NeedSpec],
    eval: &mut PeerEval<'_>,
) -> Option<(MissingNeed, bool)> {
    let mut fallback = None;
    for sub in of {
        if let Some((missing, failed)) = missing_for_need(ctx, sub, eval) {
            if !failed {
                return Some((missing, false));
            }
            if fallback.is_none() {
                fallback = Some((missing, true));
            }
        }
    }
    fallback
}

type CheckSpec<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>, bool);

fn check_failed(
    ctx: &ProgressCtx<'_>,
    need: &NeedSpec,
    (check, args, expect): CheckSpec<'_>,
) -> bool {
    if need_ruled_out(ctx.spec, ctx.rec, ctx.computed, need) {
        return true;
    }
    resolve_args(args, &ctx.rec.snapshot.id, &ctx.rec.snapshot.data).is_some_and(|resolved| {
        ctx.rec
            .observations
            .get(&(check.clone(), ExactCheckArgs(resolved)))
            .is_some_and(|obs| *obs != expect)
    })
}

fn pending_cases_ended(table: &CaseTable, rec: &CaseRecord, field: &FieldName) -> Vec<CaseId> {
    let Some(ExactJson::Array(refs)) = rec.snapshot.data.get(field.as_str()) else {
        return Vec::new();
    };
    refs.iter()
        .filter_map(|item| item.as_str().and_then(|s| CaseId::new(s).ok()))
        .filter(|id| {
            table.cases.get(id).is_none_or(|c| {
                !matches!(c.snapshot.phase, CasePhase::Closed | CasePhase::Cancelled)
            })
        })
        .collect()
}

fn open_children_for(
    table: &CaseTable,
    rec: &CaseRecord,
    protocol: Option<&ProtocolName>,
) -> Vec<CaseId> {
    rec.children
        .iter()
        .filter(|cid| {
            table.cases.get(*cid).is_some_and(|child| {
                matches!(
                    child.snapshot.phase,
                    CasePhase::Open | CasePhase::FinalPendingEffects
                ) && protocol.is_none_or(|p| &child.snapshot.protocol == p)
            })
        })
        .cloned()
        .collect()
}
