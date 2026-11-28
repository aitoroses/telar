use super::computed::Memo;
use super::engine::{EngineError, StagedBatch, Stager};
use super::engine_ops::check_receipt_case_and_seat;
use super::{ReplayError, WorldReducer};
use crate::protocol::{JsonInteger, ValidatorRegistry};
use crate::trail::{Entry, Fact, Provenance, StoreError};
use crate::world::CheckEvaluator;

pub(super) fn open_clock_batch(
    writer: &Stager<'_>,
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
    let entry = writer.entry_for(staged, Provenance::engine("read"), read.clone());
    staged.entries.push(entry);
    Ok(())
}

pub(super) fn restage_batch(
    reducer: &WorldReducer,
    batch: &[Entry],
    (validators, plugins): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<usize, ReplayError> {
    let Some(first) = batch.first() else {
        return Ok(0);
    };
    let clock = matches!(first.fact(), Fact::ClockAdvanced { .. });
    if !clock && !matches!(first.fact(), Fact::MessageRead { .. }) {
        return Ok(0);
    }
    let (artifacts, table) = (reducer.artifacts(), reducer.table());
    let Some(spec) = artifacts.get(first.spec_version()) else {
        return Ok(0);
    };
    let mut staged = StagedBatch {
        batch_id: first.batch_id().clone(),
        at: first.at(),
        next_case: 0,
        next_fact: 0,
        next_hook_step: 0,
        table: table.clone(),
        entries: Vec::new(),
        memo: Memo::new(),
    };
    let writer = Stager {
        cases: spec,
        artifacts,
        validators,
        evaluators: plugins,
        gate: None,
    };
    let unjustified = |reason: String| ReplayError::UnjustifiedAckFact {
        kind: first.fact().kind_str().to_owned(),
        reason,
    };
    if clock {
        open_clock_batch(&writer, &mut staged)
    } else {
        stage_record_read(&writer, &mut staged, first.fact())
    }
    .map_err(|err| unjustified(err.to_string()))?;
    let restaged = staged.entries.iter().map(Entry::fact);
    if restaged.ne(batch.iter().map(Entry::fact)) {
        return Err(unjustified(String::from(
            "a clock or read batch is the one entry its re-staging writes",
        )));
    }
    Ok(staged.entries.len())
}
