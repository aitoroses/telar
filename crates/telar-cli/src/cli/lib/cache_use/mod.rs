mod clearance;
mod coverage;
mod guard;
mod reconcile;
mod types;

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
mod recovery_test;

use self::clearance::{ClearanceMode, check_seat_cleared_readonly};
use self::coverage::{
    CoverageCtx, CoveragePlan, ResolvedTarget, UserStatus, build_coverage, check_route_union_paths,
    subject_label,
};
use self::guard::{ActivePathToken, OrderedSeatGuards, verify_handoff_delta, verify_shared_delta};
use self::reconcile::{
    ReconcileCtx, check_route_union, generation_key, map_retire_defer,
    reconcile_attempts_under_guards, remaining_blocking_reason, resolve_explicit_pending,
};
use self::types::PolicyOutcome;
pub(super) use self::types::{
    AttemptEvidence, BaselineStatus, Confinement, DeferReason, DenyReason, ExitProof,
    HandoffAction, HandoffRequest, Mediation, ObservedConsumers, PendingResolution, PolicyDecision,
    PolicyObserver, PublisherParticipation, SharedUseRequest, Subject, TargetSpec, WorkerOutput,
};
#[cfg(test)]
use self::types::{
    PendingStart, PluginAccess, PublisherEntry, RetainedDescriptor, StaticObserver, SurvivingChild,
    TerminalHold, WeakExitSignal,
};
use super::config::{SeatingConfig, SharedCacheConfig};
use super::disposable_caches::{DisposableCache, DisposableOwner};
use super::home::InstallationHome;
use super::turn_pool::TurnPool;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::Engine;
use telar_core::protocol::RosterSpec;
use telar_core::seat::SeatId;
use telar_core::world::ManualClock;
use telar_powers::files::{
    Anchor, Attempt, Binding, CacheUse, Handoff, Observed, Outcome, Pending, Reservations, Reserve,
    ReservedPath, RetireError, RetireScope, RetireSelection, RetireTarget,
};
use telar_std::host::WorldRoots;
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug)]
pub(super) struct SharedUsePermit {
    guard: CacheUse,
    _path_token: ActivePathToken,
    paths: Vec<ReservedPath>,
    path_keys: BTreeMap<String, String>,
}

impl SharedUsePermit {
    pub(super) fn associate(&self, evidence: &AttemptEvidence) -> Result<(), DeferReason> {
        let encoded = evidence.encode()?;
        self.guard.associate(&encoded).map_err(map_retire_defer)
    }

    pub(super) fn evidence_for(&self, req: &SharedUseRequest) -> AttemptEvidence {
        AttemptEvidence::for_request(req, &self.path_keys, &self.paths)
    }

    pub(super) fn finish(self, reservations: &Reservations) -> Result<(), DeferReason> {
        let Self {
            guard, _path_token, ..
        } = self;
        let seen = reservations.observe().map_err(map_retire_defer)?;
        guard.finish(&seen).map_err(map_retire_defer)
    }

    pub(super) fn paths(&self) -> &[ReservedPath] {
        &self.paths
    }
}

#[derive(Debug)]
pub(super) struct ExclusiveScope {
    operation: String,
    selections: Vec<RetireSelection>,
    paths: Vec<ReservedPath>,
}

impl ExclusiveScope {
    pub(super) fn operation(&self) -> &str {
        &self.operation
    }

    pub(super) fn selections(&self) -> &[RetireSelection] {
        &self.selections
    }

    pub(super) fn paths(&self) -> &[ReservedPath] {
        &self.paths
    }
}

pub(super) struct CachePolicy<'a> {
    pub instance: &'a str,
    pub roster: &'a RosterSpec,
    pub seating: &'a SeatingConfig,
    pub shared_caches: &'a BTreeMap<String, SharedCacheConfig>,
    pub declarations: &'a [DisposableCache],
    pub roots: &'a WorldRoots,
    pub engine: &'a Engine<SqliteTrailStore, ManualClock>,
    pub home: &'a InstallationHome,
    pub pool: &'a TurnPool,
    pub reservations: Option<&'a Reservations>,
}

