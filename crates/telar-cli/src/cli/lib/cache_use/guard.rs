use super::super::seat_state::{SeatGuard, guard_seat_in, held_seats_in, is_seat_busy};
use super::capability::CheckedInstallation;
use super::coverage::{CoveragePlan, ResolvedTarget, UserStatus};
use super::physical::PhysicalWitness;
use super::reconcile::{check_route_union, map_retire_defer};
use super::{
    AttemptEvidence, BaselineStatus, DeferReason, DenyReason, ObservedConsumers, PolicyOutcome,
    SharedUseRequest,
};
use core::cell::Cell;
use core::marker::PhantomData;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;
use telar_core::seat::SeatId;
use telar_powers::files::{
    Binding, CacheUse, Handoff, Observed, Outcome, Pending, Reservations, Reserve, ReservedPath,
    RetireError,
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

pub(super) type PathKeysAndWitnesses =
    (BTreeMap<String, String>, BTreeMap<String, PhysicalWitness>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtendKind {
    Empty,
    NonEmpty,
}

impl ExtendKind {
    pub(super) const fn from_len(len: usize) -> Self {
        if len == 0 {
            Self::Empty
        } else {
            Self::NonEmpty
        }
    }
}

pub(super) fn verify_extend_delta(
    before: &Observed,
    after: &Observed,
    kind: ExtendKind,
) -> Result<(), DeferReason> {
    let expected = match kind {
        ExtendKind::NonEmpty => before.revision().checked_add(1).ok_or_else(|| {
            DeferReason::StaleObservation(String::from("reservation revision overflow"))
        })?,
        ExtendKind::Empty => before.revision(),
    };
    if after.revision() != expected {
        return Err(DeferReason::StaleObservation(format!(
            "reservation revision {} does not match expected {expected} after extend",
            after.revision()
        )));
    }
    if after.uses() != before.uses() || after.pending() != before.pending() {
        return Err(DeferReason::StaleObservation(String::from(
            "bindings or pending handoffs changed during extend",
        )));
    }
    Ok(())
}

pub(super) fn verify_associate_delta(
    before: &Observed,
    after: &Observed,
    attempt_id: &str,
    grant: &str,
    encoded: &str,
) -> Result<(), DeferReason> {
    if Some(after.revision()) != before.revision().checked_add(1) {
        return Err(DeferReason::StaleObservation(String::from(
            "intervening reservation commit during association",
        )));
    }
    if after.pending() != before.pending() {
        return Err(DeferReason::StaleObservation(String::from(
            "pending handoffs changed during association",
        )));
    }
    let expected: Vec<Binding> = before
        .uses()
        .iter()
        .map(|b| {
            let mut copy = b.clone();
            if copy.attempt == attempt_id && copy.grant == grant {
                encoded.clone_into(&mut copy.evidence);
            }
            copy
        })
        .collect();
    if after.uses() != expected.as_slice() {
        return Err(DeferReason::StaleObservation(String::from(
            "association modified unexpected binding rows",
        )));
    }
    Ok(())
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

pub(super) fn first_outstanding(plan: &CoveragePlan) -> Option<DeferReason> {
    plan.consumers.iter().find_map(|c| match &c.status {
        UserStatus::PotentialGated => None,
        UserStatus::Outstanding(reason) => Some(reason.clone()),
    })
}

pub(super) type SharedUnwindTarget<'a> = (&'a str, Option<&'a str>, Option<&'a [ReservedPath]>);

pub(super) fn unwind_shared_checked(
    inst: &CheckedInstallation<'_>,
    reservations: &Reservations,
    guard: CacheUse,
    token: ActivePathToken,
    (attempt_id, grant, paths): SharedUnwindTarget<'_>,
) {
    if let Ok(_pin) = inst.try_pin_writers()
        && let Ok(seen) = reservations.observe()
        && matching_unused_rows(&seen, attempt_id, grant, paths)
    {
        drop(guard.finish(&seen));
        if let Ok(after) = reservations.observe() {
            inst.on_reservation_commit(after.revision());
        }
    }
    drop(token);
}

pub(super) fn matching_unused_rows(
    seen: &Observed,
    attempt_id: &str,
    grant: Option<&str>,
    paths: Option<&[ReservedPath]>,
) -> bool {
    let mine: Vec<&Binding> = seen
        .uses()
        .iter()
        .filter(|b| b.attempt == attempt_id)
        .collect();
    if mine.is_empty() || mine.iter().any(|b| !b.evidence.is_empty()) {
        return false;
    }
    if let Some(expected_grant) = grant
        && mine.iter().any(|b| b.grant != expected_grant)
    {
        return false;
    }
    if let Some(expected_paths) = paths {
        if mine.len() != expected_paths.len() {
            return false;
        }
        for path in expected_paths {
            if !mine.iter().any(|b| b.path == *path) {
                return false;
            }
        }
    }
    true
}

pub(super) fn unwind_handoff_checked(
    inst: &CheckedInstallation<'_>,
    reservations: &Reservations,
    handoff: Handoff,
    token: ActivePathToken,
    operation: &str,
) {
    if let Ok(_pin) = inst.try_pin_writers()
        && let Ok(seen) = reservations.observe()
        && seen.pending().iter().any(|p| p.operation == operation)
    {
        drop(handoff.resolve(&seen, Outcome::Aborted));
        if let Ok(after) = reservations.observe() {
            inst.on_reservation_commit(after.revision());
        }
    }
    drop(token);
}

pub(super) fn next_revision(base: u64) -> Result<u64, PolicyOutcome> {
    base.checked_add(1).ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::StaleObservation(String::from(
            "reservation revision overflow",
        )))
    })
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

