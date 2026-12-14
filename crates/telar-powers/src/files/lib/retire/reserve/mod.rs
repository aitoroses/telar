mod codec;
mod paths;
mod state;
mod store;

use self::codec::{Dec, Enc};
use self::paths::{admit, enroll, hold, lexical, pick, settle};
use self::state::State;
use self::store::{Share, Txn, begin, create};
use super::census::Ident;
use super::{Checked, FilesPower, MAX_INSTANCE, MAX_KEY, MAX_OPERATION, bounded};
use crate::files::RetireError::{Conflict, Invalid, Rejected};
use std::fs::File;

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
    pub path: ReservedPath,
    pub key: String,
    pub seat: String,
    pub purpose: String,
    pub evidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub operation: String,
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
    locks: Vec<File>,
}

#[derive(Debug)]
pub struct Handoff {
    owner: Reservations,
    operation: String,
    locks: Vec<File>,
}

impl Binding {
    fn agrees(&self, other: &Self) -> bool {
        (&self.seat, &self.purpose, &self.evidence)
            == (&other.seat, &other.purpose, &other.evidence)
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
    pub fn enroll(state: &FilesPower, instance: &str, set: &[Reserve]) -> Checked<(Self, Anchor)> {
        bounded(instance, MAX_INSTANCE)?;
        set.iter().try_for_each(|item| lexical(item).map(drop))?;
        if set.is_empty() {
            return Err(Invalid("nothing to enroll"));
        }
        let anchor = create(state, instance)?;
        let owner = Self {
            state: state.clone(),
            anchor,
        };
        owner.extend(set)?;
        let anchor = owner.anchor.clone();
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
        let mut txn = begin(self)?;
        enroll(&mut txn, set)?;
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
        let locks = self.acquire(set, Share::Shared, |state, picked| {
            if state.uses.iter().any(|b| b.attempt == attempt.id) {
                return Err(Conflict("the attempt is already bound"));
            }
            for (path, key) in picked {
                state.uses.push(Binding {
                    attempt: attempt.id.clone(),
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
        Ok(CacheUse {
            owner: self.clone(),
            attempt: attempt.id.clone(),
            locks,
        })
    }

    pub fn try_handoff(&self, set: &[Reserve], operation: &str) -> Checked<Handoff> {
        bounded(operation, MAX_OPERATION)?;
        let locks = self.acquire(set, Share::Exclusive, |state, picked| {
            if state.pending.iter().any(|p| p.operation == operation) {
                return Err(Conflict("the operation is already pending"));
            }
            let mut paths: Vec<ReservedPath> = picked.into_iter().map(|(path, _)| path).collect();
            paths.sort();
            state.pending.push(Pending {
                operation: operation.to_owned(),
                paths,
            });
            state.pending.sort_by(|a, b| a.operation.cmp(&b.operation));
            Ok(())
        })?;
        Ok(Handoff {
            owner: self.clone(),
            operation: operation.to_owned(),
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
        let locks = admit(&mut txn, &rows, share)?;
        let paths = picked
            .iter()
            .filter_map(|(at, key)| Some((txn.state.paths.get(*at)?.reserved(), *key)));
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
        let mut txn = self.fresh(seen)?;
        let at = txn
            .state
            .pending
            .iter()
            .position(|p| p.operation == operation);
        let at = at.ok_or(Rejected("no handoff has that operation"))?;
        let pending = txn.state.pending.remove(at);
        let rows = pending.paths.iter().map(|p| txn.state.row(p));
        let rows = rows.collect::<Checked<Vec<_>>>()?;
        let held = hold(&txn, &rows, Share::Exclusive)?;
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
        let mut txn = begin(&self.owner)?;
        let rows = txn
            .state
            .uses
            .iter_mut()
            .filter(|b| b.attempt == self.attempt);
        let mut rows = rows.peekable();
        if rows.peek().is_none() {
            return Err(Rejected("the binding is missing"));
        }
        for row in rows {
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
            locks,
        } = self;
        drop(locks);
        owner.clear(seen, &attempt)
    }
}

impl Handoff {
    pub fn resolve(self, seen: &Observed, outcome: Outcome) -> Checked<()> {
        let Self {
            owner,
            operation,
            locks,
        } = self;
        drop(locks);
        owner.resolve(seen, &operation, outcome)
    }
}
