use super::answer::{AdmittedAnswer, check_answer};
use super::delivery::{AckStatus, RecordedMessage, checked_hook_verdict, queue_message_deliveries};
use super::effects::{ChildOpenPolicy, ChildOpenTarget, PendingEffect, resolve_miss_open};
use super::engine_errors::EngineError;
use super::engine_ops::check_receipt_case_and_seat;
use super::engine_stager::{StagedBatch, Stager};
use super::queries::ack_debt;
use super::read::ReadScope;
use super::table_apply::proto_for;
use super::{CasePhase, CaseSnapshot, CaseTable, ReplayError};
use crate::protocol::{
    AckDecl, Attempt, CaseId, CasesHash, CasesSpec, DataMap, DurationMs, ExactJson, FactId,
    JsonInteger, MessageField, MissAction, MissArg, MissPolicy, NamespacedName, NonEmptyString,
    ProtocolSpec, ValidatorRegistry,
};
use crate::seat::SeatId;
use crate::trail::{
    Entry, ExtensionObservation, ExtensionPoint, Fact, MissActionKind, OpenOrigin, Provenance,
    StoreError,
};
use crate::world::{GateError, SendGate, SendInput, SendVerdict, TimestampMs};
use std::collections::{BTreeMap, VecDeque};

type Artifacts = BTreeMap<CasesHash, CasesSpec>;

pub(super) fn unjustified(fact: &Fact, reason: &str) -> ReplayError {
    ReplayError::UnjustifiedAckFact {
        kind: fact.kind_str().to_owned(),
        reason: reason.to_owned(),
    }
}

fn ack_of<'a>(
    artifacts: &'a Artifacts,
    snap: &CaseSnapshot,
    msg: &RecordedMessage,
) -> Option<&'a AckDecl> {
    let spec = artifacts.get(snap.spec_version())?;
    Some(spec.effective_ack(snap.protocol(), &msg.message_kind))
}

const fn deadline_policy(ack: &AckDecl) -> Option<(&DurationMs, &MissPolicy)> {
    match ack {
        AckDecl::Read { within, on_miss }
        | AckDecl::Answer {
            within, on_miss, ..
        } => Some((within, on_miss)),
        AckDecl::None => None,
    }
}

const fn kind_of(action: &MissAction) -> MissActionKind {
    match action {
        MissAction::Redeliver => MissActionKind::Redeliver,
        MissAction::Open { .. } => MissActionKind::Open,
    }
}

fn due_action<'a>(
    ack: &'a AckDecl,
    msg: &RecordedMessage,
    at: TimestampMs,
) -> Option<&'a MissAction> {
    let (deadline, action) = ack_deadline(ack, msg)?;
    (msg.ack_status == AckStatus::Open && deadline < at).then_some(action)
}

pub(super) fn ack_deadline<'a>(
    ack: &'a AckDecl,
    msg: &RecordedMessage,
) -> Option<(TimestampMs, &'a MissAction)> {
    let (within, on_miss) = deadline_policy(ack)?;
    let action = on_miss.action_for(msg.current_attempt)?;
    let deadline = msg.deadline_base_at.checked_add_ms(within.get()).ok()?;
    Some((deadline, action))
}

pub(super) fn due_misses(artifacts: &Artifacts, table: &CaseTable, at: TimestampMs) -> Vec<Fact> {
    let mut due = Vec::new();
    let open = table
        .open_acks
        .iter()
        .filter_map(|id| Some((id, table.cases.get(id)?)));
    for (case_id, rec) in open {
        for msg in &rec.messages {
            let action = ack_of(artifacts, &rec.snapshot, msg).and_then(|a| due_action(a, msg, at));
            due.extend(action.map(|action| Fact::AckMissed {
                case_id: case_id.clone(),
                message: msg.fact_id.clone(),
                attempt: msg.current_attempt,
                action: kind_of(action),
            }));
        }
    }
    due
}

