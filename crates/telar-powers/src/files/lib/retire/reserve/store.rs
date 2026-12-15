use super::super::Checked;
use super::super::census::{Ident, Node, open_as, open_dir};
use super::enroll::{ControlPhase, LockedStore, decode_control, encode_control, verify_state_root};
use super::state::State;
use super::{Anchor, Reservations};
use crate::files::RetireError::{Conflict, Deferred, Io, Rejected};
use rustix::fs::{FileType, Mode, OFlags, RawMode, fchmod, fsync, openat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::{File, TryLockError};
use std::os::fd::OwnedFd;
use std::os::unix::fs::FileExt;
use telar_core::protocol::sha256_bytes_hex;

pub(super) const DIR: &str = "reserve";
pub(super) const CONTROL: &str = "control";
pub(super) const SLOTS: [&str; 2] = ["slot-0", "slot-1"];
pub(super) const MAX_CONTROL: u64 = 512;
pub(super) const MAX_SNAPSHOT: u64 = 4 << 20;
pub(super) const PERMS: RawMode = 0o7777;
const RW: OFlags = OFlags::RDWR
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const OWNER_RW: Mode = Mode::RUSR.union(Mode::WUSR);
const BOUNDS: &str = "a reservation record exceeds its bounds";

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
use core::cell::{Cell, RefCell};

#[cfg(test)]
type RecheckHook = fn(&File);
#[cfg(test)]
type ReachHook = Box<dyn FnMut(&'static str)>;

#[cfg(test)]
thread_local! {
    pub(super) static STOP: Cell<&'static str> = const { Cell::new("") };
    pub(super) static SYNCED_INODES: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    pub(super) static ON_RECHECK: Cell<Option<RecheckHook>> = const { Cell::new(None) };
    pub(super) static ON_REACH: RefCell<Option<ReachHook>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn reach(point: &'static str) -> Checked<()> {
    ON_REACH.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(point);
        }
    });
    if STOP.get() == point {
        return Err(Io(point.to_owned()));
    }
    Ok(())
}

#[cfg(not(test))]
#[expect(clippy::unnecessary_wraps, reason = "tests stop the transaction here")]
pub(super) const fn reach(_point: &'static str) -> Checked<()> {
    Ok(())
}

#[cfg(test)]
pub(super) fn sync_file(file: &File, point: &'static str) -> Checked<()> {
    reach(point)?;
    file.sync_all()?;
    let ino = Node::of(file)?.ident.1;
    SYNCED_INODES.with(|log| log.borrow_mut().push(ino));
    Ok(())
}

#[cfg(not(test))]
pub(super) fn sync_file(file: &File, _point: &'static str) -> Checked<()> {
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
pub(super) fn before_control_recheck(control: &File) {
    if let Some(hook) = ON_RECHECK.take() {
        hook(control);
    }
}

#[cfg(not(test))]
pub(super) const fn before_control_recheck(_control: &File) {}

pub(super) fn begin(owner: &Reservations) -> Checked<Txn> {
    let anchor = &owner.anchor;
    if owner.state.root().to_str() != Some(anchor.root.as_str()) {
        return Err(Conflict("the state grant is not the anchor's"));
    }
    let (base, root) = verify_state_root(&owner.state)?;
    if root.ident != anchor.root_id || root.mount != anchor.root_mount {
        return Err(Conflict("the physical state root changed"));
    }
    let [dir_id, ctrl_id, s0_id, s1_id] = anchor.files;
    let missing = Rejected("the reservation state is missing");
    let (dir, dir_node) = open_dir(&base, OsStr::new(DIR), root.mount)?.ok_or(missing)?;
    if dir_node.ident != dir_id || dir_node.mode & PERMS != 0o700 {
        return Err(Rejected("the reservation state was replaced"));
    }
    let control = expect(&dir, CONTROL, root.mount, ctrl_id)?;
    lock(&control, Share::Exclusive)?;
    still(&dir, CONTROL, &control)?;
    let control_node = Node::of(&control)?;
    let slot0 = expect(&dir, SLOTS[0], root.mount, s0_id)?;
    let slot1 = expect(&dir, SLOTS[1], root.mount, s1_id)?;
    let slot_nodes = [Node::of(&slot0)?, Node::of(&slot1)?];
    let store = LockedStore {
        base,
        root,
        dir,
        dir_node,
        control,
        control_node,
        slots: [slot0, slot1],
        slot_nodes,
    };
    begin_locked(owner, store)
}

fn begin_locked(owner: &Reservations, store: LockedStore) -> Checked<Txn> {
    let raw = read_all(&store.control, MAX_CONTROL)?;
    let rec = decode_control(raw)?;
    if rec.phase != ControlPhase::Committed {
        return Err(Rejected("the reservation state is not committed"));
    }
    let state = store.validate_committed(&owner.anchor, &rec)?;
    store.recheck(&owner.state, &rec.raw)?;
    Ok(Txn {
        dir: store.dir,
        mount: store.root.mount,
        control: store.control,
        slots: store.slots,
        active: rec.active,
        revision: rec.revision,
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
            return Err(Rejected(BOUNDS));
        }
        let slot = self.slots.get(next).ok_or(Deferred(CONTROL))?;
        slot.set_len(0)?;
        slot.write_all_at(&raw, 0)?;
        reach("slot-written")?;
        slot.sync_all()?;
        reach("slot-synced")?;
        if read_all(slot, MAX_SNAPSHOT)? != raw {
            return Err(Io("the snapshot did not read back".to_owned()));
        }
        let digest = sha256_bytes_hex(&raw);
        let control = encode_control(ControlPhase::Committed, anchor, next, revision, &digest);
        self.control.write_all_at(&control, 0)?;
        reach("control-written")?;
        self.control.sync_all()?;
        if read_all(&self.control, MAX_CONTROL)? != control {
            return Err(Io("the control record did not read back".to_owned()));
        }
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

pub(super) fn make(dir: &OwnedFd, name: &str) -> Result<File, Errno> {
    let fd = openat(dir, name, RW.union(OFlags::CREATE | OFlags::EXCL), OWNER_RW)?;
    fchmod(&fd, OWNER_RW)?;
    Ok(File::from(fd))
}

pub(super) fn open_private(dir: &OwnedFd, name: &str, mount: u64) -> Checked<(File, Ident)> {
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

pub(super) fn still(dir: &OwnedFd, name: &str, file: &File) -> Checked<()> {
    if Node::at(dir, OsStr::new(name))? != Some(Node::of(file)?) {
        return Err(Rejected(
            "a reservation file was replaced while it was locked",
        ));
    }
    Ok(())
}

pub(super) fn lock(file: &File, share: Share) -> Checked<()> {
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
        return Err(Rejected(BOUNDS));
    }
    let mut raw = vec![0; usize::try_from(len).map_err(|_wide| Rejected(BOUNDS))?];
    file.read_exact_at(&mut raw, 0)?;
    Ok(raw)
}
