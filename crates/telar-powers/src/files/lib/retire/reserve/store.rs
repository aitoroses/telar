use super::super::census::{Ident, Node, open_as, open_dir};
use super::super::{Checked, open_root};
use super::codec::{Dec, Enc};
use super::state::State;
use super::{Anchor, Reservations};
use crate::files::RetireError::{self, Deferred, Invalid, Rejected};
use crate::files::{FilesPower, fresh_nonce};
use rustix::fs::{FileType, Mode, OFlags, RawMode, fchmod, fsync, mkdirat, openat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::FileExt;
use telar_core::protocol::sha256_bytes_hex;

const DIR: &str = "reserve";
const CONTROL: &str = "control";
const SLOTS: [&str; 2] = ["slot-0", "slot-1"];
const MAGIC: &str = "telar.reserve.control/1";
const MAX_CONTROL: u64 = 512;
const MAX_SNAPSHOT: u64 = 4 << 20;
const PERMS: RawMode = 0o7777;
const RW: OFlags = OFlags::RDWR
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const OWNER_RW: Mode = Mode::RUSR.union(Mode::WUSR);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Share {
    Shared,
    Exclusive,
}

#[derive(Debug)]
pub(super) struct Txn {
    pub(super) dir: OwnedFd,
    pub(super) mount: u64,
    control: File,
    slots: [File; 2],
    active: usize,
    pub(super) revision: u64,
    pub(super) state: State,
}

#[cfg(test)]
use core::cell::Cell;

#[cfg(test)]
thread_local! {
    pub(super) static STOP: Cell<&'static str> = const { Cell::new("") };
}

#[cfg(test)]
pub(super) fn reach(point: &'static str) -> Checked<()> {
    if STOP.get() == point {
        return Err(RetireError::Io(point.to_owned()));
    }
    Ok(())
}

#[cfg(not(test))]
#[expect(clippy::unnecessary_wraps, reason = "tests stop the transaction here")]
pub(super) const fn reach(_point: &'static str) -> Checked<()> {
    Ok(())
}

pub(super) fn create(state: &FilesPower, instance: &str) -> Checked<Anchor> {
    let root = state
        .root()
        .to_str()
        .ok_or(Invalid("the state root is not text"))?;
    let (base, node) = open_root(state.root())?;
    mkdirat(&base, DIR, Mode::RWXU).map_err(|err| match err {
        Errno::EXIST => Rejected("the reservation state already exists"),
        other => other.into(),
    })?;
    let (dir, _) = open_dir(&base, OsStr::new(DIR), node.mount)?.ok_or(Deferred(DIR))?;
    fchmod(&dir, Mode::RWXU)?;
    let [control, first, second] = [CONTROL, SLOTS[0], SLOTS[1]].map(|name| make(&dir, name));
    let (control, slots) = (control?, [first?, second?]);
    let nonce = fresh_nonce().map_err(|err| RetireError::Io(err.to_string()))?;
    let id = |fd: &dyn AsFd| Node::of(fd.as_fd()).map(|node| node.ident);
    let files = [id(&dir)?, id(&control)?, id(&slots[0])?, id(&slots[1])?];
    let anchor = Anchor {
        instance: instance.to_owned(),
        root: root.to_owned(),
        files,
        nonce: nonce.to_vec(),
    };
    let state = State::default();
    let mut txn = Txn {
        dir,
        mount: node.mount,
        control,
        slots,
        active: 1,
        revision: 0,
        state,
    };
    txn.commit(&anchor)?;
    fsync(&base)?;
    Ok(anchor)
}

pub(super) fn begin(owner: &Reservations) -> Checked<Txn> {
    let anchor = &owner.anchor;
    let (base, node) = open_root(owner.state.root())?;
    let missing = Rejected("the reservation state is missing");
    let (dir, seen) = open_dir(&base, OsStr::new(DIR), node.mount)?.ok_or(missing)?;
    if seen.ident != anchor.files[0] || seen.mode & PERMS != 0o700 {
        return Err(Rejected("the reservation state was replaced"));
    }
    let control = expect(&dir, CONTROL, node.mount, anchor.files[1])?;
    lock(&control, Share::Exclusive)?;
    still(&dir, CONTROL, &control)?;
    let first = expect(&dir, SLOTS[0], node.mount, anchor.files[2])?;
    let slots = [first, expect(&dir, SLOTS[1], node.mount, anchor.files[3])?];
    let raw = read_all(&control, MAX_CONTROL)?;
    let mut dec = Dec::open(&raw, MAGIC)?;
    let (nonce, active, revision) = (dec.bytes(64)?, dec.count(1)?, dec.num()?);
    let digest = dec.text(64)?;
    dec.end()?;
    if nonce != anchor.nonce {
        return Err(Rejected(
            "the reservation state belongs to another enrollment",
        ));
    }
    let raw = read_all(slots.get(active).ok_or(Rejected(MAGIC))?, MAX_SNAPSHOT)?;
    if sha256_bytes_hex(&raw) != digest {
        return Err(Rejected("the active reservation snapshot is stale or torn"));
    }
    let state = State::decode(&raw, anchor, revision)?;
    Ok(Txn {
        dir,
        mount: node.mount,
        control,
        slots,
        active,
        revision,
        state,
    })
}

impl Txn {
    pub(super) fn commit(&mut self, anchor: &Anchor) -> Checked<()> {
        self.state.check()?;
        let revision = self
            .revision
            .checked_add(1)
            .ok_or(Deferred("revision overflow"))?;
        let next = usize::from(self.active == 0);
        let raw = self.state.encode(anchor, revision);
        if u64::try_from(raw.len()).map_or(true, |len| len > MAX_SNAPSHOT) {
            return Err(Rejected("a reservation record exceeds its bounds"));
        }
        let slot = self.slots.get(next).ok_or(Deferred(MAGIC))?;
        slot.set_len(0)?;
        slot.write_all_at(&raw, 0)?;
        reach("slot-written")?;
        slot.sync_all()?;
        reach("slot-synced")?;
        if read_all(slot, MAX_SNAPSHOT)? != raw {
            return Err(RetireError::Io("the snapshot did not read back".to_owned()));
        }
        let mut enc = Enc::new(MAGIC);
        enc.bytes(&anchor.nonce).len(next).num(revision);
        let control = enc.text(&sha256_bytes_hex(&raw)).seal();
        self.control.write_all_at(&control, 0)?;
        reach("control-written")?;
        self.control.sync_all()?;
        fsync(&self.dir)?;
        (self.active, self.revision) = (next, revision);
        Ok(())
    }

    pub(super) fn lock_file(&self, name: &str) -> Checked<(File, Ident)> {
        match make(&self.dir, name) {
            Ok(file) => Node::of(&file).map(|node| (file, node.ident)),
            Err(Errno::EXIST) => open_private(&self.dir, name, self.mount),
            Err(err) => Err(err.into()),
        }
    }

    pub(super) fn hold(&self, name: &str, lock_id: Ident, share: Share) -> Checked<File> {
        let file = expect(&self.dir, name, self.mount, lock_id)?;
        lock(&file, share)?;
        still(&self.dir, name, &file)?;
        Ok(file)
    }
}

fn make(dir: &OwnedFd, name: &str) -> Result<File, Errno> {
    let fd = openat(dir, name, RW.union(OFlags::CREATE | OFlags::EXCL), OWNER_RW)?;
    fchmod(&fd, OWNER_RW)?;
    Ok(File::from(fd))
}

fn open_private(dir: &OwnedFd, name: &str, mount: u64) -> Checked<(File, Ident)> {
    let missing = Rejected("a reservation file is missing");
    let named = Node::at(dir, OsStr::new(name))?.ok_or(missing)?;
    let named = named.admit(mount, FileType::RegularFile)?;
    if named.mode & PERMS != 0o600 || named.links != 1 {
        return Err(Rejected("a reservation file is not private"));
    }
    let fd = open_as(dir, OsStr::new(name), named, RW)?;
    Ok((File::from(fd), named.ident))
}

fn expect(dir: &OwnedFd, name: &str, mount: u64, ident: Ident) -> Checked<File> {
    let (file, found) = open_private(dir, name, mount)?;
    if found != ident {
        return Err(Rejected("a reservation file was replaced"));
    }
    Ok(file)
}

fn still(dir: &OwnedFd, name: &str, file: &File) -> Checked<()> {
    if Node::at(dir, OsStr::new(name))? != Some(Node::of(file)?) {
        return Err(Rejected(
            "a reservation file was replaced while it was locked",
        ));
    }
    Ok(())
}

fn lock(file: &File, share: Share) -> Checked<()> {
    let got = match share {
        Share::Shared => file.try_lock_shared(),
        Share::Exclusive => file.try_lock(),
    };
    match got {
        Ok(()) => Ok(()),
        Err(TryLockError::WouldBlock) => Err(Deferred("a reservation is held elsewhere")),
        Err(TryLockError::Error(err)) => Err(err.into()),
    }
}

pub(super) fn read_all(file: &File, max: u64) -> Checked<Vec<u8>> {
    let len = file.metadata()?.len();
    if len > max {
        return Err(Rejected("a reservation record exceeds its bounds"));
    }
    let mut raw = vec![0; usize::try_from(len).map_err(|_wide| Rejected(MAGIC))?];
    file.read_exact_at(&mut raw, 0)?;
    Ok(raw)
}
