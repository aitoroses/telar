use super::adoption;
use super::brief::{SeatBrief, compute_seat_brief};
use super::computed::{BatchEvaluator, RecordedPlugins, recorded_answers};
use super::delivery::AckStatus;
use super::engine::NextCounters;
use super::inbox::{SeatMessage, compute_seat_messages};
use super::next_steps::{NextStep, compute_next_steps};
use super::optional_steps::{OptionalStep, compute_seat_optional_steps};
use super::progress::{CaseProgress, compute_case_progress};
use super::queries::{
    Listing, OpenDebt, compute_case_debts, compute_seat_debts, compute_table_seat_view,
};
use super::read::{ReadScope, ReadSnapshot};
use super::restage::restage_batch;
use super::rule_version::{RuleVersion, batch_version};
use super::seat_replay::{
    OpenCaseLiveness, StrandedCase, TargetedSeatData, build_open_liveness,
    collect_case_state_since, compute_stranded,
};
use super::table_apply::join_display;
use super::{
    ActiveWait, AwaitedCheck, CasePhase, CaseSnapshot, PendingAction, ReplayError, Seams,
    WorldReducer,
};
use crate::protocol::{CaseId, CasesHash, CasesSpec, RoleName, ValidatorRegistry};
use crate::seat::{Principal, SeatId, SeatRecord, SeatView};
use crate::trail::{
    BatchId, Entry, ExtensionObservation, Fact, OpenOrigin, Seq, StepIndex, StoredEntry,
    StoredSpecArtifact, TrailError, TrailStore,
};
use crate::world::{CheckEvaluator, NoEvaluators, TimestampMs};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayedWorld {
    specs: BTreeMap<CasesHash, CasesSpec>,
    cases: BTreeMap<CaseId, CaseSnapshot>,
    seats: BTreeMap<SeatId, SeatRecord>,
    role_availability: BTreeMap<RoleName, bool>,
    debts: BTreeMap<CaseId, Vec<OpenDebt>>,
    next_steps: BTreeMap<CaseId, Vec<NextStep>>,
    case_progress: BTreeMap<CaseId, CaseProgress>,
    seat_debts: BTreeMap<SeatId, Vec<OpenDebt>>,
    seat_optional_steps: BTreeMap<SeatId, Vec<OptionalStep>>,
    seat_messages: BTreeMap<SeatId, Vec<SeatMessage>>,
    seat_views: BTreeMap<SeatId, SeatView>,
    seat_briefs: BTreeMap<SeatId, SeatBrief>,
    extension_observations: BTreeMap<StepIndex, ExtensionObservation>,
    entries: Vec<Entry>,
    awaited_checks: Vec<AwaitedCheck>,
    pending_actions: Vec<PendingAction>,
    active_waits: BTreeMap<CaseId, ActiveWait>,
    case_state_since: BTreeMap<CaseId, TimestampMs>,
    open_liveness: BTreeMap<CaseId, OpenCaseLiveness>,
}

type SeatWorldCaseMaps = (
    BTreeMap<CaseId, Vec<OpenDebt>>,
    BTreeMap<CaseId, CaseProgress>,
    BTreeMap<CaseId, ActiveWait>,
);

type SeatWorldMetaMaps = (
    BTreeMap<CaseId, TimestampMs>,
    BTreeMap<CaseId, OpenCaseLiveness>,
);

impl ReplayedWorld {
    pub(super) fn from_seat_parts(
        reducer: &WorldReducer,
        (debts, case_progress, active_waits): SeatWorldCaseMaps,
        seat_data: TargetedSeatData,
        (case_state_since, open_liveness): SeatWorldMetaMaps,
    ) -> Self {
        Self {
            specs: reducer.artifacts.clone(),
            cases: reducer.snapshots(),
            seats: reducer.table.seats.clone(),
            role_availability: reducer.table.role_availability.clone(),
            debts,
            next_steps: BTreeMap::new(),
            case_progress,
            seat_debts: seat_data.debts,
            seat_optional_steps: seat_data.optional_steps,
            seat_messages: seat_data.messages,
            seat_views: seat_data.views,
            seat_briefs: seat_data.briefs,
            extension_observations: reducer.extension_observations.clone(),
            entries: Vec::new(),
            awaited_checks: Vec::new(),
            pending_actions: reducer.table.pending_actions.values().cloned().collect(),
            active_waits,
            case_state_since,
            open_liveness,
        }
    }

    #[must_use]
    pub fn case_state_since(&self, case_id: &CaseId) -> Option<TimestampMs> {
        self.case_state_since.get(case_id).copied()
    }

