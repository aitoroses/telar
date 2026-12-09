use super::adoption::AdoptedVersion;
use super::checkpoint::{CheckpointCoverage, CheckpointDelta, CheckpointHead, WorldCheckpoint};
use super::checkpoint_codec::{invalid_checkpoint, map_err};
use super::delivery::{AckStatus, RecordedMessage};
use super::effects::resolve_effective_bounds;
use super::engine::{NextCounters, parse_prefixed_counter};
use super::queries::SeatViewScope;
use super::reducer::{blind_roles, open_rules};
use super::replay::load_stored_spec_artifacts;
use super::rule_version::OpenRules;
use super::seat_replay::{SeatReplayOutput, SeatTarget, build_seat_replayed_world};
use super::steps::{mutate_case_data, next_visit};
use super::wait_withdraw::ActiveWait;
use super::{
    CasePhase, CaseRecord, CaseSnapshot, CaseTable, DeliveryRule, ExactCheckArgs, PendingAction,
    PendingBound, ReplayError, TrackedRule, WorldReducer,
};
use crate::protocol::{
    AckDecl, Attempt, CaseId, CasesHash, CasesSpec, EffectSpec, FactId, JsonInteger, ProtocolName,
    ProtocolSpec, RoleName, StateName, StepName, StepSpec, ValidatorRegistry,
};
use crate::seat::{SeatPhase, SeatRecord};
use crate::trail::{
    BoundResolutionKind, Entry, Fact, MessageOrigin, MissActionKind, Seq, StoredEntry,
    StoredRulesArtifact, StoredSpecArtifact,
};
use crate::world::{CheckEvaluator, SendOrigin, TimestampMs};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone)]
pub struct ActiveProjectionHead {
    pub first_fact_id: Option<String>,
    pub last_seq: u64,
    pub last_fact_id: Option<String>,
    pub legacy_active: Option<String>,
    pub last_batch_id: Option<String>,
    pub last_case_id: Option<String>,
    pub last_seat_id: Option<String>,
    pub max_hook_step: Option<u64>,
}

#[derive(Debug, Clone)]
pub struct ActiveProjectionInputs {
    pub head: ActiveProjectionHead,
    pub meta_entries: Vec<StoredEntry>,
    pub seat_entries: Vec<StoredEntry>,
    pub closed_seats: BTreeSet<String>,
    pub case_entries: Vec<StoredEntry>,
    pub child_links: Vec<(String, String)>,
    pub spec_artifacts: Vec<StoredSpecArtifact>,
    pub rules_artifacts: Vec<StoredRulesArtifact>,
}

