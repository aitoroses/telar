use super::acks::{
    RecordedSendGate, due_misses, open_batch, open_clock_batch, prefix_error, stage_message_ack,
    stage_record_read, unjustified,
};
use super::computed::{evaluate_step_computed, recorded_answers};
use super::engine::NextCounters;
use super::engine_commit::{AnswerFacts, stage_answer_step, stage_direct_message};
use super::engine_errors::EngineError;
use super::engine_ops::{admitted_step, parse_bound_resolution, stage_bound_answer};
use super::engine_stager::{
    HookGate, StagedBatch, Stager, StagerEval, WorldCheck, check_recipients,
    invalid_advisory_recipients, opened_fact,
};
use super::moves::{CaseMove, stage_move};
use super::needs::{is_waiter_advance_fact, open_slot_waiters};
use super::rule_version::RuleVersion;
use super::wait_withdraw::{stage_record_wait, stage_withdraw};
use super::{CaseTable, ReplayError, WaitClearMode, WorldReducer};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, DataMap, FactId, NonEmptyString, RoleName, ValidatorRegistry,
};
use crate::seat::SeatId;
use crate::trail::{
    BatchId, CheckMethod, ChildEndOutcome, Entry, ExtensionPoint, Fact, MessageOrigin, OpenOrigin,
    Provenance, WaitClearCause, WaitTarget,
};
use crate::world::{CheckEvaluator, TimestampMs};
use std::collections::BTreeMap;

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
    Moves(Vec<CaseMove>),
    Wait(
        &'a CaseId,
        &'a SeatId,
        &'a RoleName,
        &'a [WaitTarget],
        Option<&'a NonEmptyString>,
    ),
    Withdraw(&'a CaseId, &'a SeatId, &'a RoleName, &'a NonEmptyString),
    SlotAdvance,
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
        Fact::CheckObserved { method, .. } if method.is_computed()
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

fn recorded_moves(rest: &[Entry]) -> Input<'_> {
    let moved = rest.iter().map_while(|e| {
        let Fact::CaseMoved {
            case_id, upcast, ..
        } = e.fact()
        else {
            return None;
        };
        Some(CaseMove {
            case: case_id.clone(),
            upcast: upcast.clone(),
        })
    });
    Input::Moves(moved.collect())
}

fn world_check(fact: &Fact) -> Option<WorldCheck<'_>> {
    let Fact::CheckObserved {
        check,
        args,
        ok,
        hint,
        evidence,
        method: method @ (CheckMethod::Observed | CheckMethod::ObservedInvalidArgs),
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
        method: method.clone(),
    })
}

fn recorded_wait(rest: &[Entry]) -> Option<Input<'_>> {
    let idx = usize::from(matches!(
        rest.first().map(Entry::fact),
        Some(Fact::CaseWaitCleared {
            cause: WaitClearCause::Replaced,
            ..
        })
    ));
    let Fact::CaseWaitRecorded {
        case_id,
        by_seat,
        by_role,
        targets,
        reason,
    } = rest.get(idx)?.fact()
    else {
        return None;
    };
    Some(Input::Wait(
        case_id,
        by_seat,
        by_role,
        targets.as_slice(),
        reason.as_ref(),
    ))
}

fn recorded_wait_or_withdraw(rest: &[Entry]) -> Option<Input<'_>> {
    let fact = rest.first()?.fact();
    if let Fact::CaseWithdrawn {
        case_id,
        by_seat,
        by_role,
        reason,
    } = fact
    {
        return Some(Input::Withdraw(case_id, by_seat, by_role, reason));
    }
    if matches!(
        fact,
        Fact::CaseWaitRecorded { .. }
            | Fact::CaseWaitCleared {
                cause: WaitClearCause::Replaced,
                ..
            }
    ) {
        return recorded_wait(rest);
    }
    None
}

fn is_slot_waiter_fact(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    fact: &Fact,
) -> bool {
    is_waiter_advance_fact(fact, &open_slot_waiters(artifacts, table))
}

fn recover_input<'a>(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    batch: &'a [Entry],
    at: usize,
) -> Result<Input<'a>, ReplayError> {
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
    if let Some(ww) = recorded_wait_or_withdraw(rest) {
        return Ok(ww);
    }
    recover_rest_input(artifacts, table, first, rest)
        .ok_or_else(|| unjustified(first.fact(), "this is not a host input"))
}