impl CachePolicy<'_> {
    pub(super) fn enroll(
        &self,
        initial_targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &dyn PolicyObserver,
    ) -> PolicyDecision<(Reservations, Anchor)> {
        if self.declarations.is_empty() && self.reservations.is_none() {
            return PolicyDecision::EmptyPass;
        }
        let consumers = match observer.snapshot() {
            Ok(c) => c,
            Err(r) => return PolicyDecision::Deferred(r),
        };
        if let Err(reason) = require_clean_baseline(&consumers) {
            return PolicyDecision::Denied(reason);
        }
        let plan = match self.plan_coverage(&consumers, initial_targets, worker_outputs, (&[], &[]))
        {
            Ok(p) => p,
            Err(outcome) => return outcome.into(),
        };
        if let Some(reason) = first_outstanding(&plan) {
            return PolicyDecision::Deferred(reason);
        }
        self.persist_enrollment(&plan)
    }

    fn persist_enrollment(&self, plan: &CoveragePlan) -> PolicyDecision<(Reservations, Anchor)> {
        let state_power = match self.home.state_files() {
            Ok(p) => p,
            Err(e) => return PolicyDecision::Deferred(DeferReason::Io(e)),
        };
        let (reservations, anchor) = match Reservations::enroll(&state_power, self.instance) {
            Ok(pair) => pair,
            Err(err) => return map_enroll_error(err),
        };
        let reserves: Vec<Reserve> = plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        if let Err(err) = reservations.extend(&reserves) {
            return map_enroll_error(err);
        }
        PolicyDecision::Admitted((reservations, anchor))
    }

    pub(super) fn reopen(
        home: &InstallationHome,
        anchor: &Anchor,
    ) -> Result<Reservations, DeferReason> {
        let state_power = home.state_files().map_err(DeferReason::Io)?;
        Reservations::reopen(&state_power, anchor).map_err(map_retire_defer)
    }

    pub(super) fn check_empty_transition(&self) -> PolicyDecision<()> {
        let Some(reservations) = self.reservations else {
            return PolicyDecision::EmptyPass;
        };
        if !self.declarations.is_empty() {
            return PolicyDecision::Admitted(());
        }
        let seen = match reservations.observe() {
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
        let consumers = match observer.snapshot() {
            Ok(c) => c,
            Err(r) => return PolicyDecision::Deferred(r),
        };
        let (uses, pending) = match self.reservations {
            Some(res) => match res.observe() {
                Ok(seen) => (seen.uses().to_vec(), seen.pending().to_vec()),
                Err(err) => return PolicyDecision::Deferred(map_retire_defer(err)),
            },
            None => (Vec::new(), Vec::new()),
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
        if self.declarations.is_empty() && self.reservations.is_none() {
            return PolicyDecision::EmptyPass;
        }
        let Some(reservations) = self.reservations else {
            return PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(String::from(
                "reservations store is not enrolled",
            )));
        };
        match self.execute_reconcile(reservations, targets, observer) {
            Ok(seen) => PolicyDecision::Admitted(seen),
            Err(outcome) => outcome.into(),
        }
    }

    fn execute_reconcile(
        &self,
        reservations: &Reservations,
        targets: &[TargetSpec],
        observer: &dyn PolicyObserver,
    ) -> Result<Observed, PolicyOutcome> {
        let consumers_1 = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        let seen_1 = observe_store(reservations)?;
        let seats = self.collect_reconcile_seats(&consumers_1, targets, &seen_1)?;
        let seat_guards = OrderedSeatGuards::try_acquire(&self.home.state_dir, &seats)?;
        let consumers_2 = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        let seen_2 = observe_store(reservations)?;
        if consumers_2.revision != consumers_1.revision || seen_2.revision() != seen_1.revision() {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("state changed while acquiring seat guards"),
            )));
        }
        let rctx = self.reconcile_ctx(&consumers_2, seat_guards.seats());
        let after_uses = reconcile_attempts_under_guards(reservations, &rctx, seen_2)
            .map_err(PolicyOutcome::Deferred)?;
        let after_pending =
            resolve_explicit_pending(reservations, &consumers_2.pending_resolutions, after_uses)
                .map_err(PolicyOutcome::Deferred)?;
        drop(seat_guards);
        Ok(after_pending)
    }

    pub(super) fn try_shared_use(
        &self,
        req: &SharedUseRequest,
        observer: &dyn PolicyObserver,
    ) -> PolicyDecision<SharedUsePermit> {
        if let Some(early) = self.check_dormant_or_empty() {
            return early;
        }
        let Some(reservations) = self.reservations else {
            return PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(String::from(
                "reservations store is not enrolled",
            )));
        };
        match self.execute_shared_use(reservations, req, observer) {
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
        let Some(reservations) = self.reservations else {
            return PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(String::from(
                "reservations store is not enrolled",
            )));
        };
        match self.execute_exclusive_handoff(reservations, req, observer, body) {
            Ok(out) => PolicyDecision::Admitted(out),
            Err(outcome) => outcome.into(),
        }
    }

    fn check_dormant_or_empty<T>(&self) -> Option<PolicyDecision<T>> {
        if self.declarations.is_empty() && self.reservations.is_none() {
            return Some(PolicyDecision::EmptyPass);
        }
        if self.declarations.is_empty() {
            return Some(match self.check_empty_transition() {
                PolicyDecision::EmptyPass | PolicyDecision::Admitted(()) => {
                    PolicyDecision::EmptyPass
                }
                PolicyDecision::Deferred(r) => PolicyDecision::Deferred(r),
                PolicyDecision::Denied(r) => PolicyDecision::Denied(r),
            });
        }
        None
    }

    fn execute_shared_use(
        &self,
        reservations: &Reservations,
        req: &SharedUseRequest,
        observer: &dyn PolicyObserver,
    ) -> Result<SharedUsePermit, PolicyOutcome> {
        let prep = self.prepare_shared_under_seats(reservations, req, observer)?;
        let rctx = self.reconcile_ctx(&prep.snap, prep.seat_guards.seats());
        let _reconciled = reconcile_attempts_under_guards(reservations, &rctx, prep.seen)
            .map_err(PolicyOutcome::Deferred)?;
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        reservations.extend(&reserves).map_err(map_acquire_error)?;
        let seen_pre = observe_store(reservations)?;
        let attempt = Attempt {
            seat: subject_label(&req.subject),
            purpose: req.purpose.clone(),
            id: req.attempt_id.clone(),
        };
        let guard = reservations
            .try_use(&reserves, &attempt)
            .map_err(map_acquire_error)?;
        let path_token = ActivePathToken::enter();
        let check = SharedRecheck {
            plan: &prep.plan,
            req,
            seen_pre: &seen_pre,
            reserves: &reserves,
            expected_obs_rev: prep.snap.revision,
        };
        match self.revalidate_after_shared_acquire(reservations, observer, &check) {
            Ok(paths) => {
                let path_keys = collect_path_keys(&prep.plan.targets);
                drop(prep.seat_guards);
                Ok(SharedUsePermit {
                    guard,
                    _path_token: path_token,
                    paths,
                    path_keys,
                })
            }
            Err(outcome) => {
                unwind_shared(reservations, guard, path_token);
                drop(prep.seat_guards);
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
        let snap_1 = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        let seen_1 = observe_store(reservations)?;
        let mut plan_1 = self.plan_coverage(
            &snap_1,
            &req.targets,
            &req.worker_outputs,
            (seen_1.uses(), seen_1.pending()),
        )?;
        add_subject_seat(&req.subject, &mut plan_1.seat_ids)?;
        check_shared_preconditions(&plan_1, req, seen_1.uses())?;
        let seat_guards = OrderedSeatGuards::try_acquire(&self.home.state_dir, &plan_1.seat_ids)?;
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
        reservations: &Reservations,
        req: &HandoffRequest,
        observer: &dyn PolicyObserver,
        body: impl FnOnce(&ExclusiveScope) -> (HandoffAction, T),
    ) -> Result<T, PolicyOutcome> {
        let prep = self.prepare_handoff_under_seats(reservations, req, observer)?;
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        reservations.extend(&reserves).map_err(map_acquire_error)?;
        let seen_pre = observe_store(reservations)?;
        let handoff = reservations
            .try_handoff(&reserves, &req.operation)
            .map_err(map_acquire_error)?;
        let path_token = ActivePathToken::enter();
        let check = HandoffRecheck {
            plan: &prep.plan,
            req,
            seen_pre: &seen_pre,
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
        let scope = ExclusiveScope {
            operation: req.operation.clone(),
            selections: prep.selections,
            paths,
        };
        let (action, result) = body(&scope);
        drop(scope);
        let finish = finish_handoff(reservations, handoff, path_token, action);
        drop(prep.seat_guards);
        finish.map(|()| result).map_err(PolicyOutcome::Deferred)
    }

    fn prepare_handoff_under_seats(
        &self,
        reservations: &Reservations,
        req: &HandoffRequest,
        observer: &dyn PolicyObserver,
    ) -> Result<HandoffPrep, PolicyOutcome> {
        let snap_1 = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        let seen_1 = observe_store(reservations)?;
        let plan_1 = self.plan_coverage(
            &snap_1,
            &req.targets,
            &req.worker_outputs,
            (seen_1.uses(), seen_1.pending()),
        )?;
        let seat_guards = OrderedSeatGuards::try_acquire(&self.home.state_dir, &plan_1.seat_ids)?;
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
        let rctx = self.reconcile_ctx(&snap_2, seat_guards.seats());
        let seen_rec = reconcile_attempts_under_guards(reservations, &rctx, seen_2)
            .map_err(PolicyOutcome::Deferred)?;
        let seen_rec =
            resolve_explicit_pending(reservations, &snap_2.pending_resolutions, seen_rec)
                .map_err(PolicyOutcome::Deferred)?;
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
        Ok(HandoffPrep {
            plan: plan_2,
            snap: snap_2,
            selections,
            seat_guards,
        })
    }

    fn plan_coverage(
        &self,
        consumers: &ObservedConsumers,
        targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        (uses, pending): (&[Binding], &[Pending]),
    ) -> Result<CoveragePlan, PolicyOutcome> {
        let ctx = CoverageCtx {
            roster: self.roster,
            seating: self.seating,
            shared_caches: self.shared_caches,
            declarations: self.declarations,
            roots: self.roots,
            home: self.home,
            consumers,
        };
        let mut plan = build_coverage(&ctx, targets, worker_outputs, uses, pending)?;
        self.extend_plan_with_live_routes(&mut plan)?;
        Ok(plan)
    }

    fn extend_plan_with_live_routes(&self, plan: &mut CoveragePlan) -> Result<(), PolicyOutcome> {
        let has_shared = plan
            .targets
            .iter()
            .any(|t| t.owner == DisposableOwner::Shared);
        if !has_shared {
            return Ok(());
        }
        let runners = self
            .home
            .read_seat_runners()
            .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
        for seat in runners.keys() {
            if let Some(sid) = super::disk::canonical_seat_id(seat) {
                plan.seat_ids.insert(sid);
            }
        }
        for seat in self.pool.tracked_seats() {
            if let Some(sid) = super::disk::canonical_seat_id(&seat) {
                plan.seat_ids.insert(sid);
            }
        }
        Ok(())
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
            if let Some(sid) = super::disk::canonical_seat_id(raw) {
                seats.insert(sid);
            }
        }
        if !targets.is_empty() && !self.declarations.is_empty() {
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
        let snap_2 = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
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
        Ok((snap_2, seen_2))
    }

    fn revalidate_after_shared_acquire(
        &self,
        reservations: &Reservations,
        observer: &dyn PolicyObserver,
        check: &SharedRecheck<'_>,
    ) -> Result<Vec<ReservedPath>, PolicyOutcome> {
        let snap_3 = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        if snap_3.revision != check.expected_obs_rev {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new user or revision arrived during shared path acquisition"),
            )));
        }
        let seen_post = observe_store(reservations)?;
        let paths = verify_shared_delta(
            check.seen_pre,
            &seen_post,
            &check.req.attempt_id,
            check.reserves,
        )
        .map_err(PolicyOutcome::Deferred)?;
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
        Ok(paths)
    }

    fn revalidate_after_handoff_acquire(
        &self,
        reservations: &Reservations,
        observer: &dyn PolicyObserver,
        check: &HandoffRecheck<'_>,
    ) -> Result<Vec<ReservedPath>, PolicyOutcome> {
        let snap_3 = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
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
                    self.engine,
                    self.home,
                    self.pool,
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
            self.engine,
            self.home,
            self.pool,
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
            .home
            .state_files()
            .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
        let mut selections = Vec::with_capacity(targets.len());
        for target in targets {
            let scope = RetireScope::new(
                &target.out_power,
                &state_power,
                RetireTarget {
                    instance: self.instance.to_owned(),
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
    ) -> ReconcileCtx<'r> {
        ReconcileCtx {
            engine: self.engine,
            home: self.home,
            pool: self.pool,
            consumers,
            guarded_seats,
        }
    }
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
    reserves: &'a [Reserve],
    expected_obs_rev: u64,
}

struct HandoffRecheck<'a> {
    plan: &'a CoveragePlan,
    req: &'a HandoffRequest,
    seen_pre: &'a Observed,
    reserves: &'a [Reserve],
    selections: &'a [RetireSelection],
    expected_obs_rev: u64,
}