pub fn project_seat_from_active_subset_with(
    inputs: ActiveProjectionInputs,
    (target, scope): (SeatTarget<'_>, SeatViewScope),
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<SeatReplayOutput, ReplayError> {
    let mut reducer = WorldReducer::new();
    reducer.rules.load_stored(inputs.rules_artifacts)?;
    load_stored_spec_artifacts(&mut reducer, inputs.spec_artifacts, &[])?;
    apply_meta_entries(&mut reducer, inputs.meta_entries)?;
    apply_seat_entries(&mut reducer, inputs.seat_entries, &inputs.closed_seats)?;
    apply_case_entries(&mut reducer, inputs.case_entries)?;
    attach_child_links(&mut reducer.table, &inputs.child_links)?;
    rebuild_lineages(&mut reducer.table);
    reducer.table.state_seq = inputs.head.last_seq;
    let world = build_seat_replayed_world(&reducer, target, scope, (validators, evaluators));
    let checkpoint = build_active_checkpoint(reducer, &inputs.head)?;
    Ok(SeatReplayOutput {
        world,
        checkpoint,
        delta: CheckpointDelta::default(),
    })
}

fn build_active_checkpoint(
    reducer: WorldReducer,
    head: &ActiveProjectionHead,
) -> Result<WorldCheckpoint, ReplayError> {
    let parse_fact = |raw: &Option<String>| {
        raw.as_deref()
            .map(|s| FactId::new(s).map_err(map_err))
            .transpose()
    };
    let legacy_active = head
        .legacy_active
        .as_deref()
        .map(|s| CasesHash::new(s).map_err(map_err))
        .transpose()?;
    let counters = counters_from_head(head);
    let ck_head = CheckpointHead {
        coverage: CheckpointCoverage::Active,
        first_fact_id: parse_fact(&head.first_fact_id)?,
        last_seq: head.last_seq,
        last_fact_id: parse_fact(&head.last_fact_id)?,
    };
    Ok(WorldCheckpoint::from_reducer(
        reducer,
        ck_head,
        legacy_active,
        counters,
    ))
}

fn counters_from_head(head: &ActiveProjectionHead) -> NextCounters {
    let next = |raw: &Option<String>, prefix: &str| {
        raw.as_deref()
            .and_then(|s| parse_prefixed_counter(s, prefix))
            .map_or(1, |n| n.saturating_add(1))
    };
    NextCounters {
        case: next(&head.last_case_id, "c-"),
        seat: next(&head.last_seat_id, "s-"),
        batch: next(&head.last_batch_id, "b-"),
        fact: next(&head.last_fact_id, "f-"),
        hook_step: head.max_hook_step.map_or(0, |n| n.saturating_add(1)),
    }
}

fn apply_meta_entries(
    reducer: &mut WorldReducer,
    raw_entries: Vec<StoredEntry>,
) -> Result<(), ReplayError> {
    for raw in raw_entries {
        let entry = raw.check()?;
        if let Fact::SpecAdopted { roster, slots, .. } = entry.fact() {
            reducer.record_adoption(AdoptedVersion {
                cases: entry.spec_version().clone(),
                roster: roster.clone(),
            });
            reducer.set_slot_limits(slots.clone());
        } else if let Fact::RulesAdopted { rules } = entry.fact() {
            reducer.rules.set_current_hash(rules)?;
        } else if let Fact::RoleAvailabilityChanged {
            role, available, ..
        } = entry.fact()
        {
            reducer
                .table
                .role_availability
                .insert(role.clone(), *available);
        }
    }
    Ok(())
}

fn apply_seat_entries(
    reducer: &mut WorldReducer,
    raw_entries: Vec<StoredEntry>,
    closed_seats: &BTreeSet<String>,
) -> Result<(), ReplayError> {
    for raw in raw_entries {
        let entry = raw.check()?;
        let Fact::SeatBound {
            seat_id,
            role,
            binding,
            labels,
            holder,
            identity,
        } = entry.fact()
        else {
            continue;
        };
        let phase = if closed_seats.contains(seat_id.as_str()) {
            SeatPhase::Closed
        } else {
            SeatPhase::Active
        };
        let record = SeatRecord::from_restored(
            (
                seat_id.clone(),
                role.clone(),
                binding.clone(),
                labels.clone(),
            ),
            (holder.clone(), identity.clone(), BTreeSet::new(), phase),
        );
        reducer.table.seats.insert(seat_id.clone(), record);
    }
    Ok(())
}

fn apply_case_entries(
    reducer: &mut WorldReducer,
    raw_entries: Vec<StoredEntry>,
) -> Result<(), ReplayError> {
    let entries: Vec<Entry> = raw_entries
        .into_iter()
        .map(StoredEntry::check)
        .collect::<Result<_, _>>()?;
    let final_specs = collect_final_case_specs(&entries);
    for entry in &entries {
        apply_projected_case_entry(reducer, entry, &final_specs)?;
    }
    Ok(())
}

fn collect_final_case_specs(entries: &[Entry]) -> BTreeMap<CaseId, CasesHash> {
    let mut map = BTreeMap::new();
    for entry in entries {
        if let Fact::CaseOpened { case_id, .. } = entry.fact() {
            map.insert(case_id.clone(), entry.spec_version().clone());
        } else if let Fact::CaseMoved { case_id, to, .. } = entry.fact() {
            map.insert(case_id.clone(), to.clone());
        }
    }
    map
}

fn resolve_spec<'a>(
    artifacts: &'a BTreeMap<CasesHash, CasesSpec>,
    adopted: Option<&AdoptedVersion>,
    entry_spec: &CasesHash,
    case_id: &CaseId,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) -> Option<&'a CasesSpec> {
    artifacts
        .get(entry_spec)
        .or_else(|| final_specs.get(case_id).and_then(|h| artifacts.get(h)))
        .or_else(|| adopted.and_then(|a| artifacts.get(&a.cases)))
}

