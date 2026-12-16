use super::computed::eval_std_computed;
use super::effects::step_open_child_blocked;
use super::needs::{PeerEval, slot_occupancy};
use super::refusal::render_need_guide;
use super::steps::blocked_bound;
use super::table_apply::{any_need_already_met, need_ruled_out, resolve_args};
use super::{CasePhase, CaseRecord, CaseTable, ComputedHolds, ExactCheckArgs, Seams};
use crate::protocol::{
    ArgValue, CaseId, CasesHash, CasesSpec, CheckId, ChildrenCondition, FinalStateName, NeedSpec,
    ProtocolName, ProtocolSpec, RoleName, SlotName, StateName, StepName, StepSpec,
};
use std::collections::BTreeMap;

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
    pub advisory: bool,
    pub guide: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NextStep {
    pub step: StepName,
    pub to: StateName,
    pub blocked_by_bound: bool,
    pub bound: Option<BoundUsage>,
    pub needs: Vec<NextNeed>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct BoundUsage {
    pub used: u64,
    pub limit: u64,
}

struct StepCtx<'a> {
    artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    spec: &'a CasesSpec,
    proto: &'a ProtocolSpec,
    from: &'a StateName,
    table: &'a CaseTable,
    rec: &'a CaseRecord,
    computed: &'a ComputedHolds,
}

pub(super) fn compute_next_steps(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    case_id: &CaseId,
    (validators, evaluators): Seams<'_>,
) -> Vec<NextStep> {
    let Some(rec) = table
        .cases
        .get(case_id)
        .filter(|r| r.snapshot.phase == CasePhase::Open)
    else {
        return Vec::new();
    };
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Vec::new();
    };
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return Vec::new();
    };
    proto
        .steps
        .iter()
        .filter(|s| {
            s.from == rec.snapshot.state
                && !step_open_child_blocked((artifacts, table), (case_id, s), validators)
        })
        .map(|step| {
            let computed =
                eval_std_computed((validators, &mut *evaluators), spec, rec, &step.needs);
            let ctx = StepCtx {
                artifacts,
                spec,
                proto,
                from: &step.from,
                table,
                rec,
                computed: &computed,
            };
            let mut eval = PeerEval::Check(validators, &mut *evaluators);
            let bound = blocked_bound(rec, step);
            NextStep {
                step: step.name.clone(),
                to: step.to.clone(),
                blocked_by_bound: rec.pending_bound.is_some() || bound.is_some(),
                bound,
                needs: step
                    .needs
                    .iter()
                    .enumerate()
                    .map(|(i, n)| explained_need(&ctx, step, i, n, &mut eval))
                    .collect(),
            }
        })
        .collect()
}

fn explained_need(
    ctx: &StepCtx<'_>,
    step: &StepSpec,
    index: usize,
    need: &NeedSpec,
    eval: &mut PeerEval<'_>,
) -> NextNeed {
    let mut row = next_need(ctx, need, eval);
    if row.status != NeedStatus::Met && !row.advisory && step.need_guide(&[index]).is_some() {
        let snap = &ctx.rec.snapshot;
        row.guide = render_need_guide(ctx.spec, step, &[index], need, (snap.id(), snap.data()));
    }
    row
}

