use super::adoption::AdoptedVersion;
use super::projection::{ProjectionHead, SeatProjection, valid_head};
use super::replay::load_stored_spec_artifacts;
use super::{CasePhase, CaseRecord, PendingAction, ReplayError, SourceRecord, WorldReducer};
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
    pub fn open_case_ids(&self) -> BTreeSet<CaseId> {
        let is_open = |p| matches!(p, CasePhase::Open | CasePhase::FinalPendingEffects);
        self.cases
            .iter()
            .filter(|(_, r)| is_open(r.snapshot.phase))
            .map(|(id, _)| id.clone())
            .collect()
    }
    #[must_use]
    pub fn referenced_spec_hashes(&self) -> BTreeSet<String> {
        self.adoption
            .iter()
            .map(|v| v.cases.as_str().to_owned())
            .chain(
                self.cases
                    .values()
                    .map(|r| r.snapshot.spec_version().as_str().to_owned()),
            )
            .collect()
    }
    #[must_use]
    pub fn referenced_rules_hashes(&self) -> BTreeSet<String> {
        let r = &self.current_rules;
        (r != RulesSpec::default().hash())
            .then(|| r.as_str().to_owned())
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
    specs: Vec<StoredSpecArtifact>,
    rules: Vec<StoredRulesArtifact>,
    known: &[CasesSpec],
) -> Result<SeatProjection, ReplayError> {
    if cp.version != PROJECTION_CHECKPOINT_VERSION
        || !valid_head(&cp.head)
        || cp.state_seq != cp.head.last_seq
    {
        return Err(bad_cp("invalid checkpoint header"));
    }
    let mut red = WorldReducer::new();
    red.rules.load_stored(rules)?;
    red.rules.set_current_hash(&cp.current_rules)?;
    load_stored_spec_artifacts(&mut red, specs, known)?;
    validate_records(&red.artifacts, &cp)?;
    if let Some(a) = cp.adoption {
        if !red.artifacts.contains_key(&a.cases) {
            return Err(bad_cp("missing adopted spec"));
        }
        red.record_adoption(a);
    }
    let ids: Vec<CaseId> = cp.cases.keys().cloned().collect();
    let t = &mut red.table;
    (t.cases, t.seats, t.role_availability) = (cp.cases, cp.seats, cp.role_availability);
    (t.pending_actions, t.sources, t.slot_limits) =
        (cp.pending_actions, cp.sources, cp.slot_limits);
    t.state_seq = cp.state_seq;
    for cid in &ids {
        t.sync_open_acks(cid);
    }
    Ok(SeatProjection {
        reducer: red,
        head: cp.head,
    })
}

fn validate_records(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    cp: &ProjectionCheckpoint,
) -> Result<(), ReplayError> {
    let case_ok = |(cid, rec): (&CaseId, &CaseRecord)| {
        let s = &rec.snapshot;
        let spec_ok = artifacts.get(s.spec_version()).is_some_and(|sp| {
            sp.protocols()
                .get(s.protocol())
                .is_some_and(|p| p.states.contains(s.state()))
                && s.for_role().is_none_or(|r| sp.roles().contains_key(r))
        });
        spec_ok && s.id() == cid && s.visit_int().is_positive()
    };
    if !cp.cases.iter().all(case_ok)
        || !cp.seats.iter().all(|(k, v)| v.id() == k)
        || !cp.pending_actions.iter().all(|(k, v)| v.request() == k)
    {
        return Err(bad_cp("invalid checkpoint record"));
    }
    Ok(())
}

pub(super) mod entries_serde {
    use super::{BTreeMap, Deserializer, Serialize, Serializer};
    use serde::Deserialize;
    type DeMap<K, V, E> = Result<BTreeMap<K, V>, E>;
    pub(in crate::case) fn serialize<K: Serialize, V: Serialize, S: Serializer>(
        m: &BTreeMap<K, V>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_seq(m)
    }
    pub(in crate::case) fn deserialize<
        'de,
        K: Deserialize<'de> + Ord,
        V: Deserialize<'de>,
        D: Deserializer<'de>,
    >(
        d: D,
    ) -> DeMap<K, V, D::Error> {
        Ok(Vec::<(K, V)>::deserialize(d)?.into_iter().collect())
    }
}

pub(super) mod wait_targets_serde {
    use super::{CaseId, CheckId, DataMap, Deserializer, Serialize, Serializer, WaitTarget};
    use serde::Deserialize;
    #[derive(Serialize, Deserialize)]
    #[serde(remote = "WaitTarget")]
    enum Wire {
        Case { case_id: CaseId },
        Check { check: CheckId, args: DataMap },
    }
    #[derive(Serialize, Deserialize)]
    struct Item(#[serde(with = "Wire")] WaitTarget);
    pub(in crate::case) fn serialize<S: Serializer>(
        v: &[WaitTarget],
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_seq(v.iter().cloned().map(Item))
    }
    pub(in crate::case) fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<Vec<WaitTarget>, D::Error> {
        Ok(Vec::<Item>::deserialize(d)?
            .into_iter()
            .map(|i| i.0)
            .collect())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "SourceEvent")]
pub(super) struct SourceEventWire {
    instance: NonEmptyString,
    source: NonEmptyString,
    key: NonEmptyString,
    at: NonEmptyString,
}
