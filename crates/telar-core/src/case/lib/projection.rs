use super::acks::{apply_ack_missed, mark_met, record_message_read};
use super::adoption::AdoptedVersion;
use super::checkpoint::{
    ProjectionCheckpoint, ProjectionScope, build_checkpoint, restore_checkpoint,
};
use super::computed::{BatchEvaluator, CaseSeams, RecordedPlugins, recorded_answers};
use super::delivery::{MessageMeta, apply_delivery_inner, record_message_and_queue_deliveries};
use super::effects::ChildOpenPolicy;
use super::moves::apply_projected_case_moved;
use super::reducer::{apply_open_projected, apply_t5a_fact};
use super::replay::{ReplayedWorld, build_replayed_world, load_stored_spec_artifacts};
use super::rule_version::RuleVersion;
use super::steps::{mutate_case_data, record_state_entry};
use super::table_apply::{
    case_listens_for_check, impossible_step, proto_for, record_case_cancelled,
};
use super::{
    ActiveWait, AnswerEvidence, BatchAnswer, CasePhase, CaseTable, ExactCheckArgs, PendingAction,
    ReplayError, Seams, StepMove, WorldReducer,
};
use crate::protocol::{CasesHash, CasesSpec, FactId, Sha256Hex, ValidatorRegistry};
use crate::seat::SeatLabels;
use crate::trail::{
    CheckMethod, Entry, Fact, MessageOrigin, Seq, StoredEntry, StoredRulesArtifact,
    StoredSpecArtifact,
};
use crate::world::SendOrigin;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActiveProjectionHead {
    pub first_fact_id: Option<String>,
    pub last_seq: u64,
    pub last_fact_id: Option<String>,
    pub anchor_hash: Option<String>,
    pub trail_stamp: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ActiveProjectionInputs {
    pub head: ActiveProjectionHead,
    pub entries: Vec<StoredEntry>,
    pub spec_artifacts: Vec<StoredSpecArtifact>,
    pub rules_artifacts: Vec<StoredRulesArtifact>,
}

pub type ProjectionDeltaInputs = ActiveProjectionInputs;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ProjectionHead {
    pub first_fact_id: Option<FactId>,
    pub last_seq: u64,
    pub last_fact_id: Option<FactId>,
    pub anchor_hash: Option<Sha256Hex>,
    pub trail_stamp: Option<Sha256Hex>,
}

pub(super) const fn valid_head(h: &ProjectionHead) -> bool {
    let none = h.first_fact_id.is_none()
        && h.last_fact_id.is_none()
        && h.anchor_hash.is_none()
        && h.trail_stamp.is_none();
    let some = h.first_fact_id.is_some() && h.last_fact_id.is_some() && h.anchor_hash.is_some();
    (h.last_seq == 0 && none) || (h.last_seq > 0 && some)
}

#[derive(Debug, Clone)]
pub struct SeatProjection {
    pub(super) reducer: WorldReducer,
    pub(super) head: ProjectionHead,
}

impl SeatProjection {
    pub fn from_active_inputs(
        inputs: ActiveProjectionInputs,
        known_specs: &[CasesSpec],
        seams: Seams<'_>,
    ) -> Result<Self, ReplayError> {
        let head = check_head(&inputs.head)?;
        let mut red = WorldReducer::new();
        red.rules.load_stored(inputs.rules_artifacts)?;
        load_stored_spec_artifacts(&mut red, inputs.spec_artifacts, known_specs)?;
        replay_checked(&mut red, inputs.entries, 0, &head, seams)?;
        Ok(Self { reducer: red, head })
    }

    pub fn apply_delta(
        &mut self,
        inputs: ProjectionDeltaInputs,
        known_specs: &[CasesSpec],
        seams: Seams<'_>,
    ) -> Result<(), ReplayError> {
        let new_head = check_head(&inputs.head)?;
        if new_head.last_seq == self.head.last_seq
            && new_head == self.head
            && inputs.entries.is_empty()
        {
            return Ok(());
        }
        if new_head.last_seq <= self.head.last_seq
            || (self.head.last_seq > 0 && self.head.first_fact_id != new_head.first_fact_id)
        {
            return Err(ReplayError::InvalidSequence);
        }
        self.reducer.rules.load_stored(inputs.rules_artifacts)?;
        load_stored_spec_artifacts(&mut self.reducer, inputs.spec_artifacts, known_specs)?;
        let min = self.head.last_seq;
        replay_checked(&mut self.reducer, inputs.entries, min, &new_head, seams)?;
        self.head = new_head;
        Ok(())
    }

    pub fn from_checkpoint(
        cp: ProjectionCheckpoint,
        specs: Vec<StoredSpecArtifact>,
        rules: Vec<StoredRulesArtifact>,
        known_specs: &[CasesSpec],
    ) -> Result<Self, ReplayError> {
        restore_checkpoint(cp, specs, rules, known_specs)
    }

    #[must_use]
    pub fn to_checkpoint(&self, scope: ProjectionScope) -> ProjectionCheckpoint {
        build_checkpoint(self, scope)
    }

    #[must_use]
    pub const fn state(&self) -> (&WorldReducer, &ProjectionHead) {
        (&self.reducer, &self.head)
    }

    #[must_use]
    pub fn build_world(&self, seams: Seams<'_>) -> ReplayedWorld {
        build_replayed_world(&self.reducer, Vec::new(), seams)
    }
}

fn replay_checked(
    red: &mut WorldReducer,
    raws: Vec<StoredEntry>,
    min_seq: u64,
    head: &ProjectionHead,
    (vals, evals): Seams<'_>,
) -> Result<(), ReplayError> {
    let (mut entries, mut prev) = (Vec::with_capacity(raws.len()), min_seq);
    for raw in raws {
        let e = raw.check()?;
        let seq = e.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
        if seq <= prev || seq > head.last_seq {
            return Err(ReplayError::InvalidSequence);
        }
        prev = seq;
        entries.push(e);
    }
    if let Some(last) = entries.last()
        && last.seq().map(Seq::as_u64) == Some(head.last_seq)
        && head.last_fact_id.as_ref() != Some(last.id())
    {
        return Err(ReplayError::InvalidSequence);
    }
    for batch in entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
        let (mut plugins, mut memo) = (RecordedPlugins(&mut *evals), recorded_answers(batch)?);
        let mut eval = BatchEvaluator::new(&mut plugins, &mut memo);
        for e in batch {
            apply_entry(red, e, (vals, &mut eval))?;
        }
        red.table.clear_batch_state();
    }
    red.table.state_seq = head.last_seq;
    Ok(())
}

