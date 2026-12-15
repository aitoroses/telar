use super::super::seat_state::{SeatGuard, guard_seat_in, held_seats_in, is_seat_busy};
use super::{DeferReason, DenyReason, PolicyOutcome};
use core::cell::Cell;
use std::collections::BTreeSet;
use std::path::Path;
use telar_core::seat::SeatId;
use telar_powers::files::{Observed, Pending, Reserve, ReservedPath};

thread_local!(static HELD_PATH_GUARDS: Cell<usize> = const { Cell::new(0) });

#[derive(Debug)]
pub(super) struct ActivePathToken(());

impl ActivePathToken {
    pub(super) fn enter() -> Self {
        HELD_PATH_GUARDS.with(|count| count.set(count.get().saturating_add(1)));
        Self(())
    }
}

impl Drop for ActivePathToken {
    fn drop(&mut self) {
        HELD_PATH_GUARDS.with(|count| count.set(count.get().saturating_sub(1)));
    }
}

pub(super) fn path_guard_active() -> bool {
    HELD_PATH_GUARDS.with(Cell::get) > 0
}

pub(super) struct OrderedSeatGuards {
    seats: BTreeSet<SeatId>,
    guards: Vec<SeatGuard>,
}

impl OrderedSeatGuards {
    pub(super) fn try_acquire(
        state_dir: &Path,
        planned: &BTreeSet<SeatId>,
    ) -> Result<Self, PolicyOutcome> {
        if path_guard_active() {
            return Err(PolicyOutcome::Denied(DenyReason::SeatUnderPathForbidden(
                String::from("cannot acquire a seat guard while holding a path reservation"),
            )));
        }
        check_no_out_of_order_held(state_dir, planned)?;
        let mut guards = Vec::with_capacity(planned.len());
        for seat in planned {
            match guard_seat_in(state_dir, seat.as_str()) {
                Ok(guard) => guards.push(guard),
                Err(err) if is_seat_busy(&err) => {
                    drop(guards);
                    return Err(PolicyOutcome::Deferred(DeferReason::SeatContended(
                        seat.as_str().to_owned(),
                    )));
                }
                Err(err) => {
                    drop(guards);
                    return Err(PolicyOutcome::Deferred(DeferReason::Io(err)));
                }
            }
        }
        Ok(Self {
            seats: planned.clone(),
            guards,
        })
    }

    pub(super) const fn seats(&self) -> &BTreeSet<SeatId> {
        &self.seats
    }
}

impl Drop for OrderedSeatGuards {
    fn drop(&mut self) {
        while self.guards.pop().is_some() {}
    }
}

fn check_no_out_of_order_held(
    state_dir: &Path,
    planned: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    let held = held_seats_in(state_dir);
    if held.is_empty() {
        return Ok(());
    }
    let Some(first_unheld) = planned.iter().find(|s| !held.contains(s.as_str())) else {
        return Ok(());
    };
    if let Some(after) = held.iter().find(|h| h.as_str() > first_unheld.as_str()) {
        return Err(PolicyOutcome::Denied(DenyReason::OutOfOrderSeatLock(
            format!("thread already holds seat lock {after} out of order before {first_unheld}"),
        )));
    }
    Ok(())
}

pub(super) fn verify_shared_delta(
    before: &Observed,
    after: &Observed,
    attempt_id: &str,
    reserve_set: &[Reserve],
) -> Result<Vec<ReservedPath>, DeferReason> {
    if after.pending() != before.pending() {
        return Err(DeferReason::StaleObservation(String::from(
            "pending handoffs changed during shared acquisition",
        )));
    }
    let expected_keys: BTreeSet<(String, String)> = reserve_set
        .iter()
        .filter_map(|r| {
            r.out
                .root()
                .to_str()
                .map(|root| (root.to_owned(), r.relative.clone()))
        })
        .collect();
    if expected_keys.len() != reserve_set.len() {
        return Err(DeferReason::StaleObservation(String::from(
            "non-UTF-8 root in reserve set",
        )));
    }
    let mut added = Vec::new();
    let mut kept_before = Vec::new();
    for binding in after.uses() {
        if binding.attempt == attempt_id {
            added.push(binding.clone());
        } else {
            kept_before.push(binding.clone());
        }
    }
    if kept_before != before.uses() {
        return Err(DeferReason::StaleObservation(String::from(
            "unrelated bindings changed during shared acquisition",
        )));
    }
    let actual_keys: BTreeSet<(String, String)> = added
        .iter()
        .map(|b| (b.path.root.clone(), b.path.relative.clone()))
        .collect();
    if actual_keys != expected_keys || added.len() != expected_keys.len() {
        return Err(DeferReason::StaleObservation(String::from(
            "acquired bindings do not match the requested path set",
        )));
    }
    Ok(added.into_iter().map(|b| b.path).collect())
}

pub(super) fn verify_handoff_delta(
    before: &Observed,
    after: &Observed,
    operation: &str,
    reserve_set: &[Reserve],
) -> Result<Vec<ReservedPath>, DeferReason> {
    if after.uses() != before.uses() {
        return Err(DeferReason::StaleObservation(String::from(
            "use bindings changed during exclusive handoff acquisition",
        )));
    }
    let expected_keys: BTreeSet<(String, String)> = reserve_set
        .iter()
        .filter_map(|r| {
            r.out
                .root()
                .to_str()
                .map(|root| (root.to_owned(), r.relative.clone()))
        })
        .collect();
    let mut added: Vec<&Pending> = Vec::new();
    let mut kept_pending: Vec<Pending> = Vec::new();
    for op in after.pending() {
        if op.operation == operation {
            added.push(op);
        } else {
            kept_pending.push(op.clone());
        }
    }
    if kept_pending != before.pending() {
        return Err(DeferReason::StaleObservation(String::from(
            "unrelated pending handoffs changed during exclusive acquisition",
        )));
    }
    let [mine] = added.as_slice() else {
        return Err(DeferReason::StaleObservation(String::from(
            "expected exactly one new pending handoff row",
        )));
    };
    let actual_keys: BTreeSet<(String, String)> = mine
        .paths
        .iter()
        .map(|p| (p.root.clone(), p.relative.clone()))
        .collect();
    if actual_keys != expected_keys || mine.paths.len() != expected_keys.len() {
        return Err(DeferReason::StaleObservation(String::from(
            "acquired handoff paths do not match requested set",
        )));
    }
    Ok(mine.paths.clone())
}
