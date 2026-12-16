use super::super::disk::canonical_seat_id;
use super::capability::CheckedInstallation;
use super::clearance::{ClearanceMode, check_paid_turn_settled, check_seat_cleared_readonly};
use super::coverage::{ResolvedTarget, binding_witnesses, reserved_full_path, subject_label};
use super::decision::{Decision, RowKey, continuity_between};
use super::guard::PathKeysAndWitnesses;
#[cfg(test)]
use super::guard::hook::{HookPoint, fire};
use super::physical::{
    EpochContinuity, PhysicalWitness, compare_historical_target_to_prospective_path,
    compare_witness_to_open_object, fold_witness_across_epoch, witness_absolute,
    witness_covers_prior,
};
use super::types::PublisherEntry;
use super::{
    AttemptEvidence, ChildRetainedObjects, ContinuityToken, DeferReason, ExitProof,
    ObservedConsumers, PendingResolution, PolicyOutcome, PublisherParticipation, PublisherState,
    SharedUseRequest, Subject,
};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::seat::SeatId;
use telar_powers::files::{
    Binding, Observed, Outcome, Pending, Reservations, ReservedPath, RetireError,
};

pub(super) const EVIDENCE_FORMAT: &str = "telar.cache-use.evidence/2";

impl AttemptEvidence {
    pub(super) fn for_request(
        req: &SharedUseRequest,
        (installation_generation, enrollment_digest, grant): (String, String, String),
        (path_keys, witnesses): PathKeysAndWitnesses,
        paths: &[ReservedPath],
        continuity: Option<ContinuityToken>,
    ) -> Self {
        let mut generations = BTreeMap::new();
        for path in paths {
            generations.insert(generation_key(&path.root, &path.relative), path.generation);
        }
        Self {
            format: String::from(EVIDENCE_FORMAT),
            installation_generation,
            enrollment_digest,
            attempt_id: req.attempt_id.clone(),
            grant,
            subject: req.subject.clone(),
            purpose: req.purpose.clone(),
            launch_id: req.launch_id.clone(),
            paid_ordinal: req.paid_ordinal,
            route: req.route.clone(),
            keys: path_keys,
            generations,
            witnesses,
            continuity,
        }
    }

    pub(super) fn encode(&self) -> Result<String, DeferReason> {
        serde_json::to_string(self).map_err(|e| DeferReason::Io(e.to_string()))
    }

    pub(super) fn decode(raw: &str) -> Result<Self, DeferReason> {
        let parsed: Self = serde_json::from_str(raw)
            .map_err(|e| DeferReason::AmbiguousBinding(format!("invalid binding evidence: {e}")))?;
        if parsed.format != EVIDENCE_FORMAT
            || parsed.installation_generation.is_empty()
            || parsed.enrollment_digest.is_empty()
            || parsed.attempt_id.is_empty()
            || parsed.launch_id.is_empty()
            || parsed.grant.is_empty()
            || parsed.keys.is_empty()
            || parsed.generations.is_empty()
            || parsed.witnesses.is_empty()
        {
            return Err(DeferReason::AmbiguousBinding(String::from(
                "binding evidence has wrong format or missing required fields",
            )));
        }
        Ok(parsed)
    }
}

pub(super) fn generation_key(root: &str, relative: &str) -> String {
    format!("{root}\0{relative}")
}

pub(super) fn check_route_union(
    subject: &Subject,
    requested_targets: &[ResolvedTarget],
    uses: &[Binding],
) -> Result<(), PolicyOutcome> {
    let label = subject_label(subject);
    for binding in uses {
        if binding.seat != label {
            continue;
        }
        let priors = binding_witnesses(binding);
        if priors.is_empty() {
            return Err(PolicyOutcome::Deferred(
                DeferReason::IncompleteRouteCoverage(format!(
                    "prior binding {} lacks trustworthy physical witness for changed route",
                    binding.attempt
                )),
            ));
        }
        let covered = priors.iter().all(|prior| {
            requested_targets
                .iter()
                .any(|req| witness_covers_prior(&req.witness, prior))
        });
        if !covered {
            let prior = reserved_full_path(&binding.path);
            return Err(PolicyOutcome::Deferred(
                DeferReason::IncompleteRouteCoverage(format!(
                    "prior binding {} covers {} which is not covered by the changed route",
                    binding.attempt,
                    prior.display()
                )),
            ));
        }
    }
    Ok(())
}

