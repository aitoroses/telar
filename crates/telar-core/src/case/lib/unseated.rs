use super::engine::Engine;
use super::queries::{Listing, OpenDebt, case_debts, compute_case_debts};
use super::{CaseTable, EngineError, Seams, SeatProjection};
use crate::protocol::{CaseId, CasesHash, CasesSpec, RoleBinding, RoleName};
use crate::seat::{SeatKey, SeatRecord};
use crate::trail::TrailStore;
use crate::world::Clock;
use std::collections::BTreeMap;

pub type UnseatedDebt = (OpenDebt, Result<SeatKey, EngineError>);

type Arts = BTreeMap<CasesHash, CasesSpec>;
type Bindings = BTreeMap<RoleName, RoleBinding>;

fn binding_of<'a>(bindings: &'a Bindings, role: &RoleName) -> &'a RoleBinding {
    const BY_CASE: &RoleBinding = &RoleBinding::Case;
    bindings.get(role).unwrap_or(BY_CASE)
}

pub(super) fn key_matches(
    (table, bindings): (&CaseTable, &Bindings),
    role: &RoleName,
    key: &SeatKey,
) -> bool {
    let blind_case = matches!(key, SeatKey::Case { case_id }
        if table.cases.get(case_id)
            .is_some_and(|r| r.seating().case_bound_roles.contains(role)));
    key.is_of(binding_of(bindings, role)) || blind_case
}

pub(super) fn key_for(
    (table, bindings): (&CaseTable, &Bindings),
    role: &RoleName,
    case_id: &CaseId,
) -> Result<SeatKey, EngineError> {
    let record = table
        .cases
        .get(case_id)
        .ok_or_else(|| EngineError::UnknownCase {
            case_id: case_id.as_str().to_owned(),
        })?;
    let binding = binding_of(bindings, role);
    record
        .seating()
        .key_for(role, binding)
        .ok_or_else(|| EngineError::SeatKeyUnresolved {
            role: role.as_str().to_owned(),
            case_id: case_id.as_str().to_owned(),
            binding: binding.clone(),
        })
}

fn same_debt(a: &OpenDebt, b: &OpenDebt) -> bool {
    (a.case_id(), a.role(), a.shape()) == (b.case_id(), b.role(), b.shape())
        && (a.subject(), a.reason(), a.seat_label()) == (b.subject(), b.reason(), b.seat_label())
}

fn covered(debt: &OpenDebt, seated: &[OpenDebt]) -> bool {
    let mut covering = seated.iter().filter(|s| same_debt(s, debt));
    match debt.variants() {
        None => covering.next().is_some(),
        Some(all) => {
            let covering: Vec<&OpenDebt> = covering.collect();
            all.iter().all(|v| {
                covering
                    .iter()
                    .any(|s| s.variants().is_none_or(|sv| sv.contains(v)))
            })
        }
    }
}

fn case_unseated(
    (arts, table, bindings): (&Arts, &CaseTable, &Bindings),
    case_id: &CaseId,
    (vals, evals): Seams<'_>,
) -> Vec<UnseatedDebt> {
    let seat_fits = |sid: &_| {
        let seat = table.seats.get(sid).and_then(SeatRecord::as_active);
        seat.is_some_and(|s| key_matches((table, bindings), s.role(), s.binding()))
    };
    let seated: Vec<OpenDebt> = case_debts(arts, table, case_id, (vals, &mut *evals))
        .into_iter()
        .filter(|(sid, _)| seat_fits(sid))
        .map(|(_, debt)| debt)
        .collect();
    let target = (case_id, None, Listing::Answerable);
    compute_case_debts(arts, table, target, (vals, evals))
        .into_iter()
        .filter(|debt| (debt.is_waiting() || debt.is_optional()) && !covered(debt, &seated))
        .map(|debt| {
            let key = key_for((table, bindings), debt.role(), debt.case_id());
            (debt, key)
        })
        .collect()
}

#[must_use]
pub fn case_unseated_debts<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    case_id: &CaseId,
) -> Vec<UnseatedDebt> {
    let mut evals = engine.evaluators.borrow_mut();
    let state = (
        engine.reducer.artifacts(),
        engine.reducer.table(),
        &engine.bindings,
    );
    case_unseated(state, case_id, (&engine.validators, &mut **evals))
}

#[must_use]
pub fn unseated_debts<S: TrailStore, C: Clock>(engine: &Engine<S, C>) -> Vec<UnseatedDebt> {
    let cases = engine.snapshots().into_keys();
    cases
        .flat_map(|cid| case_unseated_debts(engine, &cid))
        .collect()
}

pub(super) fn projected_unseated(
    projection: &SeatProjection,
    case_id: &CaseId,
    bindings: &Bindings,
    seams: Seams<'_>,
) -> Vec<UnseatedDebt> {
    let (red, _) = projection.state();
    case_unseated((red.artifacts(), red.table(), bindings), case_id, seams)
}
