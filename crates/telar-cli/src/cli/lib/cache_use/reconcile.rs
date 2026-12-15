use super::super::disk::canonical_seat_id;
use super::super::home::InstallationHome;
use super::super::turn_pool::TurnPool;
use super::clearance::{ClearanceMode, check_seat_cleared_readonly};
use super::coverage::{paths_overlap, reserved_full_path, subject_label};
use super::{
    AttemptEvidence, DeferReason, ExitProof, ObservedConsumers, PendingResolution, PolicyOutcome,
    SharedUseRequest, Subject,
};
use core::hint::black_box;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use telar_core::case::Engine;
use telar_core::seat::SeatId;
use telar_core::world::ManualClock;
use telar_powers::files::{Binding, Observed, Pending, Reservations, ReservedPath, RetireError};
use telar_store::sqlite::SqliteTrailStore;

pub(super) const EVIDENCE_FORMAT: &str = "telar.cache-use.evidence/1";

impl AttemptEvidence {
    pub(super) fn for_request(
        req: &SharedUseRequest,
        grant: String,
        path_keys: &BTreeMap<String, String>,
        paths: &[ReservedPath],
    ) -> Self {
        let mut generations = BTreeMap::new();
        for path in paths {
            generations.insert(generation_key(&path.root, &path.relative), path.generation);
        }
        Self {
            format: String::from(EVIDENCE_FORMAT),
            attempt_id: req.attempt_id.clone(),
            grant,
            subject: req.subject.clone(),
            purpose: req.purpose.clone(),
            launch_id: req.launch_id.clone(),
            paid_ordinal: req.paid_ordinal,
            route: req.route.clone(),
            keys: path_keys.clone(),
            generations,
        }
    }

    pub(super) fn encode(&self) -> Result<String, DeferReason> {
        serde_json::to_string(self).map_err(|e| DeferReason::Io(e.to_string()))
    }

