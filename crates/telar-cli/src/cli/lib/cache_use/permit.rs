use super::super::home::SeatRunnerEntry;
use super::capability::CheckedInstallation;
use super::coverage::require_canonical_route_seat;
use super::guard::{ActivePathToken, BoundTarget, observe_store, unwind_shared};
use super::physical::{merge_continuous_witness, witness_target};
use super::reconcile::map_retire_defer;
use super::{AttemptEvidence, DeferReason, PolicyOutcome};
use core::fmt;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::seat::SeatId;
use telar_powers::files::{CacheUse, Reservations, ReservedPath, RetireSelection};

type RunnerSnapshot = (Option<SeatRunnerEntry>, bool);

pub(super) struct AssocMembership {
    pub guarded_seats: BTreeSet<SeatId>,
    pub disjoint_runners: BTreeMap<SeatId, RunnerSnapshot>,
    pub targets: Vec<BoundTarget>,
}

pub(super) fn build_assoc_membership(
    inst: &CheckedInstallation<'_>,
    guarded_seats: &BTreeSet<SeatId>,
    targets: Vec<BoundTarget>,
) -> Result<AssocMembership, PolicyOutcome> {
    let runners = inst
        .home()
        .read_seat_runners()
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
    let mut candidates = BTreeSet::new();
    for seat in runners.keys() {
        candidates.insert(require_canonical_route_seat(seat, "seat runner")?);
    }
    for seat in inst.pool().tracked_seats() {
        candidates.insert(require_canonical_route_seat(&seat, "turn pool")?);
    }
    for sid in inst.engine().seats().keys() {
        candidates.insert(sid.clone());
    }
    let mut disjoint_runners = BTreeMap::new();
    for sid in candidates {
        if !guarded_seats.contains(&sid) {
            disjoint_runners.insert(
                sid.clone(),
                (
                    runners.get(sid.as_str()).cloned(),
                    inst.pool().has_live_or_pending(sid.as_str()),
                ),
            );
        }
    }
    Ok(AssocMembership {
        guarded_seats: guarded_seats.clone(),
        disjoint_runners,
        targets,
    })
}

pub(in super::super) struct ReservedUsePermit<'a> {
    inst: CheckedInstallation<'a>,
    reservations: Reservations,
    guard: CacheUse,
    path_token: ActivePathToken,
    paths: Vec<ReservedPath>,
    evidence: AttemptEvidence,
    membership: AssocMembership,
}

impl fmt::Debug for ReservedUsePermit<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReservedUsePermit")
            .field("paths", &self.paths)
            .field("evidence", &self.evidence)
            .finish_non_exhaustive()
    }
}

impl<'a> ReservedUsePermit<'a> {
    pub(super) fn new(
        inst: CheckedInstallation<'a>,
        (reservations, guard, path_token): (Reservations, CacheUse, ActivePathToken),
        (paths, evidence): (Vec<ReservedPath>, AttemptEvidence),
        membership: AssocMembership,
    ) -> Self {
        Self {
            inst,
            reservations,
            guard,
            path_token,
            paths,
            evidence,
            membership,
        }
    }

    pub(in super::super) fn associate(self) -> Result<AssociatedUsePermit, PolicyOutcome> {
        let Self {
            inst,
            reservations,
            guard,
            path_token,
            paths,
            mut evidence,
            membership,
        } = self;
        let check =
            verify_before_associate(&inst, &reservations, &paths, &mut evidence, &membership);
        if let Err(outcome) = check {
            unwind_shared(&reservations, guard, path_token);
            return Err(outcome);
        }
        let encoded = match evidence.encode() {
            Ok(text) => text,
            Err(reason) => {
                unwind_shared(&reservations, guard, path_token);
                return Err(PolicyOutcome::Deferred(reason));
            }
        };
        if let Err(outcome) = inst.recheck() {
            unwind_shared(&reservations, guard, path_token);
            return Err(outcome);
        }
        guard
            .associate(&encoded)
            .map_err(|e| PolicyOutcome::Deferred(map_retire_defer(e)))?;
        Ok(AssociatedUsePermit {
            _guard: guard,
            _path_token: path_token,
            paths,
            evidence,
        })
    }

    pub(in super::super) fn cancel_before_exposure(self) -> Result<(), DeferReason> {
        let Self {
            reservations,
            guard,
            path_token: _token,
            ..
        } = self;
        let seen = reservations.observe().map_err(map_retire_defer)?;
        guard.finish(&seen).map_err(map_retire_defer)
    }