    #[must_use]
    pub fn stranded_cases(
        &self,
        unobservable: impl Fn(&AwaitedCheck) -> bool,
    ) -> Vec<StrandedCase> {
        compute_stranded(&self.cases, &self.open_liveness, unobservable)
    }
    #[must_use]
    pub const fn specs(&self) -> &BTreeMap<CasesHash, CasesSpec> {
        &self.specs
    }
    #[must_use]
    pub fn spec(&self, hash: &CasesHash) -> Option<&CasesSpec> {
        self.specs.get(hash)
    }
    #[must_use]
    pub const fn cases(&self) -> &BTreeMap<CaseId, CaseSnapshot> {
        &self.cases
    }
    #[must_use]
    pub const fn seats(&self) -> &BTreeMap<SeatId, SeatRecord> {
        &self.seats
    }
    #[must_use]
    pub const fn role_availability(&self) -> &BTreeMap<RoleName, bool> {
        &self.role_availability
    }
    #[must_use]
    pub fn debts(&self, case_id: &CaseId) -> &[OpenDebt] {
        self.debts.get(case_id).map_or(&[], Vec::as_slice)
    }
    #[must_use]
    pub fn next_steps(&self, case_id: &CaseId) -> &[NextStep] {
        self.next_steps.get(case_id).map_or(&[], Vec::as_slice)
    }
    #[must_use]
    pub fn case_progress(&self, case_id: &CaseId) -> Option<&CaseProgress> {
        self.case_progress.get(case_id)
    }
    #[must_use]
    pub fn seat_debts(&self, seat_id: &SeatId) -> &[OpenDebt] {
        self.seat_debts.get(seat_id).map_or(&[], Vec::as_slice)
    }
    #[must_use]
    pub fn seat_optional_steps(&self, seat_id: &SeatId) -> &[OptionalStep] {
        self.seat_optional_steps
            .get(seat_id)
            .map_or(&[], Vec::as_slice)
    }
    #[must_use]
    pub fn seat_messages(&self, seat_id: &SeatId) -> &[SeatMessage] {
        self.seat_messages.get(seat_id).map_or(&[], Vec::as_slice)
    }
    #[must_use]
    pub fn seat_view(&self, seat_id: &SeatId) -> Option<&SeatView> {
        self.seat_views.get(seat_id)
    }
    #[must_use]
    pub fn seat_brief(&self, seat_id: &SeatId) -> Option<&SeatBrief> {
        self.seat_briefs.get(seat_id)
    }
    #[must_use]
    pub const fn extension_observations(&self) -> &BTreeMap<StepIndex, ExtensionObservation> {
        &self.extension_observations
    }
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
    #[must_use]
    pub fn awaited_checks(&self) -> &[AwaitedCheck] {
        &self.awaited_checks
    }
    #[must_use]
    pub fn pending_actions(&self) -> &[PendingAction] {
        &self.pending_actions
    }
    #[must_use]
    pub fn active_wait(&self, case_id: &CaseId) -> Option<&ActiveWait> {
        self.active_waits.get(case_id)
    }
}

pub fn replay_from_store(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
) -> Result<ReplayedWorld, ReplayError> {
    replay_from_store_with(store, validators, &mut NoEvaluators)
}

pub fn replay_from_store_with(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
) -> Result<ReplayedWorld, ReplayError> {
    let (reducer, entries) = replay_entries(store, validators, evaluators)?;
    Ok(build_replayed_world(
        &reducer,
        entries,
        (validators, evaluators),
    ))
}

pub fn replay_view_from_store_with(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
    principal: &Principal,
) -> Result<(ReplayedWorld, ReadSnapshot), ReplayError> {
    let (reducer, entries) = replay_entries(store, validators, evaluators)?;
    let upto = entries.last().and_then(Entry::seq).map_or(0, Seq::as_u64);
    let scope = ReadScope::new(reducer.table(), reducer.artifacts(), principal);
    let snapshot = scope.snapshot(reducer.artifacts(), upto, (validators, &mut *evaluators));
    Ok((
        build_replayed_world(&reducer, entries, (validators, evaluators)),
        snapshot,
    ))
}

pub(super) type ReplayedTrail = (WorldReducer, Vec<Entry>);

fn replay_entries(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
) -> Result<ReplayedTrail, ReplayError> {
    replay_entries_with(store, validators, evaluators, &[])
}

