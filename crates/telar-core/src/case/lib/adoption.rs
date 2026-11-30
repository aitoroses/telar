use super::refusal::class_guide;
use super::{CasePhase, CaseTable, EngineError, ReplayError, WorldReducer};
use crate::protocol::{CasesHash, CasesSpec, ClassName, RosterHash, RulesHash, RulesSpec};
use crate::seat::{SeatId, SeatKey, SeatRecord};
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
    pub class: ClassName,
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

pub(super) fn authorize_adoption(
    cases: &CasesSpec,
    table: &CaseTable,
    seat: &SeatId,
) -> Result<(), EngineError> {
    let active = table
        .seats
        .get(seat)
        .and_then(SeatRecord::as_active)
        .ok_or_else(|| EngineError::AdoptionRefused {
            reason: format!("seat {seat} is absent or closed"),
        })?;
    let class = cases.governed_by();
    let allowed = cases.classes().get(class).filter(|decl| {
        matches!(active.binding(), SeatKey::All)
            && decl
                .role_authority(active.role(), |role| table.role_available(role))
                .is_some()
    });
    let Some(decl) = allowed else {
        return Err(EngineError::UnauthorizedClass {
            class: class.as_str().to_owned(),
            role: active.role().as_str().to_owned(),
            guide: class_guide(cases, class),
        });
    };
    if !decl.requires.is_empty() {
        return Err(EngineError::AdoptionRefused {
            reason: format!("class {class} requires installation-wide check evidence"),
        });
    }
    Ok(())
}

pub(super) fn plan(
    reducer: &WorldReducer,
    previous: &CasesSpec,
    (next, roster, rules): (&CasesSpec, &RosterHash, &RulesHash),
    by_seat: &SeatId,
) -> Result<AdoptionPlan, EngineError> {
    authorize_adoption(previous, reducer.table(), by_seat)?;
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
    ensure_compatible(reducer, &open_by_version, next)?;
    Ok(AdoptionPlan {
        previous: previous.cases_hash().clone(),
        next: next.cases_hash().clone(),
        previous_roster: reducer.adopted().map(|adopted| adopted.roster.clone()),
        roster: roster.clone(),
        previous_rules: reducer.rules.current().hash().clone(),
        rules: rules.clone(),
        open_by_version,
        class: previous.governed_by().clone(),
    })
}

fn ensure_compatible(
    reducer: &WorldReducer,
    open: &BTreeMap<CasesHash, usize>,
    next: &CasesSpec,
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
    Ok(())
}

pub(super) fn replay_adoption(
    reducer: &mut WorldReducer,
    batch: &[Entry],
    (legacy_active, first): (Option<&CasesHash>, bool),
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
    let seat = spec
        .map(|entry| replay_spec_adopted(reducer, entry, legacy_active))
        .transpose()?;
    if let Some(entry) = rules {
        replay_rules_adopted(reducer, entry, (legacy_active, first, seat.as_ref()))?;
    }
    Ok(true)
}

type RulesContext<'a> = (Option<&'a CasesHash>, bool, Option<&'a SeatId>);

const fn is_spec(entry: &Entry) -> bool {
    matches!(entry.fact(), Fact::SpecAdopted { .. })
}

fn replay_spec_adopted(
    reducer: &mut WorldReducer,
    entry: &Entry,
    legacy_active: Option<&CasesHash>,
) -> Result<SeatId, ReplayError> {
    let invalid = |reason| ReplayError::InvalidAdoption { reason };
    let Fact::SpecAdopted {
        previous,
        roster,
        class,
        by_seat,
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
    if old.governed_by() != class {
        return Err(invalid(format!(
            "class {class} does not govern the preceding version"
        )));
    }
    let rules = reducer.rules.current().hash();
    plan(reducer, old, (next, roster, rules), by_seat).map_err(|err| invalid(err.to_string()))?;
    reducer.record_adoption(AdoptedVersion {
        cases: entry.spec_version().clone(),
        roster: roster.clone(),
    });
    Ok(by_seat.clone())
}

fn replay_rules_adopted(
    reducer: &mut WorldReducer,
    entry: &Entry,
    (legacy_active, first, spec_seat): RulesContext<'_>,
) -> Result<(), ReplayError> {
    let invalid = |reason: &str| ReplayError::InvalidAdoption {
        reason: reason.to_owned(),
    };
    let Fact::RulesAdopted { rules, by_seat } = entry.fact() else {
        return Err(invalid("expected rules-adopted"));
    };
    if rules == reducer.rules.current().hash() {
        return Err(invalid("rules-adopted repeats the current rules"));
    }
    match (by_seat, spec_seat) {
        (None, _) if !first => return Err(invalid("a seatless rules-adopted is not first")),
        (Some(seat), Some(spec_seat)) if seat != spec_seat => {
            return Err(invalid("one adoption batch names one seat"));
        }
        (Some(seat), None) => {
            let active = reducer.adopted().map(|adopted| &adopted.cases);
            let active = active
                .or(legacy_active)
                .unwrap_or_else(|| entry.spec_version());
            let spec = reducer
                .artifacts()
                .get(active)
                .ok_or_else(|| invalid("no version"))?;
            authorize_adoption(spec, reducer.table(), seat).map_err(|err| {
                ReplayError::InvalidAdoption {
                    reason: err.to_string(),
                }
            })?;
        }
        (None | Some(_), _) => {}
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
