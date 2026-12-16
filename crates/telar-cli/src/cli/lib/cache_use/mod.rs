mod capability;
mod clearance;
mod contain;
mod coverage;
mod decision;
mod enroll;
mod guard;
mod handoff;
mod membership;
mod permit;
mod physical;
mod reconcile;
mod store;
mod types;
mod writer;

#[cfg(test)]
mod authority_test;
#[cfg(test)]
mod clearance_test;
#[cfg(test)]
mod continuity_test;
#[cfg(test)]
mod coverage_test;
#[cfg(test)]
mod dormancy_test;
#[cfg(test)]
mod fixture_test;
#[cfg(test)]
mod guards_test;
#[cfg(test)]
mod membership_test;
#[cfg(test)]
mod owner_test;
#[cfg(test)]
mod pin_test;
#[cfg(test)]
mod provenance_test;
#[cfg(test)]
mod recovery_test;
#[cfg(test)]
mod restart_test;
#[cfg(test)]
mod writer_fixture_test;

pub(super) use self::capability::{CheckedInstallation, InstallationProvenance};
use self::coverage::{
    CoveragePlan, ResolvedTarget, build_coverage, require_canonical_route_seat, subject_label,
};
use self::decision::{CurrentContext, Decision};
use self::enroll::execute_enroll;
#[cfg(test)]
use self::guard::hook::{HookPoint, fire};
use self::guard::{
    ActivePathToken, ExtendKind, OrderedSeatGuards, check_acquired_generations,
    check_shared_preconditions, extract_attempt_grant, map_acquire_error, next_revision,
    observe_store, unwind_shared_checked, verify_extend_delta, verify_shared_delta,
};
use self::handoff::execute_exclusive_handoff;
#[cfg(test)]
pub(super) use self::permit::AssociatedUsePermit;
pub(super) use self::permit::{ExclusiveScope, ReservedUsePermit};
#[cfg(test)]
pub(super) use self::physical::PhysicalWitness;
use self::reconcile::{reconcile_attempts_under_guards, resolve_explicit_pending};
pub(super) use self::store::EnrollOutcome;
#[cfg(test)]
use self::store::fault::{ArmedStageFault, StageFault};
#[cfg(test)]
pub(super) use self::store::{EnrollmentReceipt, EnrollmentStageKind};
use self::store::{
    EnrollmentStageInfo, ReadyStore, inspect_stage, open_ready_for_operation, outcome_to_enroll,
    probe_proven_unmanaged, verify_ready_receipt_readonly,
};
use self::types::PolicyOutcome;
pub(super) use self::types::{
    AttemptEvidence, BaselineStatus, ChildRetainedObjects, Confinement, ContinuityToken,
    DeferReason, DenyReason, ExitProof, HandoffAction, HandoffRequest, Mediation,
    ObservedConsumers, PendingResolution, PolicyDecision, PolicyObserver, PublisherParticipation,
    PublisherState, RouteOutputSet, SharedUseRequest, Subject, TargetSpec, WorkerOutput,
};
#[cfg(test)]
use self::types::{
    PendingStart, PluginAccess, PublisherEntry, RetainedDescriptor, StaticObserver, SurvivingChild,
    TerminalHold, WeakExitSignal,
};
#[cfg(test)]
pub(super) use self::writer::{
    ControlledSources, UnprotectedWriterDomain, WriterBinding, WriterDomain, WriterPin,
    completions_digest, runner_map_digest,
};
use std::collections::BTreeSet;
use telar_core::seat::SeatId;
use telar_powers::files::{Attempt, CacheUse, Observed, Reservations, Reserve, ReservedPath};

pub(super) struct CachePolicy<'a> {
    inst: CheckedInstallation<'a>,
}

impl<'a> CachePolicy<'a> {
    pub(super) const fn new(inst: CheckedInstallation<'a>) -> Self {
        Self { inst }
    }

    pub(super) const fn provenance(&self) -> &InstallationProvenance {
        self.inst.provenance()
    }

    pub(super) fn inspect_enrollment(&self) -> Result<EnrollmentStageInfo, PolicyOutcome> {
        inspect_stage(&self.inst)
    }

    #[cfg(test)]
    pub(super) fn observe_ready_store(&self) -> Result<Observed, PolicyOutcome> {
        let ready = open_ready_for_operation(&self.inst)?;
        observe_store(&ready.reservations)
    }

