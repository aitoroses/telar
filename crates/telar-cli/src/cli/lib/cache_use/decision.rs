use super::super::disk::canonical_seat_id;
use super::capability::CheckedInstallation;
use super::coverage::{CoveragePlan, ResolvedTarget, build_coverage, reserved_full_path};
#[cfg(test)]
use super::guard::hook::{HookPoint, fire};
use super::guard::{OrderedSeatGuards, PathKeysAndWitnesses, observe_store};
use super::membership::Membership;
use super::physical::{
    EpochContinuity, PhysicalWitness, RootIdent, TargetHistory, fold_witness_across_epoch,
    merge_continuous_witness, read_root_ident, witness_absolute, witness_target,
};
use super::reconcile::generation_key;
use super::store::{EnrollmentReceipt, verify_ready_receipt_readonly};
use super::writer::{ControlledSources, completions_digest, runner_map_digest};
use super::{
    AttemptEvidence, ContinuityToken, DeferReason, ObservedConsumers, PolicyObserver,
    PolicyOutcome, Subject, TargetSpec, WorkerOutput,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use telar_core::seat::SeatId;
use telar_powers::files::{Binding, Observed, OpenExclusion, Pending, Reservations, ReservedPath};

pub(super) type RowKey = (String, String, String);
pub(super) type TargetStateMap = BTreeMap<String, (RootIdent, Option<(u64, u64)>, PathBuf)>;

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
        #[cfg(test)]
        fire(HookPoint::AfterDiscover);
        let (uses, pending) = observed_slices(self.expected_observed.as_ref());
        let mut plan = build_coverage(
            &self.inst,
            &self.baseline.observer,
            targets,
            worker_outputs,
            (uses, pending),
        )?;
        let mut need_owner_capture = false;
        for target in &plan.targets {
            if let Some(ref sid) = target.owner_seat {
                self.tracked_seats.insert(sid.clone());
                need_owner_capture |= !self.baseline.seats.contains_key(sid);
            }
        }
        if need_owner_capture {
            let obs = self.baseline.observer.clone();
            let recaptured = Membership::capture(
                &self.inst,
                obs,
                self.subject.as_ref(),
                &self.tracked_seats,
                uses,
            )?;
            self.baseline.extend_with_new_owners(&recaptured)?;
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
        self.inst.recheck_provenance_under(&*pin)?;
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
        verify_pinned_sources(&self.inst, self.observer, &current, live_seen.as_ref())?;
        let ctx = CurrentContext {
            membership: &current,
            observed: live_seen.as_ref(),
            identity_epoch: self.inst.identity_epoch(),
        };
        verify_step(&ctx)?;
        #[cfg(test)]
        fire(HookPoint::InsidePin);
        verify_sources_after_pin_hook(
            (&self.inst, self.observer, &*pin),
            (&current, reservations, live_seen.as_ref()),
        )?;
        let result = action(&ctx)?;
        drop(pin);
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

    pub(super) fn apply_folded_witnesses(
        &mut self,
        folded: &BTreeMap<String, PhysicalWitness>,
        epoch: u64,
    ) {
        for (gkey, witness) in folded {
            if let Some(hist) = self.target_history.get_mut(gkey) {
                hist.witness = merge_continuous_witness(&hist.witness, witness);
                hist.last_identity_epoch = epoch;
            }
        }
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

    pub(super) fn capture_target_states(&self) -> Result<TargetStateMap, PolicyOutcome> {
        let mut out = BTreeMap::new();
        for (gkey, hist) in &self.target_history {
            let root_ident = read_root_ident(&hist.out_power)?;
            let live = witness_target(&hist.out_power, &hist.relative)?;
            out.insert(gkey.clone(), (root_ident, live.leaf, live.resolved));
        }
        Ok(out)
    }

    pub(super) fn verify_target_states_match(
        &self,
        expected: &TargetStateMap,
    ) -> Result<(), PolicyOutcome> {
        let live = self.capture_target_states()?;
        if &live != expected {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                String::from("target physical state changed after handoff callback"),
            )));
        }
        Ok(())
    }

    pub(super) fn verify_target_identities_unchanged(&self) -> Result<(), PolicyOutcome> {
        for hist in self.target_history.values() {
            let root_ident = read_root_ident(&hist.out_power)?;
            if root_ident != hist.root_ident {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("root identity changed for {}", hist.relative),
                )));
            }
            let live = witness_target(&hist.out_power, &hist.relative)?;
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
            let gkey = generation_key(&row.path.root, &row.path.relative);
            let live = witness_absolute(&reserved_full_path(&row.path));
            let next = self.row_history.get(&rk).map_or_else(
                || initial_row_witness(&self.inst, row, live.clone()),
                |prev| fold_subsequent_row(&self.inst, &row.attempt, &gkey, prev, live.as_ref()),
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

pub(super) fn continuity_between(
    inst: &CheckedInstallation<'_>,
    attempt: &str,
    gkey: &str,
    stored: Option<&ContinuityToken>,
) -> EpochContinuity {
    if inst.is_identity_lost(attempt, gkey) {
        return EpochContinuity::Changed;
    }
    let live = inst.continuity_epoch();
    match (stored, live.as_ref()) {
        (Some(tok), Some((domain_id, epoch)))
            if tok.domain_id == *domain_id && tok.identity_epoch == *epoch =>
        {
            EpochContinuity::Same
        }
        _ => EpochContinuity::Changed,
    }
}

pub(super) fn note_if_row_drifted(
    inst: &CheckedInstallation<'_>,
    attempt: &str,
    gkey: &str,
    expected: &PhysicalWitness,
    live: Option<&PhysicalWitness>,
) {
    let intact = live.is_some_and(|l| {
        expected.leaf.is_some()
            && l.leaf == expected.leaf
            && l.resolved == expected.resolved
            && l.complete_ancestry
            && expected.complete_ancestry
    });
    if !intact && attempt.is_empty() {
        inst.note_identity_loss(attempt, gkey);
    }
}

fn verify_pinned_sources(
    inst: &CheckedInstallation<'_>,
    observer: &dyn PolicyObserver,
    current: &Membership,
    live_seen: Option<&Observed>,
) -> Result<(), PolicyOutcome> {
    let sources = ControlledSources {
        runner_map_digest: &current.runners_digest,
        completions_digest: &current.completions_digest,
        trail_digest: &current.provenance.trail_digest,
        observer_handle_id: observer.controlled_handle_id(),
        observer: &current.observer,
        reservation_rev: live_seen.map(Observed::revision),
    };
    inst.verify_controlled_sources(&sources)
}

type HookCheckAuth<'a> = (
    &'a CheckedInstallation<'a>,
    &'a dyn PolicyObserver,
    &'a dyn OpenExclusion,
);
type HookCheckTargets<'a> = (
    &'a Membership,
    Option<&'a Reservations>,
    Option<&'a Observed>,
);

