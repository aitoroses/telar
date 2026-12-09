use super::acks::{apply_ack_missed, mark_met, record_message_read};
use super::adoption::AdoptedVersion;
use super::computed::{BatchEvaluator, CaseSeams, RecordedPlugins, recorded_answers};
use super::delivery::{
    MessageMeta, apply_projected_delivery_fact, record_message_and_queue_deliveries,
};
use super::effects::ChildOpenPolicy;
use super::moves::apply_projected_case_moved;
use super::reducer::{apply_open_projected, apply_t5a_fact};
use super::replay::{ReplayedWorld, build_replayed_world, load_stored_spec_artifacts};
use super::rule_version::RuleVersion;
use super::steps::{mutate_case_data, record_action_requested, record_state_entry};
use super::table_apply::{
    impossible_step, proto_for, record_case_cancelled, record_case_closed, record_check_observation,
};
use super::wait_withdraw::{clear_active_wait, record_active_wait};
use super::{AnswerEvidence, BatchAnswer, CaseTable, ReplayError, Seams, StepMove, WorldReducer};
use crate::protocol::{CasesHash, CasesSpec, FactId, ValidatorRegistry};
use crate::seat::SeatLabels;
use crate::trail::{
    Entry, Fact, MessageOrigin, StoredEntry, StoredRulesArtifact, StoredSpecArtifact,
};
use crate::world::SendOrigin;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveProjectionHead {
    pub first_fact_id: Option<String>,
    pub last_seq: u64,
    pub last_fact_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ActiveProjectionInputs {
    pub head: ActiveProjectionHead,
    pub entries: Vec<StoredEntry>,
    pub spec_artifacts: Vec<StoredSpecArtifact>,
    pub rules_artifacts: Vec<StoredRulesArtifact>,
}

#[derive(Debug, Clone)]
pub struct SeatProjection {
    reducer: WorldReducer,
    first_fact_id: Option<FactId>,
    last_seq: u64,
    last_fact_id: Option<FactId>,
}

impl SeatProjection {
    pub fn from_active_inputs(
        inputs: ActiveProjectionInputs,
        known_specs: &[CasesSpec],
        (vals, evals): Seams<'_>,
    ) -> Result<Self, ReplayError> {
        let first_fact_id = parse_id(inputs.head.first_fact_id.as_deref())?;
        let last_fact_id = parse_id(inputs.head.last_fact_id.as_deref())?;
        let last_seq = inputs.head.last_seq;
        let empty = last_seq == 0 && first_fact_id.is_none() && last_fact_id.is_none();
        let filled = last_seq > 0 && first_fact_id.is_some() && last_fact_id.is_some();
        if !empty && !filled {
            return Err(ReplayError::InvalidSequence);
        }
        let mut red = WorldReducer::new();
        red.rules.load_stored(inputs.rules_artifacts)?;
        load_stored_spec_artifacts(&mut red, inputs.spec_artifacts, known_specs)?;
        let (mut entries, mut prev) = (Vec::with_capacity(inputs.entries.len()), 0);
        for raw in inputs.entries {
            let e = raw.check()?;
            let seq = e.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
            if seq <= prev || seq > last_seq {
                return Err(ReplayError::InvalidSequence);
            }
            prev = seq;
            entries.push(e);
        }
        for batch in entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
            let (mut plugins, mut memo) = (RecordedPlugins(&mut *evals), recorded_answers(batch)?);
            let mut eval = BatchEvaluator::new(&mut plugins, &mut memo);
            for e in batch {
                apply_entry(&mut red, e, (vals, &mut eval))?;
            }
            red.table.batch_answers.clear();
        }
        red.table.state_seq = last_seq;
        Ok(Self {
            reducer: red,
            first_fact_id,
            last_seq,
            last_fact_id,
        })
    }

    #[must_use]
    pub const fn first_fact_id(&self) -> Option<&FactId> {
        self.first_fact_id.as_ref()
    }
    #[must_use]
    pub const fn last_seq(&self) -> u64 {
        self.last_seq
    }
    #[must_use]
    pub const fn last_fact_id(&self) -> Option<&FactId> {
        self.last_fact_id.as_ref()
    }
    #[must_use]
    pub fn build_world(&self, seams: Seams<'_>) -> ReplayedWorld {
        build_replayed_world(&self.reducer, Vec::new(), seams)
    }
}

