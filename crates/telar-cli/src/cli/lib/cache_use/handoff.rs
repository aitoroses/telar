use super::super::disposable_caches::DisposableOwner;
use super::capability::CheckedInstallation;
use super::clearance::{ClearanceMode, check_seat_cleared_readonly};
use super::coverage::{CoveragePlan, ResolvedTarget, build_coverage};
use super::decision::{CurrentContext, Decision, TargetStateMap};
#[cfg(test)]
use super::guard::hook::{HookPoint, fire};
use super::guard::{
    ActivePathToken, ExtendKind, OrderedSeatGuards, check_acquired_generations, first_outstanding,
    map_acquire_error, next_revision, observe_store, unwind_handoff_checked, verify_extend_delta,
    verify_handoff_delta,
};
use super::reconcile::{
    map_retire_defer, reconcile_attempts_under_guards, remaining_blocking_reason,
    resolve_explicit_pending, verify_resolve_delta,
};
use super::store::ReadyStore;
use super::{
    DeferReason, DenyReason, ExclusiveScope, HandoffAction, HandoffRequest, PolicyObserver,
    PolicyOutcome,
};
use core::cell::RefCell;
use core::mem;
use std::collections::BTreeSet;
use telar_core::seat::SeatId;
use telar_powers::files::{
    Handoff, Observed, Outcome, Reservations, Reserve, ReservedPath, RetireScope, RetireSelection,
    RetireTarget,
};

struct HandoffPrep<'a> {
    decision: Decision<'a>,
    plan: CoveragePlan,
    selections: Vec<RetireSelection>,
    seat_guards: OrderedSeatGuards,
}

type HandoffAcquireInputs<'a> = (&'a [ResolvedTarget], &'a [Reserve], &'a [RetireSelection]);
type HandoffAcquiredParts = (Handoff, ActivePathToken, Vec<ReservedPath>);
type HandoffPostVerified = (Observed, Vec<ReservedPath>);

pub(super) fn execute_exclusive_handoff<'a, T>(
    inst: &CheckedInstallation<'a>,
    ready: &ReadyStore,
    req: &HandoffRequest,
    observer: &'a dyn PolicyObserver,
    body: impl FnOnce(&ExclusiveScope) -> (HandoffAction, T),
) -> Result<T, PolicyOutcome> {
    let mut prep = prepare_handoff_under_seats(inst, ready, req, observer)?;
    let reserves: Vec<Reserve> = prep
        .plan
        .targets
        .iter()
        .map(ResolvedTarget::to_reserve)
        .collect();
    extend_handoff_under_pin(
        &mut prep.decision,
        &ready.reservations,
        &reserves,
        &prep.selections,
    )?;
    let (handoff, path_token, paths) = acquire_handoff_under_pin(
        &mut prep.decision,
        &ready.reservations,
        req,
        (&prep.plan.targets, &reserves, &prep.selections),
    )?;
    run_handoff_callback_and_finish((ready, &mut prep), (handoff, path_token, paths), req, body)
}

fn prepare_handoff_under_seats<'a>(
    inst: &CheckedInstallation<'a>,
    ready: &ReadyStore,
    req: &HandoffRequest,
    observer: &'a dyn PolicyObserver,
) -> Result<HandoffPrep<'a>, PolicyOutcome> {
    let seen_1 = observe_store(&ready.reservations)?;
    let mut decision = Decision::discover(
        inst.clone(),
        observer,
        Some(ready.receipt.clone()),
        None,
        Some(seen_1),
    )?;
    let plan_1 = decision.plan_initial(&req.targets, &req.worker_outputs)?;
    let seat_guards = OrderedSeatGuards::try_acquire(&inst.home().state_dir, &plan_1.seat_ids)?;
    let _plan_2 = decision.revalidate_under_seats(
        Some(&ready.reservations),
        &req.targets,
        &req.worker_outputs,
        &seat_guards,
    )?;
    reconcile_attempts_under_guards(&mut decision, &ready.reservations, seat_guards.seats())?;
    resolve_explicit_pending(&mut decision, &ready.reservations)?;
    let plan_rec = build_handoff_post_reconcile_plan(&decision, req, seat_guards.seats())?;
    verify_all_cleared_for_handoff(inst, &plan_rec, seat_guards.seats())?;
    let selections = select_existing_candidates(inst, &plan_rec.targets, &req.operation)?;
    inst.recheck()?;
    Ok(HandoffPrep {
        decision,
        plan: plan_rec,
        selections,
        seat_guards,
    })
}

