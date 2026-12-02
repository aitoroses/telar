use super::answer::{AdmittedAnswer, check_answer};
use super::computed::{evaluate_step_computed, recorded_answers};
use super::delivery::{AckStatus, RecordedMessage, checked_hook_verdict, queue_message_deliveries};
use super::effects::{PendingEffect, admit_child_open_data};
use super::engine::NextCounters;
use super::engine_errors::EngineError;
use super::engine_ops::{
    AnswerFacts, admitted_step, check_receipt_case_and_seat, parse_bound_resolution,
    stage_answer_step, stage_bound_answer, stage_direct_message,
};
use super::engine_stager::{
    HookGate, StagedBatch, Stager, WorldCheck, check_recipients, opened_fact,
};
use super::queries::ack_debt;
use super::read::ReadScope;
use super::rule_version::RuleVersion;
use super::table_apply::proto_for;
use super::{CasePhase, CaseSnapshot, CaseTable, ReplayError, WorldReducer};
use crate::protocol::{
    AckDecl, Attempt, CaseId, CasesHash, CasesSpec, DataMap, DurationMs, ExactJson, FactId,
    JsonInteger, MessageField, MissAction, MissArg, MissPolicy, NamespacedName, NonEmptyString,
    ProtocolSpec, RoleName, ValidatorRegistry,
};
use crate::seat::SeatId;
use crate::trail::{
    BatchId, CheckMethod, ChildEndOutcome, Entry, ExtensionObservation, ExtensionPoint, Fact,
    MessageOrigin, MissActionKind, OpenOrigin, Provenance, StoreError,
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

fn due_misses(artifacts: &Artifacts, table: &CaseTable, at: TimestampMs) -> Vec<Fact> {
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

fn miss_open_effect(
    table: &CaseTable,
    (case_id, msg, attempt): (&CaseId, &RecordedMessage, Attempt),
    action: &MissAction,
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
) -> Result<Option<PendingEffect>, ReplayError> {
    let MissAction::Open {
        protocol,
        for_role,
        data_map,
    } = action
    else {
        return Ok(None);
    };
    let target = proto_for(spec, protocol)?;
    let data = resolve_miss_open_data(msg, case_id, data_map);
    let parent = nearest_open(table, case_id);
    let (case_id, message) = (case_id.clone(), msg.fact_id.clone());
    Ok(Some(
        match admit_child_open_data(target, data, &table.cases, (spec, validators)) {
            Ok(admitted) => PendingEffect::OpenForMiss {
                case_id,
                message,
                attempt,
                parent,
                protocol: protocol.clone(),
                for_role: for_role.clone(),
                data: admitted.into_inner(),
            },
            Err(problem) => {
                let (code, problem) = problem.refusal();
                PendingEffect::MissOpenRefused {
                    case_id,
                    message,
                    attempt,
                    code: NonEmptyString::fallback_non_empty(code, "OPEN_REFUSED"),
                    problems: vec![NonEmptyString::fallback_non_empty(&problem, code)],
                }
            }
        },
    ))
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
    seams: (&CasesSpec, &ValidatorRegistry),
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
        Some(action) => miss_open_effect(table, (case_id, msg, *attempt), action, seams)?,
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
    seams: (&CasesSpec, &ValidatorRegistry),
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
    let ack = ack_of(writer.artifacts, &rec.snapshot, msg);
    let met = msg.ack_status == AckStatus::Open && matches!(ack, Some(AckDecl::Read { .. }));
    let entry = writer.entry_for(staged, Provenance::engine("read"), read.clone());
    staged.entries.push(entry);
    mark_read(&mut staged.table, (case_id, message), seat_id);
    if met {
        mark_met(&mut staged.table, case_id, message);
    }
    Ok(())
}

fn mark_read(table: &mut CaseTable, (case_id, message): (&CaseId, &FactId), seat_id: &SeatId) {
    let rec = table.cases.get_mut(case_id);
    if let Some(msg) = rec.and_then(|rec| rec.messages.iter_mut().find(|m| &m.fact_id == message)) {
        msg.read_seats.insert(seat_id.clone());
    }
}

fn mark_met(table: &mut CaseTable, case_id: &CaseId, message: &FactId) {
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
    Ok(())
}

pub(super) fn verify_miss_open(
    table: &mut CaseTable,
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
    let same = (&owed_message, owed_attempt, &owed_protocol, &owed_data)
        == (message, *attempt, protocol, data);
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

fn prefix_error(staged: &StagedBatch, batch: &[Entry]) -> Option<ReplayError> {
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

fn restage_error(
    staged: &StagedBatch,
    batch: &[Entry],
    done: &Result<(), EngineError>,
) -> Option<ReplayError> {
    let same = |produced: &Entry, recorded: &Entry| written(produced) == written(recorded);
    let (made, recorded) = (staged.entries.len(), batch.len());
    let differs = (staged.entries.iter().zip(batch)).position(|(p, r)| !same(p, r));
    let index = differs.or_else(|| {
        (made > recorded || (done.is_ok() && made < recorded)).then_some(made.min(recorded))
    })?;
    Some(ReplayError::RestageMismatch {
        batch_id: staged.batch_id.as_str().to_owned(),
        index,
    })
}

type Written<'a> = (
    &'a BatchId,
    &'a FactId,
    TimestampMs,
    &'a CasesHash,
    &'a Provenance,
    &'a Fact,
);

const fn written(entry: &Entry) -> Written<'_> {
    (
        entry.batch_id(),
        entry.id(),
        entry.at(),
        entry.spec_version(),
        entry.provenance(),
        entry.fact(),
    )
}

enum Input<'a> {
    Clock,
    Recorded(&'a Entry, &'static str),
    World(WorldCheck<'a>),
    Read(&'a Fact),
    Ack(&'a CaseId, &'a FactId, &'a SeatId, &'a DataMap),
    Message(&'a Fact),
    Answer(RecordedAnswer<'a>),
    Cancel(&'a CaseId, &'a NonEmptyString),
}

struct RecordedAnswer<'a> {
    case_id: &'a CaseId,
    role: &'a RoleName,
    payload: &'a DataMap,
    answer: &'a Fact,
    authorization: Option<&'a Fact>,
}

const fn is_computed(fact: &Fact) -> bool {
    matches!(
        fact,
        Fact::CheckObserved {
            method: CheckMethod::Computed { .. },
            ..
        }
    )
}

fn single_fact_input_method(fact: &Fact) -> Option<&'static str> {
    let input_point = matches!(
        fact,
        Fact::ExtensionObserved(obs) if matches!(obs.point(), ExtensionPoint::Input(_))
    );
    let methods = [
        (input_point, "extension-observed"),
        (
            matches!(
                fact,
                Fact::CaseOpened {
                    origin: OpenOrigin::External,
                    ..
                }
            ),
            "open",
        ),
        (matches!(fact, Fact::SeatBound { .. }), "bind-seat"),
        (matches!(fact, Fact::SeatClosed { .. }), "close-seat"),
        (
            matches!(fact, Fact::RoleAvailabilityChanged { .. }),
            "role-availability",
        ),
        (
            matches!(fact, Fact::BoundLimitReached { .. }),
            "bound-limit",
        ),
        (
            matches!(fact, Fact::ActionCompleted { .. }),
            "action-completed",
        ),
        (matches!(fact, Fact::WorkRecorded { .. }), "record-work"),
    ];
    methods
        .into_iter()
        .find_map(|(input, method)| input.then_some(method))
}

fn recorded_answer(rest: &[Entry]) -> Option<RecordedAnswer<'_>> {
    let lead = rest.iter().take_while(|e| is_computed(e.fact())).count();
    let answer = rest.get(lead)?.fact();
    let Fact::AnswerRecorded {
        case_id,
        role,
        payload,
        ..
    } = answer
    else {
        return None;
    };
    let authorization = rest.get(lead.saturating_add(1)).map(Entry::fact);
    Some(RecordedAnswer {
        case_id,
        role,
        payload,
        answer,
        authorization: authorization.filter(|f| matches!(f, Fact::AuthorizationRecorded { .. })),
    })
}

fn recorded_cancel(rest: &[Entry]) -> Option<Input<'_>> {
    let cancels = |fact: &Fact| {
        matches!(
            fact,
            Fact::CaseCancelled { .. }
                | Fact::ChildEnded {
                    outcome: ChildEndOutcome::Cancelled,
                    ..
                }
        )
    };
    let run = rest.iter().take_while(|e| cancels(e.fact()));
    let root = run.filter_map(|e| {
        if let Fact::CaseCancelled { case_id, reason } = e.fact() {
            Some((case_id, reason))
        } else {
            None
        }
    });
    root.last()
        .map(|(case_id, reason)| Input::Cancel(case_id, reason))
}

fn world_check(fact: &Fact) -> Option<WorldCheck<'_>> {
    let Fact::CheckObserved {
        check,
        args,
        ok,
        hint,
        evidence,
        method: CheckMethod::Observed,
        ..
    } = fact
    else {
        return None;
    };
    Some(WorldCheck {
        check,
        args,
        ok: *ok,
        hint: hint.as_deref(),
        evidence: evidence.as_ref(),
    })
}

