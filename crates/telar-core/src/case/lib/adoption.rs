use super::delivery::AckStatus;
use super::{CasePhase, EngineError, ReplayError, WorldReducer};
use crate::protocol::{
    AckDecl, CasesHash, CasesSpec, EffectSpec, MissAction, ProtocolName, ProtocolSpec, RoleBinding,
    RoleName, RosterHash, RulesHash, RulesSpec, SlotLimit, SlotName, verify_bindings_for_protocols,
};
use crate::trail::{Entry, Fact, StoredRulesArtifact, TrailStore};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptionPlan {
    pub previous: CasesHash,
    pub next: CasesHash,
    pub previous_roster: Option<RosterHash>,
    pub roster: RosterHash,
    pub slots: BTreeMap<SlotName, SlotLimit>,
    pub previous_rules: RulesHash,
    pub rules: RulesHash,
    pub open_by_version: BTreeMap<CasesHash, usize>,
}

impl AdoptionPlan {
    #[must_use]
    pub fn has_changes(&self) -> bool {
        self.previous != self.next
            || self.previous_roster.as_ref() != Some(&self.roster)
            || self.previous_rules != self.rules
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct AdoptedVersion {
    pub(super) cases: CasesHash,
    pub(super) roster: RosterHash,
}

#[derive(Debug, Clone, Default)]
pub(super) struct RulesState {
    artifacts: BTreeMap<RulesHash, RulesSpec>,
    current: RulesSpec,
}

impl RulesState {
    pub(super) const fn current(&self) -> &RulesSpec {
        &self.current
    }

    pub(super) fn adopt(&mut self, rules: RulesSpec) {
        self.artifacts.insert(rules.hash().clone(), rules.clone());
        self.current = rules;
    }

    pub(super) fn load(&mut self, store: &dyn TrailStore) -> Result<(), ReplayError> {
        self.load_stored(store.read_rules_artifacts()?)
    }

    pub(super) fn load_stored(
        &mut self,
        artifacts: Vec<StoredRulesArtifact>,
    ) -> Result<(), ReplayError> {
        for raw in artifacts {
            let rules = raw.check()?;
            self.artifacts.insert(rules.hash().clone(), rules);
        }
        Ok(())
    }

    pub(super) fn artifact_hashes(&self) -> Vec<RulesHash> {
        self.artifacts.keys().cloned().collect()
    }

    pub(super) fn contains_artifact(&self, hash: &RulesHash) -> bool {
        self.artifacts.contains_key(hash)
    }

    pub(super) fn set_current_hash(&mut self, hash: &RulesHash) -> Result<(), ReplayError> {
        if hash != self.current.hash() {
            let err = || ReplayError::MissingRulesArtifact {
                rules_hash: hash.to_string(),
            };
            self.current = self.artifacts.get(hash).ok_or_else(err)?.clone();
        }
        Ok(())
    }
}

type LiveProtocols = BTreeMap<CasesHash, BTreeSet<ProtocolName>>;

pub(super) fn plan(
    reducer: &WorldReducer,
    previous: &CasesSpec,
    (next, roster, rules): (&CasesSpec, &RosterHash, &RulesHash),
    next_bindings: Option<&BTreeMap<RoleName, RoleBinding>>,
    next_slots: &BTreeMap<SlotName, SlotLimit>,
) -> Result<AdoptionPlan, EngineError> {
    let (open_by_version, live_protocols) = collect_live(reducer);
    ensure_compatible(
        reducer,
        (&open_by_version, &live_protocols),
        next,
        next_bindings,
    )?;
    Ok(AdoptionPlan {
        previous: previous.cases_hash().clone(),
        next: next.cases_hash().clone(),
        previous_roster: reducer.adopted().map(|adopted| adopted.roster.clone()),
        roster: roster.clone(),
        slots: next_slots.clone(),
        previous_rules: reducer.rules.current().hash().clone(),
        rules: rules.clone(),
        open_by_version,
    })
}

fn collect_live(reducer: &WorldReducer) -> (BTreeMap<CasesHash, usize>, LiveProtocols) {
    let mut open_by_version = BTreeMap::new();
    let mut live_protocols: LiveProtocols = BTreeMap::new();
    for rec in reducer.table().cases.values() {
        let version = rec.snapshot.spec_version();
        if matches!(
            rec.snapshot.phase(),
            CasePhase::Open | CasePhase::FinalPendingEffects
        ) {
            let count = open_by_version.entry(version.clone()).or_insert(0_usize);
            *count = count.saturating_add(1);
            live_protocols
                .entry(version.clone())
                .or_default()
                .insert(rec.snapshot.protocol().clone());
        }
        collect_open_ack_targets(reducer, rec, &mut live_protocols);
    }
    (open_by_version, live_protocols)
}

fn collect_open_ack_targets(
    reducer: &WorldReducer,
    rec: &super::CaseRecord,
    live_protocols: &mut LiveProtocols,
) {
    let version = rec.snapshot.spec_version();
    let Some(spec) = reducer.artifacts().get(version) else {
        return;
    };
    for msg in &rec.messages {
        if msg.ack_status != AckStatus::Open {
            continue;
        }
        let ack = spec.effective_ack(rec.snapshot.protocol(), &msg.message_kind);
        for protocol in ack_miss_opened(ack) {
            live_protocols
                .entry(version.clone())
                .or_default()
                .insert(protocol.clone());
        }
    }
}

fn ensure_compatible(
    reducer: &WorldReducer,
    (open, live_protocols): (&BTreeMap<CasesHash, usize>, &LiveProtocols),
    next: &CasesSpec,
    next_bindings: Option<&BTreeMap<RoleName, RoleBinding>>,
) -> Result<(), EngineError> {
    for current in open.keys().filter_map(|hash| reducer.artifacts().get(hash)) {
        if current.hooks().send != next.hooks().send {
            return Err(EngineError::AdoptionRefused {
                reason: format!(
                    "open cases on {} still need their send hook",
                    current.cases_hash()
                ),
            });
        }
    }
    let Some(bindings) = next_bindings else {
        return Ok(());
    };
    for (hash, live) in live_protocols {
        if let Some(current) = reducer.artifacts().get(hash) {
            let reachable = reachable_protocols(current, live);
            ensure_bindings_compatible(current, &reachable, bindings)?;
        }
    }
    Ok(())
}

fn reachable_protocols(cases: &CasesSpec, live: &BTreeSet<ProtocolName>) -> BTreeSet<ProtocolName> {
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::new();
    for proto in live {
        if seen.insert(proto.clone()) {
            queue.push_back(proto.clone());
        }
    }
    while let Some(name) = queue.pop_front() {
        let Some(proto) = cases.protocols().get(&name) else {
            continue;
        };
        for next in opened_from_protocol(cases, &name, proto) {
            if seen.insert(next.clone()) {
                queue.push_back(next);
            }
        }
    }
    seen
}

fn opened_from_protocol(
    cases: &CasesSpec,
    name: &ProtocolName,
    proto: &ProtocolSpec,
) -> Vec<ProtocolName> {
    let child_effects = proto.steps.iter().flat_map(|step| {
        step.then.iter().filter_map(|effect| match effect {
            EffectSpec::OpenChild { protocol, .. } => Some(protocol.clone()),
            EffectSpec::RecordData { .. }
            | EffectSpec::EmitMessage { .. }
            | EffectSpec::CallAction { .. }
            | EffectSpec::CancelChildren { .. } => None,
        })
    });
    let ack_opens = cases.messages().keys().flat_map(|kind| {
        ack_miss_opened(cases.effective_ack(name, kind))
            .into_iter()
            .cloned()
    });
    child_effects.chain(ack_opens).collect()
}

fn ack_miss_opened(ack: &AckDecl) -> Vec<&ProtocolName> {
    let (AckDecl::Read { on_miss, .. } | AckDecl::Answer { on_miss, .. }) = ack else {
        return Vec::new();
    };
    on_miss
        .iter()
        .filter_map(|action| match action {
            MissAction::Open { protocol, .. } => Some(protocol),
            MissAction::Redeliver => None,
        })
        .collect()
}

fn ensure_bindings_compatible(
    current: &CasesSpec,
    reachable: &BTreeSet<ProtocolName>,
    next_bindings: &BTreeMap<RoleName, RoleBinding>,
) -> Result<(), EngineError> {
    let applicable: BTreeMap<RoleName, RoleBinding> = next_bindings
        .iter()
        .filter(|(role, _)| current.roles().contains_key(*role))
        .map(|(role, binding)| (role.clone(), binding.clone()))
        .collect();
    let problems = verify_bindings_for_protocols(current, &applicable, reachable);
    if problems.is_empty() {
        return Ok(());
    }
    let detail = problems
        .into_iter()
        .map(|p| format!("{}: {}", p.path, p.message))
        .collect::<Vec<_>>()
        .join("; ");
    Err(EngineError::AdoptionRefused {
        reason: format!(
            "open cases on {} reject roster bindings: {detail}",
            current.cases_hash()
        ),
    })
}

pub(super) fn replay_adoption(
    reducer: &mut WorldReducer,
    batch: &[Entry],
    legacy_active: Option<&CasesHash>,
) -> Result<bool, ReplayError> {
    let invalid = |reason: &str| ReplayError::InvalidAdoption {
        reason: reason.to_owned(),
    };
    let (spec, rules) = match batch {
        [one] if is_spec(one) => (Some(one), None),
        [one] if matches!(one.fact(), Fact::RulesAdopted { .. }) => (None, Some(one)),
        [spec, rules] if is_spec(spec) && matches!(rules.fact(), Fact::RulesAdopted { .. }) => {
            (Some(spec), Some(rules))
        }
        _ if batch.iter().any(is_spec) => {
            return Err(invalid("adoption needs its own batch"));
        }
        _ => return Ok(false),
    };
    if let Some(entry) = spec {
        replay_spec_adopted(reducer, entry, legacy_active)?;
    }
    if let Some(entry) = rules {
        replay_rules_adopted(reducer, entry)?;
    }
    Ok(true)
}

const fn is_spec(entry: &Entry) -> bool {
    matches!(entry.fact(), Fact::SpecAdopted { .. })
}

fn replay_spec_adopted(
    reducer: &mut WorldReducer,
    entry: &Entry,
    legacy_active: Option<&CasesHash>,
) -> Result<(), ReplayError> {
    let invalid = |reason| ReplayError::InvalidAdoption { reason };
    let Fact::SpecAdopted {
        previous,
        roster,
        slots,
    } = entry.fact()
    else {
        return Err(invalid(String::from("expected spec-adopted")));
    };
    let active = reducer
        .adopted()
        .map(|adopted| &adopted.cases)
        .or(legacy_active);
    if active.is_some_and(|active| active != previous) {
        return Err(invalid(format!(
            "adoption names {previous} as its previous version"
        )));
    }
    let old = reducer
        .artifacts()
        .get(previous)
        .ok_or_else(|| invalid(format!("missing previous version {previous}")))?;
    let next = reducer
        .artifacts()
        .get(entry.spec_version())
        .ok_or_else(|| invalid(format!("missing next version {}", entry.spec_version())))?;
    for slot in slots.keys() {
        if !next
            .protocols()
            .values()
            .any(|p| p.slots.contains_key(slot))
        {
            return Err(invalid(format!("adoption names undeclared slot {slot}")));
        }
    }
    let rules = reducer.rules.current().hash();
    plan(reducer, old, (next, roster, rules), None, slots)
        .map_err(|err| invalid(err.to_string()))?;
    reducer.record_adoption(AdoptedVersion {
        cases: entry.spec_version().clone(),
        roster: roster.clone(),
    });
    reducer.set_slot_limits(slots.clone());
    Ok(())
}

fn replay_rules_adopted(reducer: &mut WorldReducer, entry: &Entry) -> Result<(), ReplayError> {
    let invalid = |reason: &str| ReplayError::InvalidAdoption {
        reason: reason.to_owned(),
    };
    let Fact::RulesAdopted { rules } = entry.fact() else {
        return Err(invalid("expected rules-adopted"));
    };
    if rules == reducer.rules.current().hash() {
        return Err(invalid("rules-adopted repeats the current rules"));
    }
    let missing = || ReplayError::MissingRulesArtifact {
        rules_hash: rules.to_string(),
    };
    reducer.rules.current = reducer
        .rules
        .artifacts
        .get(rules)
        .ok_or_else(missing)?
        .clone();
    Ok(())
}
