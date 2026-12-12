use super::acks::{apply_ack_missed, apply_miss_open_refused};
use super::adoption;
use super::computed::{
    CaseEvaluator, CaseSeams, Selector, eval_std_computed, select_step, verify_check_method,
};
use super::delivery::{apply_delivery_fact, apply_hook_observed};
use super::effects::{ChildOpenPolicy, PendingEffect, step_open_child_blocked};
use super::moves::apply_case_moved;
use super::needs::{
    NeedInputs, PeerEval, UsedNeeds, cases_awaiting, cases_awaiting_slot, children_awaiting_parent,
    eval_need,
};
use super::reducer::{apply_open_t5a, apply_t5a_fact, has_open_children};
use super::rule_version::RuleVersion;
use super::steps::{apply_step_taken_t5a, step_bound_blocked};
use super::wait_withdraw::{
    apply_case_withdrawn, apply_wait_cleared, apply_wait_recorded, queue_settled_waits,
};
use super::{
    AwaitedCheck, CasePhase, CaseRecord, CaseSnapshot, CaseTable, CheckArgProblem, ComputedHolds,
    ExactCheckArgs, LateAdvisory, ReplayError, Seams, StepMove, WaitClearMode, WorldReducer,
};
use crate::protocol::{
    ArgValue, CaseField, CaseId, CasesHash, CasesSpec, CheckId, CheckKind, DataMap, EvaluatorId,
    ExactJson, FactId, NeedSpec, ObserverId, ProtocolName, ProtocolSpec, SlotLimit, SlotName,
    StateName, StepSpec, ValidatorRegistry, cmp_data_map, validate_data_map,
};
use crate::seat::SeatId;
use crate::trail::{
    BatchId, CheckMethod, ChildEndOutcome, Entry, ExtensionObservation, ExtensionPoint, Fact,
    MessageOrigin::DirectSeat, StepIndex, WaitTarget,
};
use crate::world::TimestampMs;
use core::cmp::Ordering;
use core::fmt::Display;
use std::collections::{BTreeMap, BTreeSet};

impl WorldReducer {
    pub(super) fn new() -> Self {
        Self {
            artifacts: BTreeMap::new(),
            table: CaseTable::default(),
            extension_observations: BTreeMap::new(),
            adoption: None,
            rules: adoption::RulesState::default(),
        }
    }

    pub(super) fn register_artifact(&mut self, spec: CasesSpec) {
        self.artifacts.insert(spec.cases_hash().clone(), spec);
    }

    pub(super) fn snapshots(&self) -> BTreeMap<CaseId, CaseSnapshot> {
        self.table
            .cases
            .iter()
            .map(|(id, rec)| (id.clone(), rec.snapshot.clone()))
            .collect()
    }

    pub(super) fn snapshot(&self, id: &CaseId) -> Option<&CaseSnapshot> {
        self.table.cases.get(id).map(|rec| &rec.snapshot)
    }

    pub(super) const fn artifacts(&self) -> &BTreeMap<CasesHash, CasesSpec> {
        &self.artifacts
    }

    pub(super) const fn table(&self) -> &CaseTable {
        &self.table
    }

    pub(super) const fn extension_observations(
        &self,
    ) -> &BTreeMap<StepIndex, ExtensionObservation> {
        &self.extension_observations
    }

    pub(super) const fn adopted(&self) -> Option<&adoption::AdoptedVersion> {
        self.adoption.as_ref()
    }

    pub(super) fn snapshot_batch_state(
        &self,
    ) -> (CaseTable, BTreeMap<StepIndex, ExtensionObservation>) {
        (self.table.clone(), self.extension_observations.clone())
    }

    pub(super) fn restore_batch_state(
        &mut self,
        (table, extension_observations): (CaseTable, BTreeMap<StepIndex, ExtensionObservation>),
    ) {
        self.table = table;
        self.extension_observations = extension_observations;
    }

    pub(super) fn record_adoption(&mut self, version: adoption::AdoptedVersion) {
        self.table.adopted_spec = Some(version.cases.clone());
        self.adoption = Some(version);
    }

    pub(super) fn set_slot_limits(&mut self, limits: BTreeMap<SlotName, SlotLimit>) {
        self.table.slot_limits = limits;
    }

    pub(super) fn check_extension_observation(
        &self,
        spec_hash: &CasesHash,
        obs: &ExtensionObservation,
    ) -> Result<(), ReplayError> {
        if !self.artifacts.contains_key(spec_hash) {
            return Err(ReplayError::MissingSpecArtifact {
                cases_hash: spec_hash.as_str().to_owned(),
            });
        }
        if self.extension_observations.contains_key(&obs.step_index()) {
            return Err(ReplayError::DuplicateExtensionObservation {
                step_index: obs.step_index().as_u64(),
            });
        }
        Ok(())
    }

    pub(super) fn apply_extension_observation(
        &mut self,
        entry: &Entry,
        obs: ExtensionObservation,
    ) -> Result<(), ReplayError> {
        self.check_extension_observation(entry.spec_version(), &obs)?;
        if let ExtensionPoint::Input(n) = obs.point()
            && n.as_str() == "telar.ask"
            && let Some(ext) = obs.extensions().and_then(|e| e.exact_entries().get(n))
            && let Some(s) = ext.get("seat").and_then(ExactJson::as_str)
        {
            let (id, at) = (entry.id().as_str().to_owned(), entry.at().as_i64());
            let (ix, map) = (obs.step_index().as_u64(), &mut self.table.open_asks);
            map.entry(s.to_owned()).or_default().push((id, at, ix));
        }
        self.extension_observations.insert(obs.step_index(), obs);
        Ok(())
    }

