use super::adoption::AdoptedVersion;
use super::projection::{ProjectionHead, SeatProjection};
use super::replay::load_stored_spec_artifacts;
use super::{CaseRecord, PendingAction, ReplayError, SourceRecord, WorldReducer};
use crate::protocol::{
    CaseId, CasesHash, CasesSpec, CheckId, DataMap, FactId, NonEmptyString, RoleName, RulesHash,
    RulesSpec, SlotLimit, SlotName,
};
use crate::seat::{SeatId, SeatRecord};
use crate::trail::{SourceEvent, StoredRulesArtifact, StoredSpecArtifact, WaitTarget};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};

pub const PROJECTION_CHECKPOINT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ProjectionScope {
    Active,
    ClosedSeat(SeatId),
}

impl ProjectionScope {
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Self::Active => String::from("active"),
            Self::ClosedSeat(id) => format!("closed-seat:{id}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionCheckpoint {
    version: u32,
    scope: ProjectionScope,
    head: ProjectionHead,
    state_seq: u64,
    adoption: Option<AdoptedVersion>,
    current_rules: RulesHash,
    cases: BTreeMap<CaseId, CaseRecord>,
    seats: BTreeMap<SeatId, SeatRecord>,
    role_availability: BTreeMap<RoleName, bool>,
    slot_limits: BTreeMap<SlotName, SlotLimit>,
    pending_actions: BTreeMap<FactId, PendingAction>,
    sources: BTreeMap<NonEmptyString, SourceRecord>,
}

impl ProjectionCheckpoint {
    #[must_use]
    pub const fn version(&self) -> u32 {
        self.version
    }
    #[must_use]
    pub const fn scope(&self) -> &ProjectionScope {
        &self.scope
    }
    #[must_use]
    pub const fn head(&self) -> &ProjectionHead {
        &self.head
    }
    #[must_use]
    pub fn case_ids(&self) -> BTreeSet<CaseId> {
        self.cases.keys().cloned().collect()
    }
    #[must_use]
    pub fn referenced_spec_hashes(&self) -> BTreeSet<CasesHash> {
        let mut out: BTreeSet<CasesHash> = self.adoption.iter().map(|a| a.cases.clone()).collect();
        out.extend(
            self.cases
                .values()
                .map(|r| r.snapshot.spec_version().clone()),
        );
        out
    }
    #[must_use]
    pub fn referenced_rules_hashes(&self) -> BTreeSet<RulesHash> {
        (&self.current_rules != RulesSpec::default().hash())
            .then(|| self.current_rules.clone())
            .into_iter()
            .collect()
    }
}

fn bad_cp(reason: &str) -> ReplayError {
    ReplayError::InvalidCheckpoint {
        reason: reason.to_owned(),
    }
}

pub(super) fn build_checkpoint(
    proj: &SeatProjection,
    scope: ProjectionScope,
) -> ProjectionCheckpoint {
    let (r, head) = proj.state();
    ProjectionCheckpoint {
        version: PROJECTION_CHECKPOINT_VERSION,
        scope,
        head: head.clone(),
        state_seq: r.table.state_seq,
        adoption: r.adoption.clone(),
        current_rules: r.rules.current().hash().clone(),
        cases: r.table.cases.clone(),
        seats: r.table.seats.clone(),
        role_availability: r.table.role_availability.clone(),
        slot_limits: r.table.slot_limits.clone(),
        pending_actions: r.table.pending_actions.clone(),
        sources: r.table.sources.clone(),
    }
}

pub(super) fn restore_checkpoint(
    cp: ProjectionCheckpoint,
    spec_artifacts: Vec<StoredSpecArtifact>,
    rules_artifacts: Vec<StoredRulesArtifact>,
    known_specs: &[CasesSpec],
) -> Result<(WorldReducer, ProjectionHead), ReplayError> {
    let h = &cp.head;
    let ok = (h.last_seq == 0 && h.first_fact_id.is_none() && h.last_fact_id.is_none())
        || (h.last_seq > 0 && h.first_fact_id.is_some() && h.last_fact_id.is_some());
    if cp.version != PROJECTION_CHECKPOINT_VERSION || !ok || cp.state_seq != h.last_seq {
        return Err(bad_cp("invalid checkpoint header"));
    }
    let mut red = WorldReducer::new();
    red.rules.load_stored(rules_artifacts)?;
    red.rules.set_current_hash(&cp.current_rules)?;
    load_stored_spec_artifacts(&mut red, spec_artifacts, known_specs)?;
    validate_records(&red.artifacts, &cp)?;
    if let Some(a) = cp.adoption {
        if !red.artifacts.contains_key(&a.cases) {
            return Err(bad_cp("missing adopted spec"));
        }
        red.record_adoption(a);
    }
    let ids: Vec<CaseId> = cp.cases.keys().cloned().collect();
    red.table.cases = cp.cases;
    red.table.seats = cp.seats;
    red.table.role_availability = cp.role_availability;
    red.table.pending_actions = cp.pending_actions;
    red.table.sources = cp.sources;
    red.table.slot_limits = cp.slot_limits;
    red.table.state_seq = cp.state_seq;
    for cid in &ids {
        red.table.sync_open_acks(cid);
    }
    Ok((red, cp.head))
}

fn validate_records(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    cp: &ProjectionCheckpoint,
) -> Result<(), ReplayError> {
    for (cid, rec) in &cp.cases {
        let s = &rec.snapshot;
        let spec = artifacts
            .get(s.spec_version())
            .ok_or_else(|| bad_cp("missing spec"))?;
        let proto = spec
            .protocols()
            .get(s.protocol())
            .ok_or_else(|| bad_cp("unknown protocol"))?;
        if s.id() != cid
            || !s.visit_int().is_positive()
            || !proto.states.contains(s.state())
            || s.for_role().is_some_and(|r| !spec.roles().contains_key(r))
        {
            return Err(bad_cp("invalid case record"));
        }
    }
    let ok = cp.seats.iter().all(|(k, v)| v.id() == k)
        && cp.pending_actions.iter().all(|(k, v)| v.request() == k);
    ok.then_some(()).ok_or_else(|| bad_cp("key mismatch"))
}

pub(super) mod entries_serde {
    use super::{BTreeMap, Deserializer, Serialize, Serializer};
    use serde::Deserialize;
    type DeResult<'de, K, V, D> = Result<BTreeMap<K, V>, <D as Deserializer<'de>>::Error>;
    pub(in crate::case) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        m: &BTreeMap<K, V>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        m.iter().collect::<Vec<_>>().serialize(s)
    }
    pub(in crate::case) fn deserialize<'de, K, V, D>(d: D) -> DeResult<'de, K, V, D>
    where
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Ok(Vec::<(K, V)>::deserialize(d)?.into_iter().collect())
    }
}

