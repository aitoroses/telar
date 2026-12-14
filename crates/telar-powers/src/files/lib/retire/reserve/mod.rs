mod codec;
mod paths;
mod state;
mod store;

#[cfg(test)]
#[path = "../../../../../tests/unit/reserve_test.rs"]
mod tests;

use self::codec::{Dec, Enc};
use self::paths::{Check, admit, enroll, establish, hold, lexical, pick, settle};
use self::state::State;
use self::store::{Share, Txn, begin, create};
use super::census::Ident;
use super::{Checked, FilesPower, MAX_INSTANCE, MAX_KEY, MAX_OPERATION, bounded};
use crate::files::RetireError::{Conflict, Io, Rejected};
use crate::files::fresh_nonce;
use std::fs::File;
use telar_core::protocol::sha256_bytes_hex;

const ANCHOR: &str = "telar.reserve.anchor/1";
const STALE: &str = "the observation is stale; observe again";

type Picked<'s> = Vec<(ReservedPath, &'s str)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reserve {
    pub out: FilesPower,
    pub key: String,
    pub relative: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attempt {
    pub seat: String,
    pub purpose: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReservedPath {
    pub root: String,
    pub relative: String,
    pub generation: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub attempt: String,
    pub grant: String,
    pub path: ReservedPath,
    pub key: String,
    pub seat: String,
    pub purpose: String,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub operation: String,
    pub grant: String,
    pub paths: Vec<ReservedPath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    instance: String,
    root: String,
    files: [Ident; 4],
    nonce: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Reservations {
    state: FilesPower,
    anchor: Anchor,
}

#[derive(Debug)]
pub struct Observed {
    nonce: Vec<u8>,
    revision: u64,
    state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Aborted,
    Transferred,
}

#[derive(Debug)]
pub struct CacheUse {
    owner: Reservations,
    attempt: String,
    grant: Option<String>,
    locks: Vec<File>,
}

#[derive(Debug)]
pub struct Handoff {
    owner: Reservations,
    operation: String,
    grant: Option<String>,
    locks: Vec<File>,
}

impl Binding {
    fn agrees(&self, other: &Self) -> bool {
        (&self.grant, &self.seat, &self.purpose, &self.evidence)
            == (&other.grant, &other.seat, &other.purpose, &other.evidence)
    }
}

impl Anchor {
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut enc = Enc::new(ANCHOR);
        enc.text(&self.instance).text(&self.root).bytes(&self.nonce);
        self.files
            .iter()
            .fold(&mut enc, |enc, id| enc.ident(*id))
            .seal()
    }

    pub fn from_bytes(raw: &[u8]) -> Checked<Self> {
        let mut dec = Dec::open(raw, ANCHOR)?;
        let (instance, root) = (dec.text(MAX_INSTANCE)?, dec.text(MAX_KEY)?);
        let nonce = dec.bytes(64)?.to_vec();
        let files = [dec.ident()?, dec.ident()?, dec.ident()?, dec.ident()?];
        dec.end()?;
        Ok(Self {
            instance,
            root,
            files,
            nonce,
        })
    }
}

impl Reservations {
    pub fn enroll(state: &FilesPower, instance: &str) -> Checked<(Self, Anchor)> {
        bounded(instance, MAX_INSTANCE)?;
        let anchor = create(state, instance)?;
        let owner = Self {
            state: state.clone(),
            anchor: anchor.clone(),
        };
        Ok((owner, anchor))
    }

    pub fn reopen(state: &FilesPower, anchor: &Anchor) -> Checked<Self> {
        if state.root().to_str() != Some(anchor.root.as_str()) {
            return Err(Conflict("the state grant is not the anchor's"));
        }
        let owner = Self {
            state: state.clone(),
            anchor: anchor.clone(),
        };
        begin(&owner).map(|_txn| owner)
    }

    pub fn extend(&self, set: &[Reserve]) -> Checked<()> {
        set.iter().try_for_each(|item| lexical(item).map(drop))?;
        if set.is_empty() {
            return Ok(());
        }
        let mut txn = begin(self)?;
        enroll(&mut txn, set, &self.anchor.nonce)?;
        txn.commit(&self.anchor)
    }

    pub fn observe(&self) -> Checked<Observed> {
        let txn = begin(self)?;
        let (nonce, revision) = (self.anchor.nonce.clone(), txn.revision);
        Ok(Observed {
            nonce,
            revision,
            state: txn.state,
        })
    }

    pub fn try_use(&self, set: &[Reserve], attempt: &Attempt) -> Checked<CacheUse> {
        let fields = [&attempt.seat, &attempt.purpose, &attempt.id];
        fields
            .into_iter()
            .try_for_each(|field| bounded(field, MAX_INSTANCE))?;
        let grant = fresh_grant(set)?;
        let locks = self.acquire(set, Share::Shared, |state, picked| {
            if state.uses.iter().any(|b| b.attempt == attempt.id) {
                return Err(Conflict("the attempt is already bound"));
            }
            for (path, key) in picked {
                state.uses.push(Binding {
                    attempt: attempt.id.clone(),
                    grant: grant.clone().unwrap_or_default(),
                    path,
                    key: key.to_owned(),
                    seat: attempt.seat.clone(),
                    purpose: attempt.purpose.clone(),
                    evidence: String::new(),
                });
            }
            state
                .uses
                .sort_by(|a, b| (&a.attempt, &a.path).cmp(&(&b.attempt, &b.path)));
            Ok(())
        })?;
        let (owner, attempt) = (self.clone(), attempt.id.clone());
        Ok(CacheUse {
            owner,
            attempt,
            grant,
            locks,
        })
    }

    pub fn try_handoff(&self, set: &[Reserve], operation: &str) -> Checked<Handoff> {
        bounded(operation, MAX_OPERATION)?;
        let grant = fresh_grant(set)?;
        let locks = self.acquire(set, Share::Exclusive, |state, picked| {
            if state.pending.iter().any(|p| p.operation == operation) {
                return Err(Conflict("the operation is already pending"));
            }
            let mut paths: Vec<ReservedPath> = picked.into_iter().map(|(path, _)| path).collect();
            paths.sort();
            let (operation, grant) = (operation.to_owned(), grant.clone().unwrap_or_default());
            state.pending.push(Pending {
                operation,
                grant,
                paths,
            });
            state.pending.sort_by(|a, b| a.operation.cmp(&b.operation));
            Ok(())
        })?;
        let (owner, operation) = (self.clone(), operation.to_owned());
        Ok(Handoff {
            owner,
            operation,
            grant,
            locks,
        })
    }

    fn acquire<'s, F>(&self, set: &'s [Reserve], share: Share, record: F) -> Checked<Vec<File>>
    where
        F: FnOnce(&mut State, Picked<'s>) -> Checked<()>,
    {
        if set.is_empty() {
            return Ok(Vec::new());
        }
        let mut txn = begin(self)?;
        let picked = pick(&txn.state, set)?;
        let rows: Vec<usize> = picked.iter().map(|(at, _)| *at).collect();
        let locks = admit(&mut txn, &rows, share, &self.anchor.nonce)?;
        let paths = picked.iter().filter_map(|(at, key)| {
            let row = txn.state.paths.get(*at)?;
            Some((row.reserved(), *key))
        });
        let paths = paths.collect();
        record(&mut txn.state, paths)?;
        txn.commit(&self.anchor)?;
        Ok(locks)
    }

    pub fn clear(&self, seen: &Observed, attempt: &str) -> Checked<()> {
        let mut txn = self.fresh(seen)?;
        if !txn.state.uses.iter().any(|b| b.attempt == attempt) {
            return Err(Rejected("no binding has that attempt"));
        }
        txn.state.uses.retain(|b| b.attempt != attempt);
        txn.commit(&self.anchor)
    }

    pub fn resolve(&self, seen: &Observed, operation: &str, outcome: Outcome) -> Checked<()> {
        self.settle_pending(seen, operation, None, outcome)
    }

    fn settle_pending(
        &self,
        seen: &Observed,
        operation: &str,
        grant: Option<&str>,
        outcome: Outcome,
    ) -> Checked<()> {
        let mut txn = self.fresh(seen)?;
        let at = txn
            .state
            .pending
            .iter()
            .position(|p| p.operation == operation);
        let pending = txn
            .state
            .pending
            .remove(at.ok_or(Rejected("no handoff has that operation"))?);
        if grant.is_some_and(|grant| grant != pending.grant) {
            return Err(Conflict("the handoff guard is stale"));
        }
        let paths = pending.paths.iter();
        let rows = paths
            .map(|p| txn.state.row(p))
            .collect::<Checked<Vec<_>>>()?;
        let held = hold(&txn, &rows, Share::Exclusive, &self.anchor.nonce)?;
        for row in rows {
            settle(
                txn.state.paths.get_mut(row).ok_or(Rejected(STALE))?,
                outcome,
            )?;
        }
        txn.commit(&self.anchor)?;
        drop(held);
        Ok(())
    }

    fn fresh(&self, seen: &Observed) -> Checked<Txn> {
        let txn = begin(self)?;
        if seen.nonce != self.anchor.nonce
            || seen.revision != txn.revision
            || seen.state != txn.state
        {
            return Err(Conflict(STALE));
        }
        Ok(txn)
    }
}

impl Observed {
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    #[must_use]
    pub fn uses(&self) -> &[Binding] {
        &self.state.uses
    }

    #[must_use]
    pub fn pending(&self) -> &[Pending] {
        &self.state.pending
    }
}

impl CacheUse {
    pub fn associate(&self, evidence: &str) -> Checked<()> {
        bounded(evidence, MAX_KEY)?;
        let Some(grant) = &self.grant else {
            return Ok(());
        };
        let mut txn = begin(&self.owner)?;
        let rows = guarded(&txn.state, &self.attempt, grant)?;
        establish(&mut txn.state, &rows, Check::Guard)?;
        for row in &mut txn.state.uses {
            if (&row.attempt, &row.grant) != (&self.attempt, grant) {
                continue;
            }
            if !row.evidence.is_empty() {
                return Err(Conflict("the attempt already has evidence"));
            }
            evidence.clone_into(&mut row.evidence);
        }
        txn.commit(&self.owner.anchor)
    }

    pub fn finish(self, seen: &Observed) -> Checked<()> {
        let Self {
            owner,
            attempt,
            grant,
            locks,
        } = self;
        let Some(grant) = grant else {
            return Ok(());
        };
        let mut txn = owner.fresh(seen)?;
        let rows = guarded(&txn.state, &attempt, &grant)?;
        establish(&mut txn.state, &rows, Check::Guard)?;
        txn.state
            .uses
            .retain(|b| (&b.attempt, &b.grant) != (&attempt, &grant));
        txn.commit(&owner.anchor)?;
        drop(locks);
        Ok(())
    }
}

impl Handoff {
    pub fn resolve(self, seen: &Observed, outcome: Outcome) -> Checked<()> {
        let Self {
            owner,
            operation,
            grant,
            locks,
        } = self;
        let Some(grant) = grant else {
            return Ok(());
        };
        drop(locks);
        owner.settle_pending(seen, &operation, Some(&grant), outcome)
    }
}

fn fresh_grant(set: &[Reserve]) -> Checked<Option<String>> {
    if set.is_empty() {
        return Ok(None);
    }
    let nonce = fresh_nonce().map_err(|err| Io(err.to_string()))?;
    Ok(Some(sha256_bytes_hex(&nonce)))
}

fn guarded(state: &State, attempt: &str, grant: &str) -> Checked<Vec<usize>> {
    let ours = state
        .uses
        .iter()
        .filter(|b| (&*b.attempt, &*b.grant) == (attempt, grant));
    let rows = ours
        .map(|b| state.row(&b.path))
        .collect::<Checked<Vec<_>>>()?;
    if rows.is_empty() {
        return Err(Conflict("the guard's binding is gone"));
    }
    Ok(rows)
}
