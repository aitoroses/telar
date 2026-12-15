use super::super::census::Ident;
use super::super::{Checked, MAX_KEY};
use super::codec::{Dec, Enc};
use super::{Anchor, Binding, Pending, ReservedPath};
use crate::files::RetireError::Rejected;
use std::collections::{BTreeMap, BTreeSet};

const MAGIC: &str = "telar.reserve.snapshot/1";
pub(super) const MAX_PATHS: usize = 256;
const MAX_USES: usize = 4096;
const MAX_PENDING: usize = 64;
const MAX_CHAIN: usize = 512;
pub(super) const TOKEN: usize = 32;
const INCONSISTENT: &str = "a reservation record is inconsistent";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PathRow {
    pub(super) root: String,
    pub(super) relative: String,
    pub(super) root_id: Ident,
    pub(super) mount: u64,
    pub(super) lock: Ident,
    pub(super) token: Vec<u8>,
    pub(super) generation: u64,
    pub(super) chain: Vec<Ident>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct State {
    pub(super) paths: Vec<PathRow>,
    pub(super) uses: Vec<Binding>,
    pub(super) pending: Vec<Pending>,
}

pub(super) fn fold(root: &str, relative: &str) -> (String, String) {
    (root.to_ascii_lowercase(), relative.to_ascii_lowercase())
}

impl PathRow {
    pub(super) fn reserved(&self) -> ReservedPath {
        let (root, relative) = (self.root.clone(), self.relative.clone());
        ReservedPath {
            root,
            relative,
            generation: self.generation,
        }
    }

    pub(super) fn parent(&self) -> &[Ident] {
        let parts = self.relative.split('/').count();
        self.chain
            .get(..parts.saturating_sub(1))
            .unwrap_or(&self.chain)
    }
}

impl State {
    pub(super) fn row(&self, path: &ReservedPath) -> Checked<usize> {
        let at = |row: &PathRow| row.root == path.root && row.relative == path.relative;
        let index = self
            .paths
            .iter()
            .position(at)
            .ok_or(Rejected(INCONSISTENT))?;
        let fresh = self.paths.get(index).map(|row| row.generation);
        if fresh != Some(path.generation) {
            return Err(Rejected(INCONSISTENT));
        }
        Ok(index)
    }

    pub(super) fn encode(&self, anchor: &Anchor, revision: u64) -> Vec<u8> {
        let mut enc = Enc::new(MAGIC);
        enc.text(&anchor.instance)
            .bytes(&anchor.nonce)
            .num(revision);
        enc.len(self.paths.len());
        for row in &self.paths {
            enc.text(&row.root).text(&row.relative).ident(row.root_id);
            enc.num(row.mount)
                .ident(row.lock)
                .bytes(&row.token)
                .num(row.generation);
            enc.len(row.chain.len());
            for ident in &row.chain {
                enc.ident(*ident);
            }
        }
        enc.len(self.uses.len());
        for b in &self.uses {
            put_path(&mut enc, &b.path)
                .text(&b.attempt)
                .text(&b.grant)
                .text(&b.key);
            enc.text(&b.seat).text(&b.purpose).text(&b.evidence);
        }
        enc.len(self.pending.len());
        for pending in &self.pending {
            enc.text(&pending.operation).text(&pending.grant);
            enc.len(pending.paths.len());
            for path in &pending.paths {
                put_path(&mut enc, path);
            }
        }
        enc.seal()
    }

    pub(super) fn decode(raw: &[u8], anchor: &Anchor, revision: u64) -> Checked<Self> {
        let mut dec = Dec::open(raw, MAGIC)?;
        let (instance, nonce) = (dec.text(MAX_KEY)?, dec.bytes(MAX_KEY)?);
        let seen_revision = dec.num()?;
        if seen_revision == 0
            || instance != anchor.instance
            || nonce != anchor.nonce
            || seen_revision != revision
        {
            return Err(Rejected("a reservation snapshot belongs elsewhere"));
        }
        let mut state = Self::default();
        for _ in 0..dec.count(MAX_PATHS)? {
            state.paths.push(take_row(&mut dec)?);
        }
        for _ in 0..dec.count(MAX_USES)? {
            let path = take_path(&mut dec)?;
            let [attempt, grant, key, seat, purpose, evidence] = texts(&mut dec)?;
            state.uses.push(Binding {
                attempt,
                grant,
                path,
                key,
                seat,
                purpose,
                evidence,
            });
        }
        for _ in 0..dec.count(MAX_PENDING)? {
            let (operation, grant) = (dec.text(MAX_KEY)?, dec.text(MAX_KEY)?);
            let count = dec.count(MAX_PATHS)?;
            let paths = (0..count)
                .map(|_| take_path(&mut dec))
                .collect::<Checked<_>>()?;
            state.pending.push(Pending {
                operation,
                grant,
                paths,
            });
        }
        dec.end()?;
        state.check()?;
        Ok(state)
    }

    pub(super) fn check(&self) -> Checked<()> {
        let folded: BTreeSet<_> = self
            .paths
            .iter()
            .map(|r| fold(&r.root, &r.relative))
            .collect();
        let locks: BTreeSet<_> = self.paths.iter().map(|row| row.lock).collect();
        let rows = folded.len() == self.paths.len()
            && locks.len() == self.paths.len()
            && (self.paths.iter()).all(|r| r.chain.len() <= MAX_CHAIN && r.token.len() == TOKEN);
        let bounded = self.paths.len() <= MAX_PATHS
            && self.uses.len() <= MAX_USES
            && self.pending.len() <= MAX_PENDING;
        let uses = self
            .uses
            .is_sorted_by(|a, b| (&a.attempt, &a.path) < (&b.attempt, &b.path))
            && (self.uses.chunk_by(|a, b| a.attempt == b.attempt))
                .all(|run| run.is_sorted_by(Binding::agrees));
        let pending = self.pending.is_sorted_by(|a, b| a.operation < b.operation)
            && (self.pending.iter())
                .all(|p| !p.paths.is_empty() && p.paths.is_sorted_by(|a, b| a < b));
        let blocked = self.pending.iter().flat_map(|p| &p.paths);
        let mut held = BTreeSet::new();
        let disjoint = blocked.clone().all(|p| held.insert((&p.root, &p.relative)))
            && (self.uses.iter()).all(|b| !held.contains(&(&b.path.root, &b.path.relative)));
        let linked =
            (self.uses.iter().map(|b| &b.path).chain(blocked)).all(|p| self.row(p).is_ok());
        let mut seen = Identities::default();
        let ok = bounded && rows && uses && pending && disjoint && linked;
        if !(ok && self.paths.iter().all(|row| seen.record(row))) {
            return Err(Rejected(INCONSISTENT));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Prefix,
    Leaf,
}

type Prefix<'a> = (&'a str, &'a str);

#[derive(Default)]
struct Identities<'a> {
    by_id: BTreeMap<Ident, (Prefix<'a>, Role)>,
    by_prefix: BTreeMap<Prefix<'a>, (Ident, Role)>,
}

impl<'a> Identities<'a> {
    fn claim(&mut self, ident: Ident, prefix: Prefix<'a>, role: Role) -> bool {
        let shared = |prev| role == Role::Prefix && prev == Role::Prefix;
        let ok_id = self
            .by_id
            .insert(ident, (prefix, role))
            .is_none_or(|(p, r)| shared(r) && p == prefix);
        let ok_prefix = self
            .by_prefix
            .insert(prefix, (ident, role))
            .is_none_or(|(id, r)| shared(r) && id == ident);
        ok_id && ok_prefix
    }

    fn record(&mut self, row: &'a PathRow) -> bool {
        let parts = row.relative.split('/').count();
        if row.root.is_empty()
            || row.relative.split('/').any(str::is_empty)
            || row.chain.len() > parts
            || !self.claim(row.root_id, (&row.root, ""), Role::Prefix)
        {
            return false;
        }
        let ends = row
            .relative
            .match_indices('/')
            .map(|(at, _)| at)
            .chain([row.relative.len()]);
        row.chain.iter().zip(ends).all(|(&ident, end)| {
            let role = if end == row.relative.len() {
                Role::Leaf
            } else {
                Role::Prefix
            };
            row.relative
                .get(..end)
                .is_some_and(|p| self.claim(ident, (&row.root, p), role))
        })
    }
}

fn put_path<'e>(enc: &'e mut Enc, path: &ReservedPath) -> &'e mut Enc {
    enc.text(&path.root)
        .text(&path.relative)
        .num(path.generation)
}

fn take_path(dec: &mut Dec<'_>) -> Checked<ReservedPath> {
    let (root, relative) = (dec.text(MAX_KEY)?, dec.text(MAX_KEY)?);
    let generation = dec.num()?;
    Ok(ReservedPath {
        root,
        relative,
        generation,
    })
}

fn take_row(dec: &mut Dec<'_>) -> Checked<PathRow> {
    let (root, relative, root_id) = (dec.text(MAX_KEY)?, dec.text(MAX_KEY)?, dec.ident()?);
    let (mount, lock, token) = (dec.num()?, dec.ident()?, dec.bytes(TOKEN)?.to_vec());
    let generation = dec.num()?;
    let count = dec.count(MAX_CHAIN)?;
    let chain = (0..count).map(|_| dec.ident()).collect::<Checked<_>>()?;
    Ok(PathRow {
        root,
        relative,
        root_id,
        mount,
        lock,
        token,
        generation,
        chain,
    })
}

fn texts<const N: usize>(dec: &mut Dec<'_>) -> Checked<[String; N]> {
    let mut out = [const { String::new() }; N];
    for slot in &mut out {
        *slot = dec.text(MAX_KEY)?;
    }
    Ok(out)
}