fn resolve_case_spec<'a>(
    reducer: &'a WorldReducer,
    entry_spec: &CasesHash,
    case_id: &CaseId,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) -> Option<&'a CasesSpec> {
    resolve_spec(
        &reducer.artifacts,
        reducer.adopted(),
        entry_spec,
        case_id,
        final_specs,
    )
}

fn apply_projected_case_entry(
    reducer: &mut WorldReducer,
    entry: &Entry,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) -> Result<(), ReplayError> {
    let seq = entry.seq().map_or(0, Seq::as_u64);
    match entry.fact() {
        Fact::CaseOpened { .. } => return project_open(reducer, entry, seq, final_specs),
        Fact::CaseMoved { .. } => project_move(reducer, entry, final_specs),
        Fact::CaseDataRecorded {
            case_id,
            field,
            mode,
            value,
        } => {
            if let Some(rec) = reducer.table.cases.get_mut(case_id) {
                mutate_case_data(case_id, &mut rec.snapshot.data, field, *mode, value)?;
            }
        }
        Fact::StepTaken { .. } => return project_step(reducer, entry, seq, final_specs),
        Fact::CheckObserved { .. }
        | Fact::CaseWaitRecorded { .. }
        | Fact::CaseWaitCleared { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. } => project_lifecycle(&mut reducer.table, entry),
        Fact::BoundLimitReached { .. } | Fact::BoundResolved { .. } => {
            project_bound(reducer, entry, final_specs);
        }
        Fact::MessageRecorded { .. }
        | Fact::MessageDelivered(_)
        | Fact::MessageWithheld { .. }
        | Fact::MessageRead { .. }
        | Fact::MessageAcked { .. }
        | Fact::AckMissed { .. } => project_message(reducer, entry, entry.at(), final_specs),
        Fact::ChildEnded { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. }
        | Fact::AckMissOpenRefused { .. }
        | Fact::SpecAdopted { .. }
        | Fact::RulesAdopted { .. }
        | Fact::ClockAdvanced { .. }
        | Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::ExtensionObserved(_)
        | Fact::WorkRecorded { .. }
        | Fact::CaseWithdrawn { .. } => {}
    }
    Ok(())
}

fn project_open(
    reducer: &mut WorldReducer,
    entry: &Entry,
    seq: u64,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) -> Result<(), ReplayError> {
    let Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        data,
        ..
    } = entry.fact()
    else {
        return Ok(());
    };
    let spec = resolve_case_spec(reducer, entry.spec_version(), case_id, final_specs);
    let proto = spec.and_then(|s| s.protocols().get(protocol));
    let rules = match (spec, proto) {
        (Some(s), Some(p)) => open_rules(s, p, entry.fact())?,
        _ => OpenRules::UNMARKED,
    };
    let start_state = match proto {
        Some(p) => p.start.clone(),
        None => StateName::new("open").map_err(|e| invalid_checkpoint(e.to_string()))?,
    };
    let snapshot = CaseSnapshot {
        id: case_id.clone(),
        protocol: protocol.clone(),
        spec_version: entry.spec_version().clone(),
        parent: parent.clone(),
        for_role: for_role.clone(),
        scope: scope.clone(),
        state: start_state,
        phase: CasePhase::Open,
        visit: JsonInteger::ONE,
        data: data.clone(),
        cancel_reason: None,
    };
    let bounds = proto.map_or_default(|p| resolve_effective_bounds(p, &snapshot.data));
    let mut rec = CaseRecord::new_open(snapshot, bounds, rules, Vec::new());
    rec.state_entered_order = seq;
    rec.state_entered_at = entry.at();
    rec.state_since = entry.at();
    init_slot_visits(&mut rec, proto);
    if let Some(pid) = parent
        && let Some(prec) = reducer.table.cases.get_mut(pid)
    {
        prec.children.insert(case_id.clone());
    }
    reducer.table.cases.insert(case_id.clone(), rec);
    Ok(())
}