    pub(super) fn apply_entry(
        &mut self,
        entry: &Entry,
        validators: &ValidatorRegistry,
        evaluators: &mut dyn CaseEvaluator,
        rule_version: RuleVersion,
    ) -> Result<(), ReplayError> {
        if let Fact::ExtensionObserved(obs) = entry.fact()
            && matches!(obs.point(), ExtensionPoint::Input(_))
        {
            return self.apply_extension_observation(entry, obs.clone());
        }
        apply_entry_to_table(
            &self.artifacts,
            &mut self.table,
            entry,
            (validators, evaluators),
            ChildOpenPolicy {
                adopted: self
                    .adoption
                    .as_ref()
                    .and_then(|adopted| self.artifacts.get(&adopted.cases)),
                rule_version,
            },
        )
    }

    pub(super) fn replace_table(&mut self, table: CaseTable) {
        self.table = table;
    }

    pub(super) fn apply_input_observations(&mut self, batch: &[Entry]) -> Result<(), ReplayError> {
        for entry in batch {
            if let Fact::ExtensionObserved(obs) = entry.fact()
                && matches!(obs.point(), ExtensionPoint::Input(_))
            {
                self.apply_extension_observation(entry, obs.clone())?;
            }
        }
        Ok(())
    }

    pub(super) fn awaited_checks(&self, (validators, evaluators): Seams<'_>) -> Vec<AwaitedCheck> {
        let mut seen: BTreeMap<AwaitedKey, usize> = BTreeMap::new();
        let mut out: Vec<AwaitedCheck> = Vec::new();
        for rec in self.table.cases.values() {
            for item in self.awaited_by(rec, (validators, &mut *evaluators)) {
                merge_awaited_check(&mut seen, &mut out, item);
            }
        }
        out
    }

    pub(super) fn case_awaited_checks(
        &self,
        case_id: &CaseId,
        seams: Seams<'_>,
    ) -> Vec<AwaitedCheck> {
        (self.table.cases.get(case_id)).map_or_else(Vec::new, |rec| self.awaited_by(rec, seams))
    }

    fn awaited_by(&self, rec: &CaseRecord, seams: Seams<'_>) -> Vec<AwaitedCheck> {
        let Some(spec) = self.artifacts.get(&rec.snapshot.spec_version) else {
            return Vec::new();
        };
        let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
            return Vec::new();
        };
        awaited_checks_for_record(&self.artifacts, (spec, proto), &self.table, rec, seams)
    }

    pub(super) fn verify_batch_complete(
        &mut self,
        batch_id: &BatchId,
        seams: CaseSeams<'_>,
    ) -> Result<(), ReplayError> {
        verify_table_batch_complete(&self.artifacts, &mut self.table, batch_id, seams)
    }

    #[must_use]
    pub fn batch_state_is_clear(&self) -> bool {
        let Ok(bid) = BatchId::new("b-000001") else {
            return false;
        };
        let t = &self.table;
        verify_batch_pending_clear(t, &bid).is_ok()
            && verify_batch_deliveries_settled(t, &bid).is_ok()
            && t.batch_messages.is_empty()
            && t.batch_entered.is_empty()
            && t.batch_touched.is_empty()
            && t.batch_checks.is_empty()
            && t.batch_moved_with_wait.is_empty()
            && t.batch_bound_with_wait.is_empty()
            && t.wait_clear_mode == WaitClearMode::Current
    }
}

fn verify_batch_pending_clear(table: &CaseTable, batch_id: &BatchId) -> Result<(), ReplayError> {
    if !table.pending_effects.is_empty() {
        return Err(ReplayError::IncompleteBatchPendingEffects {
            batch_id: batch_id.as_str().to_owned(),
        });
    }
    if let Some(cid) = table
        .batch_answers
        .keys()
        .chain(table.batch_authorizations.keys())
        .next()
    {
        return Err(ReplayError::OrphanBatchEvidence {
            batch_id: batch_id.as_str().to_owned(),
            case_id: cid.as_str().to_owned(),
        });
    }
    if let Some(cid) = table.pending_wait_replace.keys().next() {
        return Err(ReplayError::InvalidWait {
            case_id: cid.as_str().to_owned(),
            reason: String::from(
                "wait-cleared with cause replaced must be followed by case-wait-recorded in the same batch",
            ),
        });
    }
    let final_pending = table.batch_touched.iter().filter(|id| {
        (table.cases.get(*id))
            .is_some_and(|rec| rec.snapshot.phase == CasePhase::FinalPendingEffects)
    });
    if let Some(cid) = table
        .pending_aborts
        .keys()
        .chain(table.pending_withdraws.keys())
        .chain(table.pending_wait_clears.keys())
        .chain(table.pending_child_ended.keys())
        .chain(final_pending)
        .next()
    {
        return Err(ReplayError::IncompleteBatch {
            batch_id: batch_id.as_str().to_owned(),
            case_id: cid.as_str().to_owned(),
        });
    }
    Ok(())
}

pub(super) fn verify_table_batch_complete(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    batch_id: &BatchId,
    (validators, evaluators): CaseSeams<'_>,
) -> Result<(), ReplayError> {
    verify_batch_pending_clear(table, batch_id)?;
    let mut sel = Selector {
        validators,
        evaluators,
    };
    for id in &table.batch_touched {
        verify_no_step_left(artifacts, table, (batch_id, id), &mut sel)?;
    }
    verify_batch_deliveries_settled(table, batch_id)?;
    table.clear_batch_state();
    Ok(())
}

