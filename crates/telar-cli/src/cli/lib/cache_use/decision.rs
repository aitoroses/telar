use super::super::disk::canonical_seat_id;
use super::capability::CheckedInstallation;
use super::coverage::{CoveragePlan, ResolvedTarget, build_coverage, reserved_full_path};
#[cfg(test)]
use super::guard::hook::{HookPoint, fire};
use super::guard::{OrderedSeatGuards, PathKeysAndWitnesses, observe_store};
use super::membership::Membership;
use super::physical::{
    PhysicalWitness, TargetHistory, merge_continuous_witness, read_root_ident, witness_absolute,
};
use super::reconcile::generation_key;
use super::store::{EnrollmentReceipt, verify_ready_receipt_readonly};
use super::{
    AttemptEvidence, DeferReason, ObservedConsumers, PolicyObserver, PolicyOutcome, Subject,
    TargetSpec, WorkerOutput,
};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::seat::SeatId;
use telar_powers::files::{Binding, Observed, Pending, Reservations, ReservedPath};

pub(super) type RowKey = (String, String, String);

pub(super) struct CurrentContext<'c> {
    pub membership: &'c Membership,
    pub observed: Option<&'c Observed>,
    pub identity_epoch: u64,
}

pub(super) struct Decision<'a> {
    inst: CheckedInstallation<'a>,
    observer: &'a dyn PolicyObserver,
    receipt: Option<EnrollmentReceipt>,
    subject: Option<Subject>,
    tracked_seats: BTreeSet<SeatId>,
    baseline: Membership,
    expected_observed: Option<Observed>,
    target_history: BTreeMap<String, TargetHistory>,
    row_history: BTreeMap<RowKey, PhysicalWitness>,
}

impl<'a> Decision<'a> {
    pub(super) fn discover(
        inst: CheckedInstallation<'a>,
        observer: &'a dyn PolicyObserver,
        receipt: Option<EnrollmentReceipt>,
        subject: Option<Subject>,
        seen: Option<Observed>,
    ) -> Result<Self, PolicyOutcome> {
        inst.recheck()?;
        let obs = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        inst.verify_observer(&obs)?;
        let mut tracked_seats = BTreeSet::new();
        for b in seen.as_ref().map_or(&[][..], Observed::uses) {
            if let Some(sid) = canonical_seat_id(&b.seat) {
                tracked_seats.insert(sid);
            }
        }
        let uses: &[Binding] = seen.as_ref().map_or(&[], Observed::uses);
        let baseline = Membership::capture(&inst, obs, subject.as_ref(), &tracked_seats, uses)?;
        let mut decision = Self {
            inst,
            observer,
            receipt,
            subject,
            tracked_seats,
            baseline,
            expected_observed: seen,
            target_history: BTreeMap::new(),
            row_history: BTreeMap::new(),
        };
        if let Some(ref s) = decision.expected_observed {
            let rows = s.uses().to_vec();
            decision.fold_live_rows(&rows);
        }
        Ok(decision)
    }

