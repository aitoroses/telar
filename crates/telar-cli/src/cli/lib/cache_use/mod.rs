mod capability;
mod clearance;
mod contain;
mod coverage;
mod enroll;
mod guard;
mod permit;
mod physical;
mod reconcile;
mod store;
mod types;

#[cfg(test)]
mod authority_test;
#[cfg(test)]
mod clearance_test;
#[cfg(test)]
mod coverage_test;
#[cfg(test)]
mod dormancy_test;
#[cfg(test)]
mod fixture_test;
#[cfg(test)]
mod guards_test;
#[cfg(test)]
mod owner_test;
#[cfg(test)]
mod provenance_test;
#[cfg(test)]
mod recovery_test;
#[cfg(test)]
mod restart_test;

pub(super) use self::capability::{CheckedInstallation, InstallationProvenance};
use self::clearance::{ClearanceMode, check_seat_cleared_readonly};
use self::coverage::{
    CoveragePlan, ResolvedTarget, build_coverage, require_canonical_route_seat,
    seat_routes_provably_disjoint, subject_label,
};
#[cfg(test)]
use self::guard::hook::{HookPoint, fire};
use self::guard::{
    ActivePathToken, OrderedSeatGuards, PathKeysAndWitnesses, add_subject_seat,
    check_acquired_generations, check_shared_preconditions, collect_continuous_keys_and_witnesses,
    extract_attempt_grant, finish_handoff, first_outstanding, map_acquire_error,
    next_two_revisions, observe_store, unwind_handoff, unwind_shared, verify_handoff_delta,
    verify_shared_delta,
};
#[cfg(test)]
pub(super) use self::permit::AssociatedUsePermit;
use self::permit::{AssocMembership, build_assoc_membership};
pub(super) use self::permit::{ExclusiveScope, ReservedUsePermit};
#[cfg(test)]
pub(super) use self::physical::PhysicalWitness;
use self::reconcile::{
    ReconcileCtx, map_retire_defer, reconcile_attempts_under_guards, remaining_blocking_reason,
    resolve_explicit_pending,
};
pub(super) use self::store::EnrollOutcome;
#[cfg(test)]
use self::store::fault::{ArmedStageFault, StageFault};
#[cfg(test)]
pub(super) use self::store::{EnrollmentReceipt, EnrollmentStageKind};
use self::store::{
    EnrollmentStageInfo, ReadyStore, inspect_stage, open_ready_for_operation, outcome_to_enroll,
    probe_proven_unmanaged,
};
use self::types::PolicyOutcome;
pub(super) use self::types::{
    AttemptEvidence, BaselineStatus, ChildRetainedObjects, Confinement, DeferReason, DenyReason,
    ExitProof, HandoffAction, HandoffRequest, Mediation, ObservedConsumers, PendingResolution,
    PolicyDecision, PolicyObserver, PublisherParticipation, PublisherState, RouteOutputSet,
    SharedUseRequest, Subject, TargetSpec, WorkerOutput,
};
#[cfg(test)]
use self::types::{
    PendingStart, PluginAccess, PublisherEntry, RetainedDescriptor, StaticObserver, SurvivingChild,
    TerminalHold, WeakExitSignal,
};
use super::disposable_caches::DisposableOwner;
use super::home::SeatRunnerEntry;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::seat::SeatId;
use telar_powers::files::{
    Attempt, Binding, CacheUse, Observed, Pending, Reservations, Reserve, ReservedPath,
    RetireScope, RetireSelection, RetireTarget,
};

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
        observer: &dyn PolicyObserver,
    ) -> EnrollOutcome {
        if self.inst.declarations().is_empty() {
            match probe_proven_unmanaged(&self.inst) {
                Ok(true) => return EnrollOutcome::EmptyPass,
                Ok(false) => {
                    return match open_ready_for_operation(&self.inst) {
                        Ok(_) => EnrollOutcome::Denied(DenyReason::RetireRejected(String::from(
                            "the reservation state already exists",
                        ))),
                        Err(outcome) => outcome_to_enroll(outcome),
                    };
                }
                Err(outcome) => return outcome_to_enroll(outcome),
            }
        }
        self.execute_enroll(initial_targets, worker_outputs, observer)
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
        let seen = match ready.reservations.observe() {
            Ok(s) => s,
            Err(err) => return PolicyDecision::Deferred(map_retire_defer(err)),
        };
        let obligations = seen.uses().len().saturating_add(seen.pending().len());
        if obligations > 0 {
            return PolicyDecision::Deferred(DeferReason::PriorObligationsRemain(obligations));
        }
        PolicyDecision::EmptyPass
    }

    pub(super) fn enumerate_consumers(
        &self,
        targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &dyn PolicyObserver,
    ) -> PolicyDecision<Vec<coverage::ConsumerRecord>> {
        if let Some(early) = self.check_dormant_or_empty() {
            return early;
        }
        let consumers = match self.checked_snapshot(observer) {
            Ok(c) => c,
            Err(outcome) => return outcome.into(),
        };
        let (uses, pending) = match open_ready_for_operation(&self.inst) {
            Ok(ready) => match ready.reservations.observe() {
                Ok(seen) => (seen.uses().to_vec(), seen.pending().to_vec()),
                Err(err) => return PolicyDecision::Deferred(map_retire_defer(err)),
            },
            Err(PolicyOutcome::Deferred(DeferReason::EnrolledStateChanged(_)))
                if probe_proven_unmanaged(&self.inst).unwrap_or(false) =>
            {
                (Vec::new(), Vec::new())
            }
            Err(outcome) => return outcome.into(),
        };
        match self.plan_coverage(&consumers, targets, worker_outputs, (&uses, &pending)) {
            Ok(plan) => PolicyDecision::Admitted(plan.consumers),
            Err(outcome) => outcome.into(),
        }
    }

    pub(super) fn reconcile(
        &self,
        targets: &[TargetSpec],
        observer: &dyn PolicyObserver,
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

    fn execute_reconcile(
        &self,
        ready: &ReadyStore,
        targets: &[TargetSpec],
        observer: &dyn PolicyObserver,
    ) -> Result<Observed, PolicyOutcome> {
        self.inst.recheck()?;
        let consumers_1 = self.checked_snapshot(observer)?;
        if let Some(reason) = &consumers_1.unknown_reach {
            return Err(PolicyOutcome::Denied(DenyReason::UnknownReach(
                reason.clone(),
            )));
        }
        let seen_1 = observe_store(&ready.reservations)?;
        let seats = self.collect_reconcile_seats(&consumers_1, targets, &seen_1)?;
        let seat_guards = OrderedSeatGuards::try_acquire(&self.inst.home().state_dir, &seats)?;
        self.inst.recheck()?;
        let consumers_2 = self.checked_snapshot(observer)?;
        self.inst.recheck()?;
        if let Some(reason) = &consumers_2.unknown_reach {
            return Err(PolicyOutcome::Denied(DenyReason::UnknownReach(
                reason.clone(),
            )));
        }
        let seen_2 = observe_store(&ready.reservations)?;
        if consumers_2.revision != consumers_1.revision || seen_2.revision() != seen_1.revision() {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("state changed while acquiring seat guards"),
            )));
        }
        let rctx = self.reconcile_ctx(&consumers_2, seat_guards.seats(), ready.receipt.digest());
        let after_uses = reconcile_attempts_under_guards(&ready.reservations, &rctx, seen_2)?;
        let after_pending = resolve_explicit_pending(
            &self.inst,
            &ready.reservations,
            &consumers_2.pending_resolutions,
            after_uses,
        )?;
        drop(seat_guards);
        Ok(after_pending)
    }

    pub(super) fn try_shared_use(
        &self,
        req: &SharedUseRequest,
        observer: &dyn PolicyObserver,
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
        observer: &dyn PolicyObserver,
        body: impl FnOnce(&ExclusiveScope) -> (HandoffAction, T),
    ) -> PolicyDecision<T> {
        if let Some(early) = self.check_dormant_or_empty() {
            return early;
        }
        let ready = match open_ready_for_operation(&self.inst) {
            Ok(r) => r,
            Err(outcome) => return outcome.into(),
        };
        match self.execute_exclusive_handoff(&ready, req, observer, body) {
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

    fn execute_shared_use(
        &self,
        ready: ReadyStore,
        req: &SharedUseRequest,
        observer: &dyn PolicyObserver,
    ) -> Result<ReservedUsePermit<'a>, PolicyOutcome> {
        let reservations = &ready.reservations;
        let prep = self.prepare_shared_under_seats(reservations, req, observer)?;
        let rctx = self.reconcile_ctx(&prep.snap, prep.seat_guards.seats(), ready.receipt.digest());
        let seen_rec = reconcile_attempts_under_guards(reservations, &rctx, prep.seen)?;
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        self.inst.recheck()?;
        reservations.extend(&reserves).map_err(map_acquire_error)?;
        let attempt = Attempt {
            seat: subject_label(&req.subject),
            purpose: req.purpose.clone(),
            id: req.attempt_id.clone(),
        };
        let guard = reservations
            .try_use(&reserves, &attempt)
            .map_err(map_acquire_error)?;
        let path_token = ActivePathToken::enter();
        let expected_store_rev = next_two_revisions(seen_rec.revision())?;
        let check = SharedRecheck {
            plan: &prep.plan,
            req,
            seen_pre: &seen_rec,
            expected_store_rev,
            reserves: &reserves,
            expected_obs_rev: prep.snap.revision,
        };
        self.finalize_shared_permit(
            (ready, prep.seat_guards),
            (guard, path_token),
            observer,
            &check,
        )
    }

    fn finalize_shared_permit(
        &self,
        (ready, seat_guards): (ReadyStore, OrderedSeatGuards),
        (guard, path_token): (CacheUse, ActivePathToken),
        observer: &dyn PolicyObserver,
        check: &SharedRecheck<'_>,
    ) -> Result<ReservedUsePermit<'a>, PolicyOutcome> {
        match self.revalidate_after_shared_acquire(&ready.reservations, observer, check) {
            Ok(acquired) => {
                let evidence = AttemptEvidence::for_request(
                    check.req,
                    (
                        self.inst.provenance().generation.clone(),
                        ready.receipt.digest().to_owned(),
                        acquired.grant,
                    ),
                    acquired.keys_and_witnesses,
                    &acquired.paths,
                );
                drop(seat_guards);
                Ok(ReservedUsePermit::new(
                    self.inst.clone(),
                    (ready.reservations, guard, path_token),
                    (acquired.paths, evidence),
                    acquired.membership,
                ))
            }
            Err(outcome) => {
                unwind_shared(&ready.reservations, guard, path_token);
                drop(seat_guards);
                Err(outcome)
            }
        }
    }

    fn prepare_shared_under_seats(
        &self,
        reservations: &Reservations,
        req: &SharedUseRequest,
        observer: &dyn PolicyObserver,
    ) -> Result<SharedPrep, PolicyOutcome> {
        self.inst.recheck()?;
        let snap_1 = self.checked_snapshot(observer)?;
        let seen_1 = observe_store(reservations)?;
        let mut plan_1 = self.plan_coverage(
            &snap_1,
            &req.targets,
            &req.worker_outputs,
            (seen_1.uses(), seen_1.pending()),
        )?;
        add_subject_seat(&req.subject, &mut plan_1.seat_ids)?;
        check_shared_preconditions(&plan_1, req, seen_1.uses())?;
        let seat_guards =
            OrderedSeatGuards::try_acquire(&self.inst.home().state_dir, &plan_1.seat_ids)?;
        let pinned = SeatPinned {
            plan: &plan_1,
            targets: &req.targets,
            worker_outputs: &req.worker_outputs,
            subject: &req.subject,
            obs_rev: snap_1.revision,
            store_rev: seen_1.revision(),
        };
        let (snap, seen) = self.revalidate_under_seats(reservations, observer, &pinned)?;
        Ok(SharedPrep {
            plan: plan_1,
            snap,
            seen,
            seat_guards,
        })
    }

    fn execute_exclusive_handoff<T>(
        &self,
        ready: &ReadyStore,
        req: &HandoffRequest,
        observer: &dyn PolicyObserver,
        body: impl FnOnce(&ExclusiveScope) -> (HandoffAction, T),
    ) -> Result<T, PolicyOutcome> {
        let reservations = &ready.reservations;
        let prep = self.prepare_handoff_under_seats(ready, req, observer)?;
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        reservations.extend(&reserves).map_err(map_acquire_error)?;
        let handoff = reservations
            .try_handoff(&reserves, &req.operation)
            .map_err(map_acquire_error)?;
        let path_token = ActivePathToken::enter();
        let expected_store_rev = next_two_revisions(prep.seen.revision())?;
        let check = HandoffRecheck {
            plan: &prep.plan,
            req,
            seen_pre: &prep.seen,
            expected_store_rev,
            reserves: &reserves,
            selections: &prep.selections,
            expected_obs_rev: prep.snap.revision,
        };
        let paths = match self.revalidate_after_handoff_acquire(reservations, observer, &check) {
            Ok(paths) => paths,
            Err(outcome) => {
                unwind_handoff(reservations, handoff, path_token);
                drop(prep.seat_guards);
                return Err(outcome);
            }
        };
        let scope = ExclusiveScope::new(req.operation.clone(), prep.selections, paths);
        let (action, result) = body(&scope);
        drop(scope);
        let finish = finish_handoff(reservations, handoff, path_token, action);
        drop(prep.seat_guards);
        finish.map(|()| result).map_err(PolicyOutcome::Deferred)
    }

    fn prepare_handoff_under_seats(
        &self,
        ready: &ReadyStore,
        req: &HandoffRequest,
        observer: &dyn PolicyObserver,
    ) -> Result<HandoffPrep, PolicyOutcome> {
        let reservations = &ready.reservations;
        self.inst.recheck()?;
        let snap_1 = self.checked_snapshot(observer)?;
        let seen_1 = observe_store(reservations)?;
        let plan_1 = self.plan_coverage(
            &snap_1,
            &req.targets,
            &req.worker_outputs,
            (seen_1.uses(), seen_1.pending()),
        )?;
        let seat_guards =
            OrderedSeatGuards::try_acquire(&self.inst.home().state_dir, &plan_1.seat_ids)?;
        let handoff_subject = Subject::Publisher(String::from("handoff"));
        let pinned = SeatPinned {
            plan: &plan_1,
            targets: &req.targets,
            worker_outputs: &req.worker_outputs,
            subject: &handoff_subject,
            obs_rev: snap_1.revision,
            store_rev: seen_1.revision(),
        };
        let (snap_2, seen_2) = self.revalidate_under_seats(reservations, observer, &pinned)?;
        self.finish_handoff_prep(ready, req, (snap_2, seen_2, seat_guards))
    }

    fn finish_handoff_prep(
        &self,
        ready: &ReadyStore,
        req: &HandoffRequest,
        (snap_2, seen_2, seat_guards): (ObservedConsumers, Observed, OrderedSeatGuards),
    ) -> Result<HandoffPrep, PolicyOutcome> {
        let reservations = &ready.reservations;
        let rctx = self.reconcile_ctx(&snap_2, seat_guards.seats(), ready.receipt.digest());
        let seen_rec = reconcile_attempts_under_guards(reservations, &rctx, seen_2)?;
        let seen_rec = resolve_explicit_pending(
            &self.inst,
            reservations,
            &snap_2.pending_resolutions,
            seen_rec,
        )?;
        let plan_2 = self.plan_coverage(
            &snap_2,
            &req.targets,
            &req.worker_outputs,
            (seen_rec.uses(), seen_rec.pending()),
        )?;
        if !plan_2.seat_ids.is_subset(seat_guards.seats()) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new seat user appeared after reconciliation"),
            )));
        }
        self.verify_all_cleared_for_handoff(&plan_2, seat_guards.seats())?;
        let selections = self.select_existing_candidates(&plan_2.targets, &req.operation)?;
        self.inst.recheck()?;
        Ok(HandoffPrep {
            plan: plan_2,
            snap: snap_2,
            seen: seen_rec,
            selections,
            seat_guards,
        })
    }

    fn checked_snapshot(
        &self,
        observer: &dyn PolicyObserver,
    ) -> Result<ObservedConsumers, PolicyOutcome> {
        let snap = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        self.inst.verify_observer(&snap)?;
        Ok(snap)
    }

    fn plan_coverage(
        &self,
        consumers: &ObservedConsumers,
        targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        (uses, pending): (&[Binding], &[Pending]),
    ) -> Result<CoveragePlan, PolicyOutcome> {
        let mut plan = build_coverage(
            &self.inst,
            consumers,
            targets,
            worker_outputs,
            (uses, pending),
        )?;
        self.extend_plan_with_live_routes(consumers, &mut plan)?;
        Ok(plan)
    }

    fn extend_plan_with_live_routes(
        &self,
        consumers: &ObservedConsumers,
        plan: &mut CoveragePlan,
    ) -> Result<(), PolicyOutcome> {
        let runners = self
            .inst
            .home()
            .read_seat_runners()
            .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
        let mut candidates = BTreeSet::new();
        for seat in runners.keys() {
            candidates.insert(require_canonical_route_seat(seat, "seat runner")?);
        }
        for seat in self.inst.pool().tracked_seats() {
            candidates.insert(require_canonical_route_seat(&seat, "turn pool")?);
        }
        for sid in self.inst.engine().seats().keys() {
            candidates.insert(sid.clone());
        }
        for sid in candidates {
            if !self.seat_is_provably_disjoint(&sid, &runners, consumers, plan) {
                plan.seat_ids.insert(sid);
            }
        }
        Ok(())
    }

    fn seat_is_provably_disjoint(
        &self,
        sid: &SeatId,
        runners: &BTreeMap<String, SeatRunnerEntry>,
        consumers: &ObservedConsumers,
        plan: &CoveragePlan,
    ) -> bool {
        if plan
            .targets
            .iter()
            .any(|t| t.owner_seat.as_ref() == Some(sid))
        {
            return false;
        }
        let Some(rec) = self.inst.engine().seats().get(sid) else {
            return false;
        };
        let Ok(hold_opt) = self.inst.home().read_seat_hold(sid.as_str()) else {
            return false;
        };
        let Ok(state_opt) = super::seat_state::read_seat_state_opt(self.inst.home(), sid.as_str())
        else {
            return false;
        };
        let has_local_state = hold_opt.is_some() || state_opt.is_some();
        let is_active_or_tracked = runners.contains_key(sid.as_str())
            || self.inst.pool().has_live_or_pending(sid.as_str())
            || rec.as_active().is_some()
            || has_local_state;
        if !is_active_or_tracked {
            return true;
        }
        seat_routes_provably_disjoint(
            self.inst.seating(),
            rec.role().as_str(),
            runners.get(sid.as_str()),
            consumers.seat_routes.get(sid.as_str()),
            &plan.protected_witnesses,
        )
    }

    fn collect_reconcile_seats(
        &self,
        consumers: &ObservedConsumers,
        targets: &[TargetSpec],
        seen: &Observed,
    ) -> Result<BTreeSet<SeatId>, PolicyOutcome> {
        let mut seats = BTreeSet::new();
        for b in seen.uses() {
            if let Some(sid) = super::disk::canonical_seat_id(&b.seat) {
                seats.insert(sid);
            }
        }
        for raw in &consumers.extra_route_seats {
            seats.insert(require_canonical_route_seat(raw, "extra route")?);
        }
        if !targets.is_empty() && !self.inst.declarations().is_empty() {
            let plan =
                self.plan_coverage(consumers, targets, &[], (seen.uses(), seen.pending()))?;
            seats.extend(plan.seat_ids);
        }
        Ok(seats)
    }

    fn revalidate_under_seats(
        &self,
        reservations: &Reservations,
        observer: &dyn PolicyObserver,
        pinned: &SeatPinned<'_>,
    ) -> Result<(ObservedConsumers, Observed), PolicyOutcome> {
        self.inst.recheck()?;
        let snap_2 = self.checked_snapshot(observer)?;
        self.inst.recheck()?;
        let seen_2 = observe_store(reservations)?;
        if snap_2.revision != pinned.obs_rev || seen_2.revision() != pinned.store_rev {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("snapshot or reservation revision changed before admission"),
            )));
        }
        let mut plan_2 = self.plan_coverage(
            &snap_2,
            pinned.targets,
            pinned.worker_outputs,
            (seen_2.uses(), seen_2.pending()),
        )?;
        add_subject_seat(pinned.subject, &mut plan_2.seat_ids)?;
        if !plan_2.seat_ids.is_subset(&pinned.plan.seat_ids) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new seat user appeared between snapshot and guard acquisition"),
            )));
        }
        self.inst.recheck()?;
        Ok((snap_2, seen_2))
    }

    fn revalidate_after_shared_acquire(
        &self,
        reservations: &Reservations,
        observer: &dyn PolicyObserver,
        check: &SharedRecheck<'_>,
    ) -> Result<SharedAcquired, PolicyOutcome> {
        self.inst.recheck()?;
        let snap_3 = self.checked_snapshot(observer)?;
        self.inst.recheck()?;
        if snap_3.revision != check.expected_obs_rev {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new user or revision arrived during shared path acquisition"),
            )));
        }
        let seen_post = observe_store(reservations)?;
        let paths = verify_shared_delta(
            check.seen_pre,
            &seen_post,
            check.expected_store_rev,
            &check.req.attempt_id,
            check.reserves,
        )
        .map_err(PolicyOutcome::Deferred)?;
        let grant = extract_attempt_grant(seen_post.uses(), &check.req.attempt_id)?;
        check_acquired_generations(&check.plan.targets, &paths)?;
        let mut plan_3 = self.plan_coverage(
            &snap_3,
            &check.req.targets,
            &check.req.worker_outputs,
            (seen_post.uses(), seen_post.pending()),
        )?;
        add_subject_seat(&check.req.subject, &mut plan_3.seat_ids)?;
        if !plan_3.seat_ids.is_subset(&check.plan.seat_ids) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new seat user appeared under path protection"),
            )));
        }
        check_acquired_generations(&plan_3.targets, &paths)?;
        let (keys_and_witnesses, bound_targets) =
            collect_continuous_keys_and_witnesses(&check.plan.targets, &plan_3.targets);
        let membership = build_assoc_membership(&self.inst, &check.plan.seat_ids, bound_targets)?;
        #[cfg(test)]
        fire(HookPoint::FinalSharedPlan);
        self.inst.recheck()?;
        Ok(SharedAcquired {
            paths,
            grant,
            keys_and_witnesses,
            membership,
        })
    }

    fn revalidate_after_handoff_acquire(
        &self,
        reservations: &Reservations,
        observer: &dyn PolicyObserver,
        check: &HandoffRecheck<'_>,
    ) -> Result<Vec<ReservedPath>, PolicyOutcome> {
        self.inst.recheck()?;
        let snap_3 = self.checked_snapshot(observer)?;
        self.inst.recheck()?;
        if snap_3.revision != check.expected_obs_rev {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new user or revision arrived during handoff acquisition"),
            )));
        }
        for selection in check.selections {
            selection.recheck().map_err(map_acquire_error)?;
        }
        let seen_post = observe_store(reservations)?;
        let paths = verify_handoff_delta(
            check.seen_pre,
            &seen_post,
            check.expected_store_rev,
            &check.req.operation,
            check.reserves,
        )
        .map_err(PolicyOutcome::Deferred)?;
        check_acquired_generations(&check.plan.targets, &paths)?;
        let plan_3 = self.plan_coverage(
            &snap_3,
            &check.req.targets,
            &check.req.worker_outputs,
            (seen_post.uses(), seen_post.pending()),
        )?;
        if !plan_3.seat_ids.is_subset(&check.plan.seat_ids) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new seat user appeared under handoff protection"),
            )));
        }
        if let Some(reason) = first_outstanding(&plan_3) {
            return Err(PolicyOutcome::Deferred(reason));
        }
        #[cfg(test)]
        fire(HookPoint::FinalHandoffPlan);
        self.inst.recheck()?;
        Ok(paths)
    }

    fn verify_all_cleared_for_handoff(
        &self,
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
        for target in &plan.targets {
            self.verify_target_owner_cleared(target)?;
        }
        for seat in guarded_seats {
            let is_ended_owner = plan
                .targets
                .iter()
                .any(|t| t.owner_seat.as_ref() == Some(seat));
            if !is_ended_owner {
                check_seat_cleared_readonly(
                    self.inst.engine(),
                    self.inst.home(),
                    self.inst.pool(),
                    seat,
                    ClearanceMode::UserAttempt,
                )
                .map_err(PolicyOutcome::Deferred)?;
            }
        }
        Ok(())
    }

    fn verify_target_owner_cleared(&self, target: &ResolvedTarget) -> Result<(), PolicyOutcome> {
        if target.owner != DisposableOwner::EndedSeat {
            return Ok(());
        }
        let Some(owner) = target.owner_seat.as_ref() else {
            return Err(PolicyOutcome::Denied(DenyReason::InvalidSeatSpelling(
                target.relative.clone(),
            )));
        };
        check_seat_cleared_readonly(
            self.inst.engine(),
            self.inst.home(),
            self.inst.pool(),
            owner,
            ClearanceMode::EndedSeatOwner,
        )
        .map_err(PolicyOutcome::Deferred)
    }

    fn select_existing_candidates(
        &self,
        targets: &[ResolvedTarget],
        operation: &str,
    ) -> Result<Vec<RetireSelection>, PolicyOutcome> {
        let state_power = self
            .inst
            .home()
            .state_files()
            .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
        let mut selections = Vec::with_capacity(targets.len());
        for target in targets {
            let scope = RetireScope::new(
                &target.out_power,
                &state_power,
                RetireTarget {
                    instance: self.inst.instance().to_owned(),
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

    const fn reconcile_ctx<'r>(
        &'r self,
        consumers: &'r ObservedConsumers,
        guarded_seats: &'r BTreeSet<SeatId>,
        enrollment_digest: &'r str,
    ) -> ReconcileCtx<'r> {
        ReconcileCtx {
            inst: &self.inst,
            consumers,
            guarded_seats,
            enrollment_digest,
        }
    }
}

struct SharedAcquired {
    paths: Vec<ReservedPath>,
    grant: String,
    keys_and_witnesses: PathKeysAndWitnesses,
    membership: AssocMembership,
}

struct SharedPrep {
    plan: CoveragePlan,
    snap: ObservedConsumers,
    seen: Observed,
    seat_guards: OrderedSeatGuards,
}

struct HandoffPrep {
    plan: CoveragePlan,
    snap: ObservedConsumers,
    seen: Observed,
    selections: Vec<RetireSelection>,
    seat_guards: OrderedSeatGuards,
}

struct SeatPinned<'a> {
    plan: &'a CoveragePlan,
    targets: &'a [TargetSpec],
    worker_outputs: &'a [WorkerOutput],
    subject: &'a Subject,
    obs_rev: u64,
    store_rev: u64,
}

struct SharedRecheck<'a> {
    plan: &'a CoveragePlan,
    req: &'a SharedUseRequest,
    seen_pre: &'a Observed,
    expected_store_rev: u64,
    reserves: &'a [Reserve],
    expected_obs_rev: u64,
}

struct HandoffRecheck<'a> {
    plan: &'a CoveragePlan,
    req: &'a HandoffRequest,
    seen_pre: &'a Observed,
    expected_store_rev: u64,
    reserves: &'a [Reserve],
    selections: &'a [RetireSelection],
    expected_obs_rev: u64,
}