fn collect_path_keys(targets: &[ResolvedTarget]) -> BTreeMap<String, String> {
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

fn require_clean_baseline(consumers: &ObservedConsumers) -> Result<(), DenyReason> {
    match &consumers.baseline {
        Some(BaselineStatus::ProvenClean) => Ok(()),
        Some(BaselineStatus::Unknown(why)) => Err(DenyReason::UnknownBaseline(why.clone())),
        None => Err(DenyReason::UnknownBaseline(String::from(
            "pre-enrollment baseline is unknown",
        ))),
    }
}

fn observe_store(reservations: &Reservations) -> Result<Observed, PolicyOutcome> {
    reservations
        .observe()
        .map_err(|e| PolicyOutcome::Deferred(map_retire_defer(e)))
}

fn check_shared_preconditions(
    plan: &CoveragePlan,
    req: &SharedUseRequest,
    all_uses: &[Binding],
) -> Result<(), PolicyOutcome> {
    if let Some(op) = plan.overlapping_pending.first() {
        return Err(PolicyOutcome::Deferred(DeferReason::PendingHandoff(
            op.operation.clone(),
        )));
    }
    let target_paths = check_route_union_paths(&plan.targets);
    check_route_union(&req.subject, &target_paths, all_uses)
}

fn check_acquired_generations(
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

fn add_subject_seat(subject: &Subject, seats: &mut BTreeSet<SeatId>) -> Result<(), PolicyOutcome> {
    match subject {
        Subject::Seat(raw) => {
            let sid = super::disk::canonical_seat_id(raw).ok_or_else(|| {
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

fn first_outstanding(plan: &CoveragePlan) -> Option<DeferReason> {
    plan.consumers.iter().find_map(|c| match &c.status {
        UserStatus::PotentialGated => None,
        UserStatus::Outstanding(reason) => Some(reason.clone()),
    })
}

fn unwind_shared(reservations: &Reservations, guard: CacheUse, token: ActivePathToken) {
    if let Ok(seen) = reservations.observe() {
        drop(guard.finish(&seen));
    }
    drop(token);
}

fn unwind_handoff(reservations: &Reservations, handoff: Handoff, token: ActivePathToken) {
    if let Ok(seen) = reservations.observe() {
        drop(handoff.resolve(&seen, Outcome::Aborted));
    }
    drop(token);
}

fn finish_handoff(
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

fn map_enroll_error<T>(err: RetireError) -> PolicyDecision<T> {
    match err {
        RetireError::Invalid(msg) | RetireError::Rejected(msg) => {
            PolicyDecision::Denied(DenyReason::RetireRejected(msg.to_owned()))
        }
        other @ (RetireError::Deferred(_) | RetireError::Conflict(_) | RetireError::Io(_)) => {
            PolicyDecision::Deferred(map_retire_defer(other))
        }
    }
}

fn map_acquire_error(err: RetireError) -> PolicyOutcome {
    match err {
        RetireError::Invalid(msg) | RetireError::Rejected(msg) => {
            PolicyOutcome::Denied(DenyReason::RetireRejected(msg.to_owned()))
        }
        other @ (RetireError::Deferred(_) | RetireError::Conflict(_) | RetireError::Io(_)) => {
            PolicyOutcome::Deferred(map_retire_defer(other))
        }
    }
}