pub(super) mod wait_targets_serde {
    use super::{CaseId, CheckId, DataMap, Deserializer, Serialize, Serializer, WaitTarget};
    use serde::Deserialize;
    #[derive(Serialize, Deserialize)]
    enum Wire {
        Case(CaseId),
        Check(CheckId, DataMap),
    }
    pub(in crate::case) fn serialize<S: Serializer>(
        items: &[WaitTarget],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        items
            .iter()
            .map(|t| match t {
                WaitTarget::Case { case_id } => Wire::Case(case_id.clone()),
                WaitTarget::Check { check, args } => Wire::Check(check.clone(), args.clone()),
            })
            .collect::<Vec<_>>()
            .serialize(s)
    }
    pub(in crate::case) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<WaitTarget>, D::Error> {
        Ok(Vec::<Wire>::deserialize(d)?
            .into_iter()
            .map(|w| match w {
                Wire::Case(case_id) => WaitTarget::Case { case_id },
                Wire::Check(check, args) => WaitTarget::Check { check, args },
            })
            .collect())
    }
}

pub(super) mod source_event_serde {
    use super::{Deserializer, NonEmptyString, Serialize, Serializer, SourceEvent};
    use serde::Deserialize;
    pub(in crate::case) fn serialize<S: Serializer>(
        e: &SourceEvent,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        [&e.instance, &e.source, &e.key, &e.at].serialize(s)
    }
    pub(in crate::case) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<SourceEvent, D::Error> {
        let [instance, source, key, at] = <[NonEmptyString; 4]>::deserialize(d)?;
        Ok(SourceEvent {
            instance,
            source,
            key,
            at,
        })
    }
}