pub(super) fn replay_entries_with(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    evaluators: &mut dyn CheckEvaluator,
    known_specs: &[CasesSpec],
) -> Result<ReplayedTrail, ReplayError> {
    let mut reducer = WorldReducer::new();
    load_replay_artifacts_with(store, &mut reducer, known_specs)?;
    let entries = check_and_verify_batches(store.read_all()?)?;
    let mut counters = NextCounters::FIRST;
    let mut legacy_active = None;
    apply_replay_batches(
        &mut reducer,
        &mut counters,
        &entries,
        (validators, evaluators),
        &mut legacy_active,
    )?;
    Ok((reducer, entries))
}

pub(super) fn apply_replay_batches(
    reducer: &mut WorldReducer,
    counters: &mut NextCounters,
    entries: &[Entry],
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
    legacy_active: &mut Option<CasesHash>,
) -> Result<(), ReplayError> {
    for batch in entries.chunk_by(|a, b| a.batch_id() == b.batch_id()) {
        verify_batch_timestamp(batch)?;
        if adoption::replay_adoption(reducer, batch, legacy_active.as_ref())? {
            for entry in batch {
                counters.observe(entry);
            }
            continue;
        }
        if let Some(last) = batch.last() {
            *legacy_active = Some(last.spec_version().clone());
        }
        let version = batch_version(reducer.artifacts(), batch)?;
        if can_fallback_to_miss_child(reducer, version, batch) {
            replay_batch_with_fallback(reducer, counters, batch, (validators, evaluators))?;
        } else {
            apply_batch_with_version(reducer, counters, batch, (validators, evaluators), version)?;
        }
    }
    Ok(())
}

