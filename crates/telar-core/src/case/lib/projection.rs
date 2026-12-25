use super::acks::{apply_ack_missed, mark_met, record_message_read};
use super::adoption::AdoptedVersion;
use super::computed::{BatchEvaluator, CaseSeams, RecordedPlugins, recorded_answers};
use super::delivery::{MessageMeta, apply_delivery_inner, record_message_and_queue_deliveries};
use super::effects::ChildOpenPolicy;
use super::moves::apply_projected_case_moved;
use super::needs::{PeerEval, case_awaited_cases};
use super::next_steps::{NextStep, compute_next_steps};
use super::queries::{
    Listing, MessageMove, OpenDebt, OpenReceipt, compute_message_moves, compute_open_receipts,
    compute_seat_debts, compute_spent_steps,
};
use super::read::{ReadScope, ReadSnapshot};
use super::reducer::{apply_open_projected, apply_t5a_fact};
use super::replay::{ReplayedWorld, build_replayed_world_for_seats, load_stored_spec_artifacts};
use super::rule_version::RuleVersion;
use super::steps::{mutate_case_data, record_state_entry};
use super::table_apply::{
    case_listens_for_check, impossible_step, proto_for, record_case_cancelled,
};
use super::unseated::UnseatedDebt;
use super::{
    ActiveWait, AnswerEvidence, AwaitedCheck, BatchAnswer, CasePhase, CaseSnapshot, CaseTable,
    ExactCheckArgs, LateAdvisory, PendingAction, ReplayError, Seams, StepMove, WorldReducer,
};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, DataMap, FactId, RoleBinding, RoleName, StepName,
    ValidatorRegistry,
};
use crate::seat::{Principal, SeatId, SeatLabels, SeatRecord};
use crate::trail::{
    Entry, ExtensionPoint, Fact, MessageOrigin, StoredEntry, StoredRulesArtifact,
    StoredSpecArtifact,
};
use crate::world::{SendOrigin, TimestampMs};
use std::collections::{BTreeMap, BTreeSet};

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

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProjectionHead {
    pub first_fact_id: Option<FactId>,
    pub last_seq: u64,
    pub last_fact_id: Option<FactId>,
}

pub type CaseGateContext<'a> = (Option<&'a ActiveWait>, Option<&'a CasesSpec>, Vec<NextStep>);

#[derive(Debug, Clone)]
pub struct SeatProjection {
    reducer: WorldReducer,
    head: ProjectionHead,
    last_at: Option<TimestampMs>,
}