pub(super) struct ReconcileCtx<'a> {
    pub inst: &'a CheckedInstallation<'a>,
    pub consumers: &'a ObservedConsumers,
    pub guarded_seats: &'a BTreeSet<SeatId>,
    pub enrollment_digest: &'a str,
    pub row_history: &'a BTreeMap<RowKey, PhysicalWitness>,
}

pub(super) fn reconcile_attempts_under_guards(
    decision: &mut Decision<'_>,
    reservations: &Reservations,
    guarded_seats: &BTreeSet<SeatId>,
) -> Result<(), PolicyOutcome> {
    let Some(initial_seen) = decision.expected_observed() else {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("missing expected observation before reconciliation"),
        )));
    };
    let attempt_ids = unique_attempt_ids(initial_seen.uses());
    for attempt in attempt_ids {
        let Some(cur_seen) = decision.expected_observed() else {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                String::from("missing expected observation during reconciliation"),
            )));
        };
        let rows: Vec<Binding> = cur_seen
            .uses()
            .iter()
            .filter(|b| b.attempt == attempt)
            .cloned()
            .collect();
        let digest = decision.receipt().map_or("", |r| r.digest());
        let pre_ctx = ReconcileCtx {
            inst: decision.inst(),
            consumers: &decision.baseline().observer,
            guarded_seats,
            enrollment_digest: digest,
            row_history: decision.row_history(),
        };
        if rows.is_empty() || verify_attempt_clearable(&rows, cur_seen.uses(), &pre_ctx).is_err() {
            continue;
        }
        let planned_leaves = capture_row_leaves(&rows);
        let next = clear_one_attempt_pinned(
            decision,
            reservations,
            guarded_seats,
            &attempt,
            &planned_leaves,
        )?;
        decision.fold_live_rows(next.uses());
        decision.set_expected_observed(next);
        #[cfg(test)]
        fire(HookPoint::ClearCommit);
    }
    Ok(())
}

type RowLeafMap = BTreeMap<RowKey, Option<(u64, u64)>>;

fn clear_one_attempt_pinned(
    decision: &Decision<'_>,
    reservations: &Reservations,
    guarded_seats: &BTreeSet<SeatId>,
    attempt: &str,
    planned_leaves: &RowLeafMap,
) -> Result<Observed, PolicyOutcome> {
    let digest = decision.receipt().map_or("", |r| r.digest());
    decision.with_current(
        Some(reservations),
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing live reservation observation before clear"),
                )));
            };
            let rows: Vec<Binding> = seen_live
                .uses()
                .iter()
                .filter(|b| b.attempt == attempt)
                .cloned()
                .collect();
            verify_row_leaves_unchanged(&rows, planned_leaves)?;
            let rctx = ReconcileCtx {
                inst: decision.inst(),
                consumers: &ctx.membership.observer,
                guarded_seats,
                enrollment_digest: digest,
                row_history: decision.row_history(),
            };
            verify_attempt_clearable(&rows, seen_live.uses(), &rctx)
                .map_err(PolicyOutcome::Deferred)
        },
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing live reservation observation at clear"),
                )));
            };
            match reservations.clear(seen_live, attempt) {
                Ok(()) => {
                    let next = reservations
                        .observe()
                        .map_err(|e| PolicyOutcome::Deferred(map_retire_defer(e)))?;
                    verify_clear_delta(seen_live, &next, attempt)
                        .map_err(PolicyOutcome::Deferred)?;
                    decision.inst().on_reservation_commit(next.revision());
                    Ok(next)
                }
                Err(RetireError::Conflict(msg)) => Err(PolicyOutcome::Deferred(
                    DeferReason::StaleObservation(msg.to_owned()),
                )),
                Err(other) => Err(PolicyOutcome::Deferred(map_retire_defer(other))),
            }
        },
    )
}

