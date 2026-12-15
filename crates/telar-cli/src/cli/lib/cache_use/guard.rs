use super::super::seat_state::{SeatGuard, guard_seat_in, held_seats_in, is_seat_busy};
use super::coverage::{CoveragePlan, ResolvedTarget, UserStatus};
use super::reconcile::{generation_key, map_retire_defer};
use super::{
    BaselineStatus, DeferReason, DenyReason, HandoffAction, ObservedConsumers, PolicyOutcome,
    Subject,
};
use core::cell::Cell;
use core::marker::PhantomData;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;
use telar_core::seat::SeatId;
use telar_powers::files::{
    CacheUse, Handoff, Observed, Outcome, Pending, Reservations, Reserve, ReservedPath, RetireError,
};

thread_local!(static HELD_PATH_GUARDS: Cell<usize> = const { Cell::new(0) });

#[derive(Debug)]
pub(super) struct ActivePathToken(PhantomData<Rc<()>>);

impl ActivePathToken {
    pub(super) fn enter() -> Self {
        HELD_PATH_GUARDS.with(|count| count.set(count.get().saturating_add(1)));
        Self(PhantomData)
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
    expected_revision: u64,
    attempt_id: &str,
    reserve_set: &[Reserve],
) -> Result<Vec<ReservedPath>, DeferReason> {
    if after.revision() != expected_revision {
        return Err(DeferReason::StaleObservation(format!(
            "reservation revision {} does not match expected {expected_revision} after shared acquisition",
            after.revision()
        )));
    }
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
    expected_revision: u64,
    operation: &str,
    reserve_set: &[Reserve],
) -> Result<Vec<ReservedPath>, DeferReason> {
    if after.revision() != expected_revision {
        return Err(DeferReason::StaleObservation(format!(
            "reservation revision {} does not match expected {expected_revision} after exclusive handoff",
            after.revision()
        )));
    }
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

pub(super) fn collect_path_keys(targets: &[ResolvedTarget]) -> BTreeMap<String, String> {
    let mut keys = BTreeMap::new();
    for target in targets {
        if let Some(root_str) = target.out_power.root().to_str() {
            keys.insert(
                generation_key(root_str, &target.relative),
                target.key.clone(),
            );
        }
    }
    keys
}

pub(super) fn require_clean_baseline(consumers: &ObservedConsumers) -> Result<(), DenyReason> {
    match &consumers.baseline {
        Some(BaselineStatus::ProvenClean) => Ok(()),
        Some(BaselineStatus::Unknown(why)) => Err(DenyReason::UnknownBaseline(why.clone())),
        None => Err(DenyReason::UnknownBaseline(String::from(
            "pre-enrollment baseline is unknown",
        ))),
    }
}

pub(super) fn observe_store(reservations: &Reservations) -> Result<Observed, PolicyOutcome> {
    reservations
        .observe()
        .map_err(|e| PolicyOutcome::Deferred(map_retire_defer(e)))
}

pub(super) fn check_acquired_generations(
    targets: &[ResolvedTarget],
    acquired: &[ReservedPath],
) -> Result<(), PolicyOutcome> {
    for target in targets {
        let Some(expected) = target.expected_generation else {
            continue;
        };
        let Some(root_str) = target.out_power.root().to_str() else {
            continue;
        };
        if let Some(found) = acquired
            .iter()
            .find(|p| p.root == root_str && p.relative == target.relative)
            && found.generation != expected
        {
            return Err(PolicyOutcome::Denied(DenyReason::GenerationMismatch {
                path: target.full_path.display().to_string(),
                expected,
                actual: found.generation,
            }));
        }
    }
    Ok(())
}

pub(super) fn add_subject_seat(
    subject: &Subject,
    seats: &mut BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    match subject {
        Subject::Seat(raw) => {
            let sid = super::super::disk::canonical_seat_id(raw).ok_or_else(|| {
                PolicyOutcome::Denied(DenyReason::InvalidSeatSpelling(format!(
                    "noncanonical subject seat {raw:?}"
                )))
            })?;
            seats.insert(sid);
            Ok(())
        }
        Subject::Publisher(_) => Ok(()),
    }
}

pub(super) fn first_outstanding(plan: &CoveragePlan) -> Option<DeferReason> {
    plan.consumers.iter().find_map(|c| match &c.status {
        UserStatus::PotentialGated => None,
        UserStatus::Outstanding(reason) => Some(reason.clone()),
    })
}

pub(super) fn unwind_shared(reservations: &Reservations, guard: CacheUse, token: ActivePathToken) {
    if let Ok(seen) = reservations.observe() {
        drop(guard.finish(&seen));
    }
    drop(token);
}

pub(super) fn unwind_handoff(
    reservations: &Reservations,
    handoff: Handoff,
    token: ActivePathToken,
) {
    if let Ok(seen) = reservations.observe() {
        drop(handoff.resolve(&seen, Outcome::Aborted));
    }
    drop(token);
}

pub(super) fn finish_handoff(
    reservations: &Reservations,
    handoff: Handoff,
    token: ActivePathToken,
    action: HandoffAction,
) -> Result<(), DeferReason> {
    let res = match action {
        HandoffAction::Abort => {
            let seen = reservations.observe().map_err(map_retire_defer)?;
            handoff
                .resolve(&seen, Outcome::Aborted)
                .map_err(map_retire_defer)
        }
        HandoffAction::Transfer => {
            let seen = reservations.observe().map_err(map_retire_defer)?;
            handoff
                .resolve(&seen, Outcome::Transferred)
                .map_err(map_retire_defer)
        }
        HandoffAction::LeavePending => {
            drop(handoff);
            Ok(())
        }
    };
    drop(token);
    res
}

pub(super) fn map_acquire_error(err: RetireError) -> PolicyOutcome {
    match err {
        RetireError::Invalid(msg) | RetireError::Rejected(msg) => {
            PolicyOutcome::Denied(DenyReason::RetireRejected(msg.to_owned()))
        }
        other @ (RetireError::Deferred(_) | RetireError::Conflict(_) | RetireError::Io(_)) => {
            PolicyOutcome::Deferred(map_retire_defer(other))
        }
    }
}