fn build_handoff_post_reconcile_plan(
    decision: &Decision<'_>,
    req: &HandoffRequest,
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<CoveragePlan, PolicyOutcome> {
    let seen = decision.expected_observed().ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::StaleObservation(String::from(
            "missing observation after handoff reconciliation",
        )))
    })?;
    let mut plan = build_coverage(
        decision.inst(),
        &decision.baseline().observer,
        &req.targets,
        &req.worker_outputs,
        (seen.uses(), seen.pending()),
    )?;
    let mut resolved = decision.baseline().clone();
    resolved.resolve_dispositions(decision.inst(), &mut plan);
    if !plan.seat_ids.is_subset(guarded_seats) {
        return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
            String::from("new seat user appeared after reconciliation"),
        )));
    }
    Ok(plan)
}

fn extend_handoff_under_pin(
    decision: &mut Decision<'_>,
    reservations: &Reservations,
    reserves: &[Reserve],
    selections: &[RetireSelection],
) -> Result<(), PolicyOutcome> {
    let after = decision.with_current(
        Some(reservations),
        |_| recheck_selections(selections),
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing observation before handoff extend"),
                )));
            };
            reservations.extend(reserves).map_err(map_acquire_error)?;
            let next = observe_store(reservations)?;
            verify_extend_delta(seen_live, &next, ExtendKind::from_len(reserves.len()))
                .map_err(PolicyOutcome::Deferred)?;
            decision.inst().on_reservation_commit(next.revision());
            Ok(next)
        },
    )?;
    decision.set_expected_observed(after);
    Ok(())
}

fn acquire_handoff_under_pin(
    decision: &mut Decision<'_>,
    reservations: &Reservations,
    req: &HandoffRequest,
    (targets, reserves, selections): HandoffAcquireInputs<'_>,
) -> Result<HandoffAcquiredParts, PolicyOutcome> {
    let (handoff, token, seen_post, paths) = decision.with_current(
        Some(reservations),
        |_| recheck_selections(selections),
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing observation before try_handoff"),
                )));
            };
            let handoff = reservations
                .try_handoff(reserves, &req.operation)
                .map_err(map_acquire_error)?;
            let token = ActivePathToken::enter();
            let expected_rev = next_revision(seen_live.revision())?;
            let verified = verify_post_handoff_acquire(
                reservations,
                (seen_live, expected_rev, reserves),
                (&req.operation, targets),
            );
            match verified {
                Ok((seen_post, paths)) => {
                    decision.inst().on_reservation_commit(seen_post.revision());
                    Ok((handoff, token, seen_post, paths))
                }
                Err(outcome) => {
                    abort_and_sync_handoff(decision.inst(), reservations, handoff, token);
                    Err(outcome)
                }
            }
        },
    )?;
    decision.set_expected_observed(seen_post);
    Ok((handoff, token, paths))
}

fn abort_and_sync_handoff(
    inst: &CheckedInstallation<'_>,
    reservations: &Reservations,
    handoff: Handoff,
    token: ActivePathToken,
) {
    if let Ok(seen_now) = reservations.observe() {
        drop(handoff.resolve(&seen_now, Outcome::Aborted));
        if let Ok(after_u) = reservations.observe() {
            inst.on_reservation_commit(after_u.revision());
        }
    }
    drop(token);
}

fn verify_post_handoff_acquire(
    reservations: &Reservations,
    (seen_live, expected_rev, reserves): (&Observed, u64, &[Reserve]),
    (operation, targets): (&str, &[ResolvedTarget]),
) -> Result<HandoffPostVerified, PolicyOutcome> {
    let seen_post = observe_store(reservations)?;
    let paths = verify_handoff_delta(seen_live, &seen_post, expected_rev, operation, reserves)
        .map_err(PolicyOutcome::Deferred)?;
    check_acquired_generations(targets, &paths)?;
    Ok((seen_post, paths))
}

type PostCallbackState = (u64, TargetStateMap);
type HandoffCallbackResult<T> = (HandoffAction, T, PostCallbackState);