pub(super) fn resolve_explicit_pending(
    decision: &mut Decision<'_>,
    reservations: &Reservations,
) -> Result<(), PolicyOutcome> {
    let Some(cur_seen) = decision.expected_observed() else {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("missing expected observation before pending resolution"),
        )));
    };
    let validated = validate_pending_resolutions(
        cur_seen.pending(),
        &decision.baseline().observer.pending_resolutions,
    )
    .map_err(PolicyOutcome::Deferred)?;
    for (operation, outcome) in validated {
        let next = resolve_one_pending_pinned(decision, reservations, &operation, outcome)?;
        decision.set_expected_observed(next);
        #[cfg(test)]
        fire(HookPoint::ResolveCommit);
    }
    Ok(())
}

fn resolve_one_pending_pinned(
    decision: &Decision<'_>,
    reservations: &Reservations,
    operation: &str,
    outcome: Outcome,
) -> Result<Observed, PolicyOutcome> {
    decision.with_current(
        Some(reservations),
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing live observation before pending resolution"),
                )));
            };
            let checked = validate_pending_resolutions(
                seen_live.pending(),
                &ctx.membership.observer.pending_resolutions,
            )
            .map_err(PolicyOutcome::Deferred)?;
            if !checked
                .iter()
                .any(|(op, out)| op == operation && *out == outcome)
            {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    format!("pending resolution for {operation} is no longer valid"),
                )));
            }
            Ok(())
        },
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing live observation at pending resolution"),
                )));
            };
            match reservations.resolve(seen_live, operation, outcome) {
                Ok(()) => {
                    let next = reservations
                        .observe()
                        .map_err(|e| PolicyOutcome::Deferred(map_retire_defer(e)))?;
                    verify_resolve_delta(seen_live, &next, operation)
                        .map_err(PolicyOutcome::Deferred)?;
                    decision.inst().on_reservation_commit(next.revision());
                    Ok(next)
                }
                Err(RetireError::Conflict(msg)) => Err(PolicyOutcome::Deferred(
                    DeferReason::StaleObservation(msg.to_owned()),
                )),
                Err(other) => Err(PolicyOutcome::Deferred(map_retire_defer(other))),
            }
        },
    )
}

fn capture_row_leaves(rows: &[Binding]) -> RowLeafMap {
    let mut out = BTreeMap::new();
    for row in rows {
        let rk = (
            row.attempt.clone(),
            row.path.root.clone(),
            row.path.relative.clone(),
        );
        let leaf = witness_absolute(&reserved_full_path(&row.path)).and_then(|w| w.leaf);
        out.insert(rk, leaf);
    }
    out
}

fn verify_row_leaves_unchanged(
    rows: &[Binding],
    planned: &RowLeafMap,
) -> Result<(), PolicyOutcome> {
    if rows.len() != planned.len() {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("attempt binding row count changed before clear"),
        )));
    }
    for row in rows {
        let rk = (
            row.attempt.clone(),
            row.path.root.clone(),
            row.path.relative.clone(),
        );
        let live_leaf = witness_absolute(&reserved_full_path(&row.path)).and_then(|w| w.leaf);
        if planned.get(&rk).copied() != Some(live_leaf) {
            return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                format!(
                    "target physical identity changed before clearing {}",
                    row.attempt
                ),
            )));
        }
    }
    Ok(())
}

type ValidatedPending = Vec<(String, Outcome)>;

fn validate_pending_resolutions(
    pending: &[Pending],
    resolutions: &[PendingResolution],
) -> Result<ValidatedPending, DeferReason> {
    let mut grouped: BTreeMap<&str, Vec<&PendingResolution>> = BTreeMap::new();
    for res in resolutions {
        grouped.entry(res.operation.as_str()).or_default().push(res);
    }
    let mut validated = Vec::new();
    for existing in pending {
        let Some(entries) = grouped.get(existing.operation.as_str()) else {
            continue;
        };
        let mut agreed: Option<Outcome> = None;
        for res in entries {
            verify_pending_resolution_match(existing, res)?;
            match agreed {
                None => agreed = Some(res.outcome),
                Some(prev) if prev == res.outcome => {}
                Some(_) => {
                    return Err(DeferReason::AmbiguousBinding(format!(
                        "conflicting pending resolution outcomes for {}",
                        existing.operation
                    )));
                }
            }
        }
        if let Some(outcome) = agreed {
            validated.push((existing.operation.clone(), outcome));
        }
    }
    Ok(validated)
}

