use super::cancelled::shown_state;
use super::lib::{CaseAgeInput, case_age, iso};
use crate::doc::InstanceSelection;
use crate::doc::StatusHeldDoc;
use crate::doc::{
    CasesScope, DiskLowerBoundDoc, DiskUsageDoc, LowerBoundOverBudget, StatusActionableDoc,
    StatusCheckDoc, StatusCheckErrorDoc, StatusDiskDoc, StatusDoc, StatusErrorDoc, StatusIdleDoc,
    StatusInboxItemDoc, StatusInstanceDoc, StatusPinnedDoc, StatusRotatedDoc, StatusRunnerErrorDoc,
    StatusSeatKeyErrorDoc, StatusSinceDoc, StatusStuckDoc, StatusUnobservableDoc, StatusWaitingDoc,
    StatusYourTurnDoc,
};
use std::collections::BTreeSet;
use telar_core::case::{CasePhase, CaseSnapshot, MissingNeed, ReplayedWorld};
use telar_core::protocol::{CaseId, ProtocolName};
use telar_core::trail::WaitTarget;
use telar_core::world::TimestampMs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusCaseKind {
    YourTurn {
        roles: Vec<String>,
        question: String,
        link: Option<String>,
        link_label: Option<String>,
    },
    Running {
        roles: Vec<String>,
    },
    Waiting {
        targets: Vec<String>,
        missing: String,
    },
    Idle,
    Stuck {
        role: Option<String>,
        reason: String,
        last_reply: Option<String>,
    },
}