fn verify_batch_deliveries_settled(
    table: &CaseTable,
    batch_id: &BatchId,
) -> Result<(), ReplayError> {
    if let Some(pending) = table.pending_deliveries.front() {
        return Err(ReplayError::IncompleteBatchPendingDelivery {
            batch_id: batch_id.as_str().to_owned(),
            case_id: pending.case_id.as_str().to_owned(),
        });
    }
    if table.pending_hook_observation.is_some() {
        return Err(ReplayError::InvalidDelivery {
            case_id: String::new(),
            reason: String::from("orphan send hook observation at end of batch"),
        });
    }
    Ok(())
}
fn verify_no_step_left(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (batch_id, id): (&BatchId, &CaseId),
    sel: &mut Selector<'_>,
) -> Result<(), ReplayError> {
    let undecided = |reason: String| ReplayError::UndecidedBatch {
        batch_id: batch_id.as_str().to_owned(),
        case_id: id.as_str().to_owned(),
        reason,
    };
    let Some(rec) = table.cases.get(id) else {
        return Ok(());
    };
    let recorded = table.batch_checks.get(id).map_or(&[][..], Vec::as_slice);
    let Some(spec) = artifacts.get(&rec.snapshot.spec_version) else {
        return Ok(());
    };
    let Some(proto) = spec.protocols().get(&rec.snapshot.protocol) else {
        return Ok(());
    };
    let decision = select_step(artifacts, table, (spec, proto), id, sel)
        .map_err(|e| undecided(e.to_string()))?;
    if let Some(step) = decision.step {
        return Err(ReplayError::IncompleteBatchPendingStep {
            batch_id: batch_id.as_str().to_owned(),
            case_id: id.as_str().to_owned(),
            step: step.name.as_str().to_owned(),
        });
    }
    if decision.facts != recorded {
        return Err(undecided(String::from(UNDECIDED_CHECKS)));
    }
    Ok(())
}

pub(super) const UNDECIDED_CHECKS: &str = "recorded checks are not the ones its decision rests on";

pub(super) fn apply_entry_to_table(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    entry: &Entry,
    seams: CaseSeams<'_>,
    policy: ChildOpenPolicy<'_>,
) -> Result<(), ReplayError> {
    let spec_hash = entry.spec_version();
    let spec = artifacts
        .get(spec_hash)
        .ok_or_else(|| ReplayError::MissingSpecArtifact {
            cases_hash: spec_hash.as_str().to_owned(),
        })?;
    let target = (entry.fact(), entry.id());
    let cid = entry.fact().case_id();
    let old = cid.map(|id| (id, case_slots(artifacts, table.cases.get(id))));
    apply_fact_to_table(artifacts, table, (spec, entry.at(), policy), target, seams)?;
    if let Some((id, prev)) = old {
        let next = case_slots(artifacts, table.cases.get(id));
        let sc = &mut table.slot_cases;
        for s in prev.difference(&next) {
            if sc.get_mut(s).is_some_and(|x| x.remove(id) && x.is_empty()) {
                sc.remove(s);
            }
        }
        for s in next.difference(&prev) {
            sc.entry(s.clone()).or_default().insert(id.clone());
        }
    }
    record_case_activity(table, entry);
    if let Fact::CaseOpened { case_id, .. } | Fact::StepTaken { case_id, .. } = entry.fact() {
        table.batch_entered.insert(case_id.clone());
    }
    let touched = touched_cases(table, entry.fact());
    table.batch_touched.extend(touched);
    let waiters = cases_awaiting(artifacts, table, entry.fact());
    table.batch_touched.extend(waiters);
    table
        .batch_touched
        .extend(children_awaiting_parent(artifacts, table, entry.fact()));
    table
        .batch_touched
        .extend(cases_awaiting_slot(artifacts, table, entry.fact()));
    Ok(())
}

pub(super) fn case_slots(
    a: &BTreeMap<CasesHash, CasesSpec>,
    r: Option<&CaseRecord>,
) -> BTreeSet<SlotName> {
    let mut out = BTreeSet::new();
    let Some(r) = r else { return out };
    let open = r.snapshot.phase == CasePhase::Open;
    let live = open || r.snapshot.phase == CasePhase::FinalPendingEffects;
    let sp = live.then(|| a.get(&r.snapshot.spec_version)).flatten();
    if let Some(p) = sp.and_then(|s| s.protocols().get(&r.snapshot.protocol)) {
        let st = &r.snapshot.state;
        for (n, ss) in &p.slots {
            if ss.contains(st) {
                out.insert(n.clone());
            }
        }
        for t in p.steps.iter().filter(|t| open && &t.from == st) {
            out.extend(t.slot_needs().into_iter().cloned());
        }
    }
    out
}

fn touched_cases(table: &CaseTable, fact: &Fact) -> Vec<CaseId> {
    let parent_of = |case_id: &CaseId| {
        table
            .cases
            .get(case_id)
            .and_then(|rec| rec.snapshot.parent.clone())
    };
    match fact {
        Fact::CaseOpened {
            case_id, parent, ..
        } => [Some(case_id.clone()), parent.clone()]
            .into_iter()
            .flatten()
            .collect(),
        Fact::StepTaken { case_id, .. }
        | Fact::CaseDataRecorded { case_id, .. }
        | Fact::CaseMoved { case_id, .. } => [Some(case_id.clone()), parent_of(case_id)]
            .into_iter()
            .flatten()
            .collect(),
        Fact::ChildEnded { parent_case_id, .. } => vec![parent_case_id.clone()],
        Fact::CheckObserved { case_id, .. }
        | Fact::AnswerRecorded { case_id, .. }
        | Fact::AuthorizationRecorded { case_id, .. }
        | Fact::MessageRecorded { case_id, .. }
        | Fact::BoundLimitReached { case_id, .. }
        | Fact::BoundResolved { case_id, .. } => vec![case_id.clone()],
        Fact::SpecAdopted { .. }
        | Fact::RulesAdopted { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::ClockAdvanced { .. }
        | Fact::MessageDelivered(_)
        | Fact::MessageWithheld { .. }
        | Fact::MessageRead { .. }
        | Fact::MessageAcked { .. }
        | Fact::AckMissed { .. }
        | Fact::AckMissOpenRefused { .. }
        | Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::ExtensionObserved(_)
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. }
        | Fact::WorkRecorded { .. }
        | Fact::CaseWaitRecorded { .. }
        | Fact::CaseWaitCleared { .. }
        | Fact::CaseWithdrawn { .. } => Vec::new(),
    }
}