fn verify_clear_delta(
    before: &Observed,
    after: &Observed,
    cleared_attempt: &str,
) -> Result<(), DeferReason> {
    if Some(after.revision()) != before.revision().checked_add(1) {
        return Err(DeferReason::StaleObservation(String::from(
            "intervening reservation commit during attempt clearance",
        )));
    }
    if after.pending() != before.pending() {
        return Err(DeferReason::StaleObservation(String::from(
            "pending handoffs changed during attempt clearance",
        )));
    }
    let expected: Vec<Binding> = before
        .uses()
        .iter()
        .filter(|b| b.attempt != cleared_attempt)
        .cloned()
        .collect();
    if after.uses() != expected.as_slice() {
        return Err(DeferReason::StaleObservation(String::from(
            "attempt clearance modified unexpected binding rows",
        )));
    }
    Ok(())
}

pub(super) fn verify_resolve_delta(
    before: &Observed,
    after: &Observed,
    resolved_op: &str,
) -> Result<(), DeferReason> {
    if Some(after.revision()) != before.revision().checked_add(1) {
        return Err(DeferReason::StaleObservation(String::from(
            "intervening reservation commit during pending handoff resolution",
        )));
    }
    if after.uses() != before.uses() {
        return Err(DeferReason::StaleObservation(String::from(
            "use bindings changed during pending handoff resolution",
        )));
    }
    let expected: Vec<Pending> = before
        .pending()
        .iter()
        .filter(|p| p.operation != resolved_op)
        .cloned()
        .collect();
    if after.pending() != expected.as_slice() {
        return Err(DeferReason::StaleObservation(String::from(
            "pending resolution modified unexpected pending rows",
        )));
    }
    Ok(())
}

fn verify_pending_resolution_match(
    existing: &Pending,
    resolution: &PendingResolution,
) -> Result<(), DeferReason> {
    if existing.grant != resolution.grant || resolution.grant.is_empty() {
        return Err(DeferReason::StaleObservation(format!(
            "pending handoff {} grant mismatch",
            resolution.operation
        )));
    }
    if resolution.generations.len() != existing.paths.len() {
        return Err(DeferReason::StaleObservation(format!(
            "pending handoff {} path generation count mismatch",
            resolution.operation
        )));
    }
    for path in &existing.paths {
        let key = (path.root.clone(), path.relative.clone());
        if resolution.generations.get(&key).copied() != Some(path.generation) {
            return Err(DeferReason::StaleObservation(format!(
                "pending handoff {} generation mismatch for {}",
                resolution.operation, path.relative
            )));
        }
    }
    Ok(())
}

fn unique_attempt_ids(uses: &[Binding]) -> Vec<String> {
    let mut set = BTreeSet::new();
    for b in uses {
        set.insert(b.attempt.clone());
    }
    set.into_iter().collect()
}

fn verify_attempt_clearable(
    rows: &[Binding],
    all_uses: &[Binding],
    ctx: &ReconcileCtx<'_>,
) -> Result<(), DeferReason> {
    let first = rows
        .first()
        .ok_or_else(|| DeferReason::AmbiguousBinding(String::from("empty attempt")))?;
    let evidence = parse_consistent_evidence(rows, first, ctx.enrollment_digest)?;
    verify_unique_launch_binding(&evidence, first, all_uses)?;
    let exit_kind = verify_positive_exit_proof(&evidence, rows, ctx.consumers)?;
    verify_subject_cleared(&evidence, exit_kind, ctx)?;
    let live_cont = ctx.inst.continuity_epoch();
    verify_no_surviving_or_retained(
        &evidence,
        rows,
        ctx.consumers,
        ctx.row_history,
        live_cont.as_ref(),
    )
}

fn verify_unique_launch_binding(
    evidence: &AttemptEvidence,
    first: &Binding,
    all_uses: &[Binding],
) -> Result<(), DeferReason> {
    for other in all_uses {
        if other.attempt == first.attempt || other.evidence.is_empty() {
            continue;
        }
        if let Ok(other_ev) = AttemptEvidence::decode(&other.evidence)
            && other_ev.launch_id == evidence.launch_id
        {
            return Err(DeferReason::AmbiguousBinding(format!(
                "launch {} is claimed by both {} and {}",
                evidence.launch_id, first.attempt, other.attempt
            )));
        }
    }
    Ok(())
}

