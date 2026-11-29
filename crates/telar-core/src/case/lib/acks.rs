use super::delivery::{AckStatus, RecordedMessage, queue_message_deliveries};
use super::engine::{EngineError, HookGate, StagedBatch, Stager};
use super::engine_ops::check_receipt_case_and_seat;
use super::{CaseSnapshot, CaseTable, ReplayError, WorldReducer, recorded_answers};
use crate::protocol::{
    AckDecl, CasesHash, CasesSpec, JsonInteger, MissAction, NamespacedName, ValidatorRegistry,
};
use crate::trail::{
    Entry, ExtensionObservation, ExtensionPoint, Fact, InputDigest, MissActionKind, Provenance,
    StoreError,
};
use crate::world::{CheckEvaluator, GateError, SendGate, SendInput, SendVerdict, TimestampMs};
use std::collections::{BTreeMap, VecDeque};

type Artifacts = BTreeMap<CasesHash, CasesSpec>;

fn unjustified(fact: &Fact, reason: &str) -> ReplayError {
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

fn due_action(ack: &AckDecl, msg: &RecordedMessage, at: TimestampMs) -> Option<MissActionKind> {
    let (AckDecl::Read { within, on_miss }
    | AckDecl::Answer {
        within, on_miss, ..
    }) = ack
    else {
        return None;
    };
    let action = on_miss.action_for(msg.current_attempt)?;
    let deadline = msg.deadline_base_at.checked_add_ms(within.get()).ok()?;
    (msg.ack_status == AckStatus::Open && deadline < at).then_some(match action {
        MissAction::Redeliver => MissActionKind::Redeliver,
        MissAction::Open { .. } => MissActionKind::Open,
    })
}

fn due_misses(artifacts: &Artifacts, table: &CaseTable, at: TimestampMs) -> Vec<Fact> {
    let mut due = Vec::new();
    for (case_id, rec) in &table.cases {
        for msg in &rec.messages {
            let action = ack_of(artifacts, &rec.snapshot, msg).and_then(|a| due_action(a, msg, at));
            due.extend(action.map(|action| Fact::AckMissed {
                case_id: case_id.clone(),
                message: msg.fact_id.clone(),
                attempt: msg.current_attempt,
                action,
            }));
        }
    }
    due
}

pub(super) fn apply_ack_missed(
    table: &mut CaseTable,
    artifacts: &Artifacts,
    at: TimestampMs,
    fact: &Fact,
) -> Result<(), ReplayError> {
    let Fact::AckMissed {
        case_id,
        message,
        attempt,
        action,
    } = fact
    else {
        return Ok(());
    };
    let refuse = |reason: &str| unjustified(fact, reason);
    let rec = table
        .cases
        .get_mut(case_id)
        .ok_or_else(|| refuse("unknown case"))?;
    let msg = (rec.messages.iter_mut().find(|m| &m.fact_id == message))
        .ok_or_else(|| refuse("unknown message"))?;
    let due = ack_of(artifacts, &rec.snapshot, msg).and_then(|ack| due_action(ack, msg, at));
    let justified = msg.current_attempt == *attempt && due == Some(*action);
    let next = (attempt
        .next()
        .filter(|_| justified && *action == MissActionKind::Redeliver))
    .ok_or_else(|| refuse("the miss is not due, already ran or is not a redelivery"))?;
    (msg.deadline_base_at, msg.current_attempt) = (at, next);
    msg.withheld_seats.clear();
    let to_role = msg.to_role.clone();
    let scope = rec.snapshot.scope().map(ToOwned::to_owned);
    queue_message_deliveries(
        table,
        (case_id, message),
        (&to_role, scope.as_deref()),
        next,
    );
    Ok(())
}

pub(super) struct RecordedSendGate(VecDeque<(InputDigest, SendVerdict)>);

impl RecordedSendGate {
    pub(super) fn from_batch(batch: &[Entry], hook: &NamespacedName) -> Result<Self, ReplayError> {
        let queue = recorded_hooks(batch).map(|(name, obs)| {
            recorded_verdict(name, obs, hook).map(|verdict| (obs.input_digest().clone(), verdict))
        });
        Ok(Self(queue.collect::<Result<_, _>>()?))
    }
}

impl SendGate for RecordedSendGate {
    fn decide(&mut self, input: &SendInput) -> Result<SendVerdict, GateError> {
        let failed = |message: String| GateError::Failed { message };
        let digest = InputDigest::from_hook_args(&input.to_hook_args())
            .map_err(|err| failed(err.to_string()))?;
        let (recorded, verdict) = (self.0.pop_front())
            .ok_or_else(|| failed(String::from("no recorded hook observation left to consume")))?;
        (recorded == digest).then_some(verdict).ok_or_else(|| {
            failed(String::from(
                "hook input digest differs from the recorded one",
            ))
        })
    }
}

fn recorded_hooks(
    batch: &[Entry],
) -> impl Iterator<Item = (&NamespacedName, &ExtensionObservation)> {
    batch.iter().filter_map(|entry| {
        let Fact::ExtensionObserved(obs) = entry.fact() else {
            return None;
        };
        let ExtensionPoint::Hook(name) = obs.point() else {
            return None;
        };
        Some((name, obs))
    })
}

fn recorded_verdict(
    name: &NamespacedName,
    obs: &ExtensionObservation,
    hook: &NamespacedName,
) -> Result<SendVerdict, ReplayError> {
    let invalid = |reason: String| ReplayError::InvalidDelivery {
        case_id: String::new(),
        reason,
    };
    if name != hook {
        return Err(invalid(format!(
            "unexpected send hook observation for {name}"
        )));
    }
    let wire = (obs.extensions().and_then(|ext| ext.entries().get(hook)))
        .ok_or_else(|| invalid(format!("hook observation missing verdict for {hook}")))?;
    SendVerdict::from_wire_value(wire).map_err(|err| invalid(err.to_string()))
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
    for miss in due_misses(writer.artifacts, &staged.table, staged.at) {
        writer.stage_with(staged, Provenance::engine("ack-missed"), miss)?;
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
        return Err(EngineError::WrongRole {
            role: eligible.role().as_str().to_owned(),
        });
    }
    if !msg.delivered_seats.contains(seat_id) {
        return Err(EngineError::MessageNotDelivered {
            seat_id: seat_id.as_str().to_owned(),
            message: message_id(),
        });
    }
    let ack = ack_of(writer.artifacts, &rec.snapshot, msg);
    let met = matches!(ack, Some(AckDecl::Read { .. }));
    let entry = writer.entry_for(staged, Provenance::engine("read"), read.clone());
    staged.entries.push(entry);
    if met
        && let Some(msg) = (staged.table.cases.get_mut(case_id))
            .and_then(|rec| rec.messages.iter_mut().find(|m| &m.fact_id == message))
    {
        msg.ack_status = AckStatus::Met;
    }
    Ok(())
}

fn batch_error(staged: &StagedBatch, batch: &[Entry]) -> Option<ReplayError> {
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

fn restage(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    batch: &[Entry],
) -> Result<(), ReplayError> {
    let clock = matches!(
        batch.first().map(Entry::fact),
        Some(Fact::ClockAdvanced { .. })
    );
    let opened = if clock {
        open_clock_batch(writer, staged)
    } else {
        open_batch(writer, staged)
    };
    if let Some(err) = batch_error(staged, batch) {
        return Err(err);
    }
    let kind = if clock {
        "clock-advanced"
    } else {
        "ack-missed"
    };
    opened.map_err(|err| refused(err, kind))?;
    let read = batch.get(staged.entries.len()).map(Entry::fact);
    let read = read.filter(|fact| !clock && matches!(fact, Fact::MessageRead { .. }));
    if let Some(fact) = read {
        stage_record_read(writer, staged, fact).map_err(|err| refused(err, "message-read"))?;
    }
    if (clock || read.is_some()) && batch.len() > staged.entries.len() {
        return Err(ReplayError::UnjustifiedAckFact {
            kind: String::from("clock-advanced"),
            reason: String::from("a clock or read batch ends with its misses and read"),
        });
    }
    Ok(())
}

fn recorded_gate(spec: &CasesSpec, batch: &[Entry]) -> Result<Option<HookGate>, ReplayError> {
    let Some(hook) = spec.hooks().send.clone() else {
        return Ok(None);
    };
    let gate = Box::new(RecordedSendGate::from_batch(batch, &hook)?);
    Ok(Some(HookGate { hook, gate }))
}

type Restaged = Option<(CaseTable, usize)>;

pub(super) fn restage_batch(
    reducer: &WorldReducer,
    batch: &[Entry],
    (validators, plugins): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<Restaged, ReplayError> {
    let Some(first) = batch.first() else {
        return Ok(None);
    };
    let (artifacts, table) = (reducer.artifacts(), reducer.table());
    let opens = matches!(
        first.fact(),
        Fact::ClockAdvanced { .. } | Fact::MessageRead { .. }
    );
    if !opens && due_misses(artifacts, table, first.at()).is_empty() {
        return Ok(None);
    }
    let Some(spec) = artifacts.get(first.spec_version()) else {
        return Ok(None);
    };
    let mut gate = recorded_gate(spec, batch)?;
    let mut staged = StagedBatch {
        batch_id: first.batch_id().clone(),
        at: first.at(),
        next_case: 0,
        next_fact: 0,
        next_hook_step: recorded_hooks(batch)
            .next()
            .map_or(0, |(_, obs)| obs.step_index().as_u64()),
        table: table.clone(),
        entries: Vec::new(),
        memo: recorded_answers(batch)?,
    };
    let mut writer = Stager {
        cases: spec,
        artifacts,
        validators,
        evaluators: plugins,
        gate: gate.as_mut(),
    };
    restage(&mut writer, &mut staged, batch)?;
    Ok(Some((staged.table, staged.entries.len())))
}

fn refused(err: EngineError, kind: &str) -> ReplayError {
    if let EngineError::Replay(inner) = err {
        inner
    } else if matches!(err, EngineError::Gate(_) | EngineError::SendGate { .. }) {
        ReplayError::InvalidDelivery {
            case_id: String::new(),
            reason: err.to_string(),
        }
    } else {
        ReplayError::UnjustifiedAckFact {
            kind: kind.to_owned(),
            reason: err.to_string(),
        }
    }
}
