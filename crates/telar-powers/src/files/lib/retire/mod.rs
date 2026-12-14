mod census;
mod drain;
mod intent;

#[cfg(test)]
#[path = "../../../../tests/unit/retire_test.rs"]
mod tests;

use self::census::{Census, Ident, Node, Pinned, ancestry, changed, errno, open_dir, open_tag};
use self::drain::Work;
use self::intent::{CONFLICT, Header, lookup, name, release, stage};
use super::FilesPower;
use super::remove::open_root_no_follow;
use RetireError::{Conflict, Deferred, Invalid, Rejected};
use rustix::fs::{AtFlags, FileType, Mode, RawMode, fsync, mkdirat};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::iter;
use std::os::fd::OwnedFd;
use thiserror::Error;

const STATE_DIR: &str = "retire";
const MAX_INSTANCE: usize = 255;
const MAX_KEY: usize = 4096;
const MAX_OPERATION: usize = 64;
const MAX_RELATIVE: usize = 1024;
const MAX_COMPONENT: usize = 255;
const GROUP_OR_OTHER: RawMode = 0o077;

type Checked<T> = Result<T, RetireError>;
type Published = (Work, Pinned);
type Ends<'chain> = (&'chain Pinned, &'chain Pinned, &'chain str);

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
    seen: Observation,
}

#[derive(Debug)]
pub struct Retired {
    work: Work,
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

    pub fn recover(&self) -> Checked<Reclaimed> {
        let opened = lookup(self)?.map(|found| found.open(self)).transpose()?;
        let intent = opened.flatten().map(|it| it.acquire(self)).transpose()?;
        let Some(intent) = intent.flatten() else {
            return Ok(Reclaimed::Absent);
        };
        intent.authority(self)?;
        if intent.phase == CONFLICT {
            return Err(Conflict("the operation recorded a conflict"));
        }
        let scope = self.clone();
        Ok(Work { scope, intent }.finish())
    }

    fn observe(&self) -> Checked<Observation> {
        let out = open_root(&self.out)?;
        let state = open_root(&self.state)?;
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
        self.current(None).map(drop)
    }

    pub fn detach(self) -> Checked<Retired> {
        let (mut work, slot) = self.publish()?;
        work.detach(&self, &slot)?;
        Ok(Retired { work })
    }

    fn current(&self, created: Option<Node>) -> Checked<Observation> {
        let fresh = self.scope.observe().map_err(|err| match err {
            Invalid(reason) | Rejected(reason) => Conflict(reason),
            other @ (Deferred(_) | Conflict(_) | RetireError::Io(_)) => other,
        })?;
        let seen = self.seen.chain.nodes();
        let held = self.seen.chain.pinned().map(|(fd, _)| Node::of(fd));
        let held: Vec<_> = held.collect::<Checked<_>>()?;
        let expected: Vec<_> = seen.iter().copied().chain(created).collect();
        if fresh.chain.nodes() != expected || held != seen || fresh.census != self.seen.census {
            return Err(Conflict("the selection changed; select again"));
        }
        Ok(fresh)
    }

    fn publish(&self) -> Checked<Published> {
        self.recheck()?;
        let private = self.establish()?;
        let (target, out) = (&self.scope.target, &self.seen.chain.out.0);
        let (file, intent) = stage(&private.0, &target.operation)?;
        let staging = (name(&target.operation, "staging"), intent.ident);
        let staged = |err: RetireError| {
            let undone = release(&private.0, &staging.0, staging.1, AtFlags::empty());
            undone.err().unwrap_or(err)
        };
        let slot = self.reserve().map_err(staged)?;
        let header = self.header(&private, intent, &slot)?;
        let intent = header
            .publish(file, &self.scope, &private.0)
            .map_err(|err| {
                let slot_name = slot_name(&target.operation);
                let undone = release(out, &slot_name, slot.1.ident, AtFlags::REMOVEDIR);
                staged(undone.err().unwrap_or(err))
            })?;
        let scope = self.scope.clone();
        Ok((Work { scope, intent }, slot))
    }

    fn establish(&self) -> Checked<Pinned> {
        let (state, node) = &self.seen.chain.state;
        let created = if self.seen.chain.private.is_some() {
            None
        } else {
            mkdirat(state, STATE_DIR, Mode::RWXU).map_err(errno)?;
            let dir = open_dir(state, OsStr::new(STATE_DIR), node.mount)?;
            dir.map(|(_, created)| created)
        };
        let private = self.current(created)?.chain.private.ok_or_else(changed)?;
        fsync(state)
            .and_then(|()| fsync(&private.0))
            .map_err(|_unsynced| Deferred("the retirement state is not durable"))?;
        Ok(private)
    }

    fn reserve(&self) -> Checked<Pinned> {
        let (out, node) = &self.seen.chain.out;
        let name = slot_name(&self.scope.target.operation);
        mkdirat(out, &name, Mode::RWXU).map_err(|err| match err {
            Errno::EXIST => Deferred("the private slot already exists"),
            other => errno(other),
        })?;
        let slot = open_dir(out, &name, node.mount)?.ok_or_else(changed)?;
        fsync(out).map_err(errno)?;
        Ok(slot)
    }

    fn header(&self, private: &Pinned, intent: Node, slot: &Pinned) -> Checked<Header> {
        let chain = &self.seen.chain;
        let (parent, leaf, _) = chain.ends(&self.scope.target.relative)?;
        let pinned = [
            &chain.out,
            &chain.state,
            private,
            parent,
            leaf,
            &chain.tag,
            slot,
        ];
        let mut ids = [intent.ident; 8];
        for (id, (_, node)) in ids.iter_mut().zip(pinned) {
            *id = node.ident;
        }
        Ok(Header {
            ids,
            mounts: [chain.out.1.mount, intent.mount],
        })
    }
}

impl Retired {
    #[must_use]
    pub fn drain(self) -> Reclaimed {
        self.work.finish()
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

    fn ends<'chain>(&'chain self, relative: &'chain str) -> Checked<Ends<'chain>> {
        let (leaf, dirs) = self.path.split_last().ok_or(Invalid("empty path"))?;
        let name = relative.rsplit('/').next().unwrap_or(relative);
        Ok((dirs.last().unwrap_or(&self.out), leaf, name))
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

fn open_root(power: &FilesPower) -> Checked<Pinned> {
    let root = open_root_no_follow(power.root()).map_err(|_err| Rejected("a root is invalid"))?;
    let root = root.ok_or(Deferred("a granted root does not exist"))?;
    let node = Node::of(&root)?;
    Ok((root, node.admit(node.mount, FileType::Directory)?))
}

fn slot_name(operation: &str) -> OsString {
    OsString::from(format!(".telar-retire-{operation}"))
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