fn unjustified_ack_fact(fact: &Fact) -> ReplayError {
    ReplayError::UnjustifiedAckFact {
        kind: fact.kind_str().to_owned(),
        reason: String::from("this engine does not record acks or deadlines"),
    }
}

fn apply_fact_to_table(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    (spec, at, policy): (&CasesSpec, TimestampMs, ChildOpenPolicy<'_>),
    (fact, fact_id): (&Fact, &FactId),
    seams: CaseSeams<'_>,
) -> Result<(), ReplayError> {
    match fact {
        Fact::SpecAdopted { .. } | Fact::CaseMoved { .. } | Fact::RulesAdopted { .. } => {
            apply_adoption_or_move((artifacts, table), (spec, policy.adopted), fact, seams.0)
        }
        Fact::CaseOpened { .. } => apply_open_t5a(artifacts, table, (spec, at), fact, seams.0),
        Fact::CheckObserved {
            case_id: id,
            check,
            args,
            ok,
            method,
            ..
        } => apply_check_observed(table, spec, (fact, (id, check, args, *ok)), method, seams),
        Fact::StepTaken { .. } => {
            apply_step_fact(artifacts, table, (spec, at, policy), fact, seams)
        }
        Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::CaseWaitRecorded { .. }
        | Fact::CaseWaitCleared { .. }
        | Fact::CaseWithdrawn { .. } => {
            apply_case_lifecycle(artifacts, table, spec, (fact, fact_id), seams)
        }
        Fact::ExtensionObserved(obs) => apply_hook_observed(table, spec, obs),
        Fact::MessageDelivered(_) | Fact::MessageWithheld { .. } => {
            apply_delivery_fact(table, spec, at, fact)
        }
        Fact::AckMissed { .. } => {
            apply_ack_missed(table, artifacts, (spec, seams.0, policy), at, fact)
        }
        Fact::AckMissOpenRefused { .. } => apply_miss_open_refused(table, fact),
        Fact::ClockAdvanced { .. } | Fact::MessageRead { .. } | Fact::MessageAcked { .. } => {
            Err(unjustified_ack_fact(fact))
        }
        Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. }
        | Fact::MessageRecorded { .. }
        | Fact::CaseDataRecorded { .. }
        | Fact::BoundLimitReached { .. }
        | Fact::BoundResolved { .. }
        | Fact::ChildEnded { .. }
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. }
        | Fact::WorkRecorded { .. } => {
            apply_t5a_fact(artifacts, table, (spec, at), (fact, fact_id), seams)
        }
    }
}

fn apply_adoption_or_move(
    world: (&BTreeMap<CasesHash, CasesSpec>, &mut CaseTable),
    target: (&CasesSpec, Option<&CasesSpec>),
    fact: &Fact,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    if matches!(fact, Fact::SpecAdopted { .. }) {
        return Ok(());
    }
    if matches!(fact, Fact::RulesAdopted { .. }) {
        return Err(ReplayError::InvalidAdoption {
            reason: String::from("rules-adopted shares its batch with other facts"),
        });
    }
    apply_case_moved(world, target, fact, validators)
}

fn apply_case_lifecycle(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    spec: &CasesSpec,
    (fact, fact_id): (&Fact, &FactId),
    seams: CaseSeams<'_>,
) -> Result<(), ReplayError> {
    if let Fact::CaseClosed { case_id, state } = fact {
        return apply_case_closed(table, spec, case_id, state);
    }
    if let Fact::CaseCancelled { case_id, reason } = fact {
        return apply_case_cancelled(table, spec, case_id, reason.as_str());
    }
    if let Fact::CaseWaitRecorded { .. } = fact {
        return apply_wait_recorded(artifacts, table, spec, fact, seams);
    }
    if let Fact::CaseWaitCleared { case_id, cause } = fact {
        return apply_wait_cleared(table, spec, case_id, *cause);
    }
    if let Fact::CaseWithdrawn { .. } = fact {
        return apply_case_withdrawn(table, spec, (fact, fact_id), seams.0);
    }
    Ok(())
}

fn apply_step_fact(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &mut CaseTable,
    (spec, at, policy): (&CasesSpec, TimestampMs, ChildOpenPolicy<'_>),
    fact: &Fact,
    seams: CaseSeams<'_>,
) -> Result<(), ReplayError> {
    let Fact::StepTaken {
        case_id,
        step,
        from,
        to,
        visit,
    } = fact
    else {
        return Ok(());
    };
    let mv = StepMove {
        step,
        from,
        to,
        visit: *visit,
    };
    apply_step_taken_t5a((artifacts, table), (spec, at, policy), case_id, &mv, seams)
}

pub(super) fn join_display<T: Display>(items: Vec<T>) -> String {
    items
        .into_iter()
        .map(|e| e.to_string())
        .collect::<Vec<_>>()
        .join("; ")
}

type CheckFields<'a> = (&'a CaseId, &'a CheckId, &'a DataMap, bool);

pub(super) fn validate_check_observation(
    spec: &CasesSpec,
    check: &CheckId,
    args: &DataMap,
    validators: &ValidatorRegistry,
) -> Result<(), CheckArgProblem> {
    let Some(decl) = spec.checks().get(check) else {
        return Err(CheckArgProblem::UnknownCheck);
    };
    let errs = validate_data_map(&decl.input_schema, args, spec.schemas(), validators);
    if errs.is_empty() {
        Ok(())
    } else {
        Err(CheckArgProblem::InvalidArgs(join_display(errs)))
    }
}