fn parse_id(raw: Option<&str>) -> Result<Option<FactId>, ReplayError> {
    raw.map(|s| FactId::new(s).map_err(|_err| ReplayError::InvalidSequence))
        .transpose()
}

fn spec_for(red: &WorldReducer, h: &CasesHash) -> Result<CasesSpec, ReplayError> {
    let err = || ReplayError::MissingSpecArtifact {
        cases_hash: h.as_str().to_owned(),
    };
    red.artifacts.get(h).cloned().ok_or_else(err)
}

fn apply_entry(red: &mut WorldReducer, e: &Entry, seams: CaseSeams<'_>) -> Result<(), ReplayError> {
    if matches!(
        e.fact(),
        Fact::SeatBound { .. }
            | Fact::SeatClosed { .. }
            | Fact::RoleAvailabilityChanged { .. }
            | Fact::BoundLimitReached { .. }
            | Fact::BoundResolved { .. }
            | Fact::ActionCompleted { .. }
    ) {
        let sp = spec_for(red, e.spec_version())?;
        let target = (&sp, e.at());
        return apply_t5a_fact(
            &red.artifacts,
            &mut red.table,
            target,
            (e.fact(), e.id()),
            seams,
        );
    }
    if apply_case(red, e)? || apply_msg(red, e, seams.0)? {
        return Ok(());
    }
    if let Fact::SpecAdopted { roster, slots, .. } = e.fact() {
        let ver = AdoptedVersion {
            cases: e.spec_version().clone(),
            roster: roster.clone(),
        };
        red.record_adoption(ver);
        red.set_slot_limits(slots.clone());
    } else if let Fact::RulesAdopted { rules } = e.fact() {
        red.rules.set_current_hash(rules)?;
    }
    Ok(())
}

fn apply_case(red: &mut WorldReducer, e: &Entry) -> Result<bool, ReplayError> {
    let seq = e.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
    if matches!(e.fact(), Fact::CaseOpened { .. }) {
        let sp = spec_for(red, e.spec_version())?;
        red.table.state_seq = seq.saturating_sub(1);
        apply_open_projected(&mut red.table, (&sp, e.at()), e.fact())?;
    } else if matches!(e.fact(), Fact::StepTaken { .. }) {
        apply_step(red, e, seq)?;
    } else if let Fact::CaseMoved { to, .. } = e.fact() {
        let sp = spec_for(red, to)?;
        apply_projected_case_moved(&red.artifacts, &mut red.table, &sp, e.fact());
    } else if let Fact::CaseDataRecorded {
        case_id: c,
        field: f,
        mode: m,
        value: v,
    } = e.fact()
    {
        if let Some(r) = red.table.cases.get_mut(c) {
            mutate_case_data(c, &mut r.snapshot.data, f, *m, v)?;
        }
    } else if let Fact::CheckObserved {
        case_id: c,
        check: k,
        args: a,
        ok,
        method,
        ..
    } = e.fact()
    {
        let sp = spec_for(red, e.spec_version())?;
        record_check_observation(&mut red.table, &sp, (c, k, a, *ok), method);
    } else if !apply_case_tail(&mut red.table, e) {
        return Ok(false);
    }
    Ok(true)
}