fn next_need(ctx: &StepCtx<'_>, need: &NeedSpec, eval: &mut PeerEval<'_>) -> NextNeed {
    let mk = |kind, detail, status| NextNeed {
        kind,
        detail,
        status,
        advisory: false,
        guide: None,
    };
    match need {
        NeedSpec::Check {
            check,
            args,
            expect,
        } => next_check_need(ctx, need, (check, args, *expect), eval),
        NeedSpec::Answer { roles, shape, .. } => {
            let who: Vec<_> = roles.iter().map(RoleName::as_str).collect();
            mk(
                "answer",
                format!("{} {}", who.join("/"), shape.as_str()),
                NeedStatus::Pending,
            )
        }
        NeedSpec::Authorization(t) => t.resolve_class(&ctx.rec.snapshot.data).map_or_else(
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
        NeedSpec::Any { of } => next_any_need(ctx, of, eval),
        NeedSpec::Children { .. }
        | NeedSpec::BoundReached { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. } => next_state_need(ctx, need, eval),
    }
}

pub(super) fn format_slot_detail(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    slot: &SlotName,
) -> String {
    table.slot_limits.get(slot).map_or_else(
        || format!("{slot} (unlimited)"),
        |limit| {
            let used = slot_occupancy(artifacts, table, slot);
            if limit.reserved() == 0 {
                format!("{slot} ({used}/{limit})")
            } else {
                format!(
                    "{slot} ({used}/{limit}, {} reserved for ranked cases)",
                    limit.reserved()
                )
            }
        },
    )
}

pub(super) fn format_children_detail(
    protocol: Option<&ProtocolName>,
    condition: &ChildrenCondition,
    default_target: &str,
) -> String {
    let target = protocol.map_or(default_target, ProtocolName::as_str);
    match condition {
        ChildrenCondition::Ended => target.to_owned(),
        ChildrenCondition::State(st) => format!("{target} in {st}"),
        ChildrenCondition::EndedIn(states, _) => {
            format!("{target} ended in {}", join_final_states(states))
        }
        ChildrenCondition::AnyEndedIn(states) => {
            format!("any {target} ended in {}", join_final_states(states))
        }
    }
}

fn join_final_states(states: &[FinalStateName]) -> String {
    states
        .iter()
        .map(FinalStateName::as_str)
        .collect::<Vec<_>>()
        .join(" | ")
}

fn next_state_need(ctx: &StepCtx<'_>, need: &NeedSpec, eval: &mut PeerEval<'_>) -> NextNeed {
    let ok = any_need_already_met(
        (ctx.artifacts, ctx.table),
        (ctx.proto, ctx.from),
        need,
        (ctx.rec, ctx.computed),
        eval,
    );
    let status = if ok {
        NeedStatus::Met
    } else {
        NeedStatus::Pending
    };
    let (kind, detail) = match need {
        NeedSpec::Children {
            protocol,
            condition,
            ..
        } => (
            "children",
            format_children_detail(protocol.as_ref(), condition, "all"),
        ),
        NeedSpec::BoundReached { step } => ("bound-reached", step.as_str().to_owned()),
        NeedSpec::CasesEnded { field } => ("cases-ended", field.as_str().to_owned()),
        NeedSpec::Parent(p) => (
            "parent",
            format!(
                "{} {} {}",
                p.child_field(),
                p.op().as_str(),
                p.parent_field()
            ),
        ),
        NeedSpec::Slot { slot } => ("slot", format_slot_detail(ctx.artifacts, ctx.table, slot)),
        NeedSpec::Check { .. }
        | NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Message { .. }
        | NeedSpec::Any { .. } => ("unknown", String::new()),
    };
    NextNeed {
        kind,
        detail,
        status,
        advisory: false,
        guide: None,
    }
}

type NextCheckSpec<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>, bool);

fn next_check_need(
    ctx: &StepCtx<'_>,
    need: &NeedSpec,
    (check, args, expect): NextCheckSpec<'_>,
    eval: &mut PeerEval<'_>,
) -> NextNeed {
    let advisory = ctx.spec.checks().get(check).is_some_and(|d| d.advisory);
    let status = if advisory {
        advisory_check_status(ctx, (check, args, expect))
    } else if any_need_already_met(
        (ctx.artifacts, ctx.table),
        (ctx.proto, ctx.from),
        need,
        (ctx.rec, ctx.computed),
        eval,
    ) {
        NeedStatus::Met
    } else if need_ruled_out(ctx.spec, ctx.rec, ctx.computed, need) {
        NeedStatus::Failed
    } else {
        unresolved_check_status(ctx.rec, (check, args, expect))
    };
    let want = if expect { "ok" } else { "failed" };
    NextNeed {
        kind: "check",
        detail: format!("{} {want}", check.as_str()),
        status,
        advisory,
        guide: None,
    }
}