fn verify_observed_args(
    spec: &CasesSpec,
    (case_id, check, args, ok): CheckFields<'_>,
    method: &CheckMethod,
    validators: &ValidatorRegistry,
) -> Result<(), ReplayError> {
    let advisory_invalid = matches!(
        method,
        CheckMethod::ComputedInvalidArgs { .. } | CheckMethod::ObservedInvalidArgs
    ) && !ok
        && spec.checks().get(check).is_some_and(|d| d.advisory);
    match validate_check_observation(spec, check, args, validators) {
        Ok(()) => Ok(()),
        Err(CheckArgProblem::InvalidArgs(_)) if advisory_invalid => Ok(()),
        Err(CheckArgProblem::UnknownCheck) => Err(ReplayError::UnknownCheck {
            case_id: case_id.as_str().to_owned(),
            check: check.as_str().to_owned(),
        }),
        Err(CheckArgProblem::InvalidArgs(message)) => Err(ReplayError::InvalidCheckArgs {
            case_id: case_id.as_str().to_owned(),
            check: check.as_str().to_owned(),
            message,
        }),
    }
}

fn apply_check_observed(
    table: &mut CaseTable,
    spec: &CasesSpec,
    (fact, fields @ (case_id, check, args, ok)): (&Fact, CheckFields<'_>),
    method: &CheckMethod,
    (validators, evaluators): CaseSeams<'_>,
) -> Result<(), ReplayError> {
    let record = require_pinned_case(table, case_id, spec.cases_hash())?;
    if record.snapshot.phase != CasePhase::Open {
        return Err(ReplayError::ObservationOnClosedCase {
            case_id: case_id.as_str().to_owned(),
        });
    }
    verify_observed_args(spec, fields, method, validators)?;
    verify_check_method(
        spec,
        (case_id, check, args, ok),
        method,
        (validators, evaluators),
    )?;
    if method.is_computed() {
        table
            .batch_checks
            .entry(case_id.clone())
            .or_default()
            .push(fact.clone());
        return Ok(());
    }
    let proto = proto_for(spec, &record.snapshot.protocol)?;
    if case_listens_for_check(proto, record, check, args) {
        let key = (check.clone(), ExactCheckArgs(args.clone()));
        record.observations.insert(key.clone(), ok);
        if let Some(slot) = record.late_advisory_checks.get_mut(&key) {
            *slot = LateAdvisory::Observed;
        }
        if ok {
            queue_settled_waits(table);
        }
    }
    Ok(())
}

fn ensure_close_pending_clear(table: &CaseTable, case_id: &CaseId) -> Result<(), ReplayError> {
    if table
        .pending_effects
        .iter()
        .any(|eff| eff.owner_case_id() == case_id)
    {
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("pending step effects remain"),
        });
    }
    if table.pending_wait_clears.contains_key(case_id) {
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("pending wait clear remains"),
        });
    }
    if table
        .pending_child_ended
        .values()
        .any(|(pid, _, _)| pid == case_id)
    {
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("pending child-ended notifications remain"),
        });
    }
    Ok(())
}

fn apply_case_closed(
    table: &mut CaseTable,
    spec: &CasesSpec,
    case_id: &CaseId,
    state: &StateName,
) -> Result<(), ReplayError> {
    ensure_close_pending_clear(table, case_id)?;
    let has_open = table
        .cases
        .get(case_id)
        .is_some_and(|rec| has_open_children(table, rec));
    let record = require_pinned_case(table, case_id, spec.cases_hash())?;
    let proto = proto_for(spec, &record.snapshot.protocol)?;
    if record.snapshot.phase != CasePhase::FinalPendingEffects
        || &record.snapshot.state != state
        || !proto.is_final(state)
    {
        let reason = format!(
            "cannot close case in phase {} state {}",
            record.snapshot.phase.as_str(),
            record.snapshot.state
        );
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason,
        });
    }
    if has_open {
        return Err(ReplayError::InvalidClose {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("open children remain"),
        });
    }
    record.snapshot.phase = CasePhase::Closed;
    let parent_meta = record
        .snapshot
        .parent
        .clone()
        .map(|pid| (pid, record.snapshot.protocol.clone()));
    if let Some((pid, proto_name)) = parent_meta {
        table
            .pending_child_ended
            .insert(case_id.clone(), (pid, proto_name, ChildEndOutcome::Closed));
    }
    queue_settled_waits(table);
    Ok(())
}

fn consume_pending_cancel(
    table: &mut CaseTable,
    case_id: &CaseId,
    reason: &str,
) -> Result<Option<CaseId>, ReplayError> {
    if table.pending_effects.is_empty() {
        return Ok(None);
    }
    let Some(PendingEffect::CancelChild {
        owner_case_id,
        child_case_id,
        reason: expected,
    }) = table.pending_effects.front()
    else {
        return Err(ReplayError::InvalidCancel {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("case-cancelled does not match pending effect"),
        });
    };
    if child_case_id != case_id || expected.as_str() != reason {
        return Err(ReplayError::InvalidCancel {
            case_id: case_id.as_str().to_owned(),
            reason: String::from("case-cancelled does not match pending effect"),
        });
    }
    let owner = owner_case_id.clone();
    table.pending_effects.pop_front();
    Ok(Some(owner))
}

fn queue_cancelled_child_ended(
    table: &mut CaseTable,
    (case_id, pid, proto): (&CaseId, CaseId, ProtocolName),
    cancel_owner: Option<CaseId>,
) {
    table.pending_child_ended.insert(
        case_id.clone(),
        (pid.clone(), proto.clone(), ChildEndOutcome::Cancelled),
    );
    if let Some(owner_case_id) = cancel_owner {
        table
            .pending_effects
            .push_front(PendingEffect::CancelChildEnded {
                owner_case_id,
                parent_case_id: pid,
                child_case_id: case_id.clone(),
                protocol: proto,
            });
    }
}