fn check_head(raw: &ActiveProjectionHead) -> Result<ProjectionHead, ReplayError> {
    let id = |s: &Option<String>| {
        s.as_deref()
            .map(FactId::new)
            .transpose()
            .map_err(|_err| ReplayError::InvalidSequence)
    };
    let (first_fact_id, last_fact_id, last_seq) = (
        id(&raw.first_fact_id)?,
        id(&raw.last_fact_id)?,
        raw.last_seq,
    );
    let hex = |s: &Option<String>| {
        s.as_deref()
            .map(Sha256Hex::new)
            .transpose()
            .map_err(|_err| ReplayError::InvalidSequence)
    };
    let head = ProjectionHead {
        first_fact_id,
        last_seq,
        last_fact_id,
        anchor_hash: hex(&raw.anchor_hash)?,
        trail_stamp: hex(&raw.trail_stamp)?,
    };
    valid_head(&head)
        .then_some(head)
        .ok_or(ReplayError::InvalidSequence)
}

fn spec_for(red: &WorldReducer, h: &CasesHash) -> Result<CasesSpec, ReplayError> {
    let cases_hash = h.as_str();
    red.artifacts
        .get(h)
        .cloned()
        .ok_or_else(|| ReplayError::MissingSpecArtifact {
            cases_hash: cases_hash.to_owned(),
        })
}