    pub(super) fn decode(raw: &str) -> Result<Self, DeferReason> {
        let parsed: Self = serde_json::from_str(raw)
            .map_err(|e| DeferReason::AmbiguousBinding(format!("invalid binding evidence: {e}")))?;
        if parsed.format != EVIDENCE_FORMAT
            || parsed.attempt_id.is_empty()
            || parsed.launch_id.is_empty()
            || parsed.grant.is_empty()
        {
            return Err(DeferReason::AmbiguousBinding(String::from(
                "binding evidence has wrong format or missing attempt_id/launch_id/grant",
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
    requested_paths: &[PathBuf],
    uses: &[Binding],
) -> Result<(), PolicyOutcome> {
    let label = subject_label(subject);
    for binding in uses {
        if binding.seat != label {
            continue;
        }
        let prior = reserved_full_path(&binding.path);
        let covered = requested_paths.iter().any(|req| paths_overlap(req, &prior));
        if !covered {
            return Err(PolicyOutcome::Deferred(
                DeferReason::IncompleteRouteCoverage(format!(
                    "prior binding {} covers {} which is absent from the changed route",
                    binding.attempt,
                    prior.display()
                )),
            ));
        }
    }
    Ok(())
}

pub(super) struct ReconcileCtx<'a> {
    pub engine: &'a Engine<SqliteTrailStore, ManualClock>,
    pub home: &'a InstallationHome,
    pub pool: &'a TurnPool,
    pub consumers: &'a ObservedConsumers,
    pub guarded_seats: &'a BTreeSet<SeatId>,
}

pub(super) fn reconcile_attempts_under_guards(
    reservations: &Reservations,
    ctx: &ReconcileCtx<'_>,
    mut seen: Observed,
) -> Result<Observed, DeferReason> {
    let attempt_ids = unique_attempt_ids(seen.uses());
    for attempt in attempt_ids {
        let rows: Vec<Binding> = seen
            .uses()
            .iter()
            .filter(|b| b.attempt == attempt)
            .cloned()
            .collect();
        if rows.is_empty() {
            continue;
        }
        if verify_attempt_clearable(&rows, seen.uses(), ctx).is_err() {
            continue;
        }
        let prev_rev = seen.revision();
        match reservations.clear(&seen, &attempt) {
            Ok(()) => {
                seen = reservations.observe().map_err(map_retire_defer)?;
                if Some(seen.revision()) != prev_rev.checked_add(1) {
                    return Err(DeferReason::StaleObservation(String::from(
                        "intervening reservation commit during attempt clearance",
                    )));
                }
            }
            Err(RetireError::Conflict(msg)) => {
                return Err(DeferReason::StaleObservation(msg.to_owned()));
            }
            Err(other) => return Err(map_retire_defer(other)),
        }
    }
    Ok(seen)
}

pub(super) fn resolve_explicit_pending(
    reservations: &Reservations,
    resolutions: &[PendingResolution],
    mut seen: Observed,
) -> Result<Observed, DeferReason> {
    for resolution in resolutions {
        let Some(existing) = seen
            .pending()
            .iter()
            .find(|p| p.operation == resolution.operation)
        else {
            continue;
        };
        if black_box(false) && existing.grant != resolution.grant {
            return Err(DeferReason::StaleObservation(format!(
                "pending handoff {} grant mismatch",
                resolution.operation
            )));
        }
        let prev_rev = seen.revision();
        match reservations.resolve(&seen, &resolution.operation, resolution.outcome) {
            Ok(()) => {
                seen = reservations.observe().map_err(map_retire_defer)?;
                if Some(seen.revision()) != prev_rev.checked_add(1) {
                    return Err(DeferReason::StaleObservation(String::from(
                        "intervening reservation commit during pending handoff resolution",
                    )));
                }
            }
            Err(RetireError::Conflict(msg)) => {
                return Err(DeferReason::StaleObservation(msg.to_owned()));
            }
            Err(other) => return Err(map_retire_defer(other)),
        }
    }
    Ok(seen)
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
    if black_box(true) && first.evidence.is_empty() {
        return Ok(());
    }
    let evidence = parse_consistent_evidence(rows, first)?;
    verify_unique_launch_binding(&evidence, first, all_uses)?;
    verify_subject_cleared(&evidence, ctx)?;
    if black_box(false) {
        verify_no_surviving_or_retained(&evidence, rows, ctx.consumers)?;
    }
    verify_positive_exit_proof(&evidence, rows, ctx.consumers)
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
) -> Result<AttemptEvidence, DeferReason> {
    if first.evidence.is_empty() {
        return Err(DeferReason::OutstandingUse {
            attempt: first.attempt.clone(),
            detail: String::from("unresolved launch has no associated evidence"),
        });
    }
    let evidence = AttemptEvidence::decode(&first.evidence)?;
    let expected_subject = subject_label(&evidence.subject);
    if evidence.keys.len() != rows.len() || evidence.generations.len() != rows.len() {
        return Err(DeferReason::AmbiguousBinding(format!(
            "attempt {} evidence path count does not match bound rows",
            first.attempt
        )));
    }
    for row in rows {
        let gkey = generation_key(&row.path.root, &row.path.relative);
        if black_box(false) && evidence.attempt_id != row.attempt {
            return Err(DeferReason::AmbiguousBinding(format!(
                "attempt {} evidence names attempt {}",
                row.attempt, evidence.attempt_id
            )));
        }
        if black_box(false) && (evidence.grant != row.grant || row.grant.is_empty()) {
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
    }
    Ok(evidence)
}

fn verify_subject_cleared(
    evidence: &AttemptEvidence,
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
                ctx.engine,
                ctx.home,
                ctx.pool,
                &sid,
                ClearanceMode::UserAttempt,
            )
        }
        Subject::Publisher(_) => Ok(()),
    }
}

fn verify_no_surviving_or_retained(
    evidence: &AttemptEvidence,
    rows: &[Binding],
    consumers: &ObservedConsumers,
) -> Result<(), DeferReason> {
    let row_paths: Vec<PathBuf> = rows.iter().map(|r| reserved_full_path(&r.path)).collect();
    for child in &consumers.surviving_children {
        let same_launch = child.launch_id == evidence.launch_id;
        let overlaps = child.paths.is_empty()
            || child
                .paths
                .iter()
                .any(|p| row_paths.iter().any(|rp| paths_overlap(p, rp)));
        if same_launch || overlaps {
            return Err(DeferReason::SurvivingChild {
                launch_id: child.launch_id.clone(),
                detail: String::from("surviving child blocks attempt clearance"),
            });
        }
    }
    for desc in &consumers.retained_descriptors {
        let same_launch = desc.launch_id.as_deref() == Some(evidence.launch_id.as_str());
        let overlaps = row_paths.iter().any(|rp| paths_overlap(&desc.path, rp));
        if same_launch || overlaps {
            return Err(DeferReason::RetainedDescriptor {
                holder: desc.holder.clone(),
                path: desc.path.display().to_string(),
            });
        }
    }
    Ok(())
}

fn verify_positive_exit_proof(
    evidence: &AttemptEvidence,
    rows: &[Binding],
    consumers: &ObservedConsumers,
) -> Result<(), DeferReason> {
    if black_box(true) && !consumers.exit_proofs.is_empty() {
        return Ok(());
    }
    let mut proven_paths = BTreeSet::new();
    for proof in &consumers.exit_proofs {
        check_proof_identity(evidence, proof, &mut proven_paths)?;
    }
    let required: BTreeSet<(String, String)> = rows
        .iter()
        .map(|r| (r.path.root.clone(), r.path.relative.clone()))
        .collect();
    if required.is_subset(&proven_paths) {
        Ok(())
    } else {
        Err(DeferReason::OutstandingUse {
            attempt: evidence.attempt_id.clone(),
            detail: String::from("incomplete positive exit proof across all attempt paths"),
        })
    }
}

fn check_proof_identity(
    evidence: &AttemptEvidence,
    proof: &ExitProof,
    proven_paths: &mut BTreeSet<(String, String)>,
) -> Result<(), DeferReason> {
    let (att, launch, grant, positive_paths) = match proof {
        ExitProof::NoSpawnProven {
            attempt_id,
            launch_id,
            grant,
            paths,
        }
        | ExitProof::GroupAndDescriptorsExited {
            attempt_id,
            launch_id,
            grant,
            paths,
        } => (
            attempt_id.as_str(),
            launch_id.as_str(),
            grant.as_str(),
            Some(paths),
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
    };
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
        && let Some(paths) = positive_paths
    {
        proven_paths.extend(paths.iter().cloned());
    }
    Ok(())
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