fn check_pending_cancel_reason(
    table: &mut CaseTable,
    case_id: &CaseId,
    reason: &str,
) -> Result<(), ReplayError> {
    let inv = |msg: String| ReplayError::InvalidCancel {
        case_id: case_id.as_str().to_owned(),
        reason: msg,
    };
    if let Some(expected) = table.pending_aborts.remove(case_id)
        && expected.as_str() != reason
    {
        return Err(inv(format!(
            "cancel reason {reason:?} disagrees with abort note {:?}",
            expected.as_str()
        )));
    }
    if let Some(expected) = table.pending_withdraws.remove(case_id)
        && expected.as_str() != reason
    {
        return Err(inv(format!(
            "cancel reason {reason:?} disagrees with withdraw reason {:?}",
            expected.as_str()
        )));
    }
    Ok(())
}

fn apply_case_cancelled(
    table: &mut CaseTable,
    spec: &CasesSpec,
    case_id: &CaseId,
    reason: &str,
) -> Result<(), ReplayError> {
    let inv = |msg: String| ReplayError::InvalidCancel {
        case_id: case_id.as_str().to_owned(),
        reason: msg,
    };
    let cancel_owner = consume_pending_cancel(table, case_id, reason)?;
    if table
        .pending_effects
        .iter()
        .any(|eff| eff.owner_case_id() == case_id)
    {
        return Err(inv(String::from("pending effects remain")));
    }
    let has_open = table
        .cases
        .get(case_id)
        .is_some_and(|r| has_open_children(table, r));
    let record = require_pinned_case(table, case_id, spec.cases_hash())?;
    if !matches!(
        record.snapshot.phase,
        CasePhase::Open | CasePhase::FinalPendingEffects
    ) {
        return Err(inv(format!(
            "case is already in terminal phase {}",
            record.snapshot.phase.as_str()
        )));
    }
    if has_open {
        return Err(inv(String::from("open children remain")));
    }
    check_pending_cancel_reason(table, case_id, reason)?;
    if let Some((pid, proto)) = record_case_cancelled(table, case_id, reason) {
        queue_cancelled_child_ended(table, (case_id, pid, proto), cancel_owner);
    }
    queue_settled_waits(table);
    Ok(())
}

pub(super) fn record_case_cancelled(
    t: &mut CaseTable,
    c: &CaseId,
    reason: &str,
) -> Option<(CaseId, ProtocolName)> {
    t.pending_wait_clears.remove(c);
    let r = t.cases.get_mut(c)?;
    (r.snapshot.phase, r.snapshot.cancel_reason) = (CasePhase::Cancelled, Some(reason.to_owned()));
    r.observations.clear();
    (r.pending_bound, r.active_wait) = (None, None);
    r.snapshot
        .parent
        .clone()
        .map(|pid| (pid, r.snapshot.protocol.clone()))
}

pub(super) fn require_pinned_case<'a>(
    table: &'a mut CaseTable,
    case_id: &CaseId,
    spec_version: &CasesHash,
) -> Result<&'a mut CaseRecord, ReplayError> {
    let record = table
        .cases
        .get_mut(case_id)
        .ok_or_else(|| ReplayError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        })?;
    if &record.snapshot.spec_version != spec_version {
        return Err(ReplayError::PinnedVersionMismatch {
            case_id: case_id.as_str().to_owned(),
            expected: record.snapshot.spec_version.as_str().to_owned(),
            actual: spec_version.as_str().to_owned(),
        });
    }
    Ok(record)
}

pub(super) fn impossible_step(case_id: &CaseId, mv: &StepMove<'_>) -> ReplayError {
    ReplayError::ImpossibleTransition {
        case_id: case_id.as_str().to_owned(),
        step: mv.step.as_str().to_owned(),
        from: mv.from.as_str().to_owned(),
        to: mv.to.as_str().to_owned(),
        visit: mv.visit.as_i64().unsigned_abs(),
    }
}

pub(super) fn proto_for<'a>(
    spec: &'a CasesSpec,
    p: &ProtocolName,
) -> Result<&'a ProtocolSpec, ReplayError> {
    spec.protocols()
        .get(p)
        .ok_or_else(|| ReplayError::UnknownProtocol {
            protocol: p.as_str().to_owned(),
            cases_hash: spec.cases_hash().as_str().to_owned(),
        })
}

pub(super) fn resolve_args(
    args: &BTreeMap<String, ArgValue>,
    case_id: &CaseId,
    data: &DataMap,
) -> Option<DataMap> {
    args.iter()
        .map(|(k, v)| {
            let val = match v {
                ArgValue::Field(f) => data.get(f)?.clone(),
                ArgValue::Literal(v) => v.clone(),
                ArgValue::Case(CaseField::Id) => ExactJson::String(case_id.as_str().to_owned()),
                ArgValue::Answer(_) | ArgValue::Seat(_) | ArgValue::Cause(_) => return None,
            };
            Some((k.clone(), val))
        })
        .collect()
}

pub(super) fn need_ruled_out(
    spec: &CasesSpec,
    rec: &CaseRecord,
    computed: &ComputedHolds,
    need: &NeedSpec,
) -> bool {
    match need {
        NeedSpec::Check {
            check,
            args,
            expect,
        } => {
            let is_std = spec.checks().get(check).is_some_and(|decl| {
                !decl.advisory && matches!(decl.kind, CheckKind::Computed(EvaluatorId::Std(_)))
            });
            is_std
                && resolve_args(args, &rec.snapshot.id, &rec.snapshot.data).is_some_and(
                    |resolved| {
                        let key = (check.clone(), ExactCheckArgs(resolved));
                        computed.get(&key) == Some(&!*expect)
                    },
                )
        }
        NeedSpec::Any { of } => {
            !of.is_empty() && of.iter().all(|b| need_ruled_out(spec, rec, computed, b))
        }
        NeedSpec::Answer { .. }
        | NeedSpec::Authorization(_)
        | NeedSpec::Children { .. }
        | NeedSpec::CasesEnded { .. }
        | NeedSpec::Parent(_)
        | NeedSpec::Slot { .. }
        | NeedSpec::Message { .. }
        | NeedSpec::BoundReached { .. } => false,
    }
}

