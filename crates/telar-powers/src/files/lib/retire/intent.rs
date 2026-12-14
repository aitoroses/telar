use super::RetireError::{self, Conflict, Deferred, Invalid};
use super::census::{Ident, Node, Pinned, ancestry, errno, open_dir, open_tag, sorted_names};
use super::{Checked, GROUP_OR_OTHER, RetireScope, RetireTarget, STATE_DIR, open_root, slot_name};
use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags, RenameFlags};
use rustix::fs::{flock, openat, renameat_with, unlinkat};
use rustix::io::Errno;
#[cfg(test)]
use std::cell::RefCell;
#[cfg(test)]
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{Error, Read, Seek, SeekFrom};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;

pub(super) const PREPARED: u8 = 1;
pub(super) const DETACHED: u8 = 2;
pub(super) const DRAINED: u8 = 3;
pub(super) const COMPLETE: u8 = 4;
pub(super) const CONFLICT: u8 = 5;
pub(super) const RECOVERED: u8 = 0;
pub(super) const RECHECKED: u8 = 6;
pub(super) const UNLINKING: u8 = 7;
pub(super) const ADVANCING: u8 = 8;
pub(super) const PUBLISHING: u8 = 9;
pub(super) const TREE: &str = "tree";
const NOT_DURABLE: RetireError = Deferred("the intent record is not durable");
type Framed = (Vec<u8>, u64);
pub(super) type Entry<'dir> = (&'dir OwnedFd, &'dir OsStr, Ident);
const MAGIC: &[u8] = b"telar.retire.intent/1\n";
const MAX_INTENT: u64 = 8192;
const SEED: u64 = 0xcbf2_9ce4_8422_2325;
const OPEN: OFlags = OFlags::RDWR
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const CREATE: OFlags = OPEN.union(OFlags::CREATE).union(OFlags::EXCL);
const PRIVATE: Mode = Mode::RUSR.union(Mode::WUSR);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Header {
    pub(super) ids: [Ident; 8],
    pub(super) mounts: [u64; 2],
}

#[derive(Debug)]
pub(super) struct Intent {
    file: File,
    bytes: Vec<u8>,
    digest: u64,
    pub(super) phase: u8,
    pub(super) header: Header,
}

#[derive(Debug)]
pub(super) struct Authority {
    pub(super) out: OwnedFd,
    pub(super) private: OwnedFd,
    slot: Option<OwnedFd>,
}

#[derive(Debug)]
pub(super) struct Lookup {
    state: Ident,
    private: Pinned,
    node: Node,
    name: OsString,
}

#[derive(Debug)]
pub(super) struct Opened(Lookup, File);

impl Header {
    fn encode(self, target: &RetireTarget) -> Checked<Vec<u8>> {
        let mut out = texts(target)?;
        let words = self.ids.into_iter().flat_map(|Ident(dev, ino)| [dev, ino]);
        out.extend(words.chain(self.mounts).flat_map(u64::to_be_bytes));
        Ok(out)
    }

    pub(super) fn publish(self, file: File, scope: &RetireScope, dir: &OwnedFd) -> Checked<Intent> {
        let (head, sum) = frame(SEED, &self.encode(&scope.target)?)?;
        let bytes = [MAGIC, &head, &frame(sum, &[PREPARED])?.0].concat();
        file.write_all_at(&bytes, 0).map_err(|err| io(&err))?;
        durable(&file, PREPARED)?;
        let (intent, operation) = (
            Intent::checked(file, bytes, scope)?,
            &scope.target.operation,
        );
        let (from, to, locked) = (
            name(operation, "staging"),
            name(operation, "intent"),
            Some(Node::of(&intent.file)?),
        );
        if Node::at(dir, &from)? != locked {
            return Err(lost());
        }
        stop(PUBLISHING);
        renameat_with(dir, &from, dir, &to, RenameFlags::NOREPLACE)
            .map_err(|_taken| Deferred("the intent cannot be published"))?;
        if Node::at(dir, &to)? != locked {
            let undone = renameat_with(dir, &to, dir, &from, RenameFlags::NOREPLACE);
            return Err(undone.map_or_else(errno, |()| lost()));
        }
        Ok(intent)
    }

