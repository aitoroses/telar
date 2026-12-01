use super::{CasePhase, EngineError, ReplayError, WorldReducer};
use crate::protocol::{
    CasesHash, CasesSpec, RoleBinding, RoleName, RosterHash, RulesHash, RulesSpec, verify_bindings,
};
use crate::trail::{Entry, Fact, TrailStore};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptionPlan {
    pub previous: CasesHash,
    pub next: CasesHash,
    pub previous_roster: Option<RosterHash>,
    pub roster: RosterHash,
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
        for raw in store.read_rules_artifacts()? {
            let rules = raw.check()?;
            self.artifacts.insert(rules.hash().clone(), rules);
        }
        Ok(())
    }
}

pub(super) fn plan(
    reducer: &WorldReducer,
    previous: &CasesSpec,
    (next, roster, rules): (&CasesSpec, &RosterHash, &RulesHash),
    next_bindings: Option<&BTreeMap<RoleName, RoleBinding>>,
) -> Result<AdoptionPlan, EngineError> {
    let mut open_by_version = BTreeMap::new();
    for rec in reducer.table().cases.values() {
        if matches!(
            rec.snapshot.phase(),
            CasePhase::Open | CasePhase::FinalPendingEffects
        ) {
            let version = rec.snapshot.spec_version();
            let count = open_by_version.entry(version.clone()).or_insert(0_usize);
            *count = count.saturating_add(1);
        }
    }
    ensure_compatible(reducer, &open_by_version, next, next_bindings)?;
    Ok(AdoptionPlan {
        previous: previous.cases_hash().clone(),
        next: next.cases_hash().clone(),
        previous_roster: reducer.adopted().map(|adopted| adopted.roster.clone()),
        roster: roster.clone(),
        previous_rules: reducer.rules.current().hash().clone(),
        rules: rules.clone(),
        open_by_version,
    })
}

fn ensure_compatible(
    reducer: &WorldReducer,
    open: &BTreeMap<CasesHash, usize>,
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
        if let Some(bindings) = next_bindings {
            ensure_bindings_compatible(current, bindings)?;
        }
    }
    Ok(())
}

fn ensure_bindings_compatible(
    current: &CasesSpec,
    next_bindings: &BTreeMap<RoleName, RoleBinding>,
) -> Result<(), EngineError> {
    let applicable: BTreeMap<RoleName, RoleBinding> = next_bindings
        .iter()
        .filter(|(role, _)| current.roles().contains_key(*role))
        .map(|(role, binding)| (role.clone(), binding.clone()))
        .collect();
    let problems = verify_bindings(current, &applicable);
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
    let Fact::SpecAdopted { previous, roster } = entry.fact() else {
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
    let rules = reducer.rules.current().hash();
    plan(reducer, old, (next, roster, rules), None).map_err(|err| invalid(err.to_string()))?;
    reducer.record_adoption(AdoptedVersion {
        cases: entry.spec_version().clone(),
        roster: roster.clone(),
    });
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
