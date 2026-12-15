use super::guard::ActivePathToken;
use super::reconcile::map_retire_defer;
use super::{AttemptEvidence, DeferReason};
use core::cell::RefCell;
use telar_powers::files::{CacheUse, Reservations, ReservedPath, RetireSelection};

#[derive(Debug)]
pub(in super::super) struct ReservedUsePermit {
    reservations: Reservations,
    guard: CacheUse,
    path_token: ActivePathToken,
    paths: Vec<ReservedPath>,
    evidence: AttemptEvidence,
}

impl ReservedUsePermit {
    pub(super) const fn new(
        reservations: Reservations,
        guard: CacheUse,
        path_token: ActivePathToken,
        paths: Vec<ReservedPath>,
        evidence: AttemptEvidence,
    ) -> Self {
        Self {
            reservations,
            guard,
            path_token,
            paths,
            evidence,
        }
    }

    pub(in super::super) fn associate(self) -> Result<AssociatedUsePermit, DeferReason> {
        let Self {
            reservations,
            guard,
            path_token,
            paths,
            evidence,
        } = self;
        let encoded = evidence.encode()?;
        guard.associate(&encoded).map_err(map_retire_defer)?;
        Ok(AssociatedUsePermit {
            reservations,
            guard: RefCell::new(Some(guard)),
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

#[derive(Debug)]
pub(in super::super) struct AssociatedUsePermit {
    reservations: Reservations,
    guard: RefCell<Option<CacheUse>>,
    _path_token: ActivePathToken,
    paths: Vec<ReservedPath>,
    evidence: AttemptEvidence,
}

impl AssociatedUsePermit {
    pub(in super::super) fn finish(&self) -> bool {
        if let Some(guard) = self.guard.borrow_mut().take()
            && let Ok(seen) = self.reservations.observe()
        {
            drop(guard.finish(&seen));
        }
        false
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