fn init_slot_visits(rec: &mut CaseRecord, proto: Option<&ProtocolSpec>) {
    let Some(p) = proto else {
        return;
    };
    for (slot, states) in &p.slots {
        if states.contains(&rec.snapshot.state) {
            rec.slot_visits.insert(slot.clone(), 1);
        }
    }
}

fn project_move(
    reducer: &mut WorldReducer,
    entry: &Entry,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) {
    let Fact::CaseMoved {
        case_id,
        to,
        upcast,
        ..
    } = entry.fact()
    else {
        return;
    };
    let spec = resolve_spec(
        &reducer.artifacts,
        reducer.adoption.as_ref(),
        to,
        case_id,
        final_specs,
    );
    let Some(rec) = reducer.table.cases.get_mut(case_id) else {
        return;
    };
    rec.snapshot.spec_version = to.clone();
    if let Some(up) = upcast {
        rec.snapshot.data = up.data.clone();
    }
    if let Some(s) = spec
        && let Some(proto) = s.protocols().get(&rec.snapshot.protocol)
    {
        rec.effective_bounds = resolve_effective_bounds(proto, &rec.snapshot.data);
        if rec.rules.version.binds_blind_cases() {
            rec.rules.case_bound_roles = blind_roles(s, &rec.snapshot.protocol);
        }
        for (slot, states) in &proto.slots {
            if states.contains(&rec.snapshot.state) {
                rec.slot_visits.entry(slot.clone()).or_insert(1);
            }
        }
    }
}

fn project_step(
    reducer: &mut WorldReducer,
    entry: &Entry,
    seq: u64,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) -> Result<(), ReplayError> {
    let Fact::StepTaken {
        case_id,
        step,
        from,
        to,
        ..
    } = entry.fact()
    else {
        return Ok(());
    };
    let spec = resolve_spec(
        &reducer.artifacts,
        reducer.adoption.as_ref(),
        entry.spec_version(),
        case_id,
        final_specs,
    );
    let Some(rec) = reducer.table.cases.get_mut(case_id) else {
        return Ok(());
    };
    let proto = spec.and_then(|s| s.protocols().get(&rec.snapshot.protocol));
    if let Some(step_spec) = proto.and_then(|p| find_step_spec(p, step, from, to)) {
        count_projected_step(rec, step_spec, from, to);
    }
    rec.snapshot.state = to.clone();
    rec.snapshot.visit = next_visit(rec.snapshot.visit())?;
    rec.observations.clear();
    rec.state_entered_at = entry.at();
    if from != to {
        rec.state_entered_order = seq;
        rec.state_since = entry.at();
        record_entered_slots(rec, proto, from, to);
    }
    Ok(())
}

fn count_projected_step(
    rec: &mut CaseRecord,
    step_spec: &StepSpec,
    from: &StateName,
    to: &StateName,
) {
    if let Some(key) = step_spec.bound_key() {
        let count = rec.bound_counts.entry(key).or_insert(0);
        *count = count.saturating_add(1);
    }
    let opens_only = step_spec
        .then
        .iter()
        .all(|e| matches!(e, EffectSpec::OpenChild { .. }));
    if from == to && opens_only {
        rec.spent_loops.insert(step_spec.name.clone());
    } else {
        rec.spent_loops.clear();
    }
}