pub(super) fn std_computed_unless_ruled_out(
    seams: Seams<'_>,
    spec: &CasesSpec,
    rec: &CaseRecord,
    step: &StepSpec,
) -> Option<ComputedHolds> {
    let computed = eval_std_computed(seams, spec, rec, &step.needs);
    let ruled_out = step
        .needs
        .iter()
        .any(|n| need_ruled_out(spec, rec, &computed, n));
    (!ruled_out).then_some(computed)
}

pub(super) fn any_need_already_met(
    world: (&BTreeMap<CasesHash, CasesSpec>, &CaseTable),
    ctx: (&ProtocolSpec, &StateName),
    need: &NeedSpec,
    (rec, computed): (&CaseRecord, &ComputedHolds),
    eval: &mut PeerEval<'_>,
) -> bool {
    let inputs = NeedInputs {
        computed: Some(computed),
        ..NeedInputs::default()
    };
    let mut used = UsedNeeds::default();
    matches!(
        eval_need(
            world,
            ctx,
            need,
            (rec.snapshot.id(), inputs),
            (&mut used, eval)
        ),
        Ok(true)
    )
}

type AwaitedCtx<'a> = (
    &'a BTreeMap<CasesHash, CasesSpec>,
    &'a CasesSpec,
    &'a ProtocolSpec,
    &'a StateName,
);
type AwaitedTarget<'a> = (
    &'a CaseTable,
    &'a CaseRecord,
    &'a ComputedHolds,
    &'a ValidatorRegistry,
);
type AwaitedAcc<'a> = (
    &'a mut BTreeSet<(CheckId, ExactCheckArgs)>,
    &'a mut Vec<AwaitedCheck>,
);

pub(super) fn awaited_checks_for_record(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    (spec, proto): (&CasesSpec, &ProtocolSpec),
    table: &CaseTable,
    rec: &CaseRecord,
    (validators, evaluators): Seams<'_>,
) -> Vec<AwaitedCheck> {
    if rec.snapshot.phase != CasePhase::Open {
        return Vec::new();
    }
    let mut seen: BTreeSet<(CheckId, ExactCheckArgs)> = BTreeSet::new();
    let mut out = Vec::new();
    for step in proto.steps.iter().filter(|s| {
        s.from == rec.snapshot.state
            && !step_bound_blocked(rec, s)
            && !step_open_child_blocked((artifacts, table), (&rec.snapshot.id, s), validators)
    }) {
        let seams: Seams<'_> = (validators, &mut *evaluators);
        let Some(computed) = std_computed_unless_ruled_out(seams, spec, rec, step) else {
            continue;
        };
        let mut eval = PeerEval::Check(validators, &mut *evaluators);
        collect_awaited_in_needs(
            (artifacts, spec, proto, &step.from),
            (table, rec, &computed, validators),
            &step.needs,
            (&mut seen, &mut out),
            &mut eval,
        );
    }
    collect_awaited_late_advisory_checks((spec, validators), rec, (&mut seen, &mut out));
    collect_awaited_wait_checks(spec, rec, (&mut seen, &mut out));
    out
}

fn collect_awaited_late_advisory_checks(
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    rec: &CaseRecord,
    (seen, out): AwaitedAcc<'_>,
) {
    for ((check, args), state) in &rec.late_advisory_checks {
        if *state != LateAdvisory::Pending {
            continue;
        }
        let Some(decl) = spec
            .checks()
            .get(check)
            .filter(|decl| decl.advisory && decl.kind == CheckKind::Observed)
        else {
            continue;
        };
        let errs = validate_data_map(&decl.input_schema, &args.0, spec.schemas(), validators);
        let key = (check.clone(), args.clone());
        if seen.insert(key) {
            let item = AwaitedCheck::new(check.clone(), args.0.clone(), decl.observe.clone())
                .with_advisory();
            out.push(if errs.is_empty() {
                item
            } else {
                item.with_invalid_args(join_display(errs))
            });
        }
    }
}

fn collect_awaited_wait_checks(spec: &CasesSpec, rec: &CaseRecord, (seen, out): AwaitedAcc<'_>) {
    let Some(wait) = &rec.active_wait else {
        return;
    };
    for target in &wait.targets {
        let WaitTarget::Check { check, args } = target else {
            continue;
        };
        let Some(decl) = spec
            .checks()
            .get(check)
            .filter(|decl| decl.kind == CheckKind::Observed)
        else {
            continue;
        };
        let key = (check.clone(), ExactCheckArgs(args.clone()));
        if rec.observations.get(&key) != Some(&true) {
            if seen.insert(key) {
                out.push(AwaitedCheck::new(
                    check.clone(),
                    args.clone(),
                    decl.observe.clone(),
                ));
            } else if let Some(existing) = out.iter_mut().find(|item| {
                item.check() == check && cmp_data_map(item.args(), args) == Ordering::Equal
            }) {
                existing.clear_advisory();
            }
        }
    }
}

