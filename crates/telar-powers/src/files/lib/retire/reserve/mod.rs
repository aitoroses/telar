mod codec;
mod state;
mod store;

#[cfg(test)]
#[path = "../../../../../tests/unit/reserve_test.rs"]
mod tests;

use self::codec::{Dec, Enc};
use self::state::State;
use self::store::{begin, create};
use super::census::Ident;
use super::{Checked, FilesPower, MAX_INSTANCE, MAX_KEY, bounded};
use crate::files::RetireError::Conflict;

const ANCHOR: &str = "telar.reserve.anchor/1";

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
    revision: u64,
    state: State,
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

    pub fn observe(&self) -> Checked<Observed> {
        let txn = begin(self)?;
        let (revision, state) = (txn.revision, txn.state);
        Ok(Observed { revision, state })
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