fn verify_sources_after_pin_hook(
    (inst, observer, exclusion): HookCheckAuth<'_>,
    (current, reservations, live_seen): HookCheckTargets<'_>,
) -> Result<(), PolicyOutcome> {
    let runners = inst
        .home()
        .read_seat_runners()
        .map_err(|e| PolicyOutcome::Deferred(DeferReason::Io(e)))?;
    let post_runners = runner_map_digest(&runners);
    let post_completions = completions_digest(inst.home()).map_err(PolicyOutcome::Deferred)?;
    let post_prov = inst.recheck_provenance_under(exclusion)?;
    let post_obs = observer.snapshot().map_err(PolicyOutcome::Deferred)?;
    inst.verify_observer(&post_obs)?;
    let post_seen = reservations.map(observe_store).transpose()?;
    let sources = ControlledSources {
        runner_map_digest: &post_runners,
        completions_digest: &post_completions,
        trail_digest: &post_prov.trail_digest,
        observer_handle_id: observer.controlled_handle_id(),
        observer: &post_obs,
        reservation_rev: post_seen.as_ref().map(Observed::revision),
    };
    inst.verify_controlled_sources(&sources)?;
    let res_changed = match (live_seen, post_seen.as_ref()) {
        (Some(before), Some(after)) => {
            before.revision() != after.revision()
                || before.uses() != after.uses()
                || before.pending() != after.pending()
        }
        (None, None) => false,
        _ => true,
    };
    if post_runners != current.runners_digest
        || post_completions != current.completions_digest
        || post_prov.trail_digest != current.provenance.trail_digest
        || post_obs != current.observer
        || res_changed
    {
        return Err(PolicyOutcome::Deferred(DeferReason::WriterUnavailable(
            String::from("untracked write changed controlled sources during writer pin"),
        )));
    }
    Ok(())
}

fn observed_slices(obs: Option<&Observed>) -> (&[Binding], &[Pending]) {
    obs.map_or((&[], &[]), |o| (o.uses(), o.pending()))
}

fn fold_subsequent_row(
    inst: &CheckedInstallation<'_>,
    attempt: &str,
    gkey: &str,
    prev: &PhysicalWitness,
    live: Option<&PhysicalWitness>,
) -> PhysicalWitness {
    note_if_row_drifted(inst, attempt, gkey, prev, live);
    live.map_or_else(
        || PhysicalWitness {
            leaf: None,
            complete_ancestry: false,
            ..prev.clone()
        },
        |l| merge_continuous_witness(prev, l),
    )
}

fn initial_row_witness(
    inst: &CheckedInstallation<'_>,
    row: &Binding,
    live: Option<PhysicalWitness>,
) -> PhysicalWitness {
    let gkey = generation_key(&row.path.root, &row.path.relative);
    let ev = (!row.evidence.is_empty())
        .then(|| AttemptEvidence::decode(&row.evidence).ok())
        .flatten();
    let bound = ev.as_ref().and_then(|e| e.witnesses.get(&gkey).cloned());
    if let Some(ref b) = bound {
        note_if_row_drifted(inst, &row.attempt, &gkey, b, live.as_ref());
    } else {
        inst.note_identity_loss(&row.attempt, &gkey);
    }
    let cont = continuity_between(
        inst,
        &row.attempt,
        &gkey,
        ev.as_ref().and_then(|e| e.continuity.as_ref()),
    );
    match (bound, live) {
        (Some(b), Some(l)) => fold_witness_across_epoch(&b, &l, cont),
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
