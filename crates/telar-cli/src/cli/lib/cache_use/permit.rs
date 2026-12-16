use super::coverage::build_coverage;
use super::decision::{CurrentContext, Decision};
use super::guard::{
    ActivePathToken, check_acquired_generations, check_shared_preconditions, matching_unused_rows,
    observe_store, unwind_shared_checked, verify_associate_delta,
};
use super::physical::{PhysicalWitness, merge_continuous_witness};
use super::reconcile::map_retire_defer;
use super::{AttemptEvidence, DeferReason, PolicyOutcome, SharedUseRequest};
use core::fmt;
use std::collections::BTreeMap;
use telar_powers::files::{
    Binding, CacheUse, Observed, Reservations, ReservedPath, RetireSelection,
};

pub(in super::super) struct ReservedUsePermit<'a> {
    decision: Decision<'a>,
    req: SharedUseRequest,
    reservations: Reservations,
    guard: CacheUse,
    path_token: ActivePathToken,
    paths: Vec<ReservedPath>,
    evidence: AttemptEvidence,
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
        decision: Decision<'a>,
        req: SharedUseRequest,
        (reservations, guard, path_token): (Reservations, CacheUse, ActivePathToken),
        (paths, evidence): (Vec<ReservedPath>, AttemptEvidence),
    ) -> Self {
        Self {
            decision,
            req,
            reservations,
            guard,
            path_token,
            paths,
            evidence,
        }
    }

    pub(in super::super) fn associate(self) -> Result<AssociatedUsePermit, PolicyOutcome> {
        let Self {
            decision,
            req,
            reservations,
            guard,
            path_token,
            paths,
            mut evidence,
        } = self;
        let commit_res = associate_under_pin(
            &decision,
            &req,
            (&reservations, &guard),
            (&paths, &mut evidence),
        );
        match commit_res {
            Ok(()) => Ok(AssociatedUsePermit {
                _guard: guard,
                _path_token: path_token,
                paths,
                evidence,
            }),
            Err((true, outcome)) => {
                unwind_shared_checked(
                    decision.inst(),
                    &reservations,
                    guard,
                    path_token,
                    (
                        &evidence.attempt_id,
                        Some(&evidence.grant),
                        Some(paths.as_slice()),
                    ),
                );
                Err(outcome)
            }
            Err((false, outcome)) => {
                drop(guard);
                drop(path_token);
                Err(outcome)
            }
        }
    }

    pub(in super::super) fn cancel_before_exposure(self) -> Result<(), DeferReason> {
        let Self {
            decision,
            reservations,
            guard,
            path_token,
            paths,
            evidence,
            ..
        } = self;
        let pin = decision.inst().try_pin_writers().map_err(|o| match o {
            PolicyOutcome::Deferred(r) => r,
            PolicyOutcome::Denied(r) => DeferReason::StaleObservation(format!("{r:?}")),
        })?;
        let seen = reservations.observe().map_err(map_retire_defer)?;
        if !matching_unused_rows(
            &seen,
            &evidence.attempt_id,
            Some(&evidence.grant),
            Some(&paths),
        ) {
            drop(pin);
            drop(path_token);
            return Err(DeferReason::StaleObservation(String::from(
                "unexposed reservation rows no longer match permit before cancel",
            )));
        }
        let res = guard.finish(&seen).map_err(map_retire_defer);
        if res.is_ok()
            && let Ok(after) = reservations.observe()
        {
            decision.inst().on_reservation_commit(after.revision());
        }
        drop(pin);
        drop(path_token);
        res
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

fn associate_under_pin(
    decision: &Decision<'_>,
    req: &SharedUseRequest,
    (reservations, guard): (&Reservations, &CacheUse),
    (paths, evidence): (&[ReservedPath], &mut AttemptEvidence),
) -> Result<(), (bool, PolicyOutcome)> {
    let base_evidence = evidence.clone();
    let mut committed = false;
    let res = decision.with_current(
        Some(reservations),
        |ctx| {
            let Some(seen_live) = ctx.observed else {
                return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
                    String::from("missing live reservation observation at associate"),
                )));
            };
            verify_associate_state(decision, (req, paths, &base_evidence), (seen_live, ctx))
        },
        |ctx| {
            commit_associate_action(
                decision,
                (reservations, guard),
                (&base_evidence, ctx),
                &mut committed,
            )
        },
    );
    match res {
        Ok((witnesses, continuity)) => {
            evidence.witnesses = witnesses;
            evidence.continuity = continuity;
            Ok(())
        }
        Err(outcome) => Err((!committed, outcome)),
    }
}