impl StatusCaseKind {
    #[must_use]
    pub const fn waiting(missing: String) -> Self {
        Self::Waiting {
            missing,
            targets: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusCaseInput {
    pub case: String,
    pub instance: String,
    pub protocol: String,
    pub state: String,
    pub title: String,
    pub since_ms: TimestampMs,
    pub running_turn_started_at: Option<TimestampMs>,
    pub kind: StatusCaseKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiskInput {
    Complete(DiskUsageInput),
    LowerBound(DiskLowerBoundInput),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsageInput {
    pub total_bytes: u64,
    pub share_bytes: u64,
    pub state_bytes: u64,
    pub budget_bytes: u64,
    pub over_budget: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskLowerBoundInput {
    pub total_bytes_at_least: u64,
    pub share_bytes: u64,
    pub state_bytes_at_least: u64,
    pub budget_bytes: u64,
    pub over_budget: LowerBoundOverBudget,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusInstanceInput {
    pub name: String,
    pub host: String,
    pub telar_version: Option<String>,
    pub cli_version: Option<String>,
    pub install_name: Option<String>,
    pub install_version: Option<String>,
    pub imports: Vec<String>,
    pub last_pass_at: Option<i64>,
    pub hint: Option<String>,
    pub error: Option<StatusErrorDoc>,
    pub unobservable: Vec<StatusUnobservableDoc>,
    pub check_errors: Vec<StatusCheckErrorDoc>,
    pub seat_key_errors: Vec<StatusSeatKeyErrorDoc>,
    pub runner_errors: Vec<StatusRunnerErrorDoc>,
    pub pinned: Vec<StatusPinnedDoc>,
    pub rotated_seats: Vec<StatusRotatedDoc>,
    pub held_seats: Vec<StatusHeldDoc>,
    pub checks: Option<Vec<StatusCheckDoc>>,
    pub disk: Option<DiskInput>,
    pub inbox: Vec<StatusInboxItemDoc>,
    pub cases: Vec<StatusCaseInput>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSinceInput {
    pub raw: String,
    pub cutoff: TimestampMs,
    pub opened: usize,
    pub closed: usize,
    pub cancelled: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusInputs {
    pub multi_instance: bool,
    pub instances: Vec<StatusInstanceInput>,
    pub since: Option<StatusSinceInput>,
    pub now: TimestampMs,
}

#[must_use]
pub fn format_missing_need(missing: &MissingNeed, world: Option<&ReplayedWorld>) -> String {
    format_missing_need_scoped(missing, world, None)
}

#[must_use]
pub fn format_missing_need_scoped(
    missing: &MissingNeed,
    world: Option<&ReplayedWorld>,
    visible: Option<&BTreeSet<CaseId>>,
) -> String {
    format_missing_need_with(missing, |id| world.and_then(|w| w.cases().get(id)), visible)
}

#[must_use]
pub fn format_missing_need_with<'a>(
    missing: &MissingNeed,
    lookup: impl Fn(&CaseId) -> Option<&'a CaseSnapshot>,
    visible: Option<&BTreeSet<CaseId>>,
) -> String {
    let scoped = |id: &CaseId| {
        if visible.is_some_and(|set| !set.contains(id)) {
            return None;
        }
        lookup(id)
    };
    format_missing_need_inner(missing, &scoped, visible)
}

#[must_use]
pub fn missing_need_reason(missing: &MissingNeed) -> Option<String> {
    match missing {
        MissingNeed::CaseWait { reason, .. } => reason.as_ref().map(|r| r.as_str().to_owned()),
        MissingNeed::CasesEnded { .. }
        | MissingNeed::Slot { .. }
        | MissingNeed::Children { .. }
        | MissingNeed::Check { .. }
        | MissingNeed::Parent { .. }
        | MissingNeed::Deadline { .. }
        | MissingNeed::BoundReached { .. }
        | MissingNeed::Authorization { .. }
        | MissingNeed::Message { .. }
        | MissingNeed::NoExit => None,
    }
}

fn format_missing_need_inner<'a>(
    missing: &MissingNeed,
    lookup: &impl Fn(&CaseId) -> Option<&'a CaseSnapshot>,
    visible: Option<&BTreeSet<CaseId>>,
) -> String {
    match missing {
        MissingNeed::CaseWait { targets, .. } => format_case_wait(targets, lookup, visible),
        MissingNeed::CasesEnded { field, pending } => {
            format_cases_ended(field.as_str(), pending, lookup, visible)
        }
        MissingNeed::Slot { slot, used, limit } => limit.map_or_else(
            || format!("waiting for slot {slot} ({used})"),
            |lim| format!("waiting for slot {slot} ({used}/{})", lim.get()),
        ),
        MissingNeed::Children {
            protocol,
            open,
            cancelled,
        } => {
            let waiting = format_children_need(protocol.as_ref(), open, visible);
            with_unreplaced(waiting, cancelled, visible)
        }
        MissingNeed::Check {
            check,
            expect,
            failed,
        } => {
            if *failed {
                format!("waiting on check {check} (failed)")
            } else if !*expect {
                format!("waiting on check {check} == false")
            } else {
                format!("waiting on check {check}")
            }
        }
        MissingNeed::Parent { detail } => format!("waiting on parent ({detail})"),
        MissingNeed::Deadline { message, at } => {
            format!("waiting on deadline {} ({message})", iso(*at))
        }
        MissingNeed::BoundReached { step } => format!("waiting on bound {step}"),
        MissingNeed::Authorization { detail } => format!("waiting on authorization {detail}"),
        MissingNeed::Message { message_kind } => format!("waiting on message {message_kind}"),
        MissingNeed::NoExit => String::from("no outgoing step"),
    }
}

fn format_case_ref<'a>(
    id: &CaseId,
    lookup: &impl Fn(&CaseId) -> Option<&'a CaseSnapshot>,
) -> String {
    lookup(id).map_or_else(
        || id.as_str().to_owned(),
        |snap| format!("{id} ({})", shown_state(snap)),
    )
}

fn join_with_hidden_cases(mut items: Vec<String>, hidden: usize) -> String {
    if hidden == 0 {
        return items.join(", ");
    }
    let hidden_label = if items.is_empty() {
        if hidden == 1 {
            String::from("1 case")
        } else {
            format!("{hidden} cases")
        }
    } else if hidden == 1 {
        String::from("1 other case")
    } else {
        format!("{hidden} other cases")
    };
    items.push(hidden_label);
    items.join(", ")
}

fn format_case_wait<'a>(
    targets: &[WaitTarget],
    lookup: &impl Fn(&CaseId) -> Option<&'a CaseSnapshot>,
    visible: Option<&BTreeSet<CaseId>>,
) -> String {
    let mut list = Vec::new();
    let mut hidden: usize = 0;
    for target in targets {
        match target {
            WaitTarget::Case { case_id } => {
                if visible.is_some_and(|set| !set.contains(case_id)) {
                    hidden = hidden.saturating_add(1);
                } else {
                    list.push(format_case_ref(case_id, lookup));
                }
            }
            WaitTarget::Check { check, .. } => list.push(format!("check {check}")),
        }
    }
    let joined = join_with_hidden_cases(list, hidden);
    format!("waiting on {joined}")
}

fn format_cases_ended<'a>(
    field: &str,
    pending: &[CaseId],
    lookup: &impl Fn(&CaseId) -> Option<&'a CaseSnapshot>,
    visible: Option<&BTreeSet<CaseId>>,
) -> String {
    if pending.is_empty() {
        return format!("waiting on {field}");
    }
    let mut list = Vec::new();
    let mut hidden: usize = 0;
    for id in pending {
        if visible.is_some_and(|set| !set.contains(id)) {
            hidden = hidden.saturating_add(1);
        } else {
            list.push(format_case_ref(id, lookup));
        }
    }
    format!("waiting on {}", join_with_hidden_cases(list, hidden))
}

fn with_unreplaced(
    waiting: String,
    cancelled: &[CaseId],
    visible: Option<&BTreeSet<CaseId>>,
) -> String {
    if cancelled.is_empty() {
        return waiting;
    }
    let (shown, hidden): (Vec<&CaseId>, Vec<&CaseId>) = cancelled
        .iter()
        .partition(|id| visible.is_none_or(|set| set.contains(*id)));
    let shown = shown.iter().map(|id| id.as_str().to_owned()).collect();
    let list = join_with_hidden_cases(shown, hidden.len());
    format!("{waiting}; cancelled {list} with no closed replacement")
}

fn format_children_need(
    protocol: Option<&ProtocolName>,
    open: &[CaseId],
    visible: Option<&BTreeSet<CaseId>>,
) -> String {
    let mut ids = Vec::new();
    let mut hidden: usize = 0;
    for id in open {
        if visible.is_some_and(|set| !set.contains(id)) {
            hidden = hidden.saturating_add(1);
        } else {
            ids.push(id.as_str());
        }
    }
    match (protocol, ids.is_empty(), hidden) {
        (Some(proto), true, 0) => format!("waiting on child {proto}"),
        (Some(proto), true, 1) => format!("waiting on 1 child {proto}"),
        (Some(proto), true, n) => format!("waiting on {n} child {proto} cases"),
        (Some(proto), false, 0) => format!("waiting on child {proto} ({})", ids.join(", ")),
        (Some(proto), false, n) => {
            format!("waiting on child {proto} ({}, +{n} other)", ids.join(", "))
        }
        (None, true, 0) => String::from("waiting on children"),
        (None, true, 1) => String::from("waiting on 1 child"),
        (None, true, n) => format!("waiting on {n} children"),
        (None, false, 0) => format!("waiting on children ({})", ids.join(", ")),
        (None, false, n) => format!("waiting on children ({}, +{n} other)", ids.join(", ")),
    }
}

#[must_use]
pub fn status(inputs: &StatusInputs) -> StatusDoc {
    let mut instances = Vec::with_capacity(inputs.instances.len());
    let mut buckets = StatusBuckets::default();
    let scope = if inputs.multi_instance {
        CasesScope::Multi
    } else {
        CasesScope::Single
    };
    for inst in &inputs.instances {
        instances.push(build_instance_doc(inst, inputs.now));
        for item in &inst.cases {
            push_case(item, scope, inputs.now, &mut buckets);
        }
    }
    sort_status_groups(&mut buckets);
    let since = inputs.since.as_ref().map(|s| StatusSinceDoc {
        raw: s.raw.clone(),
        cutoff: iso(s.cutoff),
        opened: s.opened,
        closed: s.closed,
        cancelled: s.cancelled,
    });
    StatusDoc {
        format: StatusDoc::FORMAT,
        multi_instance: inputs.multi_instance,
        instances,
        your_turn: buckets.your_turn,
        stuck: buckets.stuck,
        running: buckets.running,
        waiting: buckets.waiting,
        idle: buckets.idle,
        since,
        next: vec![String::from("telar case <id>")],
        selection: InstanceSelection::Implicit,
    }
}

fn build_instance_doc(inst: &StatusInstanceInput, now: TimestampMs) -> StatusInstanceDoc {
    let last_pass_age_ms = inst
        .last_pass_at
        .map(|at| now.as_i64().saturating_sub(at).max(0));
    StatusInstanceDoc {
        name: inst.name.clone(),
        host: inst.host.clone(),
        telar_version: inst.telar_version.clone(),
        cli_version: inst.cli_version.clone(),
        install_name: inst.install_name.clone(),
        install_version: inst.install_version.clone(),
        imports: inst.imports.clone(),
        last_pass_at: inst.last_pass_at,
        last_pass_age_ms,
        hint: inst.hint.clone(),
        error: inst.error.clone(),
        unobservable: inst.unobservable.clone(),
        check_errors: inst.check_errors.clone(),
        seat_key_errors: inst.seat_key_errors.clone(),
        runner_errors: inst.runner_errors.clone(),
        pinned: inst.pinned.clone(),
        rotated_seats: inst.rotated_seats.clone(),
        held_seats: inst.held_seats.clone(),
        checks: inst.checks.clone(),
        disk: inst.disk.as_ref().map(|disk| match disk {
            DiskInput::Complete(d) => StatusDiskDoc::Disk(DiskUsageDoc {
                total_bytes: d.total_bytes,
                share_bytes: d.share_bytes,
                state_bytes: d.state_bytes,
                budget_bytes: d.budget_bytes,
                over_budget: d.over_budget,
            }),
            DiskInput::LowerBound(lb) => StatusDiskDoc::DiskLowerBound(DiskLowerBoundDoc {
                total_bytes_at_least: lb.total_bytes_at_least,
                share_bytes: lb.share_bytes,
                state_bytes_at_least: lb.state_bytes_at_least,
                budget_bytes: lb.budget_bytes,
                over_budget: lb.over_budget,
                reason: lb.reason.clone(),
            }),
        }),
        inbox: inst.inbox.clone(),
    }
}

#[derive(Default)]
struct StatusBuckets {
    your_turn: Vec<StatusYourTurnDoc>,
    stuck: Vec<StatusStuckDoc>,
    running: Vec<StatusActionableDoc>,
    waiting: Vec<StatusWaitingDoc>,
    idle: Vec<StatusIdleDoc>,
}

type YourTurnFields<'a> = (&'a [String], &'a str, Option<&'a str>, Option<&'a str>);

fn your_turn_doc(
    item: &StatusCaseInput,
    instance: Option<String>,
    (roles, question, link, link_label): YourTurnFields<'_>,
    (since_ms, age_ms): (i64, i64),
) -> StatusYourTurnDoc {
    StatusYourTurnDoc {
        case: item.case.clone(),
        instance,
        protocol: item.protocol.clone(),
        state: item.state.clone(),
        title: item.title.clone(),
        question: question.to_owned(),
        link: link.map(str::to_owned),
        link_label: link_label.map(str::to_owned),
        roles: roles.to_vec(),
        since_ms,
        age_ms,
    }
}

type StuckFields<'a> = (Option<&'a str>, &'a str, Option<&'a str>);

fn stuck_doc(
    item: &StatusCaseInput,
    instance: Option<String>,
    (role, reason, last_reply): StuckFields<'_>,
    (since_ms, age_ms): (i64, i64),
) -> StatusStuckDoc {
    StatusStuckDoc {
        case: item.case.clone(),
        instance,
        protocol: item.protocol.clone(),
        state: item.state.clone(),
        title: item.title.clone(),
        role: role.map(str::to_owned),
        reason: reason.to_owned(),
        last_reply: last_reply.map(str::to_owned),
        since_ms,
        age_ms,
    }
}

fn actionable_doc(
    item: &StatusCaseInput,
    instance: Option<String>,
    roles: &[String],
    (since_ms, age_ms): (i64, i64),
) -> StatusActionableDoc {
    StatusActionableDoc {
        case: item.case.clone(),
        instance,
        protocol: item.protocol.clone(),
        state: item.state.clone(),
        title: item.title.clone(),
        roles: roles.to_vec(),
        since_ms,
        age_ms,
    }
}

fn status_case_age(item: &StatusCaseInput, now: TimestampMs) -> (i64, i64) {
    let running_turn_started_at = matches!(item.kind, StatusCaseKind::Running { .. })
        .then_some(item.running_turn_started_at)
        .flatten();
    let age = case_age(CaseAgeInput {
        phase: CasePhase::Open,
        opened_at: item.since_ms,
        last_step_at: Some(item.since_ms),
        ended_at: None,
        running_turn_started_at,
        now,
    });
    (age.since_ms.as_i64(), age.age_ms)
}

fn push_case(
    item: &StatusCaseInput,
    scope: CasesScope,
    now: TimestampMs,
    buckets: &mut StatusBuckets,
) {
    let instance = scope.is_multi().then(|| item.instance.clone());
    let age = status_case_age(item, now);
    match &item.kind {
        StatusCaseKind::YourTurn {
            roles,
            question,
            link,
            link_label,
        } => buckets.your_turn.push(your_turn_doc(
            item,
            instance,
            (roles, question, link.as_deref(), link_label.as_deref()),
            age,
        )),
        StatusCaseKind::Running { roles } => {
            buckets
                .running
                .push(actionable_doc(item, instance, roles, age));
        }
        StatusCaseKind::Waiting { missing, targets } => buckets.waiting.push(StatusWaitingDoc {
            targets: targets.clone(),
            case: item.case.clone(),
            instance,
            protocol: item.protocol.clone(),
            state: item.state.clone(),
            title: item.title.clone(),
            missing: missing.clone(),
            since_ms: age.0,
            age_ms: age.1,
        }),
        StatusCaseKind::Idle => buckets.idle.push(StatusIdleDoc {
            case: item.case.clone(),
            instance,
            protocol: item.protocol.clone(),
            state: item.state.clone(),
            title: item.title.clone(),
            since_ms: age.0,
            age_ms: age.1,
        }),
        StatusCaseKind::Stuck {
            role,
            reason,
            last_reply,
        } => buckets.stuck.push(stuck_doc(
            item,
            instance,
            (role.as_deref(), reason, last_reply.as_deref()),
            age,
        )),
    }
}

fn sort_status_groups(buckets: &mut StatusBuckets) {
    buckets.your_turn.sort_by(|a, b| {
        a.instance
            .cmp(&b.instance)
            .then_with(|| a.case.cmp(&b.case))
    });
    buckets.stuck.sort_by(|a, b| {
        a.instance
            .cmp(&b.instance)
            .then_with(|| a.case.cmp(&b.case))
    });
    buckets.running.sort_by(|a, b| {
        a.instance
            .cmp(&b.instance)
            .then_with(|| a.case.cmp(&b.case))
    });
    buckets.waiting.sort_by(|a, b| {
        a.instance
            .cmp(&b.instance)
            .then_with(|| a.case.cmp(&b.case))
    });
    buckets.idle.sort_by(|a, b| {
        a.instance
            .cmp(&b.instance)
            .then_with(|| a.case.cmp(&b.case))
    });
}