impl SeatProjection {
    pub fn from_active_inputs(
        inputs: ActiveProjectionInputs,
        known_specs: &[CasesSpec],
        (vals, evals): Seams<'_>,
    ) -> Result<Self, ReplayError> {
        let head = check_head(&inputs.head)?;
        let mut red = WorldReducer::new();
        red.rules.load_stored(inputs.rules_artifacts)?;
        load_stored_spec_artifacts(&mut red, inputs.spec_artifacts, known_specs)?;
        let (mut entries, mut prev) = (Vec::with_capacity(inputs.entries.len()), 0);
        for raw in inputs.entries {
            let e = raw.check()?;
            let seq = e.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
            if seq <= prev || seq > head.last_seq {
                return Err(ReplayError::InvalidSequence);
            }
            prev = seq;
            entries.push(e);
        }
        let last_at = entries.iter().map(Entry::at).max();
        for batch in entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
            if let Some(first) = batch.first()
                && !matches!(
                    first.fact(),
                    Fact::SpecAdopted { .. } | Fact::RulesAdopted { .. }
                )
            {
                super::ordering::expire(&mut red.table, first.at());
            }
            let (mut plugins, mut memo) = (RecordedPlugins(&mut *evals), recorded_answers(batch)?);
            let mut eval = BatchEvaluator::new(&mut plugins, &mut memo);
            for e in batch {
                apply_entry(&mut red, e, (vals, &mut eval))?;
            }
            red.table.clear_batch_state();
        }
        for rec in red.table.cases.values() {
            for slot in super::table_apply::case_slots(&red.artifacts, Some(rec)) {
                red.table
                    .slot_cases
                    .entry(slot)
                    .or_default()
                    .insert(rec.snapshot.id.clone());
            }
        }
        red.table.state_seq = head.last_seq;
        Ok(Self {
            reducer: red,
            head,
            last_at,
        })
    }

    #[must_use]
    pub const fn state(&self) -> (&WorldReducer, &ProjectionHead) {
        (&self.reducer, &self.head)
    }

    #[must_use]
    pub const fn last_at(&self) -> Option<TimestampMs> {
        self.last_at
    }
    #[must_use]
    pub const fn seats(&self) -> &BTreeMap<SeatId, SeatRecord> {
        &self.reducer.table.seats
    }
    #[must_use]
    pub fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        self.reducer.snapshots()
    }
    #[must_use]
    pub fn case_unseated_debts(
        &self,
        case_id: &CaseId,
        bindings: &BTreeMap<RoleName, RoleBinding>,
        seams: Seams<'_>,
    ) -> Vec<UnseatedDebt> {
        super::unseated::projected_unseated(self, case_id, bindings, seams)
    }
    #[must_use]
    pub fn adopted_spec(&self) -> Option<&CasesSpec> {
        self.reducer
            .adopted()
            .and_then(|a| self.reducer.artifacts.get(&a.cases))
            .or_else(|| self.reducer.artifacts.values().next())
    }
    #[must_use]
    pub fn open_receipts(&self) -> Vec<OpenReceipt> {
        compute_open_receipts(&self.reducer.artifacts, &self.reducer.table)
    }
    #[must_use]
    pub fn debt_spent_steps(&self, debt: &OpenDebt) -> Option<Vec<StepName>> {
        compute_spent_steps(&self.reducer.artifacts, &self.reducer.table, debt)
    }
    #[must_use]
    pub fn case_check_outcome(
        &self,
        cid: &CaseId,
        check: &CheckId,
        args: &DataMap,
    ) -> Option<bool> {
        let obs = &self.reducer.table.cases.get(cid)?.observations;
        obs.get(&(check.clone(), ExactCheckArgs(args.clone())))
            .copied()
    }
    #[must_use]
    pub fn shown_debts(&self, (vals, evals): Seams<'_>) -> Vec<(SeatId, OpenDebt)> {
        let (a, t) = (&self.reducer.artifacts, &self.reducer.table);
        let active = t.seats.iter().filter(|(_, r)| r.as_active().is_some());
        active
            .flat_map(|(s, _)| {
                compute_seat_debts(a, t, (s, Listing::Answerable), (vals, &mut *evals))
                    .into_iter()
                    .map(|d| (s.clone(), d))
            })
            .collect()
    }
    #[must_use]
    pub fn message_moves(&self, cid: &CaseId, seams: Seams<'_>) -> Vec<MessageMove> {
        compute_message_moves(&self.reducer.artifacts, &self.reducer.table, cid, seams)
    }
    #[must_use]
    pub fn case_awaited_checks(&self, cid: &CaseId, seams: Seams<'_>) -> Vec<AwaitedCheck> {
        self.reducer.case_awaited_checks(cid, seams)
    }
    #[must_use]
    pub fn awaited_cases(&self, cid: &CaseId, (vals, evals): Seams<'_>) -> BTreeSet<CaseId> {
        let mut eval = PeerEval::Check(vals, evals);
        case_awaited_cases(
            (&self.reducer.artifacts, &self.reducer.table),
            cid,
            &mut eval,
        )
    }
    #[must_use]
    pub fn case_gate_context(&self, cid: &CaseId, seams: Seams<'_>) -> CaseGateContext<'_> {
        let (a, t) = (&self.reducer.artifacts, &self.reducer.table);
        let rec = t.cases.get(cid);
        (
            rec.and_then(|r| r.active_wait.as_ref()),
            rec.and_then(|r| a.get(r.snapshot.spec_version())),
            compute_next_steps(a, t, cid, seams),
        )
    }
    #[must_use]
    pub fn build_world_for_seats(&self, seat_ids: &[SeatId], seams: Seams<'_>) -> ReplayedWorld {
        build_replayed_world_for_seats(&self.reducer, seat_ids, seams)
    }
    #[must_use]
    pub fn read_snapshot(&self, principal: &Principal, seams: Seams<'_>) -> ReadSnapshot {
        ReadScope::new(&self.reducer.table, &self.reducer.artifacts, principal).snapshot(
            &self.reducer.artifacts,
            self.head.last_seq,
            seams,
        )
    }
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
    let ok = (last_seq == 0 && first_fact_id.is_none() && last_fact_id.is_none())
        || (last_seq > 0 && first_fact_id.is_some() && last_fact_id.is_some());
    ok.then_some(ProjectionHead {
        first_fact_id,
        last_seq,
        last_fact_id,
    })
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
    if let Fact::ExtensionObserved(obs) = f
        && matches!(obs.point(), ExtensionPoint::Input(_))
    {
        return red.apply_extension_observation(e, obs.clone());
    }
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
        && !method.is_computed()
    {
        let sp = spec_for(red, e.spec_version())?;
        if let Some(rec) = red.table.cases.get_mut(case_id)
            && let Ok(proto) = proto_for(&sp, &rec.snapshot.protocol)
            && case_listens_for_check(proto, rec, check, args)
        {
            let key = (check.clone(), ExactCheckArgs(args.clone()));
            rec.observations.insert(key.clone(), *ok);
            if let Some(slot) = rec.late_advisory_checks.get_mut(&key) {
                *slot = LateAdvisory::Observed;
            }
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
    super::ordering::apply_order(&mut red.table, case_id, st, e.at())?;
    record_state_entry(&mut red.table, case_id, (&sp, proto, st, &mv), e.at())?;
    red.table.batch_answers.remove(case_id);
    Ok(())
}