fn recover_input(batch: &[Entry], at: usize) -> Result<Input<'_>, ReplayError> {
    if matches!(
        batch.first().map(Entry::fact),
        Some(Fact::ClockAdvanced { .. })
    ) {
        return Ok(Input::Clock);
    }
    let rest = batch.get(at..).unwrap_or_default();
    let Some(first) = rest.first() else {
        return Err(ReplayError::UnjustifiedAckFact {
            kind: String::from("ack-missed"),
            reason: String::from("a batch with misses ends with its host input"),
        });
    };
    let fact = first.fact();
    let direct = matches!(
        fact,
        Fact::MessageRecorded {
            origin: MessageOrigin::DirectSeat { .. },
            ..
        }
    );
    let input = if matches!(fact, Fact::MessageRead { .. }) {
        Some(Input::Read(fact))
    } else if let Fact::MessageAcked {
        case_id,
        message,
        seat_id,
        payload,
        ..
    } = fact
    {
        Some(Input::Ack(case_id, message, seat_id, payload))
    } else if direct {
        Some(Input::Message(fact))
    } else if matches!(fact, Fact::CaseCancelled { .. }) {
        recorded_cancel(rest)
    } else if is_computed(fact) || matches!(fact, Fact::AnswerRecorded { .. }) {
        recorded_answer(rest).map(Input::Answer)
    } else if let Some(observed) = world_check(fact) {
        Some(Input::World(observed))
    } else {
        single_fact_input_method(fact).map(|method| Input::Recorded(first, method))
    };
    input.ok_or_else(|| unjustified(fact, "this is not a host input"))
}

