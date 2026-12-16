use super::capability::CheckedInstallation;
use super::coverage::{CoveragePlan, ResolvedTarget, build_coverage};
use super::decision::{CurrentContext, Decision};
#[cfg(test)]
use super::guard::hook::{HookPoint, fire};
use super::guard::{
    ExtendKind, OrderedSeatGuards, first_outstanding, map_acquire_error, observe_store,
    require_clean_baseline, verify_extend_delta,
};
use super::store::{
    EnrollmentReceipt, begin_or_resume_under_exclusion, load_under_exclusion, outcome_to_enroll,
    promote_ready_with_readback, verify_pending_stage_readonly,
};
use super::{DeferReason, EnrollOutcome, PolicyObserver, PolicyOutcome, TargetSpec, WorkerOutput};
use std::collections::BTreeSet;
use telar_core::seat::SeatId;
use telar_powers::files::{Anchor, Creation, Observed, Reservations, Reserve};

struct EnrollPrep<'a> {
    decision: Decision<'a>,
    plan: CoveragePlan,
    seat_guards: OrderedSeatGuards,
}

pub(super) fn execute_enroll<'a>(
    inst: &CheckedInstallation<'a>,
    initial_targets: &[TargetSpec],
    worker_outputs: &[WorkerOutput],
    observer: &'a dyn PolicyObserver,
) -> EnrollOutcome {
    let mut prep = match prepare_enroll_guards(inst, initial_targets, worker_outputs, observer) {
        Ok(ready) => ready,
        Err(outcome) => return outcome_to_enroll(outcome),
    };
    let excl = match load_under_exclusion(inst) {
        Ok(e) => e,
        Err(outcome) => return outcome_to_enroll(outcome),
    };
    let (excl_lock, loaded) = excl.into_parts();
    let enroll_res = prep.decision.with_current(
        None,
        |ctx| {
            verify_enroll_plan(
                &prep.decision,
                ctx,
                (initial_targets, worker_outputs),
                prep.seat_guards.seats(),
            )
        },
        |_| begin_or_resume_under_exclusion(inst, loaded),
    );
    let (reservations, creation, anchor) = match enroll_res {
        Ok(parts) => parts,
        Err(outcome) => {
            drop(excl_lock);
            drop(prep.seat_guards);
            return outcome_to_enroll(outcome);
        }
    };
    let reserves: Vec<Reserve> = prep
        .plan
        .targets
        .iter()
        .map(ResolvedTarget::to_reserve)
        .collect();
    let outcome = finish_enroll_under_exclusion(
        &mut prep,
        (&reservations, &reserves),
        (&creation, &anchor),
        (initial_targets, worker_outputs),
    );
    drop(excl_lock);
    drop(prep.seat_guards);
    outcome
}

fn prepare_enroll_guards<'a>(
    inst: &CheckedInstallation<'a>,
    initial_targets: &[TargetSpec],
    worker_outputs: &[WorkerOutput],
    observer: &'a dyn PolicyObserver,
) -> Result<EnrollPrep<'a>, PolicyOutcome> {
    let mut decision = Decision::discover(inst.clone(), observer, None, None, None)?;
    require_clean_baseline(&decision.baseline().observer).map_err(PolicyOutcome::Denied)?;
    let plan_1 = decision.plan_initial(initial_targets, worker_outputs)?;
    if let Some(reason) = first_outstanding(&plan_1) {
        return Err(PolicyOutcome::Deferred(reason));
    }
    let seat_guards = OrderedSeatGuards::try_acquire(&inst.home().state_dir, &plan_1.seat_ids)?;
    let plan_2 =
        decision.revalidate_under_seats(None, initial_targets, worker_outputs, &seat_guards)?;
    require_clean_baseline(&decision.baseline().observer).map_err(PolicyOutcome::Denied)?;
    if let Some(reason) = first_outstanding(&plan_2) {
        return Err(PolicyOutcome::Deferred(reason));
    }
    decision.verify_target_identities_unchanged()?;
    Ok(EnrollPrep {
        decision,
        plan: plan_2,
        seat_guards,
    })
}