fn record_entered_slots(
    rec: &mut CaseRecord,
    proto: Option<&ProtocolSpec>,
    from: &StateName,
    to: &StateName,
) {
    let Some(p) = proto else {
        return;
    };
    for (slot, states) in &p.slots {
        if !states.contains(from) && states.contains(to) {
            let count = rec.slot_visits.entry(slot.clone()).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
}

fn find_step_spec<'a>(
    proto: &'a ProtocolSpec,
    name: &StepName,
    from: &StateName,
    to: &StateName,
) -> Option<&'a StepSpec> {
    proto
        .steps
        .iter()
        .find(|s| &s.name == name && &s.from == from && &s.to == to)
        .or_else(|| proto.steps.iter().find(|s| &s.name == name))
}

fn project_bound(
    reducer: &mut WorldReducer,
    entry: &Entry,
    _final_specs: &BTreeMap<CaseId, CasesHash>,
) {
    if let Fact::BoundLimitReached {
        case_id,
        bound,
        step,
        limit,
        owner_role,
    } = entry.fact()
    {
        let Some(rec) = reducer.table.cases.get_mut(case_id) else {
            return;
        };
        rec.reached_bounds.insert(bound.clone());
        rec.pending_bound = Some(PendingBound {
            bound: bound.clone(),
            step: step.clone(),
            limit: *limit,
            owner_role: owner_role.clone(),
        });
    } else if let Fact::BoundResolved {
        case_id,
        resolution,
        ..
    } = entry.fact()
        && let Some(rec) = reducer.table.cases.get_mut(case_id)
        && let Some(pb) = rec.pending_bound.take()
        && *resolution == BoundResolutionKind::Hold
    {
        rec.locked_bounds.insert(pb.bound);
    }
}

fn project_lifecycle(table: &mut CaseTable, entry: &Entry) {
    if let Fact::CheckObserved {
        case_id,
        check,
        args,
        ok,
        ..
    } = entry.fact()
    {
        if let Some(rec) = table.cases.get_mut(case_id) {
            rec.observations
                .insert((check.clone(), ExactCheckArgs(args.clone())), *ok);
        }
    } else if let Fact::CaseWaitRecorded {
        case_id,
        by_seat,
        by_role,
        targets,
        reason,
    } = entry.fact()
    {
        if let Some(rec) = table.cases.get_mut(case_id) {
            rec.active_wait = Some(ActiveWait {
                by_seat: by_seat.clone(),
                by_role: by_role.clone(),
                targets: targets.clone(),
                reason: reason.clone(),
            });
        }
    } else if let Fact::CaseWaitCleared { case_id, .. } = entry.fact() {
        if let Some(rec) = table.cases.get_mut(case_id) {
            rec.active_wait = None;
        }
    } else {
        project_close_or_action(table, entry);
    }
}

fn project_close_or_action(table: &mut CaseTable, entry: &Entry) {
    if let Fact::CaseClosed { case_id, state } = entry.fact() {
        if let Some(rec) = table.cases.get_mut(case_id) {
            rec.snapshot.phase = CasePhase::Closed;
            rec.snapshot.state = state.clone();
            rec.active_wait = None;
        }
    } else if let Fact::CaseCancelled { case_id, reason } = entry.fact() {
        if let Some(rec) = table.cases.get_mut(case_id) {
            rec.snapshot.phase = CasePhase::Cancelled;
            rec.snapshot.cancel_reason = Some(reason.as_str().to_owned());
            rec.active_wait = None;
        }
    } else if let Fact::ActionRequested {
        case_id,
        step,
        action,
        args,
    } = entry.fact()
    {
        table.pending_actions.insert(
            entry.id().clone(),
            PendingAction::new(
                case_id.clone(),
                entry.id().clone(),
                step.clone(),
                action.clone(),
                args.clone(),
            ),
        );
    } else if let Fact::ActionCompleted { request, .. } = entry.fact() {
        table.pending_actions.remove(request);
    }
}