fn resolve_miss_open_data(
    msg: &RecordedMessage,
    case_id: &CaseId,
    data_map: &BTreeMap<String, MissArg>,
) -> DataMap {
    let text = |value: &str| ExactJson::String(value.to_owned());
    let resolve = |arg: &MissArg| match arg {
        MissArg::Literal(value) => value.clone(),
        MissArg::Message(MessageField::Id) => text(msg.fact_id.as_str()),
        MissArg::Message(MessageField::Kind) => text(msg.message_kind.as_str()),
        MissArg::Message(MessageField::ToRole) => text(msg.to_role.as_str()),
        MissArg::Message(MessageField::Case) => text(case_id.as_str()),
    };
    data_map
        .iter()
        .map(|(field, arg)| (field.clone(), resolve(arg)))
        .collect()
}

fn attachment_parent<'a>(
    table: &CaseTable,
    artifacts: &'a Artifacts,
    parent: &CaseId,
) -> Option<(&'a CasesSpec, &'a ProtocolSpec)> {
    table.cases.get(parent).and_then(|rec| {
        let parent_spec = artifacts.get(rec.snapshot.spec_version())?;
        let proto = parent_spec.protocols().get(rec.snapshot.protocol())?;
        Some((parent_spec, proto))
    })
}

fn miss_open_effect(
    (table, artifacts): (&CaseTable, &Artifacts),
    (case_id, msg, attempt): (&CaseId, &RecordedMessage, Attempt),
    action: &MissAction,
    (spec, validators, policy): (&CasesSpec, &ValidatorRegistry, ChildOpenPolicy<'_>),
) -> Result<Option<PendingEffect>, ReplayError> {
    let MissAction::Open {
        protocol,
        for_role,
        data_map,
    } = action
    else {
        return Ok(None);
    };
    let _ = proto_for(spec, protocol)?;
    let data = resolve_miss_open_data(msg, case_id, data_map);
    let parent = nearest_open(table, case_id);
    let attachment = attachment_parent(table, artifacts, &parent);
    let attach_spec = attachment.map(|(attach_spec, _)| attach_spec);
    let target = ChildOpenTarget {
        parent: attachment,
        protocol,
        for_role,
        scope_field: None,
    };
    let (case_id, message) = (case_id.clone(), msg.fact_id.clone());
    match resolve_miss_open(
        &target,
        data,
        &table.cases,
        (spec, attach_spec, validators),
        policy,
    ) {
        Ok((spec_version, data, _)) => Ok(Some(PendingEffect::OpenForMiss {
            spec_version,
            case_id,
            message,
            attempt,
            parent,
            protocol: protocol.clone(),
            for_role: for_role.clone(),
            data,
        })),
        Err(problem) => {
            let (code, problem) = problem.refusal();
            Ok(Some(PendingEffect::MissOpenRefused {
                case_id,
                message,
                attempt,
                code: NonEmptyString::fallback_non_empty(code, "OPEN_REFUSED"),
                problems: vec![NonEmptyString::fallback_non_empty(&problem, code)],
            }))
        }
    }
}

fn nearest_open(table: &CaseTable, from: &CaseId) -> CaseId {
    let mut at = table.cases.get(from);
    while let Some(rec) = at {
        if rec.snapshot.phase == CasePhase::Open {
            return rec.snapshot.id.clone();
        }
        at = (rec.snapshot.parent.as_ref()).and_then(|pid| table.cases.get(pid));
    }
    from.clone()
}

struct MissPlan {
    next: Attempt,
    open: Option<PendingEffect>,
    exhausted: bool,
}

fn plan_miss(
    table: &CaseTable,
    artifacts: &Artifacts,
    seams: (&CasesSpec, &ValidatorRegistry, ChildOpenPolicy<'_>),
    at: TimestampMs,
    fact: &Fact,
) -> Result<MissPlan, ReplayError> {
    let Fact::AckMissed {
        case_id,
        message,
        attempt,
        action,
    } = fact
    else {
        return Err(unjustified(fact, "not a miss"));
    };
    let refuse = |reason: &str| unjustified(fact, reason);
    let rec = (table.cases.get(case_id)).ok_or_else(|| refuse("unknown case"))?;
    let msg = (rec.messages.iter().find(|m| &m.fact_id == message))
        .ok_or_else(|| refuse("unknown message"))?;
    let ack = ack_of(artifacts, &rec.snapshot, msg);
    let due = ack.and_then(|ack| due_action(ack, msg, at));
    let justified = msg.current_attempt == *attempt && due.map(kind_of) == Some(*action);
    let next = (attempt.next().filter(|_| justified))
        .ok_or_else(|| refuse("the miss is not due or already ran"))?;
    let open = match due {
        Some(action) => {
            miss_open_effect((table, artifacts), (case_id, msg, *attempt), action, seams)?
        }
        None => None,
    };
    let last = ack.and_then(deadline_policy);
    Ok(MissPlan {
        next,
        open,
        exhausted: last.is_some_and(|(_, policy)| policy.action_for(next).is_none()),
    })
}

pub(super) fn apply_ack_missed(
    table: &mut CaseTable,
    artifacts: &Artifacts,
    seams: (&CasesSpec, &ValidatorRegistry, ChildOpenPolicy<'_>),
    at: TimestampMs,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::AckMissed {
        case_id, message, ..
    } = fact
    else {
        return Ok(());
    };
    let plan = plan_miss(table, artifacts, seams, at, fact)?;
    let refuse = |reason: &str| unjustified(fact, reason);
    let rec = (table.cases.get_mut(case_id)).ok_or_else(|| refuse("unknown case"))?;
    let msg = (rec.messages.iter_mut().find(|m| &m.fact_id == message))
        .ok_or_else(|| refuse("unknown message"))?;
    (msg.deadline_base_at, msg.current_attempt) = (at, plan.next);
    if let Some(effect) = plan.open {
        if plan.exhausted {
            msg.ack_status = AckStatus::Exhausted;
        }
        table.sync_open_acks(case_id);
        table.pending_effects.push_back(effect);
        return Ok(());
    }
    msg.withheld_seats.clear();
    let to_role = msg.to_role.clone();
    queue_message_deliveries(table, (case_id, message), &to_role, plan.next);
    Ok(())
}

pub(super) struct RecordedSendGate {
    hook: NamespacedName,
    recorded: VecDeque<ExtensionObservation>,
}

impl RecordedSendGate {
    pub(super) fn from_batch(batch: &[Entry], hook: NamespacedName) -> Self {
        let recorded = batch.iter().filter_map(|entry| {
            let Fact::ExtensionObserved(obs) = entry.fact() else {
                return None;
            };
            matches!(obs.point(), ExtensionPoint::Hook(_)).then(|| obs.clone())
        });
        Self {
            hook,
            recorded: recorded.collect(),
        }
    }
}

impl SendGate for RecordedSendGate {
    fn decide(
        &mut self,
        input: &SendInput,
        _read: &ReadScope<'_>,
    ) -> Result<SendVerdict, GateError> {
        let failed = |message: String| GateError::Failed { message };
        let obs = (self.recorded.pop_front())
            .ok_or_else(|| failed(String::from("no recorded hook observation left to consume")))?;
        checked_hook_verdict(&self.hook, &obs, input).map_err(|err| failed(err.to_string()))
    }
}

pub(super) fn open_clock_batch(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
) -> Result<(), EngineError> {
    let at_ms = JsonInteger::from_i64(staged.at.as_i64()).ok_or_else(|| {
        EngineError::Store(StoreError::Backend {
            message: String::from("the clock is outside the integer range"),
        })
    })?;
    let entry = writer.entry_for(
        staged,
        Provenance::engine("clock"),
        Fact::ClockAdvanced { at_ms },
    );
    staged.entries.push(entry);
    open_batch(writer, staged)
}

pub(super) fn open_batch(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
) -> Result<(), EngineError> {
    if super::ordering::expire(&mut staged.table, staged.at) {
        staged
            .table
            .batch_touched
            .extend(super::needs::open_slot_waiters(
                writer.artifacts,
                &staged.table,
            ));
    }
    for miss in due_misses(writer.artifacts, &staged.table, staged.at) {
        writer.stage_with(staged, Provenance::engine("ack-missed"), miss)?;
        writer.drain_pending_effects(staged)?;
        writer.drain_pending_deliveries(staged)?;
    }
    Ok(())
}

pub(super) fn stage_record_read(
    writer: &Stager<'_>,
    staged: &mut StagedBatch,
    read: &Fact,
) -> Result<(), EngineError> {
    let Fact::MessageRead {
        case_id,
        message,
        seat_id,
    } = read
    else {
        return Ok(());
    };
    let (rec, eligible) = check_receipt_case_and_seat(&staged.table, case_id, seat_id)?;
    let message_id = || message.as_str().to_owned();
    let msg = (rec.messages.iter().find(|m| &m.fact_id == message)).ok_or_else(|| {
        EngineError::DebtNotOpen {
            message: message_id(),
        }
    })?;
    if eligible.role() != &msg.to_role {
        let guide = writer
            .artifacts
            .get(rec.snapshot.spec_version())
            .and_then(|s| super::refusal::role_guide(s, &msg.to_role));
        return Err(EngineError::WrongRole {
            role: eligible.role().as_str().to_owned(),
            guide,
        });
    }
    if !msg.delivered_seats.contains(seat_id) {
        return Err(EngineError::MessageNotDelivered {
            seat_id: seat_id.as_str().to_owned(),
            message: message_id(),
        });
    }
    let entry = writer.entry_for(staged, Provenance::engine("read"), read.clone());
    staged.entries.push(entry);
    record_message_read(
        writer.artifacts,
        &mut staged.table,
        (case_id, message),
        seat_id,
    );
    record_receipt_activity(&mut staged.table, case_id, seat_id, staged.at);
    Ok(())
}

pub(super) fn record_message_read(
    artifacts: &Artifacts,
    table: &mut CaseTable,
    target @ (case_id, message): (&CaseId, &FactId),
    seat_id: &SeatId,
) {
    mark_read(table, target, seat_id);
    if let Some(rec) = table.cases.get(case_id)
        && let Some(m) = rec.messages.iter().find(|m| &m.fact_id == message)
        && m.ack_status == AckStatus::Open
        && matches!(
            ack_of(artifacts, &rec.snapshot, m),
            Some(AckDecl::Read { .. })
        )
    {
        mark_met(table, case_id, message);
    }
}

fn mark_read(table: &mut CaseTable, (case_id, message): (&CaseId, &FactId), seat_id: &SeatId) {
    let rec = table.cases.get_mut(case_id);
    if let Some(msg) = rec.and_then(|rec| rec.messages.iter_mut().find(|m| &m.fact_id == message)) {
        msg.read_seats.insert(seat_id.clone());
    }
}

pub(super) fn mark_met(table: &mut CaseTable, case_id: &CaseId, message: &FactId) {
    let rec = table.cases.get_mut(case_id);
    if let Some(msg) = rec.and_then(|rec| rec.messages.iter_mut().find(|m| &m.fact_id == message)) {
        msg.ack_status = AckStatus::Met;
    }
    table.sync_open_acks(case_id);
}

pub(super) fn admit_message_ack<'t>(
    (artifacts, validators): (&Artifacts, &ValidatorRegistry),
    table: &'t CaseTable,
    (case_id, message, seat_id): (&CaseId, &FactId, &SeatId),
    payload: &DataMap,
) -> Result<(AdmittedAnswer, &'t RecordedMessage), EngineError> {
    let (rec, eligible) = check_receipt_case_and_seat(table, case_id, seat_id)?;
    let not_open = || EngineError::DebtNotOpen {
        message: message.as_str().to_owned(),
    };
    let msg = (rec.messages.iter().find(|m| &m.fact_id == message)).ok_or_else(not_open)?;
    let (spec, debt) = ack_debt(artifacts, rec, msg).ok_or_else(not_open)?;
    let admitted = check_answer(spec, &debt, payload.clone(), validators).map_err(|problems| {
        let guide = super::refusal::answer_shape_guide(spec, &debt, payload, None);
        EngineError::InvalidAnswerShape {
            problems: Box::new(problems),
            guide,
        }
    })?;
    if eligible.role() != &msg.to_role {
        return Err(EngineError::WrongRole {
            role: eligible.role().as_str().to_owned(),
            guide: super::refusal::role_guide(spec, &msg.to_role),
        });
    }
    Ok((admitted, msg))
}

pub(super) fn stage_message_ack(
    writer: &Stager<'_>,
    staged: &mut StagedBatch,
    target: (&CaseId, &FactId, &SeatId),
    payload: &DataMap,
) -> Result<(), EngineError> {
    let (case_id, message, seat_id) = target;
    let seams = (writer.artifacts, writer.validators);
    let (admitted, msg) = admit_message_ack(seams, &staged.table, target, payload)?;
    if !msg.delivered_seats.contains(seat_id) {
        return Err(EngineError::MessageNotDelivered {
            seat_id: seat_id.as_str().to_owned(),
            message: message.as_str().to_owned(),
        });
    }
    let acked = Fact::MessageAcked {
        case_id: case_id.clone(),
        message: message.clone(),
        seat_id: seat_id.clone(),
        role: admitted.role().clone(),
        payload: payload.clone(),
    };
    let entry = writer.entry_for(staged, Provenance::engine("ack"), acked);
    staged.entries.push(entry);
    mark_met(&mut staged.table, case_id, message);
    record_receipt_activity(&mut staged.table, case_id, seat_id, staged.at);
    Ok(())
}

fn record_receipt_activity(t: &mut CaseTable, c: &CaseId, s: &SeatId, at: TimestampMs) {
    if let Some(r) = t.cases.get_mut(c) {
        r.last_activity_at = at;
    }
    let xs = t.seat_acts.entry(s.clone()).or_default();
    xs.push((at, c.clone()));
}

pub(super) fn verify_miss_open(
    table: &mut CaseTable,
    spec: &CasesSpec,
    proto: &ProtocolSpec,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::CaseOpened {
        protocol,
        parent,
        for_role,
        scope,
        links_bounds,
        tracks_delivery,
        origin: OpenOrigin::AckMissed { message, attempt },
        data,
        ..
    } = fact
    else {
        return Ok(());
    };
    let refuse = || unjustified(fact, "does not match the pending miss open");
    let Some(PendingEffect::OpenForMiss {
        spec_version: owed_spec,
        message: owed_message,
        attempt: owed_attempt,
        parent: owed_parent,
        protocol: owed_protocol,
        for_role: owed_role,
        data: owed_data,
        ..
    }) = table.pending_effects.pop_front()
    else {
        return Err(refuse());
    };
    let same = (
        &owed_spec,
        &owed_message,
        owed_attempt,
        &owed_protocol,
        &owed_data,
    ) == (spec.cases_hash(), message, *attempt, protocol, data);
    let shape = parent.as_ref().is_none_or(|p| *p == owed_parent)
        && scope.is_none()
        && *tracks_delivery
        && *links_bounds == proto.links_bounds()
        && for_role.as_ref() == Some(&owed_role);
    if same && shape { Ok(()) } else { Err(refuse()) }
}

pub(super) fn apply_miss_open_refused(
    table: &mut CaseTable,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::AckMissOpenRefused {
        case_id,
        message,
        attempt,
        code,
        problems,
    } = fact
    else {
        return Ok(());
    };
    let owed = PendingEffect::MissOpenRefused {
        case_id: case_id.clone(),
        message: message.clone(),
        attempt: *attempt,
        code: code.clone(),
        problems: problems.clone(),
    };
    if table.pending_effects.front() != Some(&owed) {
        return Err(unjustified(
            fact,
            "does not match the pending miss open refusal",
        ));
    }
    table.pending_effects.pop_front();
    Ok(())
}

pub(super) fn prefix_error(staged: &StagedBatch, batch: &[Entry]) -> Option<ReplayError> {
    let batch_id = staged.batch_id.as_str().to_owned();
    let (_, produced) = (staged.entries.iter().enumerate())
        .find(|(idx, produced)| batch.get(*idx).map(Entry::fact) != Some(produced.fact()))?;
    let fact = produced.fact();
    Some(if matches!(fact, Fact::AckMissed { .. }) {
        ReplayError::MissingDueMiss { batch_id }
    } else if matches!(fact, Fact::ClockAdvanced { .. }) {
        unjustified(fact, "at_ms is not the time of its batch")
    } else {
        ReplayError::MissingMissEffect { batch_id }
    })
}