fn apply_entry(red: &mut WorldReducer, e: &Entry, seams: CaseSeams<'_>) -> Result<(), ReplayError> {
    let f = e.fact();
    if matches!(
        f,
        Fact::SeatBound { .. }
            | Fact::SeatClosed { .. }
            | Fact::RoleAvailabilityChanged { .. }
            | Fact::BoundLimitReached { .. }
            | Fact::BoundResolved { .. }
            | Fact::ActionCompleted { .. }
    ) {
        let sp = spec_for(red, e.spec_version())?;
        let t = (&sp, e.at());
        return apply_t5a_fact(&red.artifacts, &mut red.table, t, (f, e.id()), seams);
    }
    if let Fact::SpecAdopted { roster, slots, .. } = f {
        red.record_adoption(AdoptedVersion {
            cases: e.spec_version().clone(),
            roster: roster.clone(),
        });
        red.set_slot_limits(slots.clone());
    } else if let Fact::RulesAdopted { rules } = f {
        red.rules.set_current_hash(rules)?;
    } else {
        apply_spec_fact(red, e, seams.0)?;
    }
    Ok(())
}

fn apply_spec_fact(
    red: &mut WorldReducer,
    e: &Entry,
    vals: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let f = e.fact();
    if matches!(f, Fact::CaseOpened { .. }) {
        let sp = spec_for(red, e.spec_version())?;
        let seq = e.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
        red.table.state_seq = seq.saturating_sub(1);
        apply_open_projected(&mut red.table, (&sp, e.at()), f)?;
    } else if matches!(f, Fact::StepTaken { .. }) {
        apply_step(red, e)?;
    } else if let Fact::CaseMoved { to, .. } = f {
        let sp = spec_for(red, to)?;
        apply_projected_case_moved(&red.artifacts, &mut red.table, &sp, f);
    } else if let Fact::CaseDataRecorded {
        case_id,
        field,
        mode,
        value,
    } = f
        && let Some(rec) = red.table.cases.get_mut(case_id)
    {
        mutate_case_data(case_id, &mut rec.snapshot.data, field, *mode, value)?;
    } else if let Fact::CheckObserved {
        case_id,
        check,
        args,
        ok,
        method,
        ..
    } = f
        && !matches!(method, CheckMethod::Computed { .. })
    {
        let sp = spec_for(red, e.spec_version())?;
        if let Some(rec) = red.table.cases.get_mut(case_id)
            && let Ok(proto) = proto_for(&sp, &rec.snapshot.protocol)
            && case_listens_for_check(proto, rec, check, args)
        {
            rec.observations
                .insert((check.clone(), ExactCheckArgs(args.clone())), *ok);
        }
    } else {
        apply_msg_fact(red, e, vals)?;
    }
    Ok(())
}

fn apply_msg_fact(
    red: &mut WorldReducer,
    e: &Entry,
    vals: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let f = e.fact();
    if matches!(f, Fact::MessageRecorded { .. }) {
        apply_msg_recorded(red, e)?;
    } else if matches!(f, Fact::MessageDelivered(_) | Fact::MessageWithheld { .. }) {
        apply_delivery_inner(&mut red.table, None, e.at(), f)?;
    } else if let Fact::MessageRead {
        case_id,
        message,
        seat_id,
    } = f
    {
        record_message_read(&red.artifacts, &mut red.table, (case_id, message), seat_id);
    } else if let Fact::MessageAcked {
        case_id, message, ..
    } = f
    {
        mark_met(&mut red.table, case_id, message);
    } else if matches!(f, Fact::AckMissed { .. }) {
        let sp = spec_for(red, e.spec_version())?;
        let pol = ChildOpenPolicy {
            adopted: red.adopted().and_then(|a| red.artifacts.get(&a.cases)),
            rule_version: RuleVersion::AdoptedChild,
        };
        apply_ack_missed(&mut red.table, &red.artifacts, (&sp, vals, pol), e.at(), f)?;
    } else {
        apply_table_fact(&mut red.table, e);
    }
    Ok(())
}