    fn decode(bytes: &[u8], target: &RetireTarget) -> Option<Self> {
        let rest = bytes.strip_prefix(texts(target).ok()?.as_slice())?;
        let (chunks, []) = rest.as_chunks::<8>() else {
            return None;
        };
        let mut words = chunks.iter().map(|word| u64::from_be_bytes(*word));
        let mut ids = [Ident(0, 0); 8];
        for id in &mut ids {
            *id = Ident(words.next()?, words.next()?);
        }
        let mounts = [words.next()?, words.next()?];
        words.next().is_none().then_some(Self { ids, mounts })
    }
}

fn texts(target: &RetireTarget) -> Checked<Vec<u8>> {
    let RetireTarget {
        instance,
        key,
        relative,
        operation,
    } = target;
    let mut out = Vec::new();
    for text in [instance, key, relative, operation] {
        let len = u16::try_from(text.len()).map_err(|_wide| Invalid("a field is too long"))?;
        out.extend(len.to_be_bytes().iter().chain(text.as_bytes()));
    }
    Ok(out)
}

const fn legal(from: u8, to: u8) -> bool {
    let next = to <= COMPLETE && to == from.saturating_add(1);
    let abort = from == PREPARED && to == COMPLETE;
    next || abort || (to == CONFLICT && matches!(from, PREPARED | DETACHED))
}

fn digest(seed: u64, bytes: &[u8]) -> u64 {
    let step = |hash: u64, byte: &u8| (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    bytes.iter().fold(seed, step)
}

pub(super) fn frame(seed: u64, payload: &[u8]) -> Checked<Framed> {
    let len = u16::try_from(payload.len()).map_err(|_wide| Invalid("a record is too long"))?;
    let len = len.to_be_bytes();
    let sum = digest(digest(seed, &len), payload);
    Ok(([len.as_slice(), payload, &sum.to_be_bytes()].concat(), sum))
}

fn parse(bytes: &[u8], target: &RetireTarget) -> Option<(Header, u8, u64)> {
    let mut rest = bytes.strip_prefix(MAGIC)?;
    let (mut sum, mut payloads) = (SEED, Vec::new());
    while !rest.is_empty() {
        let (len, tail) = rest.split_first_chunk::<2>()?;
        let (payload, tail) = tail.split_at_checked(usize::from(u16::from_be_bytes(*len)))?;
        let (check, tail) = tail.split_first_chunk::<8>()?;
        sum = digest(digest(sum, len), payload);
        (u64::from_be_bytes(*check) == sum).then_some(())?;
        payloads.push(payload);
        rest = tail;
    }
    let (head, phases) = payloads.split_first()?;
    let phase = phases.iter().try_fold(0, |from, step| match step {
        [to] if legal(from, *to) => Some(*to),
        _ => None,
    })?;
    (phase != 0).then_some((Header::decode(head, target)?, phase, sum))
}

pub(super) fn name(operation: &str, kind: &str) -> OsString {
    OsString::from(format!("{operation}.{kind}"))
}

fn io(err: &Error) -> RetireError {
    RetireError::Io(err.to_string())
}

fn owned(node: Node, mount: u64, ident: Ident) -> bool {
    let private = node.mode & GROUP_OR_OTHER == 0 && node.links == 1 && node.ident == ident;
    private && node.admit(mount, FileType::RegularFile).is_ok()
}

const fn lost() -> RetireError {
    Deferred("the operation lost its authority")
}

fn lock(fd: impl AsFd) -> Checked<()> {
    flock(fd, FlockOperation::NonBlockingLockExclusive).map_err(|err| match err {
        Errno::WOULDBLOCK => Deferred("another worker holds the operation"),
        other => errno(other),
    })
}

#[cfg(test)]
type Hooks = BTreeMap<u8, Box<dyn FnMut() -> bool>>;

#[cfg(test)]
thread_local! {
    pub(super) static HOOKS: RefCell<Hooks> = RefCell::default();
}

#[cfg(test)]
pub(super) fn stop(point: u8) -> bool {
    let hook = HOOKS.with(|hooks| hooks.borrow_mut().remove(&point));
    hook.is_some_and(|mut hook| hook())
}

#[cfg(not(test))]
pub(super) const fn stop(_point: u8) -> bool {
    false
}

fn durable(file: &File, point: u8) -> Checked<()> {
    if stop(point) {
        return Err(NOT_DURABLE);
    }
    file.sync_all().map_err(|_unsynced| NOT_DURABLE)
}

fn read(mut file: &File) -> Checked<Vec<u8>> {
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(0)).map_err(|err| io(&err))?;
    file.take(MAX_INTENT.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|err| io(&err))?;
    let fits = u64::try_from(bytes.len()).is_ok_and(|len| len <= MAX_INTENT);
    fits.then_some(bytes)
        .ok_or(Deferred("the intent is too large"))
}

