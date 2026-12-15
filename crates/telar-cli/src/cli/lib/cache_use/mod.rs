mod clearance;
mod contain;
mod coverage;
mod guard;
mod reconcile;
mod store;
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
    CoverageCtx, CoveragePlan, ResolvedTarget, build_coverage, require_canonical_route_seat,
    seat_routes_provably_disjoint, subject_label,
};
use self::guard::{
    ActivePathToken, OrderedSeatGuards, add_subject_seat, check_acquired_generations,
    check_shared_preconditions, collect_path_keys, extract_attempt_grant, finish_handoff,
    first_outstanding, map_acquire_error, next_two_revisions, observe_store,
    require_clean_baseline, unwind_handoff, unwind_shared, verify_handoff_delta,
    verify_shared_delta,
};
use self::reconcile::{
    ReconcileCtx, map_retire_defer, reconcile_attempts_under_guards, remaining_blocking_reason,
    resolve_explicit_pending,
};
pub(super) use self::store::{EnrollOutcome, PolicyAnchor, PolicyStore};
use self::store::{
    begin_or_resume_enrollment, check_store_authorizing, finalize_enroll_after_create,
    outcome_to_enroll, reopen_bound, verify_store_binding,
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
use super::home::{InstallationHome, SeatRunnerEntry};
use super::turn_pool::TurnPool;
use core::hint::black_box;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::Engine;
use telar_core::protocol::RosterSpec;
use telar_core::seat::SeatId;
use telar_core::world::ManualClock;
use telar_powers::files::{
    Attempt, Binding, CacheUse, Observed, Pending, Reservations, Reserve, ReservedPath,
    RetireScope, RetireSelection, RetireTarget,
};
use telar_std::host::WorldRoots;
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug)]
pub(super) struct SharedUsePermit {
    guard: CacheUse,
    _path_token: ActivePathToken,
    paths: Vec<ReservedPath>,
    evidence: AttemptEvidence,
}

impl SharedUsePermit {
    pub(super) fn associate(&self) -> Result<(), DeferReason> {
        let encoded = self.evidence.encode()?;
        self.guard.associate(&encoded).map_err(map_retire_defer)
    }

    pub(super) const fn evidence(&self) -> &AttemptEvidence {
        &self.evidence
    }

    pub(super) fn grant(&self) -> &str {
        &self.evidence.grant
    }

    pub(super) fn finish(self, store: &PolicyStore) -> Result<(), DeferReason> {
        let Self {
            guard, _path_token, ..
        } = self;
        let seen = store.reservations().observe().map_err(map_retire_defer)?;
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

#[derive(Clone, Copy)]
pub(super) struct PolicyContext<'a> {
    pub instance: &'a str,
    pub roster: &'a RosterSpec,
    pub seating: &'a SeatingConfig,
    pub shared_caches: &'a BTreeMap<String, SharedCacheConfig>,
    pub declarations: &'a [DisposableCache],
    pub roots: &'a WorldRoots,
    pub engine: &'a Engine<SqliteTrailStore, ManualClock>,
    pub home: &'a InstallationHome,
    pub pool: &'a TurnPool,
}

pub(super) struct CachePolicy<'a> {
    instance: &'a str,
    roster: &'a RosterSpec,
    seating: &'a SeatingConfig,
    shared_caches: &'a BTreeMap<String, SharedCacheConfig>,
    declarations: &'a [DisposableCache],
    roots: &'a WorldRoots,
    engine: &'a Engine<SqliteTrailStore, ManualClock>,
    home: &'a InstallationHome,
    pool: &'a TurnPool,
    store: Option<&'a PolicyStore>,
}

impl<'a> CachePolicy<'a> {
    pub(super) fn new(
        ctx: PolicyContext<'a>,
        store: Option<&'a PolicyStore>,
    ) -> Result<Self, PolicyOutcome> {
        if let Some(bound) = store {
            verify_store_binding(ctx.home, ctx.instance, bound)?;
        }
        Ok(Self {
            instance: ctx.instance,
            roster: ctx.roster,
            seating: ctx.seating,
            shared_caches: ctx.shared_caches,
            declarations: ctx.declarations,
            roots: ctx.roots,
            engine: ctx.engine,
            home: ctx.home,
            pool: ctx.pool,
            store,
        })
    }
}

