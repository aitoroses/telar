mod census;
mod reserve;

#[cfg(test)]
#[path = "../../../../tests/unit/retire_test.rs"]
mod tests;

use self::census::{Census, Ident, Node, Pinned, ancestry, open_dir, open_tag};
pub use self::reserve::{
    Anchor, Attempt, Binding, CacheUse, Creation, Enrollment, Fresh, Handoff, Observed, Outcome,
    Pending, Reservations, Reserve, ReservedPath,
};
use super::FilesPower;
use super::remove::open_root_no_follow;
use RetireError::{Conflict, Deferred, Invalid, Rejected};
use rustix::fs::{FileType, RawMode};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::iter;
use std::os::fd::OwnedFd;
use std::path::Path;
use thiserror::Error;

const STATE_DIR: &str = "retire";
const MAX_INSTANCE: usize = 255;
const MAX_KEY: usize = 4096;
const MAX_OPERATION: usize = 64;
const MAX_RELATIVE: usize = 1024;
const MAX_COMPONENT: usize = 255;
const GROUP_OR_OTHER: RawMode = 0o077;

type Checked<T> = Result<T, RetireError>;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RetireError {
    #[error("retirement scope is invalid: {0}")]
    Invalid(&'static str),
    #[error("retirement candidate is rejected: {0}")]
    Rejected(&'static str),
    #[error("retirement is deferred: {0}")]
    Deferred(&'static str),
    #[error("retirement candidate changed: {0}")]
    Conflict(&'static str),
    #[error("retirement I/O error: {0}")]
    Io(String),
}

impl From<io::Error> for RetireError {
    fn from(err: io::Error) -> Self {
        Self::Io(err.to_string())
    }
}

impl From<Errno> for RetireError {
    fn from(err: Errno) -> Self {
        Self::Io(err.to_string())
    }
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
    seen: Observation,
}

#[derive(Debug)]
struct Chain {
    out: Pinned,
    state: Pinned,
    path: Vec<Pinned>,
    tag: Pinned,
    private: Option<Pinned>,
}

#[derive(Debug)]
struct Observation {
    chain: Chain,
    census: Census,
    ancestry: Vec<Ident>,
}

impl RetireScope {
    pub fn new(out: &FilesPower, state: &FilesPower, target: RetireTarget) -> Checked<Self> {
        bounded(&target.instance, MAX_INSTANCE)?;
        bounded(&target.key, MAX_KEY)?;
        bounded(&target.relative, MAX_RELATIVE)?;
        bounded(&target.operation, MAX_OPERATION)?;
        let safe = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
        if !target.operation.bytes().all(safe) || !target.relative.split('/').all(portable) {
            return Err(Invalid("operation or relative path is not canonical"));
        }
        let candidate = out.root().join(&target.relative);
        if candidate.starts_with(state.root().join(STATE_DIR))
            || state.root().starts_with(&candidate)
        {
            return Err(Invalid("the candidate overlaps the retirement state"));
        }
        let (out, state) = (out.clone(), state.clone());
        Ok(Self { out, state, target })
    }

    pub fn select(&self) -> Checked<RetireSelection> {
        let seen = self.observe()?;
        let scope = self.clone();
        Ok(RetireSelection { scope, seen })
    }

    fn observe(&self) -> Checked<Observation> {
        let out = open_root(self.out.root())?;
        let state = open_root(self.state.root())?;
        let private = open_dir(&state.0, OsStr::new(STATE_DIR), state.1.mount)?;
        if let Some((_, node)) = &private
            && node.mode & GROUP_OR_OTHER != 0
        {
            return Err(Rejected("the retirement state is not private"));
        }
        let path = self.open_path(&out.0, out.1.mount)?;
        let (leaf, leaf_node) = path.last().ok_or(Invalid("empty path"))?;
        let tag = open_tag(leaf, out.1.mount)?;
        let census = Census::take(leaf, *leaf_node, tag.1)?;
        let ancestry = ancestry(leaf)?;
        let chain = Chain {
            out,
            state,
            path,
            tag,
            private,
        };
        let seen = Observation {
            chain,
            census,
            ancestry,
        };
        seen.separate()?;
        Ok(seen)
    }

    fn open_path(&self, out: &OwnedFd, mount: u64) -> Checked<Vec<Pinned>> {
        let mut path: Vec<Pinned> = Vec::new();
        for part in self.target.relative.split('/') {
            let parent = path.last().map_or(out, |(fd, _)| fd);
            let missing = Rejected("the path does not exist");
            path.push(open_dir(parent, OsStr::new(part), mount)?.ok_or(missing)?);
        }
        Ok(path)
    }
}

impl RetireSelection {
    #[must_use]
    pub const fn logical_bytes(&self) -> u64 {
        self.seen.census.bytes
    }

    pub fn recheck(&self) -> Checked<()> {
        let fresh = self.scope.observe().map_err(|err| match err {
            Invalid(reason) | Rejected(reason) => Conflict(reason),
            other @ (Deferred(_) | Conflict(_) | RetireError::Io(_)) => other,
        })?;
        let seen = self.seen.chain.nodes();
        let held = self.seen.chain.pinned().map(|(fd, _)| Node::of(fd));
        let held: Vec<_> = held.collect::<Checked<_>>()?;
        if fresh.chain.nodes() != seen || held != seen || fresh.census != self.seen.census {
            return Err(Conflict("the selection changed; select again"));
        }
        Ok(())
    }
}

impl Chain {
    fn pinned(&self) -> impl Iterator<Item = &Pinned> {
        let path = self.path.iter().chain([&self.tag]).chain(&self.private);
        [&self.out, &self.state].into_iter().chain(path)
    }

    fn nodes(&self) -> Vec<Node> {
        self.pinned().map(|(_, node)| *node).collect()
    }
}

impl Observation {
    fn separate(&self) -> Checked<()> {
        let private = self.chain.private.as_ref().map(|(_, node)| node.ident);
        let under_private = private.is_some_and(|ident| self.ancestry.contains(&ident));
        let holds_state = iter::once(self.chain.state.1.ident)
            .chain(private)
            .any(|ident| self.census.dirs.contains(&ident));
        if under_private || holds_state {
            return Err(Rejected("the candidate overlaps the retirement state"));
        }
        Ok(())
    }
}

fn open_root(root: &Path) -> Checked<Pinned> {
    let root = open_root_no_follow(root).map_err(|_err| Rejected("a root is invalid"))?;
    let root = root.ok_or(Deferred("a granted root does not exist"))?;
    let node = Node::of(&root)?;
    Ok((root, node.admit(node.mount, FileType::Directory)?))
}

fn portable(part: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    let lead = part.starts_with(|c: char| c.is_ascii_alphanumeric());
    lead && part.len() <= MAX_COMPONENT && part.bytes().all(plain)
}

fn bounded(text: &str, max: usize) -> Checked<()> {
    if text.is_empty() || text.len() > max || text.chars().any(char::is_control) {
        return Err(Invalid("a field is empty, too long or not plain text"));
    }
    Ok(())
}
