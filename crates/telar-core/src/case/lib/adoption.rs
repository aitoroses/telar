use super::refusal::class_guide;
use super::{CasePhase, CaseTable, EngineError, ReplayError, WorldReducer};
use crate::protocol::{CasesHash, CasesSpec, ClassName, RosterHash};
use crate::seat::{SeatBinding, SeatId, SeatRecord};
use crate::trail::{Entry, Fact};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptionPlan {
    pub previous: CasesHash,
    pub next: CasesHash,
    pub previous_roster: Option<RosterHash>,
    pub roster: RosterHash,
    pub open_by_version: BTreeMap<CasesHash, usize>,
    pub class: ClassName,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AdoptedVersion {
    pub(super) cases: CasesHash,
    pub(super) roster: RosterHash,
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
        matches!(active.binding(), SeatBinding::All)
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
    (next, roster): (&CasesSpec, &RosterHash),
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
    legacy_active: Option<&CasesHash>,
) -> Result<bool, ReplayError> {
    let Some(entry) = batch
        .iter()
        .find(|entry| matches!(entry.fact(), Fact::SpecAdopted { .. }))
    else {
        return Ok(false);
    };
    let Fact::SpecAdopted {
        previous,
        roster,
        class,
        by_seat,
    } = entry.fact()
    else {
        return Ok(false);
    };
    let invalid = |reason| ReplayError::InvalidAdoption { reason };
    if batch.len() != 1 {
        return Err(invalid(String::from("adoption needs its own batch")));
    }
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
    plan(reducer, old, (next, roster), by_seat).map_err(|err| invalid(err.to_string()))?;
    reducer.record_adoption(AdoptedVersion {
        cases: entry.spec_version().clone(),
        roster: roster.clone(),
    });
    Ok(true)
}