    pub(super) fn enroll(
        &self,
        initial_targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &'a dyn PolicyObserver,
    ) -> EnrollOutcome {
        if self.inst.declarations().is_empty() {
            return match probe_proven_unmanaged(&self.inst) {
                Ok(true) => EnrollOutcome::EmptyPass,
                Ok(false) => match open_ready_for_operation(&self.inst) {
                    Ok(_) => EnrollOutcome::Denied(DenyReason::RetireRejected(String::from(
                        "the reservation state already exists",
                    ))),
                    Err(outcome) => outcome_to_enroll(outcome),
                },
                Err(outcome) => outcome_to_enroll(outcome),
            };
        }
        execute_enroll(&self.inst, initial_targets, worker_outputs, observer)
    }

    pub(super) fn check_empty_transition(&self) -> PolicyDecision<()> {
        if self.inst.declarations().is_empty() {
            match probe_proven_unmanaged(&self.inst) {
                Ok(true) => return PolicyDecision::EmptyPass,
                Ok(false) => {}
                Err(outcome) => return outcome.into(),
            }
        }
        let ready = match open_ready_for_operation(&self.inst) {
            Ok(r) => r,
            Err(outcome) => return outcome.into(),
        };
        if !self.inst.declarations().is_empty() {
            return PolicyDecision::Admitted(());
        }
        match check_empty_ready_pinned(&self.inst, &ready) {
            Ok(()) => PolicyDecision::EmptyPass,
            Err(outcome) => outcome.into(),
        }
    }