    pub(super) const fn inst(&self) -> &CheckedInstallation<'a> {
        &self.inst
    }

    pub(super) const fn baseline(&self) -> &Membership {
        &self.baseline
    }

    pub(super) const fn receipt(&self) -> Option<&EnrollmentReceipt> {
        self.receipt.as_ref()
    }

    pub(super) const fn expected_observed(&self) -> Option<&Observed> {
        self.expected_observed.as_ref()
    }

    pub(super) fn into_expected_observed(self) -> Option<Observed> {
        self.expected_observed
    }

    pub(super) const fn row_history(&self) -> &BTreeMap<RowKey, PhysicalWitness> {
        &self.row_history
    }

    pub(super) fn set_expected_observed(&mut self, next: Observed) {
        self.expected_observed = Some(next);
    }

    pub(super) fn plan_initial(
        &mut self,
        targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
    ) -> Result<CoveragePlan, PolicyOutcome> {
        let (uses, pending) = observed_slices(self.expected_observed.as_ref());
        let mut plan = build_coverage(
            &self.inst,
            &self.baseline.observer,
            targets,
            worker_outputs,
            (uses, pending),
        )?;
        let mut added_owner = false;
        for target in &plan.targets {
            if let Some(ref sid) = target.owner_seat
                && self.tracked_seats.insert(sid.clone())
            {
                added_owner = true;
            }
        }
        if added_owner {
            let obs = self.baseline.observer.clone();
            self.baseline = Membership::capture(
                &self.inst,
                obs,
                self.subject.as_ref(),
                &self.tracked_seats,
                uses,
            )?;
        }
        self.baseline.resolve_dispositions(&self.inst, &mut plan);
        let epoch = self.inst.identity_epoch();
        self.init_target_history(&plan.targets, epoch)?;
        Ok(plan)
    }

    pub(super) fn revalidate_under_seats(
        &mut self,
        reservations: Option<&Reservations>,
        targets: &[TargetSpec],
        worker_outputs: &[WorkerOutput],
        seat_guards: &OrderedSeatGuards,
    ) -> Result<CoveragePlan, PolicyOutcome> {
        self.inst.recheck()?;
        let obs = self.observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        self.inst.verify_observer(&obs)?;
        if reservations.is_none() {
            super::guard::require_clean_baseline(&obs).map_err(PolicyOutcome::Denied)?;
        }
        let live_seen = self.check_live_observed(reservations)?;
        let uses = live_seen.as_ref().map_or(&[][..], Observed::uses);
        let pending = live_seen.as_ref().map_or(&[][..], Observed::pending);
        let mut current = Membership::capture(
            &self.inst,
            obs,
            self.subject.as_ref(),
            &self.tracked_seats,
            uses,
        )?;
        self.baseline.verify_matches(&current)?;
        let mut plan_2 = build_coverage(
            &self.inst,
            &current.observer,
            targets,
            worker_outputs,
            (uses, pending),
        )?;
        current.resolve_dispositions(&self.inst, &mut plan_2);
        if !plan_2.seat_ids.is_subset(seat_guards.seats()) {
            return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                String::from("new seat user appeared between snapshot and guard acquisition"),
            )));
        }
        self.baseline.verify_dispositions_subset(&current)?;
        let epoch = self.inst.identity_epoch();
        self.fold_targets(&plan_2.targets, epoch)?;
        self.fold_live_rows(uses);
        self.inst.recheck()?;
        Ok(plan_2)
    }

    pub(super) fn revalidate_reconcile_under_seats(
        &mut self,
        reservations: &Reservations,
        targets: &[TargetSpec],
        seat_guards: &OrderedSeatGuards,
    ) -> Result<(), PolicyOutcome> {
        self.inst.recheck()?;
        let obs = self.observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        self.inst.verify_observer(&obs)?;
        let live_seen = self.check_live_observed(Some(reservations))?;
        let uses = live_seen.as_ref().map_or(&[][..], Observed::uses);
        let pending = live_seen.as_ref().map_or(&[][..], Observed::pending);
        let mut current = Membership::capture(
            &self.inst,
            obs,
            self.subject.as_ref(),
            &self.tracked_seats,
            uses,
        )?;
        self.baseline.verify_matches(&current)?;
        if !targets.is_empty() && !self.inst.declarations().is_empty() {
            let mut plan_2 =
                build_coverage(&self.inst, &current.observer, targets, &[], (uses, pending))?;
            current.resolve_dispositions(&self.inst, &mut plan_2);
            if !plan_2.seat_ids.is_subset(seat_guards.seats()) {
                return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
                    String::from("new seat user appeared while acquiring reconcile guards"),
                )));
            }
        }
        self.fold_live_rows(uses);
        self.inst.recheck()
    }

    pub(super) fn with_current<R>(
        &self,
        reservations: Option<&Reservations>,
        verify_step: impl FnOnce(&CurrentContext<'_>) -> Result<(), PolicyOutcome>,
        action: impl FnOnce(&CurrentContext<'_>) -> Result<R, PolicyOutcome>,
    ) -> Result<R, PolicyOutcome> {
        let pin = self.inst.try_pin_writers()?;
        self.inst.recheck()?;
        if let Some(rcpt) = &self.receipt {
            verify_ready_receipt_readonly(&self.inst, rcpt)?;
        }
        let obs = self.observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        self.inst.verify_observer(&obs)?;
        let live_seen = self.check_live_observed(reservations)?;
        let uses = live_seen.as_ref().map_or(&[][..], Observed::uses);
        let current = Membership::capture(
            &self.inst,
            obs,
            self.subject.as_ref(),
            &self.tracked_seats,
            uses,
        )?;
        self.baseline.verify_matches(&current)?;
        let ctx = CurrentContext {
            membership: &current,
            observed: live_seen.as_ref(),
            identity_epoch: self.inst.identity_epoch(),
        };
        verify_step(&ctx)?;
        drop(pin);
        #[cfg(test)]
        fire(HookPoint::InsidePin);
        let result = action(&ctx)?;
        Ok(result)
    }

    pub(super) fn fold_targets(
        &mut self,
        targets: &[ResolvedTarget],
        epoch: u64,
    ) -> Result<(), PolicyOutcome> {
        for target in targets {
            self.fold_one_target(target, epoch)?;
        }
        Ok(())
    }

    fn fold_one_target(
        &mut self,
        target: &ResolvedTarget,
        epoch: u64,
    ) -> Result<(), PolicyOutcome> {
        let Some(root_str) = target.out_power.root().to_str() else {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                String::from("non-UTF-8 target root"),
            )));
        };
        let gkey = generation_key(root_str, &target.relative);
        let root_ident = read_root_ident(&target.out_power)?;
        if let Some(hist) = self.target_history.get_mut(&gkey) {
            if hist.key != target.key {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("target key changed for {}", target.relative),
                )));
            }
            return hist.fold_observation(&target.witness, root_ident, epoch);
        }
        let mut lost = target.witness.clone();
        lost.leaf = None;
        lost.complete_ancestry = false;
        let hist = TargetHistory::new(
            target.key.clone(),
            target.relative.clone(),
            target.out_power.clone(),
            lost,
            epoch,
        )?;
        self.target_history.insert(gkey, hist);
        Ok(())
    }

    pub(super) fn observe_and_fold_targets(&mut self, epoch: u64) -> Result<(), PolicyOutcome> {
        for hist in self.target_history.values_mut() {
            hist.observe_and_fold(epoch)?;
        }
        Ok(())
    }

    pub(super) fn fold_witnesses_preview(
        &self,
        epoch: u64,
    ) -> Result<BTreeMap<String, PhysicalWitness>, PolicyOutcome> {
        let mut out = BTreeMap::new();
        for (gkey, hist) in &self.target_history {
            let mut copy = hist.clone();
            copy.observe_and_fold(epoch)?;
            out.insert(gkey.clone(), copy.witness);
        }
        Ok(out)
    }

    pub(super) fn bind_acquired_targets(
        &mut self,
        paths: &[ReservedPath],
        grant: &str,
    ) -> Result<(), PolicyOutcome> {
        for path in paths {
            let gkey = generation_key(&path.root, &path.relative);
            let Some(hist) = self.target_history.get_mut(&gkey) else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("missing target history for {}", path.relative),
                )));
            };
            hist.generation = Some(path.generation);
            hist.grant = Some(grant.to_owned());
        }
        Ok(())
    }

    pub(super) fn verify_bound_targets(
        &self,
        paths: &[ReservedPath],
        grant: &str,
    ) -> Result<(), PolicyOutcome> {
        if self.target_history.len() != paths.len() {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                String::from("bound target history count disagrees with reserved paths"),
            )));
        }
        for path in paths {
            let gkey = generation_key(&path.root, &path.relative);
            let Some(hist) = self.target_history.get(&gkey) else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("missing bound history for {}", path.relative),
                )));
            };
            if hist.generation != Some(path.generation) || hist.grant.as_deref() != Some(grant) {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("bound generation or grant drifted for {}", path.relative),
                )));
            }
        }
        Ok(())
    }

    pub(super) fn build_keys_and_witnesses(&self) -> PathKeysAndWitnesses {
        let mut keys = BTreeMap::new();
        let mut witnesses = BTreeMap::new();
        for (gkey, hist) in &self.target_history {
            keys.insert(gkey.clone(), hist.key.clone());
            witnesses.insert(gkey.clone(), hist.witness.clone());
        }
        (keys, witnesses)
    }

    pub(super) fn verify_target_identities_unchanged(&self) -> Result<(), PolicyOutcome> {
        for hist in self.target_history.values() {
            let root_ident = read_root_ident(&hist.out_power)?;
            if root_ident != hist.root_ident {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("root identity changed for {}", hist.relative),
                )));
            }
            let live = super::physical::witness_target(&hist.out_power, &hist.relative)?;
            if live.leaf != hist.witness.leaf || live.resolved != hist.witness.resolved {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("target physical identity changed for {}", hist.relative),
                )));
            }
        }
        Ok(())
    }

    pub(super) fn fold_live_rows(&mut self, uses: &[Binding]) {
        for row in uses {
            let rk = (
                row.attempt.clone(),
                row.path.root.clone(),
                row.path.relative.clone(),
            );
            let live = witness_absolute(&reserved_full_path(&row.path));
            let next = self.row_history.get(&rk).map_or_else(
                || initial_row_witness(row, live.clone()),
                |prev| {
                    live.as_ref().map_or_else(
                        || PhysicalWitness {
                            leaf: None,
                            complete_ancestry: false,
                            ..prev.clone()
                        },
                        |l| merge_continuous_witness(prev, l),
                    )
                },
            );
            self.row_history.insert(rk, next);
        }
    }

    pub(super) fn checked_observer_snapshot(&self) -> Result<ObservedConsumers, PolicyOutcome> {
        let obs = self.observer.snapshot().map_err(PolicyOutcome::Deferred)?;
        self.inst.verify_observer(&obs)?;
        Ok(obs)
    }

    fn init_target_history(
        &mut self,
        targets: &[ResolvedTarget],
        epoch: u64,
    ) -> Result<(), PolicyOutcome> {
        self.target_history.clear();
        for target in targets {
            let Some(root_str) = target.out_power.root().to_str() else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("non-UTF-8 target root"),
                )));
            };
            let gkey = generation_key(root_str, &target.relative);
            let hist = TargetHistory::new(
                target.key.clone(),
                target.relative.clone(),
                target.out_power.clone(),
                target.witness.clone(),
                epoch,
            )?;
            self.target_history.insert(gkey, hist);
        }
        Ok(())
    }

    fn check_live_observed(
        &self,
        reservations: Option<&Reservations>,
    ) -> Result<Option<Observed>, PolicyOutcome> {
        let Some(res) = reservations else {
            return Ok(None);
        };
        let live = observe_store(res)?;
        if let Some(expected) = &self.expected_observed
            && (live.revision() != expected.revision()
                || live.uses() != expected.uses()
                || live.pending() != expected.pending())
        {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                format!(
                    "reservation store moved from rev {} to {} under policy protection",
                    expected.revision(),
                    live.revision()
                ),
            )));
        }
        Ok(Some(live))
    }
}

fn observed_slices(obs: Option<&Observed>) -> (&[Binding], &[Pending]) {
    obs.map_or((&[], &[]), |o| (o.uses(), o.pending()))
}

fn initial_row_witness(row: &Binding, live: Option<PhysicalWitness>) -> PhysicalWitness {
    let gkey = generation_key(&row.path.root, &row.path.relative);
    let bound = (!row.evidence.is_empty())
        .then(|| AttemptEvidence::decode(&row.evidence).ok())
        .flatten()
        .and_then(|ev| ev.witnesses.get(&gkey).cloned());
    match (bound, live) {
        (Some(b), Some(l)) => merge_continuous_witness(&b, &l),
        (Some(b), None) => PhysicalWitness {
            leaf: None,
            complete_ancestry: false,
            ..b
        },
        (None, Some(l)) => PhysicalWitness {
            leaf: None,
            complete_ancestry: false,
            ..l
        },
        (None, None) => PhysicalWitness {
            resolved: reserved_full_path(&row.path),
            ancestors: BTreeSet::new(),
            leaf: None,
            link_kind: super::physical::WitnessLinkKind::SingleOrDir,
            source: super::physical::WitnessSource::ProspectivePath,
            complete_ancestry: false,
        },
    }
}
