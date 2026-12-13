use super::super::FilesPower;
use super::super::remove::open_root_no_follow;
use super::tree::{Ident, Node, open_dir};
use super::{Checked, MAX_INSTANCE, MAX_KEY, MAX_OPERATION, MAX_RELATIVE, RetireTarget};
use super::{conflict, deferred, io_error, rejected};
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags, RenameFlags};
use rustix::fs::{flock, fsync, mkdirat, openat, renameat_with, unlinkat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;

const STATE_DIR: &str = "retire";
const MAGIC: &[u8] = b"telar.retire/1\n";
const MAX_RECEIPT: u64 = 4096;
const PRIVATE: Mode = Mode::RUSR.union(Mode::WUSR);
const OPEN: OFlags = OFlags::NOFOLLOW.union(OFlags::CLOEXEC);
const PHASES: [Phase; 4] = [
    Phase::Prepared,
    Phase::Detached,
    Phase::Drained,
    Phase::Complete,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Prepared,
    Detached,
    Drained,
    Complete,
}

impl Phase {
    fn byte(self) -> u8 {
        PHASES
            .iter()
            .zip(1..)
            .find(|(phase, _)| **phase == self)
            .map_or(0, |(_, byte)| byte)
    }
}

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
}

impl Receipt {
    fn encode(&self) -> Checked<Vec<u8>> {
        let mut out = MAGIC.to_vec();
        out.push(self.phase.byte());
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
        for id in [self.root, self.parent, self.leaf, self.tag, self.slot] {
            out.extend(id.dev.to_be_bytes().iter().chain(&id.ino.to_be_bytes()));
        }
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let mut input = Reader(bytes.strip_prefix(MAGIC)?);
        let byte = *input.take(1)?.first()?;
        let receipt = Self {
            phase: PHASES.into_iter().find(|phase| phase.byte() == byte)?,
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
        let dev = self.u64()?;
        Some(Ident {
            dev,
            ino: self.u64()?,
        })
    }
}

#[derive(Debug)]
pub(super) struct StateDir {
    fd: OwnedFd,
    pub(super) ident: Ident,
    pub(super) root: Ident,
}

impl StateDir {
    pub(super) fn open(state: &FilesPower, uid: u32) -> Checked<Self> {
        let root = open_root_no_follow(state.root())?
            .ok_or_else(|| deferred("the state root does not exist"))?;
        match mkdirat(&root, STATE_DIR, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(err) => return Err(io_error(err)),
        }
        let fd = open_dir(&root, OsStr::new(STATE_DIR))?
            .ok_or_else(|| conflict("the retirement state vanished"))?;
        let node = Node::of_fd(&fd)?;
        if node.uid != uid {
            return Err(rejected("the retirement state has another owner"));
        }
        let root = Node::of_fd(&root)?.ident;
        Ok(Self {
            fd,
            ident: node.ident,
            root,
        })
    }

    pub(super) fn lock(&self, operation: &str) -> Checked<OwnedFd> {
        let name = format!("{operation}.lock");
        let flags = OPEN | OFlags::RDWR | OFlags::CREATE;
        let fd = openat(&self.fd, name, flags, PRIVATE).map_err(io_error)?;
        match flock(&fd, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(fd),
            Err(Errno::WOULDBLOCK) => Err(deferred("another retirement holds this intent")),
            Err(err) => Err(io_error(err)),
        }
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
        Receipt::decode(&bytes)
            .filter(|receipt| receipt.target.operation == operation)
            .map(Some)
            .ok_or_else(|| conflict("the intent receipt is corrupt"))
    }

    pub(super) fn publish(&self, receipt: &Receipt, flags: RenameFlags) -> Checked<()> {
        let bytes = receipt.encode()?;
        let tmp = format!("{}.tmp", receipt.target.operation);
        remove_name(&self.fd, &tmp)?;
        let create = OPEN | OFlags::RDWR | OFlags::CREATE | OFlags::EXCL;
        let mut file = File::from(openat(&self.fd, &tmp, create, PRIVATE).map_err(io_error)?);
        file.write_all(&bytes)
            .and_then(|()| file.sync_all())
            .map_err(io_error)?;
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
        self.forget(operation)
    }

    pub(super) fn forget(&self, operation: &str) -> Checked<()> {
        remove_name(&self.fd, &format!("{operation}.lock"))
    }
}

fn remove_name(dir: &OwnedFd, name: &str) -> Checked<()> {
    match unlinkat(dir, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io_error(err)),
    }
}