fn project_message(
    reducer: &mut WorldReducer,
    entry: &Entry,
    at: TimestampMs,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) {
    if let Fact::MessageRecorded { .. } = entry.fact() {
        project_message_recorded(reducer, entry, at, final_specs);
    } else if let Fact::MessageDelivered(d) = entry.fact() {
        if let Some(rec) = reducer.table.cases.get_mut(d.case_id())
            && let Some(msg) = rec.messages.iter_mut().find(|m| &m.fact_id == d.message())
        {
            msg.withheld_seats.remove(d.seat_id());
            msg.delivered_seats.insert(d.seat_id().clone());
            if msg.ack_status == AckStatus::Withheld {
                msg.ack_status = AckStatus::Open;
                msg.deadline_base_at = at;
            }
        }
        reducer.table.sync_open_acks(d.case_id());
    } else if let Fact::MessageWithheld { .. } = entry.fact() {
        project_message_withheld(&mut reducer.table, entry.fact());
    } else {
        project_message_receipt(reducer, entry, at, final_specs);
    }
}

fn project_message_recorded(
    reducer: &mut WorldReducer,
    entry: &Entry,
    at: TimestampMs,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) {
    let Fact::MessageRecorded {
        case_id,
        origin,
        from_role,
        to_role,
        message_kind,
        rendered,
        ..
    } = entry.fact()
    else {
        return;
    };
    let spec = resolve_spec(
        &reducer.artifacts,
        reducer.adoption.as_ref(),
        entry.spec_version(),
        case_id,
        final_specs,
    );
    let Some(rec) = reducer.table.cases.get_mut(case_id) else {
        return;
    };
    let send_origin = to_send_origin(origin, from_role.as_ref(), to_role);
    let ack_status = spec.map_or(AckStatus::None, |s| {
        match s.effective_ack(&rec.snapshot.protocol, message_kind) {
            AckDecl::None => AckStatus::None,
            AckDecl::Read { .. } | AckDecl::Answer { .. } => AckStatus::Open,
        }
    });
    rec.messages.push(RecordedMessage {
        fact_id: entry.id().clone(),
        to_role: to_role.clone(),
        message_kind: message_kind.clone(),
        rendered: rendered.clone(),
        origin: send_origin,
        delivered_seats: BTreeSet::new(),
        withheld_seats: BTreeSet::new(),
        read_seats: BTreeSet::new(),
        withheld_from: BTreeSet::new(),
        current_attempt: Attempt::FIRST,
        deadline_base_at: at,
        ack_status,
    });
    reducer.table.sync_open_acks(case_id);
}

fn to_send_origin(
    origin: &MessageOrigin,
    from_role: Option<&RoleName>,
    to_role: &RoleName,
) -> SendOrigin {
    match origin {
        MessageOrigin::StepEffect { step } => SendOrigin::Step { step: step.clone() },
        MessageOrigin::DirectSeat { from_seat } => SendOrigin::Seat {
            seat: from_seat.clone(),
            role: from_role.cloned().unwrap_or_else(|| to_role.clone()),
        },
        MessageOrigin::System => SendOrigin::System,
    }
}

fn project_message_withheld(table: &mut CaseTable, fact: &Fact) {
    let Fact::MessageWithheld {
        case_id,
        message,
        seat_id,
        ..
    } = fact
    else {
        return;
    };
    if let Some(rec) = table.cases.get_mut(case_id)
        && let Some(msg) = rec.messages.iter_mut().find(|m| &m.fact_id == message)
    {
        msg.withheld_from.insert(seat_id.clone());
        msg.withheld_seats.insert(seat_id.clone());
        let settles = matches!(
            rec.rules.version.delivery_rule(),
            DeliveryRule::Tracked(TrackedRule {
                withheld_owes_no_receipt: true,
                ..
            })
        );
        if settles && msg.ack_status == AckStatus::Open && msg.delivered_seats.is_empty() {
            msg.ack_status = AckStatus::Withheld;
        }
    }
    table.sync_open_acks(case_id);
}