    pub(in super::super) const fn evidence(&self) -> &AttemptEvidence {
        &self.evidence
    }

    pub(in super::super) fn grant(&self) -> &str {
        &self.evidence.grant
    }

    pub(in super::super) fn paths(&self) -> &[ReservedPath] {
        &self.paths
    }
}

fn verify_before_associate(
    inst: &CheckedInstallation<'_>,
    reservations: &Reservations,
    paths: &[ReservedPath],
    evidence: &mut AttemptEvidence,
    membership: &AssocMembership,
) -> Result<(), PolicyOutcome> {
    inst.recheck()?;
    verify_live_membership(inst, membership)?;
    verify_unexposed_rows(reservations, paths, evidence)?;
    merge_association_witnesses(&membership.targets, evidence)?;
    inst.recheck()
}

fn verify_live_membership(
    inst: &CheckedInstallation<'_>,
    membership: &AssocMembership,
) -> Result<(), PolicyOutcome> {
    let runners = inst
        .home()
        .read_seat_runners()
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
    let mut candidates = BTreeSet::new();
    for seat in runners.keys() {
        candidates.insert(require_canonical_route_seat(seat, "seat runner")?);
    }
    for seat in inst.pool().tracked_seats() {
        candidates.insert(require_canonical_route_seat(&seat, "turn pool")?);
    }
    for sid in inst.engine().seats().keys() {
        candidates.insert(sid.clone());
    }
    for sid in candidates {
        if membership.guarded_seats.contains(&sid) {
            continue;
        }
        let current = (
            runners.get(sid.as_str()).cloned(),
            inst.pool().has_live_or_pending(sid.as_str()),
        );
        if membership.disjoint_runners.get(&sid) != Some(&current) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                format!("seat {sid} membership changed before association"),
            )));
        }
    }
    Ok(())
}

fn verify_unexposed_rows(
    reservations: &Reservations,
    paths: &[ReservedPath],
    evidence: &AttemptEvidence,
) -> Result<(), PolicyOutcome> {
    let seen = observe_store(reservations)?;
    let (att, grant) = (evidence.attempt_id.as_str(), evidence.grant.as_str());
    let mine: Vec<_> = seen
        .uses()
        .iter()
        .filter(|b| b.attempt == att && b.grant == grant)
        .collect();
    if mine.len() != paths.len() || mine.iter().any(|b| !b.evidence.is_empty()) {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("unexposed reservation rows changed before association"),
        )));
    }
    for path in paths {
        if !mine.iter().any(|b| b.path == *path) {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                String::from("unexposed reservation path set changed before association"),
            )));
        }
    }
    Ok(())
}

fn merge_association_witnesses(
    targets: &[BoundTarget],
    evidence: &mut AttemptEvidence,
) -> Result<(), PolicyOutcome> {
    for target in targets {
        let _live = witness_target(&target.out_power, &target.relative)?;
        if let Some(prev) = evidence.witnesses.get(&target.gkey).cloned() {
            let kept = merge_continuous_witness(&prev, &prev);
            evidence.witnesses.insert(target.gkey.clone(), kept);
        }
    }
    Ok(())
}

#[derive(Debug)]
pub(in super::super) struct AssociatedUsePermit {
    _guard: CacheUse,
    _path_token: ActivePathToken,
    paths: Vec<ReservedPath>,
    evidence: AttemptEvidence,
}

impl AssociatedUsePermit {
    pub(in super::super) const fn evidence(&self) -> &AttemptEvidence {
        &self.evidence
    }

    pub(in super::super) fn grant(&self) -> &str {
        &self.evidence.grant
    }

    pub(in super::super) fn paths(&self) -> &[ReservedPath] {
        &self.paths
    }
}

#[derive(Debug)]
pub(in super::super) struct ExclusiveScope {
    operation: String,
    selections: Vec<RetireSelection>,
    paths: Vec<ReservedPath>,
}

impl ExclusiveScope {
    pub(super) const fn new(
        operation: String,
        selections: Vec<RetireSelection>,
        paths: Vec<ReservedPath>,
    ) -> Self {
        Self {
            operation,
            selections,
            paths,
        }
    }

    pub(in super::super) fn operation(&self) -> &str {
        &self.operation
    }

    pub(in super::super) fn selections(&self) -> &[RetireSelection] {
        &self.selections
    }

    pub(in super::super) fn paths(&self) -> &[ReservedPath] {
        &self.paths
    }
}