pub(super) fn release(at: Entry<'_>, flags: AtFlags, file: Option<Node>) -> Checked<()> {
    let (dir, name, ident) = at;
    let found = Node::at(dir, name)?;
    if found.map(|node| node.ident) != Some(ident) || file.is_some_and(|it| found != Some(it)) {
        return Err(Conflict("an entry changed before its removal"));
    }
    unlinkat(dir, name, flags).map_err(errno)
}

pub(super) fn stage(private: &OwnedFd, operation: &str) -> Checked<(File, Node)> {
    for kind in ["intent", "staging"] {
        if Node::at(private, &name(operation, kind))?.is_some() {
            return Err(Deferred("the operation collides with existing state"));
        }
    }
    let fd = openat(private, name(operation, "staging"), CREATE, PRIVATE).map_err(errno)?;
    lock(&fd)?;
    let node = Node::of(&fd)?;
    Ok((File::from(fd), node))
}

impl Intent {
    fn checked(file: File, bytes: Vec<u8>, scope: &RetireScope) -> Checked<Self> {
        let parsed = parse(&bytes, &scope.target);
        let (header, phase, digest) = parsed.ok_or(Deferred("the intent is not a valid record"))?;
        Ok(Self {
            file,
            bytes,
            digest,
            phase,
            header,
        })
    }

    pub(super) fn bound(&self, scope: &RetireScope, private: &OwnedFd) -> Checked<()> {
        let ([.., intent], [_, mount]) = (self.header.ids, self.header.mounts);
        let held = Node::of(&self.file)?;
        let named = Node::at(private, &name(&scope.target.operation, "intent"))?;
        if !owned(held, mount, intent) || named != Some(held) {
            return Err(lost());
        }
        Ok(())
    }

    pub(super) fn authority(&self, scope: &RetireScope) -> Checked<Authority> {
        let (out, out_node) = open_root(&scope.out)?;
        let (state, state_node) = open_root(&scope.state)?;
        let found = open_dir(&state, OsStr::new(STATE_DIR), state_node.mount)?;
        let (private, private_node) = found.ok_or(lost())?;
        self.bound(scope, &private)?;
        let ([root, state, dir, .., slot, _], [mount, _]) = (self.header.ids, self.header.mounts);
        let roots = [out_node.ident, state_node.ident, private_node.ident];
        let found = open_dir(&out, &slot_name(&scope.target.operation), mount)?;
        let named = found.as_ref().map(|it| it.1);
        let mut nodes = [Some(private_node), named].into_iter().flatten();
        let hidden = nodes.all(|it| it.mode & GROUP_OR_OTHER == 0);
        let bound =
            named.map(|it| it.ident) == Some(slot) || (named.is_none() && self.phase == COMPLETE);
        if roots != [root, state, dir] || out_node.mount != mount || !bound || !hidden {
            return Err(lost());
        }
        if read(&self.file)? != self.bytes {
            return Err(lost());
        }
        Ok(Authority {
            out,
            private,
            slot: found.map(|it| it.0),
        })
    }

    pub(super) fn held(&self, scope: &RetireScope, phase: u8) -> Checked<Authority> {
        let authority = self.authority(scope)?;
        let ([.., leaf, tag, _, _], [mount, _]) = (self.header.ids, self.header.mounts);
        let Some(slot) = &authority.slot else {
            return Ok(authority);
        };
        let held = match (phase, open_dir(slot, OsStr::new(TREE), mount)?) {
            (DETACHED, Some((tree, node))) => {
                node.ident == leaf && open_tag(&tree, mount)?.1.ident == tag
            }
            (COMPLETE, _) => sorted_names(slot)?.is_empty(),
            (PREPARED | DRAINED, tree) => tree.is_none_or(|(_, node)| node.ident == leaf),
            _ => false,
        };
        held.then_some(authority).ok_or(lost())
    }