fn run_handoff_callback_and_finish<T>(
    (ready, prep): (&ReadyStore, &mut HandoffPrep<'_>),
    (handoff, path_token, paths): (Handoff, ActivePathToken, Vec<ReservedPath>),
    req: &HandoffRequest,
    body: impl FnOnce(&ExclusiveScope) -> (HandoffAction, T),
) -> Result<T, PolicyOutcome> {
    if let Err(outcome) = precheck_handoff_snap3(&prep.decision, req, prep.seat_guards.seats()) {
        unwind_handoff_checked(
            prep.decision.inst(),
            &ready.reservations,
            handoff,
            path_token,
            &req.operation,
        );
        return Err(outcome);
    }
    #[cfg(test)]
    fire(HookPoint::FinalHandoffPlan);
    let cb_res = invoke_handoff_callback(ready, prep, paths, req, body);
    let (action, result, post_state) = match cb_res {
        Ok(out) => out,
        Err(outcome) => {
            unwind_handoff_checked(
                prep.decision.inst(),
                &ready.reservations,
                handoff,
                path_token,
                &req.operation,
            );
            return Err(outcome);
        }
    };
    #[cfg(test)]
    fire(HookPoint::AfterHandoffCallback);
    finish_handoff_pinned(
        &prep.decision,
        &ready.reservations,
        (handoff, path_token),
        (&req.operation, action, &post_state),
    )?;
    Ok(result)
}

fn invoke_handoff_callback<T>(
    ready: &ReadyStore,
    prep: &mut HandoffPrep<'_>,
    paths: Vec<ReservedPath>,
    req: &HandoffRequest,
    body: impl FnOnce(&ExclusiveScope) -> (HandoffAction, T),
) -> Result<HandoffCallbackResult<T>, PolicyOutcome> {
    let selections = RefCell::new(mem::take(&mut prep.selections));
    prep.decision.with_current(
        Some(&ready.reservations),
        |ctx| {
            recheck_selections(&selections.borrow())?;
            verify_final_handoff_plan(&prep.decision, ctx, req, prep.seat_guards.seats())
        },
        |_| {
            let owned = mem::take(&mut *selections.borrow_mut());
            let scope = ExclusiveScope::new(req.operation.clone(), owned, paths);
            let (action, result) = body(&scope);
            drop(scope);
            let post_state = (
                prep.decision.inst().identity_epoch(),
                prep.decision.capture_target_states()?,
            );
            Ok((action, result, post_state))
        },
    )
}

fn precheck_handoff_snap3(
    decision: &Decision<'_>,
    req: &HandoffRequest,
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    let snap_3 = decision.checked_observer_snapshot()?;
    let seen = decision.expected_observed().ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::StaleObservation(String::from(
            "missing post-handoff observation",
        )))
    })?;
    let mut plan_3 = build_coverage(
        decision.inst(),
        &snap_3,
        &req.targets,
        &req.worker_outputs,
        (seen.uses(), seen.pending()),
    )?;
    let mut resolved = decision.baseline().clone();
    resolved.resolve_dispositions(decision.inst(), &mut plan_3);
    if !plan_3.seat_ids.is_subset(guarded_seats) {
        return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
            String::from("new seat user appeared under handoff protection"),
        )));
    }
    if let Some(reason) = first_outstanding(&plan_3) {
        return Err(PolicyOutcome::Deferred(reason));
    }
    Ok(())
}

fn verify_final_handoff_plan(
    decision: &Decision<'_>,
    ctx: &CurrentContext<'_>,
    req: &HandoffRequest,
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    let Some(seen_live) = ctx.observed else {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("missing live observation at final handoff plan"),
        )));
    };
    let mut plan = build_coverage(
        decision.inst(),
        &ctx.membership.observer,
        &req.targets,
        &req.worker_outputs,
        (seen_live.uses(), seen_live.pending()),
    )?;
    let mut resolved = ctx.membership.clone();
    resolved.resolve_dispositions(decision.inst(), &mut plan);
    if !plan.seat_ids.is_subset(guarded_seats) {
        return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
            String::from("new seat user appeared under handoff protection"),
        )));
    }
    decision.baseline().verify_dispositions_subset(&resolved)?;
    if let Some(reason) = first_outstanding(&plan) {
        return Err(PolicyOutcome::Deferred(reason));
    }
    if !plan.overlapping_uses.is_empty()
        || plan
            .overlapping_pending
            .iter()
            .any(|p| p.operation != req.operation)
    {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("unexpected overlapping reservation at final handoff plan"),
        )));
    }
    verify_owners_and_guarded_seats_cleared(decision.inst(), &plan, guarded_seats)?;
    decision.verify_target_identities_unchanged()
}