    pub(super) fn enumerate_consumers(
        &self,
        targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &'a dyn PolicyObserver,
    ) -> PolicyDecision<Vec<coverage::ConsumerRecord>> {
        if let Some(early) = self.check_dormant_or_empty() {
            return early;
        }
        let seen = match open_ready_for_operation(&self.inst) {
            Ok(ready) => match observe_store(&ready.reservations) {
                Ok(s) => Some(s),
                Err(outcome) => return outcome.into(),
            },
            Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(_)))
                if probe_proven_unmanaged(&self.inst).unwrap_or(false) =>
            {
                None
            }
            Err(outcome) => return outcome.into(),
        };
        let mut decision = match Decision::discover(self.inst.clone(), observer, None, None, seen) {
            Ok(d) => d,
            Err(outcome) => return outcome.into(),
        };
        match decision.plan_initial(targets, worker_outputs) {
            Ok(plan) => PolicyDecision::Admitted(plan.consumers),
            Err(outcome) => outcome.into(),
        }
    }

    pub(super) fn reconcile(
        &self,
        targets: &[TargetSpec],
        observer: &'a dyn PolicyObserver,
    ) -> PolicyDecision<Observed> {
        if self.inst.declarations().is_empty() {
            match probe_proven_unmanaged(&self.inst) {
                Ok(true) => return PolicyDecision::EmptyPass,
                Ok(false) => {}
                Err(outcome) => return outcome.into(),
            }
        }
        let ready = match open_ready_for_operation(&self.inst) {
            Ok(r) => r,
            Err(outcome) => return outcome.into(),
        };
        match self.execute_reconcile(&ready, targets, observer) {
            Ok(seen) => PolicyDecision::Admitted(seen),
            Err(outcome) => outcome.into(),
        }
    }

    pub(super) fn try_shared_use(
        &self,
        req: &SharedUseRequest,
        observer: &'a dyn PolicyObserver,
    ) -> PolicyDecision<ReservedUsePermit<'a>> {
        if let Some(early) = self.check_dormant_or_empty() {
            return early;
        }
        let ready = match open_ready_for_operation(&self.inst) {
            Ok(r) => r,
            Err(outcome) => return outcome.into(),
        };
        match self.execute_shared_use(ready, req, observer) {
            Ok(permit) => PolicyDecision::Admitted(permit),
            Err(outcome) => outcome.into(),
        }
    }

    pub(super) fn with_exclusive_handoff<T>(
        &self,
        req: &HandoffRequest,
        observer: &'a dyn PolicyObserver,
        body: impl FnOnce(&ExclusiveScope) -> (HandoffAction, T),
    ) -> PolicyDecision<T> {
        if let Some(early) = self.check_dormant_or_empty() {
            return early;
        }
        let ready = match open_ready_for_operation(&self.inst) {
            Ok(r) => r,
            Err(outcome) => return outcome.into(),
        };
        match execute_exclusive_handoff(&self.inst, &ready, req, observer, body) {
            Ok(out) => PolicyDecision::Admitted(out),
            Err(outcome) => outcome.into(),
        }
    }

    fn check_dormant_or_empty<T>(&self) -> Option<PolicyDecision<T>> {
        if !self.inst.declarations().is_empty() {
            return None;
        }
        match probe_proven_unmanaged(&self.inst) {
            Ok(true) => Some(PolicyDecision::EmptyPass),
            Ok(false) => Some(match self.check_empty_transition() {
                PolicyDecision::EmptyPass | PolicyDecision::Admitted(()) => {
                    PolicyDecision::EmptyPass
                }
                PolicyDecision::Deferred(r) => PolicyDecision::Deferred(r),
                PolicyDecision::Denied(r) => PolicyDecision::Denied(r),
            }),
            Err(outcome) => Some(outcome.into()),
        }
    }

    fn execute_reconcile(
        &self,
        ready: &ReadyStore,
        targets: &[TargetSpec],
        observer: &'a dyn PolicyObserver,
    ) -> Result<Observed, PolicyOutcome> {
        let seen_1 = observe_store(&ready.reservations)?;
        let mut decision = Decision::discover(
            self.inst.clone(),
            observer,
            Some(ready.receipt.clone()),
            None,
            Some(seen_1),
        )?;
        if let Some(reason) = &decision.baseline().observer.unknown_reach {
            return Err(PolicyOutcome::Denied(DenyReason::UnknownReach(
                reason.clone(),
            )));
        }
        let seats = collect_reconcile_seats(&mut decision, targets)?;
        let seat_guards = OrderedSeatGuards::try_acquire(&self.inst.home().state_dir, &seats)?;
        decision.revalidate_reconcile_under_seats(&ready.reservations, targets, &seat_guards)?;
        reconcile_attempts_under_guards(&mut decision, &ready.reservations, seat_guards.seats())?;
        resolve_explicit_pending(&mut decision, &ready.reservations)?;
        drop(seat_guards);
        decision.into_expected_observed().ok_or_else(|| {
            PolicyOutcome::Deferred(DeferReason::StaleObservation(String::from(
                "missing final reconcile observation",
            )))
        })
    }

    fn execute_shared_use(
        &self,
        ready: ReadyStore,
        req: &SharedUseRequest,
        observer: &'a dyn PolicyObserver,
    ) -> Result<ReservedUsePermit<'a>, PolicyOutcome> {
        let mut prep = self.prepare_shared_under_seats(&ready, req, observer)?;
        reconcile_attempts_under_guards(
            &mut prep.decision,
            &ready.reservations,
            prep.seat_guards.seats(),
        )?;
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        extend_shared_under_pin(&mut prep.decision, &ready.reservations, &reserves)?;
        let (guard, path_token, paths, grant) = acquire_shared_under_pin(
            &mut prep.decision,
            &ready.reservations,
            req,
            &prep.plan.targets,
            &reserves,
        )?;
        finalize_shared_permit(
            (ready, prep.decision, prep.seat_guards),
            (guard, path_token),
            (req, paths, grant),
        )
    }

    fn prepare_shared_under_seats(
        &self,
        ready: &ReadyStore,
        req: &SharedUseRequest,
        observer: &'a dyn PolicyObserver,
    ) -> Result<SharedPrep<'a>, PolicyOutcome> {
        let seen_1 = observe_store(&ready.reservations)?;
        let mut decision = Decision::discover(
            self.inst.clone(),
            observer,
            Some(ready.receipt.clone()),
            Some(req.subject.clone()),
            Some(seen_1),
        )?;
        let plan_1 = decision.plan_initial(&req.targets, &req.worker_outputs)?;
        let uses_1 = decision.expected_observed().map_or(&[][..], Observed::uses);
        check_shared_preconditions(&plan_1, req, uses_1)?;
        let seat_guards =
            OrderedSeatGuards::try_acquire(&self.inst.home().state_dir, &plan_1.seat_ids)?;
        let plan_2 = decision.revalidate_under_seats(
            Some(&ready.reservations),
            &req.targets,
            &req.worker_outputs,
            &seat_guards,
        )?;
        let uses_2 = decision.expected_observed().map_or(&[][..], Observed::uses);
        check_shared_preconditions(&plan_2, req, uses_2)?;
        Ok(SharedPrep {
            decision,
            plan: plan_2,
            seat_guards,
        })
    }
}

struct SharedPrep<'a> {
    decision: Decision<'a>,
    plan: CoveragePlan,
    seat_guards: OrderedSeatGuards,
}

type SharedAcquiredParts = (CacheUse, ActivePathToken, Vec<ReservedPath>, String);
type SharedPostVerified = (Observed, Vec<ReservedPath>, String);