fn finish_enroll_under_exclusion(
    prep: &mut EnrollPrep<'_>,
    (reservations, reserves): (&Reservations, &[Reserve]),
    (creation, anchor): (&Creation, &Anchor),
    req: (&[TargetSpec], &[WorkerOutput]),
) -> EnrollOutcome {
    let outcome =
        extend_and_promote_enroll(prep, (reservations, reserves), (creation, anchor), req);
    match outcome {
        Ok(receipt) => EnrollOutcome::Enrolled { receipt },
        Err(PolicyOutcome::Deferred(reason)) => EnrollOutcome::PendingRevalidation { reason },
        Err(PolicyOutcome::Denied(reason)) => EnrollOutcome::Denied(reason),
    }
}

fn extend_and_promote_enroll(
    prep: &mut EnrollPrep<'_>,
    (reservations, reserves): (&Reservations, &[Reserve]),
    (creation, anchor): (&Creation, &Anchor),
    req: (&[TargetSpec], &[WorkerOutput]),
) -> Result<EnrollmentReceipt, PolicyOutcome> {
    let before = observe_store(reservations)?;
    verify_empty_obligations(&before)?;
    prep.decision
        .inst()
        .on_reservation_commit(before.revision());
    prep.decision.set_expected_observed(before);
    let after_extend =
        extend_enroll_pinned(prep, (reservations, reserves), (creation, anchor), req)?;
    prep.decision.set_expected_observed(after_extend);
    #[cfg(test)]
    fire(HookPoint::EnrollPlan);
    promote_enroll_pinned(prep, reservations, (creation, anchor), req)
}

fn extend_enroll_pinned(
    prep: &EnrollPrep<'_>,
    (reservations, reserves): (&Reservations, &[Reserve]),
    (creation, anchor): (&Creation, &Anchor),
    req: (&[TargetSpec], &[WorkerOutput]),
) -> Result<Observed, PolicyOutcome> {
    prep.decision.with_current(
        Some(reservations),
        |ctx| {
            verify_pending_stage_readonly(prep.decision.inst(), creation, anchor)?;
            if let Some(seen) = ctx.observed {
                verify_empty_obligations(seen)?;
            }
            verify_enroll_plan(&prep.decision, ctx, req, prep.seat_guards.seats())
        },
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing live observation before enroll extend"),
                )));
            };
            reservations.extend(reserves).map_err(map_acquire_error)?;
            let after = observe_store(reservations)?;
            verify_extend_delta(seen_live, &after, ExtendKind::from_len(reserves.len()))
                .map_err(PolicyOutcome::Deferred)?;
            verify_empty_obligations(&after)?;
            prep.decision.inst().on_reservation_commit(after.revision());
            Ok(after)
        },
    )
}

fn promote_enroll_pinned(
    prep: &EnrollPrep<'_>,
    reservations: &Reservations,
    (creation, anchor): (&Creation, &Anchor),
    req: (&[TargetSpec], &[WorkerOutput]),
) -> Result<EnrollmentReceipt, PolicyOutcome> {
    prep.decision.with_current(
        Some(reservations),
        |ctx| {
            verify_pending_stage_readonly(prep.decision.inst(), creation, anchor)?;
            if let Some(seen) = ctx.observed {
                verify_empty_obligations(seen)?;
            }
            verify_enroll_plan(&prep.decision, ctx, req, prep.seat_guards.seats())
        },
        |_| promote_ready_with_readback(prep.decision.inst(), creation, anchor),
    )
}

fn verify_empty_obligations(seen: &Observed) -> Result<(), PolicyOutcome> {
    let count = seen.uses().len().saturating_add(seen.pending().len());
    if count > 0 {
        return Err(PolicyOutcome::Deferred(
            DeferReason::PriorObligationsRemain(count),
        ));
    }
    Ok(())
}

fn verify_enroll_plan(
    decision: &Decision<'_>,
    ctx: &CurrentContext<'_>,
    (targets, worker_outputs): (&[TargetSpec], &[WorkerOutput]),
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    require_clean_baseline(&ctx.membership.observer).map_err(PolicyOutcome::Denied)?;
    let mut plan = build_coverage(
        decision.inst(),
        &ctx.membership.observer,
        targets,
        worker_outputs,
        (&[], &[]),
    )?;
    let mut resolved = ctx.membership.clone();
    resolved.resolve_dispositions(decision.inst(), &mut plan);
    if !plan.seat_ids.is_subset(guarded_seats) {
        return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
            String::from("new seat user appeared during enrollment"),
        )));
    }
    decision.baseline().verify_dispositions_subset(&resolved)?;
    if let Some(reason) = first_outstanding(&plan) {
        return Err(PolicyOutcome::Deferred(reason));
    }
    decision.verify_target_identities_unchanged()
}