fn apply_table_fact(t: &mut CaseTable, e: &Entry) {
    if let Fact::AnswerRecorded {
        case_id,
        seat_id,
        role,
        shape,
        payload,
    } = e.fact()
    {
        let labels = t
            .seats
            .get(seat_id)
            .map_or_else(SeatLabels::default, |x| x.labels().clone());
        let evidence = AnswerEvidence {
            seat_id: seat_id.clone(),
            role: role.clone(),
            labels,
            shape: shape.clone(),
            payload: payload.clone(),
        };
        let ans = BatchAnswer {
            fact: e.id().clone(),
            evidence,
        };
        t.batch_answers.insert(case_id.clone(), ans);
    } else if let Fact::ActionRequested {
        case_id,
        step,
        action,
        args,
    } = e.fact()
    {
        let (id, c, s) = (e.id().clone(), case_id.clone(), step.clone());
        let act = PendingAction::new(c, id.clone(), s, action.clone(), args.clone());
        t.pending_actions.insert(id, act);
    } else {
        apply_wait_or_end(t, e.fact());
    }
}

fn apply_wait_or_end(t: &mut CaseTable, f: &Fact) {
    if let Fact::CaseWaitRecorded {
        case_id,
        by_seat,
        by_role,
        targets,
        reason,
    } = f
        && let Some(r) = t.cases.get_mut(case_id)
    {
        r.active_wait = Some(ActiveWait {
            by_seat: by_seat.clone(),
            by_role: by_role.clone(),
            targets: targets.clone(),
            reason: reason.clone(),
        });
    } else if let Fact::CaseWaitCleared { case_id, .. } = f
        && let Some(r) = t.cases.get_mut(case_id)
    {
        r.active_wait = None;
    } else if let Fact::CaseClosed { case_id, state } = f
        && let Some(r) = t.cases.get_mut(case_id)
    {
        (r.snapshot.phase, r.snapshot.state, r.active_wait) =
            (CasePhase::Closed, state.clone(), None);
    } else if let Fact::CaseCancelled {
        case_id, reason, ..
    } = f
    {
        record_case_cancelled(t, case_id, reason.as_str());
    }
}

fn apply_msg_recorded(red: &mut WorldReducer, e: &Entry) -> Result<(), ReplayError> {
    let Fact::MessageRecorded {
        case_id,
        origin,
        from_role,
        to_role,
        message_kind,
        rendered,
        ..
    } = e.fact()
    else {
        return Ok(());
    };
    let sp = spec_for(red, e.spec_version())?;
    let orig = match origin {
        MessageOrigin::StepEffect { step } => SendOrigin::Step { step: step.clone() },
        MessageOrigin::DirectSeat { from_seat } => SendOrigin::Seat {
            seat: from_seat.clone(),
            role: from_role.as_ref().unwrap_or(to_role).clone(),
        },
        MessageOrigin::System => SendOrigin::System,
    };
    let meta = MessageMeta {
        fact_id: e.id(),
        case_id,
        to_role,
        message_kind,
        rendered,
        origin: &orig,
        at: e.at(),
    };
    record_message_and_queue_deliveries(&mut red.table, &sp, meta);
    Ok(())
}

fn apply_step(red: &mut WorldReducer, e: &Entry) -> Result<(), ReplayError> {
    let Fact::StepTaken {
        case_id,
        step,
        from,
        to,
        visit,
    } = e.fact()
    else {
        return Ok(());
    };
    let Some(pname) = red
        .table
        .cases
        .get(case_id)
        .map(|r| r.snapshot.protocol.clone())
    else {
        return Ok(());
    };
    let sp = spec_for(red, e.spec_version())?;
    let proto = proto_for(&sp, &pname)?;
    let mv = StepMove {
        step,
        from,
        to,
        visit: *visit,
    };
    let st = proto
        .step_by_name(step)
        .ok_or_else(|| impossible_step(case_id, &mv))?;
    red.table.state_seq = e
        .seq()
        .ok_or(ReplayError::InvalidSequence)?
        .as_u64()
        .saturating_sub(1);
    record_state_entry(&mut red.table, case_id, (proto, st, &mv), e.at())?;
    red.table.batch_answers.remove(case_id);
    Ok(())
}