fn apply_case_tail(t: &mut CaseTable, e: &Entry) -> bool {
    if let Fact::AnswerRecorded {
        case_id: c,
        seat_id: s,
        role: r,
        shape: sh,
        payload: p,
    } = e.fact()
    {
        let labels = t
            .seats
            .get(s)
            .map_or_else(SeatLabels::default, |x| x.labels().clone());
        let evidence = AnswerEvidence {
            seat_id: s.clone(),
            role: r.clone(),
            labels,
            shape: sh.clone(),
            payload: p.clone(),
        };
        t.batch_answers.insert(
            c.clone(),
            BatchAnswer {
                fact: e.id().clone(),
                evidence,
            },
        );
    } else if matches!(e.fact(), Fact::ActionRequested { .. }) {
        record_action_requested(t, e.fact(), e.id());
    } else if matches!(e.fact(), Fact::CaseWaitRecorded { .. }) {
        record_active_wait(t, e.fact());
    } else if let Fact::CaseWaitCleared { case_id, .. } = e.fact() {
        clear_active_wait(t, case_id);
    } else if let Fact::CaseClosed { case_id, state } = e.fact() {
        record_case_closed(t, case_id, state);
    } else if let Fact::CaseCancelled {
        case_id, reason, ..
    } = e.fact()
    {
        record_case_cancelled(t, case_id, reason.as_str());
    } else {
        return false;
    }
    true
}

fn apply_msg(
    red: &mut WorldReducer,
    e: &Entry,
    vals: &ValidatorRegistry,
) -> Result<bool, ReplayError> {
    if matches!(e.fact(), Fact::MessageRecorded { .. }) {
        apply_msg_recorded(red, e)?;
    } else if matches!(
        e.fact(),
        Fact::MessageDelivered(_) | Fact::MessageWithheld { .. }
    ) {
        apply_projected_delivery_fact(&mut red.table, e.at(), e.fact())?;
    } else if let Fact::MessageRead {
        case_id: c,
        message: m,
        seat_id: s,
    } = e.fact()
    {
        record_message_read(&red.artifacts, &mut red.table, (c, m), s);
    } else if let Fact::MessageAcked {
        case_id: c,
        message: m,
        ..
    } = e.fact()
    {
        mark_met(&mut red.table, c, m);
    } else if matches!(e.fact(), Fact::AckMissed { .. }) {
        let sp = spec_for(red, e.spec_version())?;
        let adopted = red.adopted().and_then(|a| red.artifacts.get(&a.cases));
        let pol = ChildOpenPolicy {
            adopted,
            rule_version: RuleVersion::AdoptedChild,
        };
        apply_ack_missed(
            &mut red.table,
            &red.artifacts,
            (&sp, vals, pol),
            e.at(),
            e.fact(),
        )?;
    } else {
        return Ok(false);
    }
    Ok(true)
}

fn apply_msg_recorded(red: &mut WorldReducer, e: &Entry) -> Result<(), ReplayError> {
    let Fact::MessageRecorded {
        case_id: c,
        origin,
        from_role: fr,
        to_role: tr,
        message_kind: mk,
        rendered: rd,
        ..
    } = e.fact()
    else {
        return Ok(());
    };
    let sp = spec_for(red, e.spec_version())?;
    let orig = match origin {
        MessageOrigin::StepEffect { step } => SendOrigin::Step { step: step.clone() },
        MessageOrigin::DirectSeat { from_seat: s } => SendOrigin::Seat {
            seat: s.clone(),
            role: fr.as_ref().unwrap_or(tr).clone(),
        },
        MessageOrigin::System => SendOrigin::System,
    };
    let m = MessageMeta {
        fact_id: e.id(),
        case_id: c,
        to_role: tr,
        message_kind: mk,
        rendered: rd,
        origin: &orig,
        at: e.at(),
    };
    record_message_and_queue_deliveries(&mut red.table, &sp, m);
    Ok(())
}

fn apply_step(red: &mut WorldReducer, e: &Entry, seq: u64) -> Result<(), ReplayError> {
    if let Fact::StepTaken {
        case_id: c,
        step: s,
        from: fr,
        to,
        visit: v,
    } = e.fact()
        && let Some(pname) = red.table.cases.get(c).map(|r| r.snapshot.protocol.clone())
    {
        let sp = spec_for(red, e.spec_version())?;
        let proto = proto_for(&sp, &pname)?;
        let mv = StepMove {
            step: s,
            from: fr,
            to,
            visit: *v,
        };
        let st = proto
            .step_by_name(s)
            .ok_or_else(|| impossible_step(c, &mv))?;
        red.table.state_seq = seq.saturating_sub(1);
        record_state_entry(&mut red.table, c, (proto, st, &mv), e.at())?;
        red.table.batch_answers.remove(c);
    }
    Ok(())
}
