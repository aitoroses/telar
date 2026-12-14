mod receipt;
mod tree;

#[cfg(test)]
#[path = "retire_test.rs"]
mod tests;

use self::receipt::{COMPLETE, DETACHED, DRAINED, PREPARED, Phase, Receipt, StateDir};
use self::tree::{Census, Drain, Ident, Node, TAG, open_dir, tag_ident, walk};
use super::FilesPower;
use super::remove::{dir_names, open_root_no_follow};
use rustix::fs::{AtFlags, Mode, RenameFlags, fsync, mkdirat, renameat_with, unlinkat};
use rustix::io::Errno;
use rustix::process::geteuid;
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
    output: FilesPower,
    state: FilesPower,
    target: RetireTarget,
    uid: u32,
}

#[derive(Debug)]
pub struct RetireSelection {
    scope: RetireScope,
    chain: Chain,
    tag: Ident,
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
        let (output, state, uid) = (out.clone(), state.clone(), geteuid().as_raw());
        Ok(Self {
            output,
            state,
            target,
            uid,
        })
    }

    pub fn select(&self) -> Checked<RetireSelection> {
        let chain = self.open_chain()?;
        let tag = tag_ident(&chain.leaf)?;
        let known = self.survey(&chain)?;
        let state = StateDir::open(&self.state, self.uid, &known, &chain.path)?;
        let scope = self.clone();
        Ok(RetireSelection {
            scope,
            chain,
            tag,
            state,
        })
    }

    fn survey(&self, chain: &Chain) -> Checked<BTreeSet<Ident>> {
        let [root, _, leaf] = chain.nodes;
        if leaf.uid != self.uid {
            return Err(rejected("the directory has another owner"));
        }
        let mut census = Census::default();
        census.known.insert(leaf.ident);
        walk(&chain.leaf, self.uid, root.mount, &mut census)?;
        census.closed()
    }

    fn state(&self) -> Checked<StateDir> {
        StateDir::open(&self.state, self.uid, &BTreeSet::new(), &[])
    }

    pub fn recover(&self) -> Checked<Reclaimed> {
        let state = self.state()?;
        let lock = state.lock(&self.target.operation)?;
        let Some(receipt) = state.read(&self.target.operation)? else {
            state.forget(&self.target.operation)?;
            return Ok(Reclaimed::Absent);
        };
        let bound = (receipt.state_root, receipt.state) == (state.root, state.ident);
        if receipt.target != self.target || !bound {
            return Err(conflict("the intent belongs to another scope"));
        }
        let root = open_root(&self.output)?;
        if Node::of_fd(&root)?.ident != receipt.root {
            return Err(deferred("the output grant names another root"));
        }
        let scope = self.clone();
        let mut work = Work {
            scope,
            state,
            root,
            receipt,
            _lock: lock,
        };
        if work.receipt.phase == PREPARED {
            work.promote()?;
        }
        Ok(work.finish())
    }

    fn open_chain(&self) -> Checked<Chain> {
        let root = open_root(&self.output)?;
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
        Ok(Chain {
            root,
            parent,
            leaf,
            name,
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
        let idents = |nodes: [Node; 3]| nodes.map(|node| node.ident);
        let same_tag = tag_ident(&fresh.leaf).ok() == Some(self.tag);
        if idents(fresh.nodes) != idents(self.chain.nodes) || !same_tag {
            return Err(conflict("the directory changed after selection"));
        }
        self.scope.survey(&fresh)?;
        let state = self.scope.state()?;
        if (state.root, state.ident) != (self.state.root, self.state.ident) {
            return Err(conflict("the retirement state changed after selection"));
        }
        let lock = self.state.lock(&self.scope.target.operation)?;
        let (slot, receipt) = self.prepare()?;
        let mut work = Work {
            scope: self.scope,
            state: self.state,
            root: self.chain.root.try_clone().map_err(io_error)?,
            receipt,
            _lock: lock,
        };
        work.detach(&self.chain, &slot)?;
        Ok(Retired { work })
    }

    fn prepare(&self) -> Checked<(OwnedFd, Receipt)> {
        let [root, parent, leaf] = self.chain.nodes;
        let name = self.scope.slot_name();
        match mkdirat(&self.chain.root, name.as_str(), Mode::RWXU) {
            Ok(()) => {}
            Err(Errno::EXIST) => return Err(deferred("the private slot already exists")),
            Err(err) => return Err(io_error(err)),
        }
        let slot = open_dir(&self.chain.root, OsStr::new(&name))?.ok_or_else(slot_missing)?;
        let slot_node = Node::of_fd(&slot)?;
        let receipt = Receipt {
            phase: PREPARED,
            target: self.scope.target.clone(),
            mount: root.mount,
            root: root.ident,
            parent: parent.ident,
            leaf: leaf.ident,
            tag: self.tag,
            slot: slot_node.ident,
            state_root: self.state.root,
            state: self.state.ident,
        };
        let recorded = if slot_node.mount == root.mount {
            let synced = fsync(&self.chain.root).map_err(io_error);
            synced.and_then(|()| self.state.publish(&receipt, RenameFlags::NOREPLACE))
        } else {
            Err(deferred("the private slot is on another mount"))
        };
        if let Err(err) = recorded {
            unlinkat(&self.chain.root, name.as_str(), AtFlags::REMOVEDIR).map_err(io_error)?;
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

    fn advance(&mut self, phase: Phase) -> Checked<()> {
        let mut next = self.receipt.clone();
        next.phase = phase;
        self.state.publish(&next, RenameFlags::empty())?;
        self.receipt = next;
        Ok(())
    }

    fn promote(&mut self) -> Checked<()> {
        let slot = self.slot()?.ok_or_else(slot_missing)?;
        let tree = open_dir(&slot, OsStr::new(TREE))?
            .ok_or_else(|| deferred("the intent was prepared but nothing moved"))?;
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
                error,
            },
        }
    }

    fn complete(&mut self, removed: &mut u64) -> Checked<()> {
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
        walk(&tree, self.scope.uid, self.receipt.mount, &mut census)?;
        let known = census.closed()?;
        let tag = self.receipt.tag;
        let mut drain = Drain {
            known: &known,
            tag,
            removed: 0,
        };
        let result = walk(&tree, self.scope.uid, self.receipt.mount, &mut drain);
        *removed = removed.saturating_add(drain.removed);
        result
    }

    fn remove_tree(&self, removed: &mut u64) -> Checked<()> {
        let Some(tree) = self.tree()? else {
            return Ok(());
        };
        if dir_names(&tree)
            .map_err(io_error)?
            .iter()
            .any(|name| name != TAG)
        {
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
        return Err(invalid(format!(
            "{text:?} must be 1 to {max} bytes without controls"
        )));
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