type AssociatedCommitData = (
    BTreeMap<String, PhysicalWitness>,
    Option<super::ContinuityToken>,
);

fn commit_associate_action(
    decision: &Decision<'_>,
    (reservations, guard): (&Reservations, &CacheUse),
    (base_evidence, ctx): (&AttemptEvidence, &CurrentContext<'_>),
    committed: &mut bool,
) -> Result<AssociatedCommitData, PolicyOutcome> {
    let Some(seen_live) = ctx.observed else {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("missing live reservation observation at associate"),
        )));
    };
    let fresh = decision.fold_witnesses_preview(ctx.identity_epoch)?;
    let folded = if false {
        merge_monotone_witnesses(&base_evidence.witnesses, &fresh)
    } else {
        fresh
    };
    let mut next_ev = base_evidence.clone();
    next_ev.witnesses.clone_from(&folded);
    next_ev.continuity = decision.inst().continuity_token();
    let encoded = next_ev.encode().map_err(PolicyOutcome::Deferred)?;
    guard
        .associate(&encoded)
        .map_err(|e| PolicyOutcome::Deferred(map_retire_defer(e)))?;
    *committed = true;
    let seen_post = observe_store(reservations)?;
    verify_associate_delta(
        seen_live,
        &seen_post,
        &next_ev.attempt_id,
        &next_ev.grant,
        &encoded,
    )
    .map_err(PolicyOutcome::Deferred)?;
    decision.inst().on_reservation_commit(seen_post.revision());
    Ok((folded, next_ev.continuity))
}

fn merge_monotone_witnesses(
    prior: &BTreeMap<String, PhysicalWitness>,
    fresh: &BTreeMap<String, PhysicalWitness>,
) -> BTreeMap<String, PhysicalWitness> {
    let mut out = BTreeMap::new();
    for (gkey, fresh_w) in fresh {
        let merged = prior.get(gkey).map_or_else(
            || PhysicalWitness {
                leaf: None,
                complete_ancestry: false,
                ..fresh_w.clone()
            },
            |prev_w| merge_continuous_witness(prev_w, fresh_w),
        );
        out.insert(gkey.clone(), merged);
    }
    out
}

type AssocTarget<'a> = (
    &'a SharedUseRequest,
    &'a [ReservedPath],
    &'a AttemptEvidence,
);

fn verify_associate_state(
    decision: &Decision<'_>,
    (req, paths, evidence): AssocTarget<'_>,
    (seen_live, ctx): (&Observed, &CurrentContext<'_>),
) -> Result<(), PolicyOutcome> {
    if !matching_unused_rows(
        seen_live,
        &evidence.attempt_id,
        Some(&evidence.grant),
        Some(paths),
    ) {
        return Err(PolicyOutcome::Deferred(DeferReason::StaleObservation(
            String::from("unexposed reservation rows changed before association"),
        )));
    }
    decision.verify_bound_targets(paths, &evidence.grant)?;
    let mut plan_assoc = build_coverage(
        decision.inst(),
        &ctx.membership.observer,
        &req.targets,
        &req.worker_outputs,
        (seen_live.uses(), seen_live.pending()),
    )?;
    let mut resolved = ctx.membership.clone();
    resolved.resolve_dispositions(decision.inst(), &mut plan_assoc);
    if !plan_assoc
        .seat_ids
        .is_subset(&decision.baseline().guarded_seats)
    {
        return Err(PolicyOutcome::Deferred(DeferReason::MembershipChanged(
            String::from("seat coverage widened before association"),
        )));
    }
    decision.baseline().verify_dispositions_subset(&resolved)?;
    let other_uses: Vec<Binding> = seen_live
        .uses()
        .iter()
        .filter(|b| b.attempt != req.attempt_id)
        .cloned()
        .collect();
    check_shared_preconditions(&plan_assoc, req, &other_uses)?;
    check_acquired_generations(&plan_assoc.targets, paths)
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