fn parse_consistent_evidence(
    rows: &[Binding],
    first: &Binding,
    expected_enrollment_digest: &str,
) -> Result<AttemptEvidence, DeferReason> {
    if first.evidence.is_empty() {
        return Err(DeferReason::OutstandingUse {
            attempt: first.attempt.clone(),
            detail: String::from("unresolved launch has no associated evidence"),
        });
    }
    let evidence = AttemptEvidence::decode(&first.evidence)?;
    if evidence.enrollment_digest != expected_enrollment_digest {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} evidence enrollment digest disagrees with active store",
            first.attempt
        )));
    }
    let expected_subject = subject_label(&evidence.subject);
    if evidence.keys.len() != rows.len()
        || evidence.generations.len() != rows.len()
        || evidence.witnesses.len() != rows.len()
    {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} evidence path count does not match bound rows",
            first.attempt
        )));
    }
    for row in rows {
        verify_row_matches_evidence(row, first, &evidence, &expected_subject)?;
    }
    Ok(evidence)
}

fn verify_row_matches_evidence(
    row: &Binding,
    first: &Binding,
    evidence: &AttemptEvidence,
    expected_subject: &str,
) -> Result<(), DeferReason> {
    let gkey = generation_key(&row.path.root, &row.path.relative);
    if evidence.attempt_id != row.attempt {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} evidence names attempt {}",
            row.attempt, evidence.attempt_id
        )));
    }
    if evidence.grant != row.grant || row.grant.is_empty() {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} evidence grant {} disagrees with bound grant {}",
            row.attempt, evidence.grant, row.grant
        )));
    }
    if row.evidence != first.evidence
        || row.seat != expected_subject
        || row.purpose != evidence.purpose
        || row.grant != first.grant
        || evidence.keys.get(&gkey).map(String::as_str) != Some(row.key.as_str())
        || !evidence.witnesses.contains_key(&gkey)
    {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} rows disagree with evidence",
            first.attempt
        )));
    }
    if evidence.generations.get(&gkey).copied() != Some(row.path.generation) {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} generation mismatch for {}",
            first.attempt, row.path.relative
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExitProofKind {
    NoSpawnOnly,
    Ran,
}

fn verify_subject_cleared(
    evidence: &AttemptEvidence,
    exit_kind: ExitProofKind,
    ctx: &ReconcileCtx<'_>,
) -> Result<(), DeferReason> {
    match &evidence.subject {
        Subject::Seat(raw) => {
            let sid = canonical_seat_id(raw).ok_or_else(|| {
                DeferReason::AmbiguousBinding(format!("noncanonical seat {raw:?} in evidence"))
            })?;
            if !ctx.guarded_seats.contains(&sid) {
                return Err(DeferReason::MembershipChanged(format!(
                    "seat {sid} is not held under guard"
                )));
            }
            check_seat_cleared_readonly(
                ctx.inst.engine(),
                ctx.inst.home(),
                ctx.inst.pool(),
                &sid,
                ClearanceMode::UserAttempt,
            )?;
            if exit_kind == ExitProofKind::Ran
                && let Some(ordinal) = evidence.paid_ordinal
            {
                check_paid_turn_settled(ctx.inst.engine(), ctx.inst.home(), &sid, ordinal)?;
            }
            Ok(())
        }
        Subject::Publisher(id) => verify_publisher_cleared(id, &ctx.consumers.publishers),
    }
}

fn verify_publisher_cleared(id: &str, publishers: &[PublisherEntry]) -> Result<(), DeferReason> {
    let mut saw_matching = false;
    for entry in publishers {
        if entry.id != id {
            continue;
        }
        saw_matching = true;
        if entry.participation != PublisherParticipation::Participates
            || entry.state != PublisherState::Exited
        {
            return Err(DeferReason::ActiveOwner(format!("publisher:{id}")));
        }
    }
    if saw_matching {
        Ok(())
    } else {
        Err(DeferReason::ActiveOwner(format!("publisher:{id}")))
    }
}