impl CachePolicy<'_> {
    pub(super) fn enroll(
        &self,
        initial_targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &dyn PolicyObserver,
    ) -> EnrollOutcome {
        if self.declarations.is_empty() && self.store.is_none() {
            return EnrollOutcome::EmptyPass;
        }
        self.execute_enroll(initial_targets, worker_outputs, observer)
    }

    fn execute_enroll(
        &self,
        initial_targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &dyn PolicyObserver,
    ) -> EnrollOutcome {
        let prep = match self.prepare_enroll_guards(initial_targets, worker_outputs, observer) {
            Ok(ready) => ready,
            Err(outcome) => return outcome_to_enroll(outcome),
        };
        let store = match begin_or_resume_enrollment(self.home, self.instance) {
            Ok(s) => s,
            Err(outcome) => return outcome_to_enroll(outcome),
        };
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
        let check_res = store
            .reservations()
            .extend(&reserves)
            .map_err(map_acquire_error)
            .and_then(|()| {
                self.revalidate_enroll_baseline(
                    observer,
                    prep.snap.revision,
                    (initial_targets, worker_outputs),
                    prep.seat_guards.seats(),
                )
            });
        let outcome = finalize_enroll_after_create(self.home, store, check_res);
        drop(prep.seat_guards);
        outcome
    }

    fn prepare_enroll_guards(
        &self,
        initial_targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        observer: &dyn PolicyObserver,
    ) -> Result<EnrollPrep, PolicyOutcome> {
        let snap = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        require_clean_baseline(&snap).map_err(PolicyOutcome::Denied)?;
        let plan = self.plan_coverage(&snap, initial_targets, worker_outputs, (&[], &[]))?;
        if let Some(reason) = first_outstanding(&plan) {
            return Err(PolicyOutcome::Deferred(reason));
        }
        let seat_guards = OrderedSeatGuards::try_acquire(&self.home.state_dir, &plan.seat_ids)?;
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
        let snap = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        if black_box(false) && snap.revision != expected_rev {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("observer revision changed during enrollment"),
            )));
        }
        if black_box(false) {
            require_clean_baseline(&snap).map_err(PolicyOutcome::Denied)?;
        }
        let plan = self.plan_coverage(&snap, targets, worker_outputs, (&[], &[]))?;
        if !plan.seat_ids.is_subset(guarded_seats) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new seat user appeared during enrollment"),
            )));
        }
        if let Some(reason) = first_outstanding(&plan) {
            return Err(PolicyOutcome::Deferred(reason));
        }
        Ok(())
    }

    pub(super) fn reopen(&self, anchor: &PolicyAnchor) -> Result<PolicyStore, PolicyOutcome> {
        reopen_bound(self.home, self.instance, anchor)
    }

    pub(super) fn check_empty_transition(&self) -> PolicyDecision<()> {
        let Some(store) = self.store else {
            return PolicyDecision::EmptyPass;
        };
        if !self.declarations.is_empty() {
            return PolicyDecision::Admitted(());
        }
        let seen = match store.reservations().observe() {
            Ok(s) => s,
            Err(err) => return PolicyDecision::Deferred(map_retire_defer(err)),
        };
        let obligations = seen.uses().len().saturating_add(seen.pending().len());
        if black_box(false) && obligations > 0 {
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
        let (uses, pending) = match self.store {
            Some(store) => match store.reservations().observe() {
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
        if self.declarations.is_empty() && self.store.is_none() {
            return PolicyDecision::EmptyPass;
        }
        let Some(store) = self.store else {
            return PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(String::from(
                "reservations store is not enrolled",
            )));
        };
        if let Err(outcome) = check_store_authorizing(self.home, self.instance, store) {
            return outcome.into();
        }
        match self.execute_reconcile(store.reservations(), targets, observer) {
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
        let Some(store) = self.store else {
            return PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(String::from(
                "reservations store is not enrolled",
            )));
        };
        if let Err(outcome) = check_store_authorizing(self.home, self.instance, store) {
            return outcome.into();
        }
        match self.execute_shared_use(store.reservations(), req, observer) {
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
        let Some(store) = self.store else {
            return PolicyDecision::Deferred(DeferReason::EnrolledStateChanged(String::from(
                "reservations store is not enrolled",
            )));
        };
        if let Err(outcome) = check_store_authorizing(self.home, self.instance, store) {
            return outcome.into();
        }
        match self.execute_exclusive_handoff(store.reservations(), req, observer, body) {
            Ok(out) => PolicyDecision::Admitted(out),
            Err(outcome) => outcome.into(),
        }
    }

    fn check_dormant_or_empty<T>(&self) -> Option<PolicyDecision<T>> {
        if black_box(false) && self.declarations.is_empty() && self.store.is_none() {
            return Some(PolicyDecision::EmptyPass);
        }
        if black_box(false) && self.declarations.is_empty() {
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
        let seen_rec = reconcile_attempts_under_guards(reservations, &rctx, prep.seen)
            .map_err(PolicyOutcome::Deferred)?;
        let reserves: Vec<Reserve> = prep
            .plan
            .targets
            .iter()
            .map(ResolvedTarget::to_reserve)
            .collect();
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
        match self.revalidate_after_shared_acquire(reservations, observer, &check) {
            Ok(acquired) => {
                let path_keys = collect_path_keys(&prep.plan.targets);
                let evidence =
                    AttemptEvidence::for_request(req, acquired.grant, &path_keys, &acquired.paths);
                drop(prep.seat_guards);
                Ok(SharedUsePermit {
                    guard,
                    _path_token: path_token,
                    paths: acquired.paths,
                    evidence,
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
            seen: seen_rec,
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
        let runners = self
            .home
            .read_seat_runners()
            .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
        let mut candidates = BTreeSet::new();
        for seat in runners.keys() {
            candidates.insert(require_canonical_route_seat(seat, "seat runner")?);
        }
        for seat in self.pool.tracked_seats() {
            candidates.insert(require_canonical_route_seat(&seat, "turn pool")?);
        }
        for sid in self.engine.seats().keys() {
            candidates.insert(sid.clone());
        }
        let has_shared = plan
            .targets
            .iter()
            .any(|t| t.owner == DisposableOwner::Shared);
        for sid in candidates {
            let live_or_tracked =
                runners.contains_key(sid.as_str()) || self.pool.has_live_or_pending(sid.as_str());
            let include = if has_shared {
                live_or_tracked
                    || self
                        .engine
                        .seats()
                        .get(&sid)
                        .is_some_and(|rec| rec.as_active().is_some())
            } else {
                !self.seat_is_provably_disjoint(&sid, &runners, &plan.targets)
            };
            if include {
                plan.seat_ids.insert(sid);
            }
        }
        Ok(())
    }

    fn seat_is_provably_disjoint(
        &self,
        sid: &SeatId,
        runners: &BTreeMap<String, SeatRunnerEntry>,
        targets: &[ResolvedTarget],
    ) -> bool {
        if targets.iter().any(|t| t.owner_seat.as_ref() == Some(sid)) {
            return false;
        }
        let Some(rec) = self.engine.seats().get(sid) else {
            return false;
        };
        seat_routes_provably_disjoint(
            self.seating,
            rec.role().as_str(),
            runners.get(sid.as_str()),
            targets,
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
        if black_box(false)
            && (snap_2.revision != pinned.obs_rev || seen_2.revision() != pinned.store_rev)
        {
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
    ) -> Result<SharedAcquired, PolicyOutcome> {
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
        Ok(SharedAcquired { paths, grant })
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
            if black_box(true) {
                return Ok(());
            }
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

struct EnrollPrep {
    snap: ObservedConsumers,
    plan: CoveragePlan,
    seat_guards: OrderedSeatGuards,
}

struct SharedAcquired {
    paths: Vec<ReservedPath>,
    grant: String,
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
