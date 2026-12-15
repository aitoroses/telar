mod codec;
mod enroll;
mod paths;
mod state;
mod store;

#[cfg(test)]
#[path = "../../../../../tests/unit/reserve_test.rs"]
mod tests;

#[cfg(test)]
#[path = "../../../../../tests/unit/reserve_enroll_test.rs"]
mod enroll_tests;

use self::codec::{Dec, Enc};
use self::enroll::{
    ANCHOR_V1, ANCHOR_V2, CREATION_V1, MAX_ANCHOR_BYTES, MAX_CREATION_BYTES, NONCE_LEN, SEED_LEN,
    canonical_root, distinct_idents, enroll_store, prepare_fresh, verify_reopen_inputs,
};
use self::paths::{Check, admit, enroll, establish, hold, lexical, pick, settle};
use self::state::State;
use self::store::{Share, Txn, begin};
use super::census::Ident;
use super::{Checked, FilesPower, MAX_INSTANCE, MAX_KEY, MAX_OPERATION, bounded};
use crate::files::RetireError::{Conflict, Io, Rejected};
use crate::files::fresh_nonce;
use core::fmt;
use std::fs::File;
use telar_core::protocol::sha256_bytes_hex;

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

#[derive(Clone, PartialEq, Eq)]
pub struct Creation {
    instance: String,
    root: String,
    root_id: Ident,
    root_mount: u64,
    seed: Vec<u8>,
}

pub struct Fresh {
    creation: Creation,
}

pub enum Enrollment<'a, F = fn(&[u8]) -> Checked<Vec<u8>>> {
    Start { fresh: Fresh, confirm: F },
    Resume(&'a Creation),
}

#[derive(Clone, PartialEq, Eq)]
pub struct Anchor {
    instance: String,
    root: String,
    root_id: Ident,
    root_mount: u64,
    files: [Ident; 4],
    nonce: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Reservations {
    state: FilesPower,
    anchor: Anchor,
}

pub struct Observed {
    nonce: Vec<u8>,
    revision: u64,
    state: State,
}

impl fmt::Debug for Creation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Creation(<redacted>)")
    }
}

impl fmt::Debug for Fresh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fresh(<redacted>)")
    }
}

impl<F> fmt::Debug for Enrollment<'_, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start { .. } => f.write_str("Enrollment::Start(<redacted>)"),
            Self::Resume(_) => f.write_str("Enrollment::Resume(<redacted>)"),
        }
    }
}

impl fmt::Debug for Anchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Anchor(<redacted>)")
    }
}

impl fmt::Debug for Observed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Observed")
            .field("revision", &self.revision)
            .field("uses", &self.state.uses.len())
            .field("pending", &self.state.pending.len())
            .finish_non_exhaustive()
    }
}

impl Fresh {
    #[must_use]
    pub const fn creation(&self) -> &Creation {
        &self.creation
    }
}

impl<F: FnOnce(&[u8]) -> Checked<Vec<u8>>> Enrollment<'_, F> {
    #[must_use]
    pub const fn start(fresh: Fresh, confirm: F) -> Self {
        Self::Start { fresh, confirm }
    }
}

impl<'a> Enrollment<'a, fn(&[u8]) -> Checked<Vec<u8>>> {
    #[must_use]
    pub const fn resume(creation: &'a Creation) -> Self {
        Self::Resume(creation)
    }
}