fn verify_no_surviving_or_retained(
    evidence: &AttemptEvidence,
    rows: &[Binding],
    consumers: &ObservedConsumers,
    row_history: &BTreeMap<RowKey, PhysicalWitness>,
    live_cont: Option<&(String, u64)>,
) -> Result<(), DeferReason> {
    let row_witnesses = collect_row_witnesses(evidence, rows, row_history, live_cont)?;
    for child in &consumers.surviving_children {
        let same_launch = child.launch_id == evidence.launch_id;
        let prospective_overlap = child.prospective_outputs.iter().any(|p| {
            row_witnesses
                .iter()
                .any(|rw| compare_historical_target_to_prospective_path(rw, p).may_overlap())
        });
        let retained_blocks = match &child.retained_objects {
            ChildRetainedObjects::Unknown => true,
            ChildRetainedObjects::Proven(witnesses) => witnesses.iter().any(|cw| {
                row_witnesses
                    .iter()
                    .any(|rw| compare_witness_to_open_object(rw, Some(cw)).may_overlap())
            }),
        };
        if same_launch || prospective_overlap || retained_blocks {
            return Err(DeferReason::SurvivingChild {
                launch_id: child.launch_id.clone(),
                detail: String::from("surviving child blocks attempt clearance"),
            });
        }
    }
    for desc in &consumers.retained_descriptors {
        let same_launch = desc.launch_id.as_deref() == Some(evidence.launch_id.as_str());
        let overlaps = row_witnesses
            .iter()
            .any(|rw| compare_witness_to_open_object(rw, desc.witness.as_ref()).may_overlap());
        if same_launch || overlaps {
            return Err(DeferReason::RetainedDescriptor {
                holder: desc.holder.clone(),
                path: desc.path.display().to_string(),
            });
        }
    }
    Ok(())
}

fn collect_row_witnesses(
    evidence: &AttemptEvidence,
    rows: &[Binding],
    row_history: &BTreeMap<RowKey, PhysicalWitness>,
    live_cont: Option<&(String, u64)>,
) -> Result<Vec<PhysicalWitness>, DeferReason> {
    let cont = continuity_between(evidence.continuity.as_ref(), live_cont);
    let mut out = Vec::with_capacity(rows.len().saturating_mul(3));
    for row in rows {
        let gkey = generation_key(&row.path.root, &row.path.relative);
        let Some(bound) = evidence.witnesses.get(&gkey) else {
            return Err(DeferReason::AmbiguousBinding(format!(
                "missing bound physical witness for {}",
                row.path.relative
            )));
        };
        if cont == EpochContinuity::Changed {
            out.push(PhysicalWitness {
                complete_ancestry: false,
                leaf: None,
                ..bound.clone()
            });
        } else {
            out.push(bound.clone());
        }
        let rk = (
            row.attempt.clone(),
            row.path.root.clone(),
            row.path.relative.clone(),
        );
        if let Some(hist) = row_history.get(&rk) {
            out.push(hist.clone());
        }
        match witness_absolute(&reserved_full_path(&row.path)) {
            Some(live) => {
                out.push(fold_witness_across_epoch(bound, &live, cont));
                out.push(live);
            }
            None => {
                out.push(PhysicalWitness {
                    complete_ancestry: false,
                    leaf: None,
                    ..bound.clone()
                });
            }
        }
    }
    Ok(out)
}

fn verify_positive_exit_proof(
    evidence: &AttemptEvidence,
    rows: &[Binding],
    consumers: &ObservedConsumers,
) -> Result<ExitProofKind, DeferReason> {
    let mut proven_paths = BTreeMap::new();
    let mut saw_nospawn = false;
    let mut saw_ran = false;
    for proof in &consumers.exit_proofs {
        match check_proof_identity(evidence, proof, &mut proven_paths)? {
            Some(ExitProofKind::NoSpawnOnly) => saw_nospawn = true,
            Some(ExitProofKind::Ran) => saw_ran = true,
            None => {}
        }
    }
    if saw_nospawn && saw_ran {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} has contradictory no-spawn and ran exit proofs",
            evidence.attempt_id
        )));
    }
    let all_covered = rows.iter().all(|r| {
        let key = (r.path.root.clone(), r.path.relative.clone());
        proven_paths.get(&key).copied() == Some(r.path.generation)
    });
    if all_covered {
        Ok(if saw_ran {
            ExitProofKind::Ran
        } else {
            ExitProofKind::NoSpawnOnly
        })
    } else {
        Err(DeferReason::OutstandingUse {
            attempt: evidence.attempt_id.clone(),
            detail: String::from("incomplete positive exit proof across all attempt paths"),
        })
    }
}