fn project_message_receipt(
    reducer: &mut WorldReducer,
    entry: &Entry,
    at: TimestampMs,
    final_specs: &BTreeMap<CaseId, CasesHash>,
) {
    if let Fact::MessageRead {
        case_id,
        message,
        seat_id,
    } = entry.fact()
    {
        let spec = resolve_spec(
            &reducer.artifacts,
            reducer.adoption.as_ref(),
            entry.spec_version(),
            case_id,
            final_specs,
        );
        if let Some(rec) = reducer.table.cases.get_mut(case_id)
            && let Some(msg) = rec.messages.iter_mut().find(|m| &m.fact_id == message)
        {
            msg.read_seats.insert(seat_id.clone());
            let is_read_ack = spec.is_some_and(|s| {
                matches!(
                    s.effective_ack(&rec.snapshot.protocol, &msg.message_kind),
                    AckDecl::Read { .. }
                )
            });
            if is_read_ack && msg.ack_status == AckStatus::Open {
                msg.ack_status = AckStatus::Met;
            }
        }
        reducer.table.sync_open_acks(case_id);
        return;
    }
    project_ack_settlement(&mut reducer.table, entry.fact(), at);
}

fn project_ack_settlement(table: &mut CaseTable, fact: &Fact, at: TimestampMs) {
    if let Fact::MessageAcked {
        case_id, message, ..
    } = fact
    {
        if let Some(rec) = table.cases.get_mut(case_id)
            && let Some(msg) = rec.messages.iter_mut().find(|m| &m.fact_id == message)
        {
            msg.ack_status = AckStatus::Met;
        }
        table.sync_open_acks(case_id);
    } else if let Fact::AckMissed {
        case_id,
        message,
        attempt,
        action,
    } = fact
    {
        if let Some(rec) = table.cases.get_mut(case_id)
            && let Some(msg) = rec.messages.iter_mut().find(|m| &m.fact_id == message)
        {
            msg.deadline_base_at = at;
            if *action == MissActionKind::Redeliver
                && let Some(next) = attempt.next()
            {
                msg.current_attempt = next;
            } else {
                msg.ack_status = AckStatus::Exhausted;
            }
        }
        table.sync_open_acks(case_id);
    }
}

fn attach_child_links(
    table: &mut CaseTable,
    links: &[(String, String)],
) -> Result<(), ReplayError> {
    for (parent_raw, child_raw) in links {
        let parent = CaseId::new(parent_raw).map_err(map_err)?;
        let child = CaseId::new(child_raw).map_err(map_err)?;
        if let Some(prec) = table.cases.get_mut(&parent) {
            prec.children.insert(child);
        }
    }
    Ok(())
}

type CaseParentMap = BTreeMap<CaseId, (ProtocolName, Option<CaseId>)>;

fn rebuild_lineages(table: &mut CaseTable) {
    let meta: CaseParentMap = table
        .cases
        .iter()
        .map(|(cid, rec)| {
            (
                cid.clone(),
                (rec.snapshot.protocol.clone(), rec.snapshot.parent.clone()),
            )
        })
        .collect();
    let max_hops = meta.len();
    for (cid, rec) in &mut table.cases {
        let mut lineage = Vec::new();
        let mut cur = Some(cid);
        let mut hops = 0_usize;
        while let Some(id) = cur {
            let Some((proto, parent)) = meta.get(id) else {
                break;
            };
            lineage.push((proto.clone(), id.clone()));
            hops = hops.saturating_add(1);
            if hops > max_hops {
                break;
            }
            cur = parent.as_ref();
        }
        rec.lineage = lineage;
    }
}