    pub(super) fn sync(&self) -> Checked<()> {
        durable(&self.file, RECOVERED)
    }

    pub(super) fn advance(&mut self, scope: &RetireScope, phase: u8) -> Checked<Authority> {
        stop(ADVANCING);
        let authority = match phase {
            CONFLICT => self.authority(scope)?,
            DRAINED => self.held(scope, DETACHED)?,
            _ => self.held(scope, phase)?,
        };
        if !legal(self.phase, phase) {
            return Err(Conflict("the phase cannot advance"));
        }
        let (bytes, digest) = frame(self.digest, &[phase])?;
        let at = u64::try_from(self.bytes.len()).map_err(|_wide| lost())?;
        self.file.write_all_at(&bytes, at).map_err(|err| io(&err))?;
        durable(&self.file, phase)?;
        self.bytes.extend(bytes);
        (self.phase, self.digest) = (phase, digest);
        Ok(authority)
    }

    pub(super) fn unlink(
        &self,
        scope: &RetireScope,
        at: Entry<'_>,
        flags: AtFlags,
        file: Option<Node>,
    ) -> Checked<()> {
        stop(UNLINKING);
        self.held(scope, self.phase)?;
        let [out, state, private, _, leaf, _, slot, _] = self.header.ids;
        let chain = ancestry(at.0)?;
        let inside = chain.windows(3).any(|it| it == [leaf, slot, out]);
        let named = [&[slot, out][..], &[private, state], &[out]];
        if !inside && !named.iter().any(|it| chain.starts_with(it)) {
            return Err(lost());
        }
        release(at, flags, file)
    }
}

pub(super) fn lookup(scope: &RetireScope) -> Checked<Option<Lookup>> {
    let (state, state_node) = open_root(&scope.state)?;
    let Some(private) = open_dir(&state, OsStr::new(STATE_DIR), state_node.mount)? else {
        return Ok(None);
    };
    let name = name(&scope.target.operation, "intent");
    let Some(node) = Node::at(&private.0, &name)? else {
        return Ok(None);
    };
    if FileType::from_raw_mode(node.mode) != FileType::RegularFile {
        return Err(Deferred("a special file holds the intent name"));
    }
    let state = state_node.ident;
    Ok(Some(Lookup {
        state,
        private,
        node,
        name,
    }))
}

impl Lookup {
    fn absent(&self, scope: &RetireScope) -> Checked<()> {
        let (state, node) = open_root(&scope.state)?;
        let private = open_dir(&state, OsStr::new(STATE_DIR), node.mount)?;
        let same = private.is_some_and(|(_, found)| found.ident == self.private.1.ident);
        if node.ident != self.state || !same || Node::at(&self.private.0, &self.name)?.is_some() {
            return Err(Deferred("the intent name was rebound"));
        }
        Ok(())
    }

    pub(super) fn open(self, scope: &RetireScope) -> Checked<Option<Opened>> {
        let fd = match openat(&self.private.0, &self.name, OPEN, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return self.absent(scope).map(|()| None),
            Err(_refused) => return Err(Deferred("the intent cannot be opened")),
        };
        let file = File::from(fd);
        Ok(Some(Opened(self, file)))
    }
}

impl Opened {
    pub(super) fn acquire(self, scope: &RetireScope) -> Checked<Option<Intent>> {
        let Self(lookup, file) = self;
        let held = Node::of(&file)?;
        if held.links == 0 {
            return lookup.absent(scope).map(|()| None);
        }
        if !owned(held, lookup.private.1.mount, lookup.node.ident) {
            return Err(Deferred("the intent name was rebound"));
        }
        lock(&file)?;
        if Node::at(&lookup.private.0, &lookup.name)?.is_none() {
            return lookup.absent(scope).map(|()| None);
        }
        let bytes = read(&file)?;
        let intent = Intent::checked(file, bytes, scope)?;
        intent.bound(scope, &lookup.private.0)?;
        Ok(Some(intent))
    }
}