type ProofParts<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Option<(ExitProofKind, &'a BTreeMap<(String, String), u64>)>,
);

const fn extract_proof_parts(proof: &ExitProof) -> ProofParts<'_> {
    match proof {
        ExitProof::NoSpawnProven {
            attempt_id,
            launch_id,
            grant,
            paths,
        } => (
            attempt_id.as_str(),
            launch_id.as_str(),
            grant.as_str(),
            Some((ExitProofKind::NoSpawnOnly, paths)),
        ),
        ExitProof::GroupAndDescriptorsExited {
            attempt_id,
            launch_id,
            grant,
            paths,
        } => (
            attempt_id.as_str(),
            launch_id.as_str(),
            grant.as_str(),
            Some((ExitProofKind::Ran, paths)),
        ),
        ExitProof::UnverifiedSignal {
            attempt_id,
            launch_id,
            grant,
            ..
        } => (
            attempt_id.as_str(),
            launch_id.as_str(),
            grant.as_str(),
            None,
        ),
    }
}

fn check_proof_identity(
    evidence: &AttemptEvidence,
    proof: &ExitProof,
    proven_paths: &mut BTreeMap<(String, String), u64>,
) -> Result<Option<ExitProofKind>, DeferReason> {
    let (att, launch, grant, positive) = extract_proof_parts(proof);
    let same_attempt = att == evidence.attempt_id;
    let same_launch = launch == evidence.launch_id;
    let same_grant = !grant.is_empty() && grant == evidence.grant;
    if same_attempt != same_launch || (same_grant && (!same_attempt || !same_launch)) {
        return Err(DeferReason::AmbiguousBinding(format!(
            "exit proof ({att}, {launch}, {grant}) conflicts with attempt ({}, {}, {})",
            evidence.attempt_id, evidence.launch_id, evidence.grant
        )));
    }
    if same_attempt
        && same_launch
        && same_grant
        && let Some((kind, paths)) = positive
    {
        for (path, &generation) in paths {
            let gkey = generation_key(&path.0, &path.1);
            if evidence.generations.get(&gkey).copied() != Some(generation) {
                return Err(DeferReason::AmbiguousBinding(format!(
                    "exit proof generation {generation} disagrees with bound generation for {}",
                    path.1
                )));
            }
            proven_paths.insert(path.clone(), generation);
        }
        return Ok(Some(kind));
    }
    Ok(None)
}

pub(super) fn remaining_blocking_reason(
    uses: &[Binding],
    pending: &[Pending],
) -> Option<DeferReason> {
    if let Some(op) = pending.first() {
        return Some(DeferReason::PendingHandoff(op.operation.clone()));
    }
    let by_attempt = group_by_attempt(uses);
    if let Some((attempt, rows)) = by_attempt.into_iter().next() {
        let detail = rows.first().map_or_else(
            || String::from("outstanding use"),
            |b| {
                if b.evidence.is_empty() {
                    String::from("unresolved launch binding")
                } else {
                    String::from("unproven exit or retained coverage")
                }
            },
        );
        return Some(DeferReason::OutstandingUse { attempt, detail });
    }
    None
}

fn group_by_attempt(uses: &[Binding]) -> BTreeMap<String, Vec<&Binding>> {
    let mut grouped: BTreeMap<String, Vec<&Binding>> = BTreeMap::new();
    for b in uses {
        grouped.entry(b.attempt.clone()).or_default().push(b);
    }
    grouped
}

pub(super) fn map_retire_defer(err: RetireError) -> DeferReason {
    match err {
        RetireError::Deferred(msg) => {
            if msg.contains("pending handoff") {
                DeferReason::PendingHandoff(msg.to_owned())
            } else if msg.contains("lock") || msg.contains("busy") {
                DeferReason::PathContended(msg.to_owned())
            } else {
                DeferReason::RetireDeferred(msg.to_owned())
            }
        }
        RetireError::Conflict(msg) => DeferReason::StaleObservation(msg.to_owned()),
        RetireError::Invalid(msg) | RetireError::Rejected(msg) => {
            DeferReason::EnrolledStateChanged(msg.to_owned())
        }
        RetireError::Io(msg) => DeferReason::Io(msg),
    }
}