pub(super) fn extract_attempt_grant(
    uses: &[Binding],
    attempt_id: &str,
) -> Result<String, PolicyOutcome> {
    let mut found: Option<&str> = None;
    for row in uses {
        if row.attempt != attempt_id {
            continue;
        }
        if row.grant.is_empty() {
            return Err(PolicyOutcome::Deferred(DeferReason::AmbiguousBinding(
                format!("attempt {attempt_id} acquired empty U1 grant"),
            )));
        }
        match found {
            None => found = Some(&row.grant),
            Some(prev) if prev == row.grant => {}
            Some(_) => {
                return Err(PolicyOutcome::Deferred(DeferReason::AmbiguousBinding(
                    format!("attempt {attempt_id} acquired disagreeing U1 grants"),
                )));
            }
        }
    }
    found.map(str::to_owned).ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::AmbiguousBinding(format!(
            "attempt {attempt_id} missing from post-acquire observation"
        )))
    })
}

pub(super) fn check_shared_preconditions(
    plan: &CoveragePlan,
    req: &SharedUseRequest,
    all_uses: &[Binding],
) -> Result<(), PolicyOutcome> {
    if req.attempt_id.is_empty() || req.launch_id.is_empty() {
        return Err(PolicyOutcome::Denied(DenyReason::InvalidTarget(
            String::from("shared use requires non-empty attempt_id and launch_id"),
        )));
    }
    if let Some(op) = plan.overlapping_pending.first() {
        return Err(PolicyOutcome::Deferred(DeferReason::PendingHandoff(
            op.operation.clone(),
        )));
    }
    for binding in all_uses {
        if !binding.evidence.is_empty()
            && let Ok(ev) = AttemptEvidence::decode(&binding.evidence)
            && ev.launch_id == req.launch_id
        {
            return Err(PolicyOutcome::Deferred(DeferReason::AmbiguousBinding(
                format!(
                    "launch {} is already bound to live attempt {}",
                    req.launch_id, binding.attempt
                ),
            )));
        }
    }
    check_route_union(&req.subject, &plan.targets, all_uses)
}

#[cfg(test)]
pub(super) mod hook {
    use core::cell::RefCell;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum HookPoint {
        AfterDiscover,
        ClearCommit,
        ResolveCommit,
        FinalHandoffPlan,
        FinalSharedPlan,
        AfterHandoffCallback,
        EnrollPlan,
        InsidePin,
    }

    type HookEntry = (HookPoint, Box<dyn FnOnce()>);

    thread_local! {
        static ARMED: RefCell<Option<HookEntry>> = RefCell::new(None);
    }

    pub(in super::super) struct ArmedHook;

    impl ArmedHook {
        pub(in super::super) fn arm(point: HookPoint, action: impl FnOnce() + 'static) -> Self {
            ARMED.with_borrow_mut(|slot| *slot = Some((point, Box::new(action))));
            Self
        }
    }

    impl Drop for ArmedHook {
        fn drop(&mut self) {
            ARMED.with_borrow_mut(|slot| *slot = None);
        }
    }

    pub(in super::super) fn fire(point: HookPoint) {
        let action = ARMED.with_borrow_mut(|slot| {
            if slot.as_ref().is_some_and(|(p, _)| *p == point) {
                slot.take().map(|(_, f)| f)
            } else {
                None
            }
        });
        if let Some(run) = action {
            run();
        }
    }
}