fn finish_handoff_pinned(
    decision: &Decision<'_>,
    reservations: &Reservations,
    (handoff, path_token): (Handoff, ActivePathToken),
    (operation, action, (post_epoch, post_targets)): (&str, HandoffAction, &PostCallbackState),
) -> Result<(), PolicyOutcome> {
    let outcome = match action {
        HandoffAction::Abort => Outcome::Aborted,
        HandoffAction::Transfer => Outcome::Transferred,
        HandoffAction::LeavePending => {
            drop(handoff);
            drop(path_token);
            return Ok(());
        }
    };
    let res = decision.with_current(
        Some(reservations),
        |ctx| {
            if ctx.identity_epoch != *post_epoch {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("target identity epoch changed after handoff callback"),
                )));
            }
            decision.verify_target_states_match(post_targets)
        },
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing live observation before handoff finish"),
                )));
            };
            handoff
                .resolve(seen_live, outcome)
                .map_err(|e| PolicyOutcome::Deferred(map_retire_defer(e)))?;
            let seen_post = observe_store(reservations)?;
            verify_resolve_delta(seen_live, &seen_post, operation)
                .map_err(PolicyOutcome::Deferred)?;
            decision.inst().on_reservation_commit(seen_post.revision());
            Ok(())
        },
    );
    drop(path_token);
    res
}

fn recheck_selections(selections: &[RetireSelection]) -> Result<(), PolicyOutcome> {
    for selection in selections {
        selection.recheck().map_err(map_acquire_error)?;
    }
    Ok(())
}

fn verify_all_cleared_for_handoff(
    inst: &CheckedInstallation<'_>,
    plan: &CoveragePlan,
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    if let Some(reason) =
        remaining_blocking_reason(&plan.overlapping_uses, &plan.overlapping_pending)
    {
        return Err(PolicyOutcome::Deferred(reason));
    }
    if let Some(reason) = first_outstanding(plan) {
        return Err(PolicyOutcome::Deferred(reason));
    }
    verify_owners_and_guarded_seats_cleared(inst, plan, guarded_seats)
}

fn verify_owners_and_guarded_seats_cleared(
    inst: &CheckedInstallation<'_>,
    plan: &CoveragePlan,
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    for target in &plan.targets {
        verify_target_owner_cleared(inst, target)?;
    }
    for seat in guarded_seats {
        let is_ended_owner = plan
            .targets
            .iter()
            .any(|t| t.owner_seat.as_ref() == Some(seat));
        if !is_ended_owner {
            check_seat_cleared_readonly(
                inst.engine(),
                inst.home(),
                inst.pool(),
                seat,
                ClearanceMode::UserAttempt,
            )
            .map_err(PolicyOutcome::Deferred)?;
        }
    }
    Ok(())
}

fn verify_target_owner_cleared(
    inst: &CheckedInstallation<'_>,
    target: &ResolvedTarget,
) -> Result<(), PolicyOutcome> {
    if target.owner != DisposableOwner::EndedSeat {
        return Ok(());
    }
    let Some(owner) = target.owner_seat.as_ref() else {
        return Err(PolicyOutcome::Denied(DenyReason::InvalidSeatSpelling(
            target.relative.clone(),
        )));
    };
    check_seat_cleared_readonly(
        inst.engine(),
        inst.home(),
        inst.pool(),
        owner,
        ClearanceMode::EndedSeatOwner,
    )
    .map_err(PolicyOutcome::Deferred)
}

fn select_existing_candidates(
    inst: &CheckedInstallation<'_>,
    targets: &[ResolvedTarget],
    operation: &str,
) -> Result<Vec<RetireSelection>, PolicyOutcome> {
    let state_power = inst
        .home()
        .state_files()
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
    let mut selections = Vec::with_capacity(targets.len());
    for target in targets {
        let scope = RetireScope::new(
            &target.out_power,
            &state_power,
            RetireTarget {
                instance: inst.instance().to_owned(),
                key: target.key.clone(),
                relative: target.relative.clone(),
                operation: operation.to_owned(),
            },
        )
        .map_err(map_acquire_error)?;
        let selected = scope.select().map_err(map_acquire_error)?;
        selections.push(selected);
    }
    Ok(selections)
}
