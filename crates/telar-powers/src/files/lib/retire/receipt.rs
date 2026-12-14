use super::super::FilesPower;
use super::tree::{Ident, Node, open_dir};
use super::{Checked, MAX_INSTANCE, MAX_KEY, MAX_OPERATION, MAX_RELATIVE, RetireTarget};
use super::{conflict, deferred, io_error, open_root, rejected};
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags, RenameFlags};
use rustix::fs::{flock, fsync, mkdirat, openat, renameat_with, unlinkat};
use rustix::io::Errno;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;

const STATE_DIR: &str = "retire";
const MAGIC: &[u8] = b"telar.retire/1\n";
const MAX_RECEIPT: u64 = 4096;
const PRIVATE: Mode = Mode::RUSR.union(Mode::WUSR);
const OPEN: OFlags = OFlags::NOFOLLOW.union(OFlags::CLOEXEC);
pub(super) const CREATE: OFlags = OFlags::RDWR.union(OFlags::CREATE);
pub(super) type Phase = u8;
pub(super) const PREPARED: Phase = 1;
pub(super) const DETACHED: Phase = 2;
pub(super) const DRAINED: Phase = 3;
pub(super) const COMPLETE: Phase = 4;
pub(super) const CONFLICT: Phase = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Receipt {
    pub(super) phase: Phase,
    pub(super) target: RetireTarget,
    pub(super) mount: u64,
    pub(super) root: Ident,
    pub(super) parent: Ident,
    pub(super) leaf: Ident,
    pub(super) tag: Ident,
    pub(super) slot: Ident,
    pub(super) state_root: Ident,
    pub(super) state: Ident,
}

impl Receipt {
    fn encode(&self) -> Checked<Vec<u8>> {
        let mut out = MAGIC.to_vec();
        out.push(self.phase);
        let target = &self.target;
        for text in [
            &target.instance,
            &target.key,
            &target.operation,
            &target.relative,
        ] {
            let len = u16::try_from(text.len()).map_err(io_error)?;
            out.extend(len.to_be_bytes().iter().chain(text.as_bytes()));
        }
        out.extend(self.mount.to_be_bytes());
        for id in [
            self.root,
            self.parent,
            self.leaf,
            self.tag,
            self.slot,
            self.state_root,
            self.state,
        ] {
            out.extend(id.dev.to_be_bytes().iter().chain(&id.ino.to_be_bytes()));
        }
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut input = Reader(bytes.strip_prefix(MAGIC)?);
        let phase = *input.take(1)?.first()?;
        let receipt = Self {
            phase: Some(phase).filter(|phase| (PREPARED..=CONFLICT).contains(phase))?,
            target: RetireTarget {
                instance: input.text(MAX_INSTANCE)?,
                key: input.text(MAX_KEY)?,
                operation: input.text(MAX_OPERATION)?,
                relative: input.text(MAX_RELATIVE)?,
            },
            mount: input.u64()?,
            root: input.ident()?,
            parent: input.ident()?,
            leaf: input.ident()?,
            tag: input.ident()?,
            slot: input.ident()?,
            state_root: input.ident()?,
            state: input.ident()?,
        };
        input.0.is_empty().then_some(receipt)
    }
}

struct Reader<'bytes>(&'bytes [u8]);

impl<'bytes> Reader<'bytes> {
    fn take(&mut self, len: usize) -> Option<&'bytes [u8]> {
        let (head, tail) = self.0.split_at_checked(len)?;
        self.0 = tail;
        Some(head)
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))
    }

    fn text(&mut self, max: usize) -> Option<String> {
        let len = usize::from(u16::from_be_bytes(self.take(2)?.try_into().ok()?));
        let text = String::from_utf8(self.take(len)?.to_vec()).ok()?;
        (1..=max).contains(&len).then_some(text)
    }

    fn ident(&mut self) -> Option<Ident> {
        let (dev, ino) = (self.u64()?, self.u64()?);
        Some(Ident { dev, ino })
    }
}

#[derive(Debug)]
pub(super) struct StateDir {
    fd: OwnedFd,
    pub(super) root_fd: OwnedFd,
    pub(super) ident: Ident,
    pub(super) root: Ident,
}

