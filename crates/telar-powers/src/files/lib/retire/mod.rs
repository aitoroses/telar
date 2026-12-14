mod receipt;
mod tree;

#[cfg(test)]
#[path = "retire_test.rs"]
mod tests;

use self::receipt::{COMPLETE, CONFLICT, CREATE, DETACHED, DRAINED, PREPARED, Receipt, StateDir};
use self::tree::{Census, Drain, Ident, Node, TAG, open_dir, tag_ident, walk};
use super::FilesPower;
use super::remove::{dir_names, open_root_no_follow};
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, fsync, mkdirat, renameat_with, unlinkat};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::os::fd::OwnedFd;
use thiserror::Error;

const SLOT_PREFIX: &str = ".telar-retire-";
const TREE: &str = "tree";
const MAX_INSTANCE: usize = 128;
const MAX_KEY: usize = 256;
const MAX_OPERATION: usize = 64;
const MAX_RELATIVE: usize = 1024;

type Checked<T> = Result<T, RetireError>;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RetireError {
    #[error("retirement scope is invalid: {0}")]
    Invalid(String),
    #[error("retirement candidate is rejected: {0}")]
    Rejected(String),
    #[error("retirement is deferred: {0}")]
    Deferred(String),
    #[error("retirement found a conflict and preserved every tree: {0}")]
    Conflict(String),
    #[error("retirement I/O error: {0}")]
    Io(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reclaimed {
    Absent,
    Complete {
        removed_bytes: u64,
    },
    Partial {
        removed_bytes: u64,
        error: RetireError,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetireTarget {
    pub instance: String,
    pub key: String,
    pub relative: String,
    pub operation: String,
}

#[derive(Debug, Clone)]
pub struct RetireScope {
    out: FilesPower,
    state: FilesPower,
    target: RetireTarget,
}

#[derive(Debug)]
pub struct RetireSelection {
    scope: RetireScope,
    pins: Chain,
    state: StateDir,
}

#[derive(Debug)]
pub struct Retired {
    work: Work,
}

#[derive(Debug)]
struct Chain {
    root: OwnedFd,
    parent: OwnedFd,
    leaf: OwnedFd,
    name: OsString,
    tag: Ident,
    nodes: [Node; 3],
    path: Vec<Ident>,
}

#[derive(Debug)]
struct Work {
    scope: RetireScope,
    state: StateDir,
    root: OwnedFd,
    receipt: Receipt,
    _lock: OwnedFd,
}

impl RetireScope {
    pub fn new(out: &FilesPower, state: &FilesPower, target: RetireTarget) -> Checked<Self> {
        check_text(&target.instance, MAX_INSTANCE)?;
        check_text(&target.key, MAX_KEY)?;
        check_text(&target.operation, MAX_OPERATION)?;
        check_text(&target.relative, MAX_RELATIVE)?;
        let safe = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        let bad = |part: &str| matches!(part, "" | "." | "..") || part.starts_with(SLOT_PREFIX);
        if !target.operation.bytes().all(safe) || target.relative.split('/').any(bad) {
            return Err(invalid("operation or relative path is not canonical"));
        }
        let (out, state) = (out.clone(), state.clone());
        Ok(Self { out, state, target })
    }

    pub fn select(&self) -> Checked<RetireSelection> {
        let pins = self.open_chain()?;
        let known = survey(&pins)?;
        let state = StateDir::open(&self.state, &known, &pins.path)?;
        let scope = self.clone();
        Ok(RetireSelection { scope, pins, state })
    }

    pub fn recover(&self) -> Checked<Reclaimed> {
        let operation = &self.target.operation;
        let Some(state) = StateDir::find(&self.state)? else {
            return Ok(Reclaimed::Absent);
        };
        let lock = state.lock(operation, OFlags::empty());
        if lock.is_err() && state.read(operation)?.is_none() {
            return Ok(Reclaimed::Absent);
        }
        let lock = lock?;
        let Some(receipt) = state.read(operation)? else {
            return Ok(Reclaimed::Absent);
        };
        let bound = (receipt.state_root, receipt.state) == (state.root, state.ident);
        if receipt.target != self.target || !bound || receipt.phase == CONFLICT {
            return Err(conflict("the intent is foreign or holds a conflict"));
        }
        let root = open_root(&self.out)?;
        let mut work = self.work(state, root, receipt, lock);
        work.authorized()?;
        if work.receipt.phase == PREPARED {
            work.promote().map_err(|err| work.hold(err))?;
        }
        Ok(work.finish())
    }

    fn work(&self, state: StateDir, root: OwnedFd, receipt: Receipt, lock: OwnedFd) -> Work {
        let scope = self.clone();
        Work {
            scope,
            state,
            root,
            receipt,
            _lock: lock,
        }
    }

    fn open_chain(&self) -> Checked<Chain> {
        let root = open_root(&self.out)?;
        let root_node = Node::of_fd(&root)?;
        let mut path = vec![root_node.ident];
        let (mut parent, mut parent_node) = (root.try_clone().map_err(io_error)?, root_node);
        let parts: Vec<&str> = self.target.relative.split('/').collect();
        let (last, parents) = parts.split_last().ok_or_else(|| invalid("empty path"))?;
        for part in parents {
            (parent, parent_node) = step(&parent, part, root_node.mount)?;
            path.push(parent_node.ident);
        }
        let (leaf, leaf_node) = step(&parent, last, root_node.mount)?;
        let (name, nodes) = (OsString::from(last), [root_node, parent_node, leaf_node]);
        let tag = tag_ident(&leaf)?;
        Ok(Chain {
            root,
            parent,
            leaf,
            name,
            tag,
            nodes,
            path,
        })
    }

    fn slot_name(&self) -> String {
        format!("{SLOT_PREFIX}{}", self.target.operation)
    }
}

impl RetireSelection {
    pub fn detach(self) -> Checked<Retired> {
        let fresh = self.scope.open_chain();
        let fresh = fresh.map_err(|err| conflict(err.to_string()))?;
        let idents = |chain: &Chain| (chain.nodes.map(|node| node.ident), chain.tag);
        if idents(&fresh) != idents(&self.pins) {
            return Err(conflict("the directory changed after selection"));
        }
        survey(&fresh)?;
        let state = StateDir::find(&self.scope.state)?;
        let ids = |found: &StateDir| (found.root, found.ident);
        if state.as_ref().map(ids) != Some(ids(&self.state)) {
            return Err(conflict("the retirement state changed after selection"));
        }
        let lock = self.state.lock(&self.scope.target.operation, CREATE)?;
        let (slot, receipt) = self.prepare()?;
        let root = self.pins.root.try_clone().map_err(io_error)?;
        let mut work = self.scope.work(self.state, root, receipt, lock);
        work.detach(&self.pins, &slot)
            .map_err(|err| work.hold(err))?;
        Ok(Retired { work })
    }

    fn prepare(&self) -> Checked<(OwnedFd, Receipt)> {
        let [root, parent, leaf] = self.pins.nodes;
        let name = self.scope.slot_name();
        match mkdirat(&self.pins.root, name.as_str(), Mode::RWXU) {
            Ok(()) => {}
            Err(Errno::EXIST) => return Err(deferred("the private slot already exists")),
            Err(err) => return Err(io_error(err)),
        }
        let slot = open_dir(&self.pins.root, OsStr::new(&name))?.ok_or_else(slot_missing)?;
        let slot_node = Node::of_fd(&slot)?;
        let receipt = Receipt {
            phase: PREPARED,
            target: self.scope.target.clone(),
            mount: root.mount,
            root: root.ident,
            parent: parent.ident,
            leaf: leaf.ident,
            tag: self.pins.tag,
            slot: slot_node.ident,
            state_root: self.state.root,
            state: self.state.ident,
        };
        let recorded = if slot_node.mount == root.mount {
            let synced = fsync(&self.pins.root).map_err(io_error);
            let synced = synced.and_then(|()| self.state.sync());
            synced.and_then(|()| self.state.publish(&receipt, RenameFlags::NOREPLACE))
        } else {
            Err(deferred("the private slot is on another mount"))
        };
        if let Err(err) = recorded {
            unlinkat(&self.pins.root, name.as_str(), AtFlags::REMOVEDIR).map_err(io_error)?;
            return Err(err);
        }
        Ok((slot, receipt))
    }
}

impl Retired {
    #[must_use]
    pub fn drain(self) -> Reclaimed {
        self.work.finish()
    }
}

impl Work {
    fn detach(&mut self, chain: &Chain, slot: &OwnedFd) -> Checked<()> {
        let (parent, name, pinned) = (&chain.parent, &chain.name, &chain.leaf);
        if let Err(err) = renameat_with(parent, name, slot, TREE, RenameFlags::NOREPLACE) {
            let slot_name = self.scope.slot_name();
            unlinkat(&self.root, slot_name.as_str(), AtFlags::REMOVEDIR).map_err(io_error)?;
            self.state.clear(&self.scope.target.operation)?;
            return Err(deferred(format!("the move into the slot failed: {err}")));
        }
        let moved = open_dir(slot, OsStr::new(TREE))?.ok_or_else(|| conflict("nothing moved"))?;
        let same_tag = tag_ident(&moved).ok() == Some(self.receipt.tag);
        if Node::of_fd(&moved)?.ident != Node::of_fd(pinned)?.ident || !same_tag {
            return Err(conflict("another directory moved in its place"));
        }
        fsync(parent).and_then(|()| fsync(slot)).map_err(io_error)?;
        self.advance(DETACHED)
    }

    fn advance(&mut self, phase: u8) -> Checked<()> {
        let mut next = self.receipt.clone();
        next.phase = phase;
        self.state.publish(&next, RenameFlags::empty())?;
        self.receipt = next;
        Ok(())
    }

    fn promote(&mut self) -> Checked<()> {
        let slot = self.slot()?.ok_or_else(slot_missing)?;
        let tree = open_dir(&slot, OsStr::new(TREE))?.ok_or_else(|| deferred("nothing moved"))?;
        let same_tag = tag_ident(&tree).ok() == Some(self.receipt.tag);
        if Node::of_fd(&tree)?.ident != self.receipt.leaf || !same_tag {
            return Err(conflict("the slot holds another directory"));
        }
        fsync(&slot).map_err(io_error)?;
        self.advance(DETACHED)
    }

    fn finish(mut self) -> Reclaimed {
        let mut removed_bytes = 0;
        match self.complete(&mut removed_bytes) {
            Ok(()) => Reclaimed::Complete { removed_bytes },
            Err(error) => Reclaimed::Partial {
                removed_bytes,
                error: self.hold(error),
            },
        }
    }

    fn hold(&mut self, error: RetireError) -> RetireError {
        if !matches!(error, RetireError::Conflict(_)) {
            return error;
        }
        self.advance(CONFLICT).err().unwrap_or(error)
    }

    fn authorized(&self) -> Checked<()> {
        let root = Node::of_fd(open_root(&self.scope.out)?)?.ident;
        let state = StateDir::find(&self.scope.state)?;
        let bound = Some((self.receipt.state_root, self.receipt.state));
        if root != self.receipt.root || state.map(|found| (found.root, found.ident)) != bound {
            return Err(deferred("a granted root no longer matches the intent"));
        }
        Ok(())
    }

    fn complete(&mut self, removed: &mut u64) -> Checked<()> {
        self.authorized()?;
        if self.receipt.phase == DETACHED {
            self.drain_payload(removed)?;
            self.advance(DRAINED)?;
        }
        if self.receipt.phase == DRAINED {
            self.remove_tree(removed)?;
            self.advance(COMPLETE)?;
        }
        if self.slot()?.is_some() {
            let name = self.scope.slot_name();
            unlinkat(&self.root, name.as_str(), AtFlags::REMOVEDIR).map_err(io_error)?;
        }
        fsync(&self.root).map_err(io_error)?;
        self.state.clear(&self.scope.target.operation)
    }

    fn drain_payload(&self, removed: &mut u64) -> Checked<()> {
        let tree = self.tree()?.ok_or_else(|| conflict("no retired tree"))?;
        if tag_ident(&tree).ok() != Some(self.receipt.tag) {
            return Err(conflict("the retired directory lost its tag"));
        }
        let mut census = Census::default();
        census.known.insert(self.receipt.leaf);
        walk(&tree, self.receipt.mount, &mut census)?;
        let known = census.closed()?;
        let tag = self.receipt.tag;
        let mut drain = Drain {
            known: &known,
            tag,
            removed: 0,
        };
        let result = walk(&tree, self.receipt.mount, &mut drain);
        *removed = removed.saturating_add(drain.removed);
        result
    }

    fn remove_tree(&self, removed: &mut u64) -> Checked<()> {
        let Some(tree) = self.tree()? else {
            return Ok(());
        };
        let names = dir_names(&tree).map_err(io_error)?;
        if names.iter().any(|name| name != TAG) {
            return Err(conflict("the drained directory holds new entries"));
        }
        if let Some(tag) = Node::at(&tree, OsStr::new(TAG))? {
            if tag.ident != self.receipt.tag {
                return Err(conflict("the drained directory holds another tag"));
            }
            unlinkat(&tree, TAG, AtFlags::empty()).map_err(io_error)?;
            *removed = removed.saturating_add(tag.size);
        }
        drop(tree);
        let slot = self.slot()?.ok_or_else(slot_missing)?;
        unlinkat(&slot, TREE, AtFlags::REMOVEDIR).map_err(io_error)?;
        fsync(&slot).map_err(io_error)
    }

    fn slot(&self) -> Checked<Option<OwnedFd>> {
        let found = open_dir(&self.root, OsStr::new(&self.scope.slot_name()))?;
        expect_ident(found, self.receipt.slot)
    }

    fn tree(&self) -> Checked<Option<OwnedFd>> {
        let Some(slot) = self.slot()? else {
            return Ok(None);
        };
        expect_ident(open_dir(&slot, OsStr::new(TREE))?, self.receipt.leaf)
    }
}

fn survey(chain: &Chain) -> Checked<BTreeSet<Ident>> {
    let [root, _, leaf] = chain.nodes;
    if !leaf.ours() {
        return Err(rejected("the directory has another owner"));
    }
    let mut census = Census::default();
    census.known.insert(leaf.ident);
    walk(&chain.leaf, root.mount, &mut census)?;
    census.closed()
}

fn expect_ident(found: Option<OwnedFd>, ident: Ident) -> Checked<Option<OwnedFd>> {
    match found {
        Some(fd) if Node::of_fd(&fd)?.ident != ident => Err(conflict("the private slot changed")),
        found => Ok(found),
    }
}

fn step(dir: &OwnedFd, part: &str, mount: u64) -> Checked<(OwnedFd, Node)> {
    let fd = open_dir(dir, OsStr::new(part))?.ok_or_else(|| rejected("the path does not exist"))?;
    let node = Node::of_fd(&fd)?;
    if node.mount != mount {
        return Err(rejected("the path crosses a mount"));
    }
    Ok((fd, node))
}

fn check_text(text: &str, max: usize) -> Checked<()> {
    if text.is_empty() || text.len() > max || text.chars().any(char::is_control) {
        return Err(invalid(format!("{text:?} needs 1 to {max} plain bytes")));
    }
    Ok(())
}

fn open_root(power: &FilesPower) -> Checked<OwnedFd> {
    let root = open_root_no_follow(power.root()).map_err(|err| rejected(err.to_string()))?;
    root.ok_or_else(|| deferred("a granted root does not exist"))
}

fn slot_missing() -> RetireError {
    conflict("the private slot is missing")
}

fn invalid(reason: impl Into<String>) -> RetireError {
    RetireError::Invalid(reason.into())
}

fn rejected(reason: impl Into<String>) -> RetireError {
    RetireError::Rejected(reason.into())
}

fn deferred(reason: impl Into<String>) -> RetireError {
    RetireError::Deferred(reason.into())
}

fn conflict(reason: impl Into<String>) -> RetireError {
    RetireError::Conflict(reason.into())
}

fn io_error(err: impl Display) -> RetireError {
    RetireError::Io(err.to_string())
}
