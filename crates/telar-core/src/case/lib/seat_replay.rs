use super::brief::{SeatBrief, compute_seat_brief_with};
use super::checkpoint::{
    CheckpointCoverage, CheckpointDelta, CheckpointHead, WorldCheckpoint, record_delta_dirty,
};
use super::delivery::AckStatus;
use super::engine::NextCounters;
use super::inbox::{SeatMessage, compute_seat_messages};
use super::needs::{PeerEval, case_awaited_cases};
use super::optional_steps::{OptionalStep, compute_seat_optional_steps};
use super::progress::compute_case_progress;
use super::queries::{
    Listing, OpenDebt, OpenReceipt, ReceiptKind, SeatViewScope, compute_case_debts,
    compute_message_moves, compute_open_receipts, compute_seat_debts, compute_spent_steps,
    compute_table_seat_view_scoped,
};
use super::replay::{
    ReplayedWorld, apply_replay_batches, check_and_verify_batches_since,
    load_replay_artifacts_with, load_stored_spec_artifacts,
};
use super::{AwaitedCheck, CasePhase, CaseSnapshot, ReplayError, Seams, WorldReducer};
use crate::protocol::{CaseId, RoleName, StepName, ValidatorRegistry};
use crate::seat::{SeatId, SeatView};
use crate::trail::{
    BatchId, Entry, Seq, StoreError, StoredEntry, StoredRulesArtifact, StoredSpecArtifact,
    TrailStore,
};
use crate::world::{CheckEvaluator, TimestampMs};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrandedCase {
    pub case_id: CaseId,
    pub awaited_checks: Vec<AwaitedCheck>,
    pub spent_steps: BTreeSet<(StepName, RoleName)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OpenCaseLiveness {
    pub(super) always_live: bool,
    pub(super) awaited_checks: Vec<AwaitedCheck>,
    pub(super) awaited_cases: BTreeSet<CaseId>,
    pub(super) spent_steps: BTreeSet<(StepName, RoleName)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatTarget<'a> {
    Single(&'a SeatId),
    ActiveSeats,
}

#[derive(Debug, Clone)]
pub struct CheckpointDeltaInputs {
    pub delta_entries: Vec<StoredEntry>,
    pub spec_artifacts: Vec<StoredSpecArtifact>,
    pub rules_artifacts: Vec<StoredRulesArtifact>,
}

#[derive(Debug, Clone)]
pub struct SeatReplayOutput {
    pub world: ReplayedWorld,
    pub checkpoint: WorldCheckpoint,
    pub delta: CheckpointDelta,
}

pub fn replay_seat_from_store_with(
    store: &dyn TrailStore,
    target: SeatTarget<'_>,
    scope: SeatViewScope,
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<SeatReplayOutput, ReplayError> {
    let mut reducer = WorldReducer::new();
    load_replay_artifacts_with(store, &mut reducer, &[])?;
    let entries = check_and_verify_batches_since(store.read_all()?, None, &BTreeSet::new())?;
    let mut counters = NextCounters::FIRST;
    let mut legacy_active = None;
    apply_replay_batches(
        &mut reducer,
        &mut counters,
        &entries,
        (validators, &mut *evaluators),
        &mut legacy_active,
    )?;
    let head = CheckpointHead {
        coverage: CheckpointCoverage::Full,
        first_fact_id: entries.first().map(|e| e.id().clone()),
        last_seq: entries.last().and_then(Entry::seq).map_or(0, Seq::as_u64),
        last_fact_id: entries.last().map(|e| e.id().clone()),
    };
    let world = build_seat_replayed_world(&reducer, target, scope, (validators, evaluators));
    let checkpoint = WorldCheckpoint::from_reducer(reducer, head, legacy_active, counters);
    Ok(SeatReplayOutput {
        world,
        checkpoint,
        delta: CheckpointDelta::default(),
    })
}

pub fn replay_seat_from_checkpoint_with(
    mut checkpoint: WorldCheckpoint,
    inputs: CheckpointDeltaInputs,
    prior_batch_exists: impl Fn(&BatchId) -> Result<bool, StoreError>,
    (target, scope): (SeatTarget<'_>, SeatViewScope),
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<SeatReplayOutput, ReplayError> {
    checkpoint
        .reducer
        .rules
        .load_stored(inputs.rules_artifacts)?;
    checkpoint
        .reducer
        .rules
        .set_current_hash(&checkpoint.current_rules_hash)?;
    load_stored_spec_artifacts(&mut checkpoint.reducer, inputs.spec_artifacts, &[])?;
    let mut delta = CheckpointDelta {
        base_first_fact_id: checkpoint
            .first_fact_id
            .as_ref()
            .map(|f| f.as_str().to_owned()),
        base_last_seq: checkpoint.last_seq,
        dirty_cases: BTreeSet::new(),
        dirty_seats: BTreeSet::new(),
        entries_applied: 0,
    };
    if !inputs.delta_entries.is_empty() {
        apply_checkpoint_delta(
            &mut checkpoint,
            &mut delta,
            inputs.delta_entries,
            prior_batch_exists,
            (validators, &mut *evaluators),
        )?;
    }
    let world =
        build_seat_replayed_world(&checkpoint.reducer, target, scope, (validators, evaluators));
    Ok(SeatReplayOutput {
        world,
        checkpoint,
        delta,
    })
}

fn apply_checkpoint_delta(
    checkpoint: &mut WorldCheckpoint,
    delta: &mut CheckpointDelta,
    raw_entries: Vec<StoredEntry>,
    prior_batch_exists: impl Fn(&BatchId) -> Result<bool, StoreError>,
    (validators, evaluators): (&ValidatorRegistry, &mut dyn CheckEvaluator),
) -> Result<(), ReplayError> {
    let entries = check_and_verify_batches_since(
        raw_entries,
        (checkpoint.last_seq > 0).then_some(checkpoint.last_seq),
        &BTreeSet::new(),
    )?;
    verify_no_prior_batches(&entries, &prior_batch_exists)?;
    apply_replay_batches(
        &mut checkpoint.reducer,
        &mut checkpoint.counters,
        &entries,
        (validators, evaluators),
        &mut checkpoint.legacy_active,
    )?;
    record_delta_dirty(delta, checkpoint.reducer.table(), &entries);
    if checkpoint.first_fact_id.is_none() {
        checkpoint.first_fact_id = entries.first().map(|e| e.id().clone());
    }
    if let Some(last) = entries.last() {
        checkpoint.last_seq = last.seq().map_or(checkpoint.last_seq, Seq::as_u64);
        checkpoint.last_fact_id = Some(last.id().clone());
    }
    checkpoint.current_rules_hash = checkpoint.reducer.rules.current().hash().clone();
    Ok(())
}

fn verify_no_prior_batches(
    entries: &[Entry],
    prior_batch_exists: &impl Fn(&BatchId) -> Result<bool, StoreError>,
) -> Result<(), ReplayError> {
    let mut checked = BTreeSet::new();
    for entry in entries {
        let bid = entry.batch_id();
        if checked.insert(bid) && prior_batch_exists(bid)? {
            return Err(ReplayError::SplitBatch {
                batch_id: bid.as_str().to_owned(),
            });
        }
    }
    Ok(())
}

pub(super) fn build_seat_replayed_world(
    reducer: &WorldReducer,
    target: SeatTarget<'_>,
    scope: SeatViewScope,
    (validators, evaluators): Seams<'_>,
) -> ReplayedWorld {
    let target_seats = resolve_target_seats(reducer, target);
    let mut debts = BTreeMap::new();
    let mut case_progress = BTreeMap::new();
    for (cid, rec) in &reducer.table.cases {
        let open_or_ack = rec.snapshot.phase == CasePhase::Open
            || rec.messages.iter().any(|m| m.ack_status == AckStatus::Open);
        if open_or_ack {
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
        if rec.snapshot.phase == CasePhase::Open
            && let Some(p) = compute_case_progress(
                &reducer.artifacts,
                &reducer.table,
                cid,
                (validators, &mut *evaluators),
            )
        {
            case_progress.insert(cid.clone(), p);
        }
    }
    let seat_data = collect_targeted_seat_data(
        reducer,
        &target_seats,
        scope,
        (validators, &mut *evaluators),
    );
    let open_liveness = build_open_liveness(reducer, (validators, &mut *evaluators));
    let case_state_since = collect_case_state_since(reducer);
    let active_waits = reducer
        .table
        .cases
        .iter()
        .filter_map(|(cid, rec)| Some((cid.clone(), rec.active_wait.clone()?)))
        .collect();
    ReplayedWorld::from_seat_parts(
        reducer,
        (debts, case_progress, active_waits),
        seat_data,
        (case_state_since, open_liveness),
    )
}

pub(super) struct TargetedSeatData {
    pub(super) debts: BTreeMap<SeatId, Vec<OpenDebt>>,
    pub(super) optional_steps: BTreeMap<SeatId, Vec<OptionalStep>>,
    pub(super) messages: BTreeMap<SeatId, Vec<SeatMessage>>,
    pub(super) views: BTreeMap<SeatId, SeatView>,
    pub(super) briefs: BTreeMap<SeatId, SeatBrief>,
}

fn resolve_target_seats(reducer: &WorldReducer, target: SeatTarget<'_>) -> Vec<SeatId> {
    match target {
        SeatTarget::Single(sid) => {
            if reducer.table.seats.contains_key(sid) {
                vec![sid.clone()]
            } else {
                Vec::new()
            }
        }
        SeatTarget::ActiveSeats => reducer
            .table
            .seats
            .iter()
            .filter(|(_, rec)| rec.as_active().is_some())
            .map(|(id, _)| id.clone())
            .collect(),
    }
}

fn collect_targeted_seat_data(
    reducer: &WorldReducer,
    seats: &[SeatId],
    scope: SeatViewScope,
    (validators, evaluators): Seams<'_>,
) -> TargetedSeatData {
    let mut debts = BTreeMap::new();
    let mut optional_steps = BTreeMap::new();
    let mut messages = BTreeMap::new();
    let mut views = BTreeMap::new();
    let mut briefs = BTreeMap::new();
    for sid in seats {
        let seat_debts = compute_seat_debts(
            &reducer.artifacts,
            &reducer.table,
            (sid, Listing::Owed),
            (validators, &mut *evaluators),
        );
        let optional = compute_seat_optional_steps(
            &reducer.artifacts,
            &reducer.table,
            sid,
            (validators, &mut *evaluators),
        );
        let seat_msgs = compute_seat_messages(&reducer.table, sid);
        if let Some(view) =
            compute_table_seat_view_scoped(&reducer.artifacts, &reducer.table, sid, scope)
        {
            if let Some(brief) = compute_seat_brief_with(
                &reducer.artifacts,
                &reducer.table,
                (sid, &view, &seat_debts),
                (validators, &mut *evaluators),
            ) {
                briefs.insert(sid.clone(), brief);
            }
            views.insert(sid.clone(), view);
        }
        debts.insert(sid.clone(), seat_debts);
        optional_steps.insert(sid.clone(), optional);
        messages.insert(sid.clone(), seat_msgs);
    }
    TargetedSeatData {
        debts,
        optional_steps,
        messages,
        views,
        briefs,
    }
}

pub(super) fn collect_case_state_since(reducer: &WorldReducer) -> BTreeMap<CaseId, TimestampMs> {
    reducer
        .table
        .cases
        .iter()
        .map(|(cid, rec)| (cid.clone(), rec.state_since))
        .collect()
}

type SpentMap = BTreeMap<CaseId, BTreeSet<(StepName, RoleName)>>;

fn collect_seat_and_receipt_liveness(
    reducer: &WorldReducer,
    (validators, evaluators): Seams<'_>,
) -> (BTreeSet<CaseId>, SpentMap) {
    let mut live_ids = BTreeSet::new();
    let mut spent: SpentMap = BTreeMap::new();
    for (sid, seat) in &reducer.table.seats {
        if seat.as_active().is_none() {
            continue;
        }
        for debt in compute_seat_debts(
            &reducer.artifacts,
            &reducer.table,
            (sid, Listing::Answerable),
            (validators, &mut *evaluators),
        ) {
            if let Some(steps) = compute_spent_steps(&reducer.artifacts, &reducer.table, &debt) {
                let role = debt.role();
                let entry = spent.entry(debt.case_id().clone()).or_default();
                entry.extend(steps.into_iter().map(|s| (s, role.clone())));
            } else {
                live_ids.insert(debt.case_id().clone());
            }
        }
    }
    for receipt in compute_open_receipts(&reducer.artifacts, &reducer.table) {
        if receipt_holds_case(&receipt) {
            live_ids.insert(receipt.case_id().clone());
        }
    }
    (live_ids, spent)
}

pub(super) fn build_open_liveness(
    reducer: &WorldReducer,
    (validators, evaluators): Seams<'_>,
) -> BTreeMap<CaseId, OpenCaseLiveness> {
    let (live_ids, mut spent) =
        collect_seat_and_receipt_liveness(reducer, (validators, &mut *evaluators));
    let mut out = BTreeMap::new();
    for (cid, rec) in &reducer.table.cases {
        if rec.snapshot.phase != CasePhase::Open {
            continue;
        }
        let msg_live = !compute_message_moves(
            &reducer.artifacts,
            &reducer.table,
            cid,
            (validators, &mut *evaluators),
        )
        .is_empty();
        let awaited_checks = reducer.case_awaited_checks(cid, (validators, &mut *evaluators));
        let mut peer = PeerEval::Check(validators, &mut *evaluators);
        let awaited_cases =
            case_awaited_cases((&reducer.artifacts, &reducer.table), cid, &mut peer);
        out.insert(
            cid.clone(),
            OpenCaseLiveness {
                always_live: live_ids.contains(cid) || msg_live,
                awaited_checks,
                awaited_cases,
                spent_steps: spent.remove(cid).unwrap_or_default(),
            },
        );
    }
    out
}

fn receipt_holds_case(receipt: &OpenReceipt) -> bool {
    receipt.deadline_at().is_some()
        || (receipt.kind() == ReceiptKind::Read && !receipt.delivered_seats().is_empty())
}

pub(super) fn compute_stranded(
    cases: &BTreeMap<CaseId, CaseSnapshot>,
    open_liveness: &BTreeMap<CaseId, OpenCaseLiveness>,
    unobservable: impl Fn(&AwaitedCheck) -> bool,
) -> Vec<StrandedCase> {
    let open: Vec<&CaseSnapshot> = cases
        .values()
        .filter(|s| s.phase() == CasePhase::Open)
        .collect();
    let mut live: BTreeSet<&CaseId> = open
        .iter()
        .filter_map(|snap| {
            let info = open_liveness.get(snap.id())?;
            let obs_live = info.awaited_checks.iter().any(|c| !unobservable(c));
            (info.always_live || obs_live).then_some(snap.id())
        })
        .collect();
    while let Some(snap) = open
        .iter()
        .find(|s| !live.contains(s.id()) && lent_a_move(s, &open, open_liveness, &live))
    {
        live.insert(snap.id());
    }
    open.into_iter()
        .filter(|s| !live.contains(s.id()))
        .map(|s| {
            let info = open_liveness.get(s.id());
            StrandedCase {
                case_id: s.id().clone(),
                awaited_checks: info.map_or_else(Vec::new, |i| i.awaited_checks.clone()),
                spent_steps: info.map_or_else(BTreeSet::new, |i| i.spent_steps.clone()),
            }
        })
        .collect()
}

fn lent_a_move(
    case: &CaseSnapshot,
    open: &[&CaseSnapshot],
    open_liveness: &BTreeMap<CaseId, OpenCaseLiveness>,
    live: &BTreeSet<&CaseId>,
) -> bool {
    let id = case.id();
    let child = open.iter().any(|c| {
        let awaiting = open_liveness
            .get(c.id())
            .is_some_and(|i| !i.awaited_cases.is_empty());
        c.parent() == Some(id) && (!awaiting || live.contains(c.id()))
    });
    let awaited = open_liveness
        .get(id)
        .is_some_and(|i| i.awaited_cases.iter().any(|c| live.contains(c)));
    child || awaited
}