fn recover_rest_input<'a>(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    first: &'a Entry,
    rest: &'a [Entry],
) -> Option<Input<'a>> {
    let fact = first.fact();
    let direct = matches!(
        fact,
        Fact::MessageRecorded {
            origin: MessageOrigin::DirectSeat { .. } | MessageOrigin::System,
            ..
        }
    );
    if matches!(fact, Fact::MessageRead { .. }) {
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
    } else if matches!(fact, Fact::CaseMoved { .. }) {
        Some(recorded_moves(rest))
    } else if is_computed(fact) || matches!(fact, Fact::AnswerRecorded { .. }) {
        recorded_answer(rest)
            .map(Input::Answer)
            .or_else(|| is_slot_waiter_fact(artifacts, table, fact).then_some(Input::SlotAdvance))
    } else if is_slot_waiter_fact(artifacts, table, fact) {
        Some(Input::SlotAdvance)
    } else if let Some(observed) = world_check(fact) {
        Some(Input::World(observed))
    } else {
        single_fact_input_method(fact).map(|method| Input::Recorded(first, method))
    }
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
        evaluate_step_computed((spec, table), recorded.case_id, step, sel)
    })?;
    let facts = AnswerFacts {
        computed: evaluated.map_or_default(|e| e.facts),
        answer,
        authorization: recorded.authorization.cloned(),
    };
    let case = (recorded.case_id, proto, step);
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
            let recipients = match observed.method {
                CheckMethod::Observed => {
                    check_recipients(seams, world, (observed.check, observed.args))?
                }
                CheckMethod::ObservedInvalidArgs => invalid_advisory_recipients(
                    writer.validators,
                    world,
                    (observed.check, observed.args),
                ),
                CheckMethod::Computed { .. } | CheckMethod::ComputedInvalidArgs { .. } => {
                    Vec::new()
                }
            };
            writer.stage_world_check(staged, recipients, &observed)
        }
        Input::Read(fact) => stage_record_read(writer, staged, fact),
        Input::Ack(case_id, message, seat_id, payload) => {
            stage_message_ack(writer, staged, (case_id, message, seat_id), payload)
        }
        Input::Message(fact) => stage_direct_message(writer, staged, fact.clone()),
        Input::Answer(recorded) => stage_recorded_answer(writer, staged, &recorded),
        Input::Cancel(root, reason) => writer.stage_cascading_cancel(staged, root, reason),
        Input::Moves(cases) => (cases.iter()).try_for_each(|mv| stage_move(writer, staged, mv)),
        Input::Wait(case_id, by_seat, by_role, targets, reason) => stage_record_wait(
            writer,
            staged,
            (case_id, by_seat, by_role),
            (targets.to_vec(), reason.cloned()),
        ),
        Input::Withdraw(case_id, by_seat, by_role, reason) => {
            stage_withdraw(writer, staged, (case_id, by_seat, by_role), reason)
        }
        Input::SlotAdvance => {
            staged
                .table
                .batch_touched
                .extend(open_slot_waiters(writer.artifacts, &staged.table));
            Ok(())
        }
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
    let input = recover_input(writer.artifacts, &staged.table, batch, staged.entries.len())?;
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

fn has_legacy_wait_clear_candidate(batch: &[Entry]) -> bool {
    let has_step_taken_clear = batch.iter().any(|entry| {
        matches!(
            entry.fact(),
            Fact::CaseWaitCleared {
                cause: WaitClearCause::StepTaken,
                ..
            }
        )
    });
    let has_move_or_bound = batch.iter().any(|entry| {
        matches!(
            entry.fact(),
            Fact::CaseMoved { .. } | Fact::BoundLimitReached { .. }
        )
    });
    has_step_taken_clear && has_move_or_bound
}

fn restage_once(
    (reducer, counters, version): (&WorldReducer, &NextCounters, RuleVersion),
    (spec, batch): (&CasesSpec, &[Entry]),
    (validators, plugins): (&ValidatorRegistry, &mut dyn CheckEvaluator),
    wait_clear_mode: WaitClearMode,
) -> Result<CaseTable, ReplayError> {
    let Some(first) = batch.first() else {
        return Ok(reducer.table().clone());
    };
    let (artifacts, table) = (reducer.artifacts(), reducer.table());
    let mut gate = recorded_gate(spec, batch);
    let mut staged_table = table.clone();
    staged_table.wait_clear_mode = wait_clear_mode;
    let mut staged = StagedBatch {
        batch_id: BatchId::from_counter(counters.batch),
        at: first.at(),
        next_case: counters.case,
        next_fact: counters.fact,
        next_hook_step: counters.hook_step,
        table: staged_table,
        entries: Vec::new(),
        memo: recorded_answers(batch)?,
        rule_version: version,
    };
    let mut writer = Stager {
        cases: spec,
        artifacts,
        validators,
        evaluators: StagerEval::Recorded(plugins),
        gate: gate.as_mut(),
    };
    let before = Before {
        table,
        next_seat: counters.seat,
    };
    restage(&mut writer, &mut staged, (batch, &before))?;
    Ok(staged.table)
}

pub(super) fn restage_batch(
    ctx @ (reducer, _, _): (&WorldReducer, &NextCounters, RuleVersion),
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
    let expires = super::ordering::next_expiry(table).is_some_and(|at| at <= first.at());
    if !opens && !expires && due_misses(artifacts, table, first.at()).is_empty() {
        return Ok(None);
    }
    let active_hash = reducer
        .adopted()
        .map_or_else(|| first.spec_version(), |adopted| &adopted.cases);
    let Some(spec) = artifacts.get(active_hash) else {
        return Ok(None);
    };
    match restage_once(
        ctx,
        (spec, batch),
        (validators, plugins),
        WaitClearMode::Current,
    ) {
        Ok(next) => Ok(Some(next)),
        Err(err @ ReplayError::RestageMismatch { .. })
            if has_legacy_wait_clear_candidate(batch) =>
        {
            restage_once(
                ctx,
                (spec, batch),
                (validators, plugins),
                WaitClearMode::LegacyStepTaken,
            )
            .map(Some)
            .map_err(|_fallback_err| err)
        }
        Err(err) => Err(err),
    }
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
