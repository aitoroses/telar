use super::CachePolicy;
use super::coverage::{CoveragePlan, ResolvedTarget};
#[cfg(test)]
use super::guard::hook::{HookPoint, fire};
use super::guard::{
    OrderedSeatGuards, first_outstanding, map_acquire_error, observe_store, require_clean_baseline,
};
use super::store::{
    begin_or_resume_under_exclusion, load_under_exclusion, outcome_to_enroll,
    promote_ready_with_readback,
};
use super::{
    DeferReason, EnrollOutcome, ObservedConsumers, PolicyObserver, PolicyOutcome, TargetSpec,
    WorkerOutput,
};
use std::collections::BTreeSet;
use telar_core::seat::SeatId;
use telar_powers::files::{Reservations, Reserve};

struct EnrollPrep {
    snap: ObservedConsumers,
    plan: CoveragePlan,
    seat_guards: OrderedSeatGuards,
}

impl CachePolicy<'_> {
    pub(super) fn execute_enroll(
        &self,
        initial_targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &dyn PolicyObserver,
    ) -> EnrollOutcome {
        let prep = match self.prepare_enroll_guards(initial_targets, worker_outputs, observer) {
            Ok(ready) => ready,
            Err(outcome) => return outcome_to_enroll(outcome),
        };
        let excl = match load_under_exclusion(&self.inst) {
            Ok(e) => e,
            Err(outcome) => return outcome_to_enroll(outcome),
        };
        let (excl_lock, loaded) = excl.into_parts();
        let (reservations, creation, anchor) =
            match begin_or_resume_under_exclusion(&self.inst, loaded) {
                Ok(parts) => parts,
                Err(outcome) => return outcome_to_enroll(outcome),
            };
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        let check_res = self.extend_and_revalidate_enroll(
            (&reservations, &reserves),
            observer,
            &prep,
            (initial_targets, worker_outputs),
        );
        let outcome = match check_res {
            Ok(()) => match promote_ready_with_readback(&self.inst, &creation, &anchor) {
                Ok(receipt) => EnrollOutcome::Enrolled { receipt },
                Err(PolicyOutcome::Deferred(reason)) => {
                    EnrollOutcome::PendingRevalidation { reason }
                }
                Err(PolicyOutcome::Denied(reason)) => EnrollOutcome::Denied(reason),
            },
            Err(PolicyOutcome::Deferred(reason)) => EnrollOutcome::PendingRevalidation { reason },
            Err(PolicyOutcome::Denied(reason)) => EnrollOutcome::Denied(reason),
        };
        drop(excl_lock);
        drop(prep.seat_guards);
        outcome
    }

    fn extend_and_revalidate_enroll(
        &self,
        (reservations, reserves): (&Reservations, &[Reserve]),
        observer: &dyn PolicyObserver,
        prep: &EnrollPrep,
        (targets, worker_outputs): (&[TargetSpec], &[WorkerOutput]),
    ) -> Result<(), PolicyOutcome> {
        let before = observe_store(reservations)?;
        if !before.uses().is_empty() || !before.pending().is_empty() {
            return Err(PolicyOutcome::Deferred(
                DeferReason::PriorObligationsRemain(
                    before.uses().len().saturating_add(before.pending().len()),
                ),
            ));
        }
        self.inst.recheck()?;
        reservations.extend(reserves).map_err(map_acquire_error)?;
        let expected_rev = if reserves.is_empty() {
            before.revision()
        } else {
            before.revision().checked_add(1).ok_or_else(|| {
                PolicyOutcome::Deferred(DeferReason::StaleObservation(String::from(
                    "reservation revision overflow during enrollment",
                )))
            })?
        };
        let after = observe_store(reservations)?;
        if after.revision() != expected_rev
            || !after.uses().is_empty()
            || !after.pending().is_empty()
        {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                format!(
                    "reservation revision {} does not match expected {expected_rev} during enrollment",
                    after.revision()
                ),
            )));
        }
        self.inst.recheck()?;
        self.revalidate_enroll_baseline(
            observer,
            prep.snap.revision,
            (targets, worker_outputs),
            prep.seat_guards.seats(),
        )?;
        #[cfg(test)]
        fire(HookPoint::EnrollPlan);
        self.inst.recheck()
    }

    fn prepare_enroll_guards(
        &self,
        initial_targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &dyn PolicyObserver,
    ) -> Result<EnrollPrep, PolicyOutcome> {
        self.inst.recheck()?;
        let snap = self.checked_snapshot(observer)?;
        self.inst.recheck()?;
        require_clean_baseline(&snap).map_err(PolicyOutcome::Denied)?;
        let plan = self.plan_coverage(&snap, initial_targets, worker_outputs, (&[], &[]))?;
        if let Some(reason) = first_outstanding(&plan) {
            return Err(PolicyOutcome::Deferred(reason));
        }
        let seat_guards =
            OrderedSeatGuards::try_acquire(&self.inst.home().state_dir, &plan.seat_ids)?;
        self.revalidate_enroll_baseline(
            observer,
            snap.revision,
            (initial_targets, worker_outputs),
            seat_guards.seats(),
        )?;
        Ok(EnrollPrep {
            snap,
            plan,
            seat_guards,
        })
    }

    fn revalidate_enroll_baseline(
        &self,
        observer: &dyn PolicyObserver,
        expected_rev: u64,
        (targets, worker_outputs): (&[TargetSpec], &[WorkerOutput]),
        guarded_seats: &BTreeSet<SeatId>,
    ) -> Result<(), PolicyOutcome> {
        self.inst.recheck()?;
        let snap = self.checked_snapshot(observer)?;
        self.inst.recheck()?;
        if snap.revision != expected_rev {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("observer revision changed during enrollment"),
            )));
        }
        require_clean_baseline(&snap).map_err(PolicyOutcome::Denied)?;
        let plan = self.plan_coverage(&snap, targets, worker_outputs, (&[], &[]))?;
        if !plan.seat_ids.is_subset(guarded_seats) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new seat user appeared during enrollment"),
            )));
        }
        if let Some(reason) = first_outstanding(&plan) {
            return Err(PolicyOutcome::Deferred(reason));
        }
        self.inst.recheck()?;
        Ok(())
    }
}
