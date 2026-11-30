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

    fn adopt_stored(&mut self, hash: &RulesHash) -> Result<(), ReplayError> {
        let rules = self
            .artifacts
            .get(hash)
            .ok_or_else(|| ReplayError::MissingRulesArtifact {
                rules_hash: hash.as_str().to_owned(),
            })?;
        self.current = rules.clone();
        Ok(())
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
        [one] if is_spec_adopted(one) => (Some(one), None),
        [one] if is_rules_adopted(one) => (None, Some(one)),
        [spec, rules] if is_spec_adopted(spec) && is_rules_adopted(rules) => {
            (Some(spec), Some(rules))
        }
        _ if batch.iter().any(is_spec_adopted) => {
            return Err(invalid("adoption needs its own batch"));
        }
        _ => return Ok(false),
    };
    let spec_seat = spec
        .map(|entry| replay_spec_adopted(reducer, entry, legacy_active))
        .transpose()?;
    if let Some(entry) = rules {
        let context = RulesContext {
            legacy_active,
            first,
            spec_seat: spec_seat.as_ref(),
        };
        replay_rules_adopted(reducer, entry, &context)?;
    }
    Ok(true)
}

struct RulesContext<'a> {
    legacy_active: Option<&'a CasesHash>,
    first: bool,
    spec_seat: Option<&'a SeatId>,
}

const fn is_spec_adopted(entry: &Entry) -> bool {
    matches!(entry.fact(), Fact::SpecAdopted { .. })
}

const fn is_rules_adopted(entry: &Entry) -> bool {
    matches!(entry.fact(), Fact::RulesAdopted { .. })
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
    context: &RulesContext<'_>,
) -> Result<(), ReplayError> {
    let invalid = |reason: String| ReplayError::InvalidAdoption { reason };
    let Fact::RulesAdopted { rules, by_seat } = entry.fact() else {
        return Err(invalid(String::from("expected rules-adopted")));
    };
    if rules == reducer.rules.current().hash() {
        return Err(invalid(format!(
            "rules-adopted repeats the current rules {rules}"
        )));
    }
    let active = reducer
        .adopted()
        .map(|adopted| &adopted.cases)
        .or(context.legacy_active)
        .unwrap_or_else(|| entry.spec_version());
    if active != entry.spec_version() {
        return Err(invalid(format!(
            "rules-adopted names version {}",
            entry.spec_version()
        )));
    }
    check_rules_seat(reducer, (by_seat.as_ref(), active), context)?;
    reducer.rules.adopt_stored(rules)
}

fn check_rules_seat(
    reducer: &WorldReducer,
    (by_seat, active): (Option<&SeatId>, &CasesHash),
    context: &RulesContext<'_>,
) -> Result<(), ReplayError> {
    let invalid = |reason: String| ReplayError::InvalidAdoption { reason };
    let Some(seat) = by_seat else {
        if context.first {
            return Ok(());
        }
        return Err(invalid(String::from(
            "rules-adopted without a seat belongs only to the trail's first batch",
        )));
    };
    if let Some(spec_seat) = context.spec_seat {
        if spec_seat == seat {
            return Ok(());
        }
        return Err(invalid(String::from("one adoption batch names one seat")));
    }
    let spec = reducer
        .artifacts()
        .get(active)
        .ok_or_else(|| invalid(format!("missing version {active}")))?;
    authorize_adoption(spec, reducer.table(), seat).map_err(|err| invalid(err.to_string()))
}