fn collect_awaited_in_needs(
    ctx @ (artifacts, spec, proto, step_from): AwaitedCtx<'_>,
    target @ (table, rec, computed, validators): AwaitedTarget<'_>,
    needs: &[NeedSpec],
    (seen, out): AwaitedAcc<'_>,
    eval: &mut PeerEval<'_>,
) {
    for need in needs {
        match need {
            NeedSpec::Check {
                check,
                args,
                expect,
            } => {
                push_awaited_check((spec, validators), rec, (check, args, *expect), (seen, out));
            }
            NeedSpec::Any { of } => {
                if !any_need_already_met(
                    (artifacts, table),
                    (proto, step_from),
                    need,
                    (rec, computed),
                    eval,
                ) {
                    collect_awaited_in_needs(ctx, target, of, (seen, out), eval);
                }
            }
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

type AwaitedKey = (
    CheckId,
    ExactCheckArgs,
    Option<(ObserverId, ExactCheckArgs)>,
    bool,
);

fn merge_awaited_check(
    seen: &mut BTreeMap<AwaitedKey, usize>,
    out: &mut Vec<AwaitedCheck>,
    item: AwaitedCheck,
) {
    let key = awaited_key(&item);
    let Some(&idx) = seen.get(&key) else {
        seen.insert(key, out.len());
        out.push(item);
        return;
    };
    if !item.advisory()
        && let Some(existing) = out.get_mut(idx)
    {
        existing.clear_advisory();
    }
}

fn awaited_key(item: &AwaitedCheck) -> AwaitedKey {
    let observe = item
        .observe()
        .map(|o| (o.observer.clone(), ExactCheckArgs(o.params.clone())));
    (
        item.check.clone(),
        ExactCheckArgs(item.args.clone()),
        observe,
        item.invalid_args.is_some(),
    )
}

type CheckNeedRef<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>, bool);

fn push_awaited_check(
    (spec, validators): (&CasesSpec, &ValidatorRegistry),
    rec: &CaseRecord,
    (check, args, expect): CheckNeedRef<'_>,
    (seen, out): AwaitedAcc<'_>,
) {
    let Some(decl) = spec
        .checks()
        .get(check)
        .filter(|decl| decl.kind == CheckKind::Observed)
    else {
        return;
    };
    let Some(resolved) = resolve_args(args, &rec.snapshot.id, &rec.snapshot.data) else {
        return;
    };
    let key = (check.clone(), ExactCheckArgs(resolved.clone()));
    let obs = rec.observations.get(&key);
    let awaited = if decl.advisory {
        obs.is_none()
    } else if expect {
        obs != Some(&true)
    } else {
        obs.is_none()
    };
    if awaited && seen.insert(key) {
        let item = AwaitedCheck::new(check.clone(), resolved.clone(), decl.observe.clone());
        let item = if decl.advisory {
            let errs = validate_data_map(&decl.input_schema, &resolved, spec.schemas(), validators);
            let adv = item.with_advisory();
            if errs.is_empty() {
                adv
            } else {
                adv.with_invalid_args(join_display(errs))
            }
        } else {
            item
        };
        out.push(item);
    }
}

struct ResolvedCheck {
    check: CheckId,
    args: DataMap,
}

fn resolved_step_checks(proto: &ProtocolSpec, record: &CaseRecord) -> Vec<ResolvedCheck> {
    let mut out = Vec::new();
    for step in proto
        .steps
        .iter()
        .filter(|s| s.from == record.snapshot.state)
    {
        collect_resolved_checks(
            &step.needs,
            (&record.snapshot.id, &record.snapshot.data),
            &mut out,
        );
    }
    out
}

fn collect_resolved_checks(
    needs: &[NeedSpec],
    (case_id, data): (&CaseId, &DataMap),
    out: &mut Vec<ResolvedCheck>,
) {
    for need in needs {
        match need {
            NeedSpec::Check { check, args, .. } => {
                if let Some(args) = resolve_args(args, case_id, data) {
                    out.push(ResolvedCheck {
                        check: check.clone(),
                        args,
                    });
                }
            }
            NeedSpec::Any { of } => collect_resolved_checks(of, (case_id, data), out),
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

pub(super) fn case_listens_for_check(
    proto: &ProtocolSpec,
    record: &CaseRecord,
    check: &CheckId,
    args: &DataMap,
) -> bool {
    let step_listens = resolved_step_checks(proto, record)
        .iter()
        .any(|rc| &rc.check == check && cmp_data_map(&rc.args, args) == Ordering::Equal);
    let late_listens = record
        .late_advisory_checks
        .contains_key(&(check.clone(), ExactCheckArgs(args.clone())));
    let wait_listens = record.active_wait.as_ref().is_some_and(|wait| {
        wait.targets.iter().any(|target| {
            matches!(
                target,
                WaitTarget::Check { check: c, args: a }
                    if c == check && cmp_data_map(a, args) == Ordering::Equal
            )
        })
    });
    step_listens || late_listens || wait_listens
}

pub(super) fn case_awaits_invalid_advisory(
    proto: &ProtocolSpec,
    record: &CaseRecord,
    check: &CheckId,
    args: &DataMap,
) -> bool {
    let key = (check.clone(), ExactCheckArgs(args.clone()));
    if record.late_advisory_checks.get(&key) == Some(&LateAdvisory::Pending) {
        return true;
    }
    if record.observations.contains_key(&key) {
        return false;
    }
    resolved_step_checks(proto, record)
        .iter()
        .any(|rc| &rc.check == check && cmp_data_map(&rc.args, args) == Ordering::Equal)
}

fn record_case_activity(t: &mut CaseTable, e: &Entry) {
    let (at, f) = (e.at(), e.fact());
    let Some(cid) = f.case_id() else { return };
    if let Some(r) = t.cases.get_mut(cid) {
        r.last_activity_at = at;
        if matches!(f, Fact::CaseClosed { .. } | Fact::CaseCancelled { .. }) {
            r.ended_at = Some(at);
        }
    }
    let mut push = |s: SeatId| t.seat_acts.entry(s).or_default().push((at, cid.clone()));
    if let Fact::AnswerRecorded { seat_id: s, .. }
    | Fact::CaseWaitRecorded { by_seat: s, .. }
    | Fact::CaseWithdrawn { by_seat: s, .. }
    | Fact::MessageRecorded {
        origin: DirectSeat { from_seat: s },
        ..
    } = f
    {
        push(s.clone());
    } else if matches!(f, Fact::CaseOpened { .. }) {
        let p = e.provenance();
        let has = |r: &str| SeatId::new(r).ok().filter(|s| t.seats.contains_key(s));
        if let Some(s) = p.reference().and_then(has).or_else(|| has(p.source())) {
            push(s);
        }
    }
}