impl StateDir {
    pub(super) fn find(state: &FilesPower) -> Checked<Option<Self>> {
        let root_fd = open_root(state)?;
        let root = Node::of_fd(&root_fd)?.ident;
        let Some(fd) = open_dir(&root_fd, OsStr::new(STATE_DIR))? else {
            return Ok(None);
        };
        let node = Node::of_fd(&fd)?;
        if !node.ours() {
            return Err(rejected("the retirement state has another owner"));
        }
        let ident = node.ident;
        Ok(Some(Self {
            fd,
            root_fd,
            ident,
            root,
        }))
    }

    pub(super) fn open(
        state: &FilesPower,
        inside: &BTreeSet<Ident>,
        along: &[Ident],
    ) -> Checked<Self> {
        let root_fd = open_root(state)?;
        let overlap = || rejected("the directory overlaps the retirement state");
        if inside.contains(&Node::of_fd(&root_fd)?.ident) {
            return Err(overlap());
        }
        match mkdirat(&root_fd, STATE_DIR, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(err) => return Err(io_error(err)),
        }
        let found = Self::find(state)?.ok_or_else(|| conflict("the state vanished"))?;
        let ids = [found.ident, found.root];
        if ids.iter().any(|id| inside.contains(id)) || along.contains(&found.ident) {
            return Err(overlap());
        }
        Ok(found)
    }

    pub(super) fn sync(&self) -> Checked<()> {
        let synced = fsync(&self.root_fd).and_then(|()| fsync(&self.fd));
        synced.map_err(|err| deferred(format!("the retirement state is not durable: {err}")))
    }

    pub(super) fn lock(&self, operation: &str, create: OFlags) -> Checked<OwnedFd> {
        let name = format!("{operation}.lock");
        let unproven = || deferred("exclusion over this intent cannot be proven");
        let fd = match openat(&self.fd, &name, OPEN | create, PRIVATE) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Err(unproven()),
            Err(err) => return Err(io_error(err)),
        };
        match flock(&fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(Errno::WOULDBLOCK) => return Err(unproven()),
            Err(err) => return Err(io_error(err)),
        }
        let linked = Node::at(&self.fd, OsStr::new(&name))?.map(|node| node.ident);
        let held = Node::of_fd(&fd)?.ident;
        (linked == Some(held)).then_some(fd).ok_or_else(unproven)
    }

    pub(super) fn read(&self, operation: &str) -> Checked<Option<Receipt>> {
        let name = format!("{operation}.intent");
        let fd = match openat(&self.fd, name, OPEN | OFlags::NONBLOCK, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => return Ok(None),
            Err(err) => return Err(io_error(err)),
        };
        let mut bytes = Vec::new();
        let mut file = File::from(fd).take(MAX_RECEIPT.saturating_add(1));
        file.read_to_end(&mut bytes).map_err(io_error)?;
        let receipt = Receipt::decode(&bytes).filter(|it| it.target.operation == operation);
        receipt
            .map(Some)
            .ok_or_else(|| conflict("the intent receipt is corrupt"))
    }

    pub(super) fn publish(&self, receipt: &Receipt, flags: RenameFlags) -> Checked<()> {
        let bytes = receipt.encode()?;
        let tmp = format!("{}.tmp", receipt.target.operation);
        remove_name(&self.fd, &tmp)?;
        let create = OPEN | OFlags::RDWR | OFlags::CREATE | OFlags::EXCL;
        let mut file = File::from(openat(&self.fd, &tmp, create, PRIVATE).map_err(io_error)?);
        let written = file.write_all(&bytes).and_then(|()| file.sync_all());
        written.map_err(io_error)?;
        let dest = format!("{}.intent", receipt.target.operation);
        if let Err(err) = renameat_with(&self.fd, &tmp, &self.fd, dest, flags) {
            remove_name(&self.fd, &tmp)?;
            return Err(deferred(format!("the intent cannot be recorded: {err}")));
        }
        fsync(&self.fd).map_err(io_error)
    }

    pub(super) fn clear(&self, operation: &str) -> Checked<()> {
        remove_name(&self.fd, &format!("{operation}.intent"))?;
        fsync(&self.fd).map_err(io_error)?;
        remove_name(&self.fd, &format!("{operation}.lock"))
    }
}

fn remove_name(dir: &OwnedFd, name: &str) -> Checked<()> {
    match unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io_error(err)),
    }
}