fn check_empty_ready_pinned(
    inst: &CheckedInstallation<'_>,
    ready: &ReadyStore,
) -> Result<(), PolicyOutcome> {
    let _pin = inst.try_pin_writers()?;
    inst.recheck()?;
    verify_ready_receipt_readonly(inst, &ready.receipt)?;
    let seen = observe_store(&ready.reservations)?;
    let obligations = seen.uses().len().saturating_add(seen.pending().len());
    if obligations > 0 {
        return Err(PolicyOutcome::Deferred(
            DeferReason::PriorObligationsRemain(obligations),
        ));
    }
    Ok(())
}

fn collect_reconcile_seats(
    decision: &mut Decision<'_>,
    targets: &[TargetSpec],
) -> Result<BTreeSet<SeatId>, PolicyOutcome> {
    let mut seats = BTreeSet::new();
    if let Some(seen) = decision.expected_observed() {
        for b in seen.uses() {
            if let Some(sid) = super::disk::canonical_seat_id(&b.seat) {
                seats.insert(sid);
            }
        }
    }
    for raw in &decision.baseline().observer.extra_route_seats {
        seats.insert(require_canonical_route_seat(raw, "extra route")?);
    }
    if !targets.is_empty() && !decision.inst().declarations().is_empty() {
        let plan = decision.plan_initial(targets, &[])?;
        seats.extend(plan.seat_ids);
    }
    Ok(seats)
}

fn extend_shared_under_pin(
    decision: &mut Decision<'_>,
    reservations: &Reservations,
    reserves: &[Reserve],
) -> Result<(), PolicyOutcome> {
    let after_ext = decision.with_current(
        Some(reservations),
        |_| Ok(()),
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing observation before extend"),
                )));
            };
            reservations.extend(reserves).map_err(map_acquire_error)?;
            let after = observe_store(reservations)?;
            verify_extend_delta(seen_live, &after, ExtendKind::from_len(reserves.len()))
                .map_err(PolicyOutcome::Deferred)?;
            decision.inst().on_reservation_commit(after.revision());
            Ok(after)
        },
    )?;
    let epoch = decision.inst().identity_epoch();
    decision.observe_and_fold_targets(epoch)?;
    decision.set_expected_observed(after_ext);
    Ok(())
}

fn acquire_shared_under_pin(
    decision: &mut Decision<'_>,
    reservations: &Reservations,
    req: &SharedUseRequest,
    targets: &[ResolvedTarget],
    reserves: &[Reserve],
) -> Result<SharedAcquiredParts, PolicyOutcome> {
    let attempt = Attempt {
        seat: subject_label(&req.subject),
        purpose: req.purpose.clone(),
        id: req.attempt_id.clone(),
    };
    let (guard, token, seen_post, paths, grant) = decision.with_current(
        Some(reservations),
        |_| Ok(()),
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing observation before try_use"),
                )));
            };
            let guard = reservations
                .try_use(reserves, &attempt)
                .map_err(map_acquire_error)?;
            let token = ActivePathToken::enter();
            let expected_rev = next_revision(seen_live.revision())?;
            let verified = verify_post_shared_acquire(
                reservations,
                (seen_live, expected_rev, reserves),
                (&req.attempt_id, targets),
            );
            match verified {
                Ok((seen_post, paths, grant)) => {
                    decision.inst().on_reservation_commit(seen_post.revision());
                    Ok((guard, token, seen_post, paths, grant))
                }
                Err(outcome) => {
                    unwind_and_sync_shared(decision.inst(), reservations, guard, token);
                    Err(outcome)
                }
            }
        },
    )?;
    let epoch = decision.inst().identity_epoch();
    decision.observe_and_fold_targets(epoch)?;
    decision.set_expected_observed(seen_post);
    decision.bind_acquired_targets(&paths, &grant)?;
    Ok((guard, token, paths, grant))
}

fn unwind_and_sync_shared(
    inst: &CheckedInstallation<'_>,
    reservations: &Reservations,
    guard: CacheUse,
    token: ActivePathToken,
) {
    if let Ok(seen_now) = reservations.observe() {
        drop(guard.finish(&seen_now));
        if let Ok(after_u) = reservations.observe() {
            inst.on_reservation_commit(after_u.revision());
        }
    }
    drop(token);
}