struct Before<'a> {
    table: &'a CaseTable,
    next_seat: u64,
}

fn recorded_input_with_engine_ids(
    writer: &Stager<'_>,
    staged: &mut StagedBatch,
    (fact, next_seat): (&Fact, u64),
) -> Fact {
    if let Fact::CaseOpened {
        protocol,
        parent,
        for_role,
        scope,
        origin: OpenOrigin::External,
        data,
        ..
    } = fact
    {
        let open = (
            protocol.clone(),
            for_role.clone(),
            OpenOrigin::External,
            data.clone(),
        );
        let at = (parent.clone(), scope.clone());
        return opened_fact(staged, writer.cases, open, at);
    }
    if let Fact::SeatBound {
        seat_id,
        role,
        binding,
        labels,
        holder,
        identity,
    } = fact
        && !staged.table.seats.contains_key(seat_id)
    {
        return Fact::SeatBound {
            seat_id: SeatId::from_counter(next_seat),
            role: role.clone(),
            binding: binding.clone(),
            labels: labels.clone(),
            holder: holder.clone(),
            identity: identity.clone(),
        };
    }
    fact.clone()
}

fn stage_recorded_input(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    (input, method, next_seat): (&Entry, &str, u64),
) -> Result<(), EngineError> {
    let supplied = matches!(input.fact(), Fact::ExtensionObserved(_))
        .then(|| input.provenance().reference().map(ToOwned::to_owned))
        .flatten();
    let provenance =
        Provenance::new("engine", supplied, method).map_err(ReplayError::InvalidTrailEntry)?;
    let fact = recorded_input_with_engine_ids(writer, staged, (input.fact(), next_seat));
    writer.stage_with(staged, provenance, fact)
}

fn stage_recorded_answer(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    recorded: &RecordedAnswer<'_>,
) -> Result<(), EngineError> {
    let Some(rec) = staged.table.cases.get(recorded.case_id) else {
        return Err(EngineError::UnknownCase {
            case_id: recorded.case_id.as_str().to_owned(),
        });
    };
    let answer = recorded.answer.clone();
    if let Some(pending) = rec.pending_bound.clone() {
        let res = parse_bound_resolution(recorded.payload)?;
        let case = (recorded.case_id, &pending);
        return stage_bound_answer(writer, staged, case, (answer, &res));
    }
    let spec = writer
        .artifacts
        .get(rec.snapshot.spec_version())
        .unwrap_or(writer.cases);
    let (proto, step) = admitted_step(spec, rec, (recorded.role, recorded.payload))?;
    let table = &staged.table;
    let evaluated = writer.with_selector(&mut staged.memo, |sel| {
        evaluate_step_computed((spec, table), recorded.case_id, &step, sel)
    })?;
    let facts = AnswerFacts {
        computed: evaluated.map_or_default(|e| e.facts),
        answer,
        authorization: recorded.authorization.cloned(),
    };
    let case = (recorded.case_id, &proto, &step);
    stage_answer_step(writer, staged, case, facts)
}