impl Creation {
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut enc = Enc::new(CREATION_V1);
        enc.text(&self.instance)
            .text(&self.root)
            .ident(self.root_id)
            .num(self.root_mount)
            .bytes(&self.seed)
            .seal()
    }

    pub fn from_bytes(raw: &[u8]) -> Checked<Self> {
        if raw.len() > MAX_CREATION_BYTES {
            return Err(Rejected("a reservation record exceeds its bounds"));
        }
        let (magic, mut dec) = Dec::open_any(raw, 64)?;
        if magic != CREATION_V1 {
            return Err(Rejected("unsupported reservation creation version"));
        }
        let (instance, root) = (dec.text(MAX_INSTANCE)?, dec.text(MAX_KEY)?);
        let (root_id, root_mount) = (dec.ident()?, dec.num()?);
        let seed = dec.bytes(SEED_LEN)?.to_vec();
        dec.end()?;
        let malformed = |_| Rejected("a reservation record is malformed");
        bounded(&instance, MAX_INSTANCE).map_err(malformed)?;
        canonical_root(&root).map_err(malformed)?;
        if seed.len() != SEED_LEN {
            return Err(Rejected("a reservation record is malformed"));
        }
        Ok(Self {
            instance,
            root,
            root_id,
            root_mount,
            seed,
        })
    }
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
    pub(super) fn from_parts(creation: &Creation, files: [Ident; 4], nonce: Vec<u8>) -> Self {
        Self {
            instance: creation.instance.clone(),
            root: creation.root.clone(),
            root_id: creation.root_id,
            root_mount: creation.root_mount,
            files,
            nonce,
        }
    }

    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut enc = Enc::new(ANCHOR_V2);
        enc.text(&self.instance)
            .text(&self.root)
            .ident(self.root_id)
            .num(self.root_mount)
            .bytes(&self.nonce);
        self.files
            .iter()
            .fold(&mut enc, |enc, id| enc.ident(*id))
            .seal()
    }

    pub fn from_bytes(raw: &[u8]) -> Checked<Self> {
        if raw.len() > MAX_ANCHOR_BYTES {
            return Err(Rejected("a reservation record exceeds its bounds"));
        }
        let (magic, mut dec) = Dec::open_any(raw, 64)?;
        if magic == ANCHOR_V1 {
            return Err(Rejected(
                "legacy v1 reservation anchor lacks physical root binding",
            ));
        }
        if magic != ANCHOR_V2 {
            return Err(Rejected("unsupported reservation anchor version"));
        }
        let (instance, root) = (dec.text(MAX_INSTANCE)?, dec.text(MAX_KEY)?);
        let (root_id, root_mount) = (dec.ident()?, dec.num()?);
        let nonce = dec.bytes(NONCE_LEN)?.to_vec();
        let files = [dec.ident()?, dec.ident()?, dec.ident()?, dec.ident()?];
        dec.end()?;
        let malformed = |_| Rejected("a reservation record is malformed");
        bounded(&instance, MAX_INSTANCE).map_err(malformed)?;
        canonical_root(&root).map_err(malformed)?;
        if nonce.len() != NONCE_LEN {
            return Err(Rejected("a reservation record is malformed"));
        }
        distinct_idents(root_id, &files)?;
        Ok(Self {
            instance,
            root,
            root_id,
            root_mount,
            files,
            nonce,
        })
    }
}

impl Reservations {
    pub fn prepare(state: &FilesPower, expected_instance: &str) -> Checked<Fresh> {
        prepare_fresh(state, expected_instance)
    }

    pub fn enroll<F>(
        state: &FilesPower,
        expected_instance: &str,
        mode: Enrollment<'_, F>,
    ) -> Checked<(Self, Anchor)>
    where
        F: FnOnce(&[u8]) -> Checked<Vec<u8>>,
    {
        let anchor = enroll_store(state, expected_instance, mode)?;
        let owner = Self {
            state: state.clone(),
            anchor: anchor.clone(),
        };
        Ok((owner, anchor))
    }

    pub fn reopen(
        state: &FilesPower,
        expected_instance: &str,
        expected_creation: &Creation,
        anchor: &Anchor,
    ) -> Checked<Self> {
        verify_reopen_inputs(state, expected_instance, expected_creation, anchor)?;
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
        txn.state
            .uses
            .retain(|b| (&b.attempt, &b.grant) != (&attempt, &grant));
        establish(&mut txn.state, &rows, Check::Guard)?;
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
