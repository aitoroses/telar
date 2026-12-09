use super::adoption::AdoptedVersion;
use super::checkpoint_codec::{
    StoredAdoption, StoredCaseRecord, StoredExtensionObservation, StoredNextCounters,
    StoredPendingAction, StoredSeatRecord, StoredSourceRecord, invalid_checkpoint, map_err,
};
use super::delivery::AckStatus;
use super::engine::NextCounters;
use super::queries::SeatViewScope;
use super::seat_replay::SeatTarget;
use super::{CasePhase, CaseRecord, CaseTable, ReplayError, WorldReducer};
use crate::protocol::{
    CaseId, CasesHash, ExactJson, FactId, NonEmptyString, RoleName, RulesHash, SlotLimit, SlotName,
};
use crate::seat::{SeatId, SeatKey};
use crate::trail::{Entry, ExtensionObservation, Fact, StepIndex, StoredEntry};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const CHECKPOINT_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CheckpointCoverage {
    #[default]
    Full,
    Active,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCheckpointMeta {
    pub cache_version: u32,
    #[serde(default)]
    pub coverage: CheckpointCoverage,
    pub first_fact_id: Option<String>,
    pub last_seq: u64,
    pub last_fact_id: Option<String>,
    pub legacy_active: Option<String>,
    pub adoption: Option<StoredAdoption>,
    pub current_rules_hash: String,
    pub role_availability: BTreeMap<String, bool>,
    pub slot_limits: BTreeMap<String, u64>,
    pub pending_actions: BTreeMap<String, StoredPendingAction>,
    pub sources: BTreeMap<String, StoredSourceRecord>,
    pub extension_observations: Vec<StoredExtensionObservation>,
    pub state_seq: u64,
    pub counters: StoredNextCounters,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredWorldCheckpoint {
    pub meta: StoredCheckpointMeta,
    pub cases: Vec<StoredCaseRecord>,
    pub seats: Vec<StoredSeatRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckpointWrite {
    pub base_first_fact_id: Option<String>,
    pub base_last_seq: u64,
    pub meta: StoredCheckpointMeta,
    pub cases: Vec<StoredCaseRecord>,
    pub seats: Vec<StoredSeatRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CheckpointDelta {
    pub(super) base_first_fact_id: Option<String>,
    pub(super) base_last_seq: u64,
    pub(super) dirty_cases: BTreeSet<CaseId>,
    pub(super) dirty_seats: BTreeSet<SeatId>,
    pub(super) entries_applied: u64,
}

impl CheckpointDelta {
    #[must_use]
    pub const fn has_changes(&self) -> bool {
        self.entries_applied > 0
    }

    #[must_use]
    pub const fn dirty_cases(&self) -> &BTreeSet<CaseId> {
        &self.dirty_cases
    }

    #[must_use]
    pub const fn dirty_seats(&self) -> &BTreeSet<SeatId> {
        &self.dirty_seats
    }
}

#[derive(Debug, Clone)]
pub struct WorldCheckpoint {
    pub(super) reducer: WorldReducer,
    pub(super) coverage: CheckpointCoverage,
    pub(super) first_fact_id: Option<FactId>,
    pub(super) last_seq: u64,
    pub(super) last_fact_id: Option<FactId>,
    pub(super) legacy_active: Option<CasesHash>,
    pub(super) current_rules_hash: RulesHash,
    pub(super) counters: NextCounters,
}

pub(super) struct CheckpointHead {
    pub(super) coverage: CheckpointCoverage,
    pub(super) first_fact_id: Option<FactId>,
    pub(super) last_seq: u64,
    pub(super) last_fact_id: Option<FactId>,
}

impl WorldCheckpoint {
    pub fn check(stored: &StoredWorldCheckpoint) -> Result<Self, ReplayError> {
        if stored.meta.cache_version != CHECKPOINT_VERSION {
            return Err(invalid_checkpoint(format!(
                "unsupported checkpoint version {}",
                stored.meta.cache_version
            )));
        }
        let first_fact_id = stored
            .meta
            .first_fact_id
            .as_deref()
            .map(|id| FactId::new(id).map_err(map_err))
            .transpose()?;
        let last_fact_id = stored
            .meta
            .last_fact_id
            .as_deref()
            .map(|id| FactId::new(id).map_err(map_err))
            .transpose()?;
        let legacy_active = stored
            .meta
            .legacy_active
            .as_deref()
            .map(|h| CasesHash::new(h).map_err(map_err))
            .transpose()?;
        let adoption = stored
            .meta
            .adoption
            .as_ref()
            .map(StoredAdoption::check)
            .transpose()?;
        let current_rules_hash =
            RulesHash::new(&stored.meta.current_rules_hash).map_err(map_err)?;
        let table = build_checked_table(stored, adoption.as_ref())?;
        let extension_observations = check_extension_obs(&stored.meta.extension_observations)?;
        let reducer = WorldReducer::from_checkpoint_parts(table, extension_observations, adoption);
        Ok(Self {
            reducer,
            coverage: stored.meta.coverage,
            first_fact_id,
            last_seq: stored.meta.last_seq,
            last_fact_id,
            legacy_active,
            current_rules_hash,
            counters: stored.meta.counters.to_live(),
        })
    }

    pub(super) fn from_reducer(
        reducer: WorldReducer,
        head: CheckpointHead,
        legacy_active: Option<CasesHash>,
        counters: NextCounters,
    ) -> Self {
        let current_rules_hash = reducer.rules.current().hash().clone();
        Self {
            reducer,
            coverage: head.coverage,
            first_fact_id: head.first_fact_id,
            last_seq: head.last_seq,
            last_fact_id: head.last_fact_id,
            legacy_active,
            current_rules_hash,
            counters,
        }
    }

    #[must_use]
    pub const fn coverage(&self) -> CheckpointCoverage {
        self.coverage
    }

    #[must_use]
    pub const fn last_seq(&self) -> u64 {
        self.last_seq
    }

    #[must_use]
    pub const fn first_fact_id(&self) -> Option<&FactId> {
        self.first_fact_id.as_ref()
    }

    #[must_use]
    pub const fn last_fact_id(&self) -> Option<&FactId> {
        self.last_fact_id.as_ref()
    }

    #[must_use]
    pub const fn current_rules_hash(&self) -> &RulesHash {
        &self.current_rules_hash
    }

    #[must_use]
    pub fn required_spec_hashes(
        &self,
        delta: &[StoredEntry],
        scope: SeatViewScope,
        target: SeatTarget<'_>,
    ) -> BTreeSet<CasesHash> {
        let mut hashes = BTreeSet::new();
        if let Some(adopted) = self.reducer.adopted() {
            hashes.insert(adopted.cases.clone());
        }
        if let Some(legacy) = &self.legacy_active {
            hashes.insert(legacy.clone());
        }
        let table = self.reducer.table();
        let bound_case = target_bound_case(table, target);
        let compact_zero_delta = delta.is_empty() && scope == SeatViewScope::Compact;
        for (cid, rec) in &table.cases {
            if !compact_zero_delta
                || rec.snapshot.phase == CasePhase::Open
                || case_has_pending_message(rec)
                || bound_case == Some(cid)
            {
                hashes.insert(rec.snapshot.spec_version.clone());
            }
        }
        if let Some(bcid) = bound_case
            && let Some(rec) = table.cases.get(bcid)
        {
            hashes.extend(
                rec.children
                    .iter()
                    .filter_map(|child| table.cases.get(child))
                    .map(|crec| crec.snapshot.spec_version.clone()),
            );
        }
        for entry in delta {
            if let Ok(h) = CasesHash::new(&entry.spec_version) {
                hashes.insert(h);
            }
            if entry.kind == "spec-adopted"
                && let Some(prev) = entry
                    .payload
                    .as_object()
                    .and_then(|o| o.get("previous"))
                    .and_then(ExactJson::as_str)
                && let Ok(h) = CasesHash::new(prev)
            {
                hashes.insert(h);
            }
        }
        hashes
    }

    #[must_use]
    pub fn to_stored(&self) -> StoredWorldCheckpoint {
        let cases = self
            .reducer
            .table()
            .cases
            .values()
            .map(StoredCaseRecord::from_live)
            .collect();
        let seats = self
            .reducer
            .table()
            .seats
            .values()
            .map(StoredSeatRecord::from_live)
            .collect();
        StoredWorldCheckpoint {
            meta: self.to_stored_meta(),
            cases,
            seats,
        }
    }

    #[must_use]
    pub fn to_delta_write(&self, delta: &CheckpointDelta) -> CheckpointWrite {
        let table = self.reducer.table();
        let cases = delta
            .dirty_cases
            .iter()
            .filter_map(|cid| table.cases.get(cid).map(StoredCaseRecord::from_live))
            .collect();
        let seats = delta
            .dirty_seats
            .iter()
            .filter_map(|sid| table.seats.get(sid).map(StoredSeatRecord::from_live))
            .collect();
        CheckpointWrite {
            base_first_fact_id: delta.base_first_fact_id.clone(),
            base_last_seq: delta.base_last_seq,
            meta: self.to_stored_meta(),
            cases,
            seats,
        }
    }

    fn to_stored_meta(&self) -> StoredCheckpointMeta {
        let table = self.reducer.table();
        StoredCheckpointMeta {
            cache_version: CHECKPOINT_VERSION,
            coverage: self.coverage,
            first_fact_id: self.first_fact_id.as_ref().map(|f| f.as_str().to_owned()),
            last_seq: self.last_seq,
            last_fact_id: self.last_fact_id.as_ref().map(|f| f.as_str().to_owned()),
            legacy_active: self.legacy_active.as_ref().map(|h| h.as_str().to_owned()),
            adoption: self.reducer.adopted().map(StoredAdoption::from_live),
            current_rules_hash: self.current_rules_hash.as_str().to_owned(),
            role_availability: table
                .role_availability
                .iter()
                .map(|(r, &v)| (r.as_str().to_owned(), v))
                .collect(),
            slot_limits: table
                .slot_limits
                .iter()
                .map(|(s, v)| (s.as_str().to_owned(), v.get()))
                .collect(),
            pending_actions: table
                .pending_actions
                .iter()
                .map(|(id, a)| (id.as_str().to_owned(), StoredPendingAction::from_live(a)))
                .collect(),
            sources: table
                .sources
                .iter()
                .map(|(k, s)| (k.as_str().to_owned(), StoredSourceRecord::from_live(s)))
                .collect(),
            extension_observations: self
                .reducer
                .extension_observations()
                .values()
                .map(StoredExtensionObservation::from_live)
                .collect(),
            state_seq: table.state_seq,
            counters: StoredNextCounters::from_live(self.counters),
        }
    }
}

fn build_checked_table(
    stored: &StoredWorldCheckpoint,
    adoption: Option<&AdoptedVersion>,
) -> Result<CaseTable, ReplayError> {
    let mut table = CaseTable::default();
    for raw in &stored.cases {
        let rec = raw.check()?;
        let cid = rec.snapshot.id.clone();
        if rec.messages.iter().any(|m| m.ack_status == AckStatus::Open) {
            table.open_acks.insert(cid.clone());
        }
        table.cases.insert(cid, rec);
    }
    for raw in &stored.seats {
        let rec = raw.check()?;
        table.seats.insert(rec.id().clone(), rec);
    }
    fill_table_meta(&mut table, &stored.meta, adoption)?;
    Ok(table)
}

fn fill_table_meta(
    table: &mut CaseTable,
    meta: &StoredCheckpointMeta,
    adoption: Option<&AdoptedVersion>,
) -> Result<(), ReplayError> {
    for (role, &avail) in &meta.role_availability {
        table
            .role_availability
            .insert(RoleName::new(role).map_err(map_err)?, avail);
    }
    for (slot, &lim) in &meta.slot_limits {
        let limit = SlotLimit::new(lim).ok_or_else(|| invalid_checkpoint("invalid slot limit"))?;
        table
            .slot_limits
            .insert(SlotName::new(slot).map_err(map_err)?, limit);
    }
    for (fid, raw) in &meta.pending_actions {
        table
            .pending_actions
            .insert(FactId::new(fid).map_err(map_err)?, raw.check()?);
    }
    for (key, raw) in &meta.sources {
        table
            .sources
            .insert(NonEmptyString::new(key).map_err(map_err)?, raw.check()?);
    }
    table.state_seq = meta.state_seq;
    table.adopted_spec = adoption.map(|a| a.cases.clone());
    Ok(())
}

fn check_extension_obs(
    items: &[StoredExtensionObservation],
) -> Result<BTreeMap<StepIndex, ExtensionObservation>, ReplayError> {
    let mut out = BTreeMap::new();
    for raw in items {
        let obs = raw.check()?;
        out.insert(obs.step_index(), obs);
    }
    Ok(out)
}

pub(super) fn record_delta_dirty(
    delta: &mut CheckpointDelta,
    table: &CaseTable,
    entries: &[Entry],
) {
    for entry in entries {
        delta.entries_applied = delta.entries_applied.saturating_add(1);
        if let Some(cid) = entry.fact().case_id() {
            delta.dirty_cases.insert(cid.clone());
            if let Some(parent) = table.cases.get(cid).and_then(|r| r.snapshot.parent.clone()) {
                delta.dirty_cases.insert(parent);
            }
        }
        mark_fact_dirty(delta, entry.fact());
    }
}

fn mark_fact_dirty(delta: &mut CheckpointDelta, fact: &Fact) {
    match fact {
        Fact::CaseOpened {
            case_id, parent, ..
        } => {
            delta.dirty_cases.insert(case_id.clone());
            if let Some(pid) = parent {
                delta.dirty_cases.insert(pid.clone());
            }
        }
        Fact::ChildEnded {
            parent_case_id,
            child_case_id,
            ..
        } => {
            delta.dirty_cases.insert(parent_case_id.clone());
            delta.dirty_cases.insert(child_case_id.clone());
        }
        Fact::SeatBound { seat_id, .. }
        | Fact::SeatClosed { seat_id }
        | Fact::WorkRecorded { seat_id, .. } => {
            delta.dirty_seats.insert(seat_id.clone());
        }
        Fact::CaseMoved { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseDataRecorded { .. }
        | Fact::CheckObserved { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. }
        | Fact::MessageRecorded { .. }
        | Fact::MessageDelivered(_)
        | Fact::MessageWithheld { .. }
        | Fact::MessageRead { .. }
        | Fact::MessageAcked { .. }
        | Fact::AckMissed { .. }
        | Fact::AckMissOpenRefused { .. }
        | Fact::BoundLimitReached { .. }
        | Fact::BoundResolved { .. }
        | Fact::ActionRequested { .. }
        | Fact::ActionCompleted { .. }
        | Fact::CaseWaitRecorded { .. }
        | Fact::CaseWaitCleared { .. }
        | Fact::CaseWithdrawn { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::SpecAdopted { .. }
        | Fact::RulesAdopted { .. }
        | Fact::ClockAdvanced { .. }
        | Fact::ExtensionObserved(_) => {}
    }
}

fn target_bound_case<'a>(table: &'a CaseTable, target: SeatTarget<'_>) -> Option<&'a CaseId> {
    let SeatTarget::Single(sid) = target else {
        return None;
    };
    table.seats.get(sid).and_then(|s| match s.binding() {
        SeatKey::Case { case_id } | SeatKey::Ancestor { case_id, .. } => Some(case_id),
        SeatKey::All | SeatKey::Field { .. } => None,
    })
}

fn case_has_pending_message(rec: &CaseRecord) -> bool {
    rec.messages
        .iter()
        .any(|m| m.ack_status == AckStatus::Open || !m.delivered_seats.is_subset(&m.read_seats))
}