fn stage_input(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    (input, before): (Input<'_>, &Before<'_>),
) -> Result<(), EngineError> {
    match input {
        Input::Clock => Ok(()),
        Input::Recorded(entry, method) => {
            stage_recorded_input(writer, staged, (entry, method, before.next_seat))
        }
        Input::World(observed) => {
            let seams = (writer.cases, writer.validators);
            let world = (writer.artifacts, before.table);
            let recipients = check_recipients(seams, world, (observed.check, observed.args))?;
            writer.stage_world_check(staged, recipients, &observed)
        }
        Input::Read(fact) => stage_record_read(writer, staged, fact),
        Input::Ack(case_id, message, seat_id, payload) => {
            stage_message_ack(writer, staged, (case_id, message, seat_id), payload)
        }
        Input::Message(fact) => stage_direct_message(writer, staged, fact.clone()),
        Input::Answer(recorded) => stage_recorded_answer(writer, staged, &recorded),
        Input::Cancel(root, reason) => writer.stage_cascading_cancel(staged, root, reason),
    }
}

fn restage(
    writer: &mut Stager<'_>,
    staged: &mut StagedBatch,
    (batch, before): (&[Entry], &Before<'_>),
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
    if let Some(err) = prefix_error(staged, batch) {
        return Err(err);
    }
    let kind = if clock {
        "clock-advanced"
    } else {
        "ack-missed"
    };
    opened.map_err(|err| refused(err, kind, &staged.batch_id))?;
    let input = recover_input(batch, staged.entries.len())?;
    let kind = (batch.get(staged.entries.len())).map_or(kind, |entry| entry.fact().kind_str());
    let done = stage_input(writer, staged, (input, before))
        .and_then(|()| writer.stage_cascade_and_deliveries(staged));
    if let Some(err) = restage_error(staged, batch, &done) {
        return Err(err);
    }
    done.map_err(|err| refused(err, kind, &staged.batch_id))
}

fn recorded_gate(spec: &CasesSpec, batch: &[Entry]) -> Option<HookGate> {
    let hook = spec.hooks().send.clone()?;
    let gate = Box::new(RecordedSendGate::from_batch(batch, hook.clone()));
    Some(HookGate { hook, gate })
}

pub(super) fn restage_batch(
    (reducer, counters, version): (&WorldReducer, &NextCounters, RuleVersion),
    batch: &[Entry],
    (validators, plugins): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<Option<CaseTable>, ReplayError> {
    let Some(first) = batch.first() else {
        return Ok(None);
    };
    let (artifacts, table) = (reducer.artifacts(), reducer.table());
    let opens = matches!(
        first.fact(),
        Fact::ClockAdvanced { .. } | Fact::MessageRead { .. } | Fact::MessageAcked { .. }
    );
    if !opens && due_misses(artifacts, table, first.at()).is_empty() {
        return Ok(None);
    }
    let active_hash = reducer
        .adopted()
        .map_or_else(|| first.spec_version(), |adopted| &adopted.cases);
    let Some(spec) = artifacts.get(active_hash) else {
        return Ok(None);
    };
    let mut gate = recorded_gate(spec, batch);
    let mut staged = StagedBatch {
        batch_id: BatchId::from_counter(counters.batch),
        at: first.at(),
        next_case: counters.case,
        next_fact: counters.fact,
        next_hook_step: counters.hook_step,
        table: table.clone(),
        entries: Vec::new(),
        memo: recorded_answers(batch)?,
        rule_version: version,
    };
    let mut writer = Stager {
        cases: spec,
        artifacts,
        validators,
        evaluators: plugins,
        gate: gate.as_mut(),
    };
    let before = Before {
        table,
        next_seat: counters.seat,
    };
    restage(&mut writer, &mut staged, (batch, &before))?;
    Ok(Some(staged.table))
}

fn refused(err: EngineError, kind: &str, batch_id: &BatchId) -> ReplayError {
    if let EngineError::Replay(inner) = err {
        return inner;
    }
    if matches!(err, EngineError::Gate(_) | EngineError::SendGate { .. }) {
        return ReplayError::InvalidDelivery {
            case_id: String::new(),
            reason: err.to_string(),
        };
    }
    if let EngineError::NoDecision { case_id, .. } | EngineError::AmbiguousStep { case_id, .. } =
        &err
    {
        return ReplayError::UndecidedBatch {
            batch_id: batch_id.as_str().to_owned(),
            case_id: case_id.clone(),
            reason: err.to_string(),
        };
    }
    ReplayError::UnjustifiedAckFact {
        kind: kind.to_owned(),
        reason: err.to_string(),
    }
}