fn replay_batch_with_fallback(
    reducer: &mut WorldReducer,
    counters: &mut NextCounters,
    batch: &[Entry],
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<(), ReplayError> {
    let saved_state = reducer.snapshot_batch_state();
    let saved_counters = *counters;
    let Err(err) = apply_batch_with_version(
        reducer,
        counters,
        batch,
        (validators, evaluators),
        RuleVersion::AdoptedChild,
    ) else {
        return Ok(());
    };
    reducer.restore_batch_state(saved_state);
    *counters = saved_counters;
    if apply_batch_with_version(
        reducer,
        counters,
        batch,
        (validators, evaluators),
        RuleVersion::MissChild,
    )
    .is_err()
    {
        return Err(err);
    }
    Ok(())
}

fn apply_batch_with_version(
    reducer: &mut WorldReducer,
    counters: &mut NextCounters,
    batch: &[Entry],
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
    version: RuleVersion,
) -> Result<(), ReplayError> {
    let restaged = restage_batch(
        (reducer, counters, version),
        batch,
        (validators, evaluators),
    )?;
    for entry in batch {
        counters.observe(entry);
    }
    if let Some(table) = restaged {
        reducer.replace_table(table);
        reducer.apply_input_observations(batch)?;
        return Ok(());
    }
    let mut plugins = RecordedPlugins(evaluators);
    let mut memo = recorded_answers(batch)?;
    let mut answers = BatchEvaluator::new(&mut plugins, &mut memo);
    for entry in batch {
        reducer.apply_entry(entry, validators, &mut answers, version)?;
    }
    if let Some(last) = batch.last() {
        reducer.verify_batch_complete(last.batch_id(), (validators, &mut answers))?;
    }
    Ok(())
}

fn can_fallback_to_miss_child(
    reducer: &WorldReducer,
    version: RuleVersion,
    batch: &[Entry],
) -> bool {
    if version != RuleVersion::AdoptedChild {
        return false;
    }
    let Some(adopted) = reducer.adopted() else {
        return false;
    };
    batch.iter().any(|entry| {
        matches!(
            entry.fact(),
            Fact::CaseOpened {
                origin: OpenOrigin::AckMissed { .. },
                ..
            } | Fact::AckMissOpenRefused { .. }
        ) || (entry.spec_version() != &adopted.cases
            && matches!(
                entry.fact(),
                Fact::CaseOpened {
                    origin: OpenOrigin::ChildEffect { .. },
                    ..
                }
            ))
    })
}

fn verify_batch_timestamp(batch: &[Entry]) -> Result<(), ReplayError> {
    let Some(first) = batch.first() else {
        return Ok(());
    };
    if batch.iter().any(|entry| entry.at() != first.at()) {
        return Err(ReplayError::InconsistentBatchTimestamp {
            batch_id: first.batch_id().as_str().to_owned(),
        });
    }
    Ok(())
}

type CaseDebtsAndSteps = (
    BTreeMap<CaseId, Vec<OpenDebt>>,
    BTreeMap<CaseId, Vec<NextStep>>,
);

fn collect_case_debts_and_steps(
    reducer: &WorldReducer,
    (validators, evaluators): Seams<'_>,
) -> CaseDebtsAndSteps {
    let mut debts = BTreeMap::new();
    let mut next_steps = BTreeMap::new();
    for (cid, rec) in &reducer.table.cases {
        let has_open_ack = rec.messages.iter().any(|m| m.ack_status == AckStatus::Open);
        if rec.snapshot.phase == CasePhase::Open || has_open_ack {
            debts.insert(
                cid.clone(),
                compute_case_debts(
                    &reducer.artifacts,
                    &reducer.table,
                    (cid, None, Listing::Owed),
                    (validators, &mut *evaluators),
                ),
            );
        }
        if rec.snapshot.phase == CasePhase::Open {
            next_steps.insert(
                cid.clone(),
                compute_next_steps(
                    &reducer.artifacts,
                    &reducer.table,
                    cid,
                    (validators, &mut *evaluators),
                ),
            );
        }
    }
    (debts, next_steps)
}

fn build_replayed_world(
    reducer: &WorldReducer,
    entries: Vec<Entry>,
    (validators, evaluators): Seams<'_>,
) -> ReplayedWorld {
    let (debts, next_steps) = collect_case_debts_and_steps(reducer, (validators, &mut *evaluators));
    let case_progress = collect_case_progress(reducer, (validators, &mut *evaluators));
    let seat_debts = collect_seat_debts(reducer, (validators, &mut *evaluators));
    let seat_optional_steps = collect_seat_optional_steps(reducer, (validators, &mut *evaluators));
    let seat_messages = collect_seat_messages(reducer);
    let seat_views = collect_seat_views(reducer);
    let seat_briefs = collect_seat_briefs(reducer, (validators, &mut *evaluators));
    let open_liveness = build_open_liveness(reducer, (validators, &mut *evaluators));
    let case_state_since = collect_case_state_since(reducer);
    ReplayedWorld {
        specs: reducer.artifacts.clone(),
        cases: reducer.snapshots(),
        seats: reducer.table.seats.clone(),
        role_availability: reducer.table.role_availability.clone(),
        debts,
        next_steps,
        case_progress,
        seat_debts,
        seat_optional_steps,
        seat_messages,
        seat_views,
        seat_briefs,
        awaited_checks: reducer.awaited_checks((validators, &mut *evaluators)),
        pending_actions: reducer.table.pending_actions.values().cloned().collect(),
        active_waits: collect_active_waits(reducer),
        extension_observations: reducer.extension_observations.clone(),
        entries,
        case_state_since,
        open_liveness,
    }
}

fn collect_case_progress(
    reducer: &WorldReducer,
    (validators, evaluators): Seams<'_>,
) -> BTreeMap<CaseId, CaseProgress> {
    reducer
        .table
        .cases
        .iter()
        .filter(|(_, rec)| rec.snapshot.phase == CasePhase::Open)
        .filter_map(|(cid, _)| {
            let p = compute_case_progress(
                &reducer.artifacts,
                &reducer.table,
                cid,
                (validators, &mut *evaluators),
            )?;
            Some((cid.clone(), p))
        })
        .collect()
}

fn collect_seat_optional_steps(
    reducer: &WorldReducer,
    (validators, evaluators): Seams<'_>,
) -> BTreeMap<SeatId, Vec<OptionalStep>> {
    reducer
        .table
        .seats
        .iter()
        .filter(|(_, seat)| seat.as_active().is_some())
        .map(|(sid, _)| {
            let steps = compute_seat_optional_steps(
                &reducer.artifacts,
                &reducer.table,
                sid,
                (validators, &mut *evaluators),
            );
            (sid.clone(), steps)
        })
        .collect()
}

fn collect_seat_messages(reducer: &WorldReducer) -> BTreeMap<SeatId, Vec<SeatMessage>> {
    reducer
        .table
        .seats
        .keys()
        .map(|sid| (sid.clone(), compute_seat_messages(&reducer.table, sid)))
        .collect()
}

fn collect_seat_debts(
    reducer: &WorldReducer,
    (validators, evaluators): Seams<'_>,
) -> BTreeMap<SeatId, Vec<OpenDebt>> {
    reducer
        .table
        .seats
        .iter()
        .filter(|(_, seat)| seat.as_active().is_some())
        .map(|(sid, _)| {
            let d = compute_seat_debts(
                &reducer.artifacts,
                &reducer.table,
                (sid, Listing::Owed),
                (validators, &mut *evaluators),
            );
            (sid.clone(), d)
        })
        .collect()
}

fn collect_active_waits(reducer: &WorldReducer) -> BTreeMap<CaseId, ActiveWait> {
    reducer
        .table
        .cases
        .iter()
        .filter_map(|(cid, rec)| Some((cid.clone(), rec.active_wait.clone()?)))
        .collect()
}

fn collect_seat_views(reducer: &WorldReducer) -> BTreeMap<SeatId, SeatView> {
    reducer
        .table
        .seats
        .keys()
        .filter_map(|sid| {
            compute_table_seat_view(&reducer.artifacts, &reducer.table, sid)
                .map(|v| (sid.clone(), v))
        })
        .collect()
}

fn collect_seat_briefs(
    reducer: &WorldReducer,
    (validators, evaluators): Seams<'_>,
) -> BTreeMap<SeatId, SeatBrief> {
    let mut out = BTreeMap::new();
    for sid in reducer.table.seats.keys() {
        if let Some(brief) = compute_seat_brief(
            &reducer.artifacts,
            &reducer.table,
            sid,
            (validators, &mut *evaluators),
        ) {
            out.insert(sid.clone(), brief);
        }
    }
    out
}

pub(super) fn load_replay_artifacts_with(
    store: &dyn TrailStore,
    reducer: &mut WorldReducer,
    known_specs: &[CasesSpec],
) -> Result<(), ReplayError> {
    reducer.rules.load(store)?;
    load_stored_spec_artifacts(reducer, store.read_spec_artifacts()?, known_specs)
}

pub(super) fn load_stored_spec_artifacts(
    reducer: &mut WorldReducer,
    raw_artifacts: Vec<StoredSpecArtifact>,
    known_specs: &[CasesSpec],
) -> Result<(), ReplayError> {
    for raw_artifact in raw_artifacts {
        let checked = raw_artifact.check().map_err(|err| {
            if let TrailError::ArtifactHashMismatch { expected, actual } = err {
                ReplayError::ArtifactHashMismatch { expected, actual }
            } else {
                ReplayError::InvalidTrailEntry(err)
            }
        })?;
        let canonical = checked.canonical_json();
        if reducer
            .artifacts()
            .get(checked.cases_hash())
            .is_some_and(|existing| existing.canonical_cases_json() == canonical)
        {
            continue;
        }
        if let Some(known) = known_specs.iter().find(|spec| {
            spec.cases_hash() == checked.cases_hash() && spec.canonical_cases_json() == canonical
        }) {
            reducer.register_artifact(known.clone());
            continue;
        }
        let hash = checked.cases_hash().as_str().to_owned();
        let cases_spec = CasesSpec::from_canonical_json(checked.canonical_json()).map_err(|e| {
            ReplayError::InvalidSpecArtifact {
                cases_hash: hash.clone(),
                message: join_display(e),
            }
        })?;
        if cases_spec.cases_hash() != checked.cases_hash() {
            return Err(ReplayError::ArtifactHashMismatch {
                expected: hash,
                actual: cases_spec.cases_hash().as_str().to_owned(),
            });
        }
        reducer.register_artifact(cases_spec);
    }
    Ok(())
}

fn check_and_verify_batches(stored: Vec<StoredEntry>) -> Result<Vec<Entry>, ReplayError> {
    check_and_verify_batches_since(stored, None, &BTreeSet::new())
}

pub(super) fn check_and_verify_batches_since(
    stored: Vec<StoredEntry>,
    mut last_seq: Option<u64>,
    prior_batches: &BTreeSet<BatchId>,
) -> Result<Vec<Entry>, ReplayError> {
    let mut entries = Vec::with_capacity(stored.len());
    let mut closed_batches = prior_batches.clone();
    let mut current = None;
    for raw in stored {
        let entry = raw.check()?;
        let seq = entry.seq().ok_or(ReplayError::InvalidSequence)?.as_u64();
        if last_seq.is_some_and(|prev| seq <= prev) {
            return Err(ReplayError::InvalidSequence);
        }
        last_seq = Some(seq);
        let batch_id = entry.batch_id().clone();
        if current.as_ref() != Some(&batch_id) {
            if let Some(prev) = current.replace(batch_id.clone()) {
                closed_batches.insert(prev);
            }
            if closed_batches.contains(&batch_id) {
                return Err(ReplayError::SplitBatch {
                    batch_id: batch_id.as_str().to_owned(),
                });
            }
        }
        entries.push(entry);
    }
    Ok(entries)
}