fn verify_post_shared_acquire(
    reservations: &Reservations,
    (seen_live, expected_rev, reserves): (&Observed, u64, &[Reserve]),
    (attempt_id, targets): (&str, &[ResolvedTarget]),
) -> Result<SharedPostVerified, PolicyOutcome> {
    let seen_post = observe_store(reservations)?;
    let paths = verify_shared_delta(seen_live, &seen_post, expected_rev, attempt_id, reserves)
        .map_err(PolicyOutcome::Deferred)?;
    let grant = extract_attempt_grant(seen_post.uses(), attempt_id)?;
    check_acquired_generations(targets, &paths)?;
    Ok((seen_post, paths, grant))
}

fn finalize_shared_permit<'a>(
    (ready, mut decision, seat_guards): (ReadyStore, Decision<'a>, OrderedSeatGuards),
    (guard, path_token): (CacheUse, ActivePathToken),
    (req, paths, grant): (&SharedUseRequest, Vec<ReservedPath>, String),
) -> Result<ReservedUsePermit<'a>, PolicyOutcome> {
    let checked = revalidate_and_build_shared_evidence(
        &mut decision,
        &ready,
        seat_guards.seats(),
        (req, &paths, &grant),
    );
    match checked {
        Ok(evidence) => {
            drop(seat_guards);
            Ok(ReservedUsePermit::new(
                decision,
                req.clone(),
                (ready.reservations, guard, path_token),
                (paths, evidence),
            ))
        }
        Err(outcome) => {
            unwind_shared_checked(
                decision.inst(),
                &ready.reservations,
                guard,
                path_token,
                (&req.attempt_id, Some(&grant), Some(&paths)),
            );
            drop(seat_guards);
            Err(outcome)
        }
    }
}

fn revalidate_and_build_shared_evidence(
    decision: &mut Decision<'_>,
    ready: &ReadyStore,
    guarded_seats: &BTreeSet<SeatId>,
    (req, paths, grant): (&SharedUseRequest, &[ReservedPath], &str),
) -> Result<AttemptEvidence, PolicyOutcome> {
    fold_shared_snap3(decision, req)?;
    #[cfg(test)]
    fire(HookPoint::FinalSharedPlan);
    let (final_witnesses, final_epoch) = decision.with_current(
        Some(&ready.reservations),
        |ctx| verify_final_shared_plan(decision, ctx, (req, paths), guarded_seats),
        |ctx| {
            let folded = decision.fold_witnesses_preview(ctx.identity_epoch)?;
            Ok((folded, ctx.identity_epoch))
        },
    )?;
    decision.apply_folded_witnesses(&final_witnesses, final_epoch);
    let (keys, persisted_witnesses) = decision.build_keys_and_witnesses();
    let continuity = decision.inst().continuity_token();
    Ok(AttemptEvidence::for_request(
        req,
        (
            decision.inst().provenance().generation.clone(),
            ready.receipt.digest().to_owned(),
            grant.to_owned(),
        ),
        (keys, persisted_witnesses),
        paths,
        continuity,
    ))
}

fn fold_shared_snap3(
    decision: &mut Decision<'_>,
    req: &SharedUseRequest,
) -> Result<(), PolicyOutcome> {
    let snap_3 = decision.checked_observer_snapshot()?;
    let seen_pre = decision.expected_observed().ok_or_else(|| {
        PolicyOutcome::Deferred(DeferReason::StaleObservation(String::from(
            "missing post-acquire observation",
        )))
    })?;
    let plan_3 = build_coverage(
        decision.inst(),
        &snap_3,
        &req.targets,
        &req.worker_outputs,
        (seen_pre.uses(), seen_pre.pending()),
    )?;
    let epoch_3 = decision.inst().identity_epoch();
    decision.fold_targets(&plan_3.targets, epoch_3)
}

fn verify_final_shared_plan(
    decision: &Decision<'_>,
    ctx: &CurrentContext<'_>,
    (req, paths): (&SharedUseRequest, &[ReservedPath]),
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    let Some(seen_live) = ctx.observed else {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("missing live observation at final shared plan"),
        )));
    };
    let mut plan_final = build_coverage(
        decision.inst(),
        &ctx.membership.observer,
        &req.targets,
        &req.worker_outputs,
        (seen_live.uses(), seen_live.pending()),
    )?;
    let mut resolved = ctx.membership.clone();
    resolved.resolve_dispositions(decision.inst(), &mut plan_final);
    if !plan_final.seat_ids.is_subset(guarded_seats) {
        return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
            String::from("new seat user appeared under path protection"),
        )));
    }
    decision.baseline().verify_dispositions_subset(&resolved)?;
    check_acquired_generations(&plan_final.targets, paths)
}