fn advisory_check_status(
    ctx: &StepCtx<'_>,
    (check, args, expect): NextCheckSpec<'_>,
) -> NeedStatus {
    let Some(resolved) = resolve_args(args, &ctx.rec.snapshot.id, &ctx.rec.snapshot.data) else {
        let waits_on_event = args.values().any(|v| {
            matches!(
                v,
                ArgValue::Answer(_) | ArgValue::Seat(_) | ArgValue::Cause(_)
            )
        });
        return if waits_on_event {
            NeedStatus::Pending
        } else {
            NeedStatus::Blocked
        };
    };
    let key = (check.clone(), ExactCheckArgs(resolved));
    match ctx
        .rec
        .observations
        .get(&key)
        .or_else(|| ctx.computed.get(&key))
    {
        Some(obs) if *obs != expect => NeedStatus::Failed,
        Some(_) => NeedStatus::Met,
        None => NeedStatus::Pending,
    }
}

fn unresolved_check_status(
    rec: &CaseRecord,
    (check, args, expect): NextCheckSpec<'_>,
) -> NeedStatus {
    let Some(resolved) = resolve_args(args, &rec.snapshot.id, &rec.snapshot.data) else {
        let waits_on_event = args.values().any(|v| {
            matches!(
                v,
                ArgValue::Answer(_) | ArgValue::Seat(_) | ArgValue::Cause(_)
            )
        });
        return if waits_on_event {
            NeedStatus::Pending
        } else {
            NeedStatus::Blocked
        };
    };
    match rec
        .observations
        .get(&(check.clone(), ExactCheckArgs(resolved)))
    {
        Some(obs) if *obs != expect => NeedStatus::Failed,
        Some(_) => NeedStatus::Met,
        None => NeedStatus::Pending,
    }
}

fn next_any_need(ctx: &StepCtx<'_>, of: &[NeedSpec], eval: &mut PeerEval<'_>) -> NextNeed {
    let subs: Vec<NextNeed> = of.iter().map(|n| next_need(ctx, n, eval)).collect();
    let status = aggregate_any_status(&subs);
    let detail = subs
        .iter()
        .map(|n| format!("{} {}", n.kind, n.detail))
        .collect::<Vec<_>>()
        .join(" | ");
    NextNeed {
        kind: "any",
        detail,
        status,
        advisory: false,
        guide: None,
    }
}

fn aggregate_any_status(subs: &[NextNeed]) -> NeedStatus {
    if subs.iter().any(|n| n.status == NeedStatus::Met) {
        NeedStatus::Met
    } else if subs.iter().any(|n| n.status == NeedStatus::Pending) {
        NeedStatus::Pending
    } else if !subs.is_empty() && subs.iter().all(|n| n.status == NeedStatus::Failed) {
        NeedStatus::Failed
    } else {
        NeedStatus::Blocked
    }
}

#[cfg(test)]
mod tests {
    use super::{NeedStatus, NextNeed, aggregate_any_status};

    #[test]
    fn any_status_prefers_met_then_pending_then_failed_else_blocked() {
        let mk = |status| NextNeed {
            kind: "check",
            detail: String::from("c ok"),
            status,
            advisory: false,
            guide: None,
        };
        assert_eq!(
            aggregate_any_status(&[mk(NeedStatus::Failed), mk(NeedStatus::Blocked)]),
            NeedStatus::Blocked
        );
        assert_eq!(
            aggregate_any_status(&[mk(NeedStatus::Failed), mk(NeedStatus::Failed)]),
            NeedStatus::Failed
        );
        assert_eq!(
            aggregate_any_status(&[mk(NeedStatus::Blocked), mk(NeedStatus::Pending)]),
            NeedStatus::Pending
        );
        assert_eq!(
            aggregate_any_status(&[mk(NeedStatus::Pending), mk(NeedStatus::Met)]),
            NeedStatus::Met
        );
    }
}
