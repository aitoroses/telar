use super::super::remove::{NOFOLLOW_DIR, dir_names};
use super::{Checked, RetireError, conflict, deferred, io_error, rejected};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, unlinkat};
use rustix::io::Errno;
use rustix::process::geteuid;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

#[cfg(target_os = "linux")]
use rustix::fs::{StatxFlags, statx};
#[cfg(not(target_os = "linux"))]
use rustix::fs::{fstat, major, minor, statat};

pub(super) const TAG: &str = "CACHEDIR.TAG";
const TAG_SIGNATURE: &[u8; 43] = b"Signature: 8a477f597d28d172789f06886806bc55";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Ident {
    pub(super) dev: u64,
    pub(super) ino: u64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Node {
    pub(super) ident: Ident,
    pub(super) mount: u64,
    pub(super) kind: FileType,
    pub(super) uid: u32,
    pub(super) links: u64,
    pub(super) size: u64,
}

impl Node {
    pub(super) fn of_fd(fd: impl AsFd) -> Checked<Self> {
        stat(fd.as_fd(), None).map_err(stat_error)
    }

    pub(super) fn ours(&self) -> bool {
        self.uid == geteuid().as_raw()
    }

    pub(super) fn at(dir: impl AsFd, name: &OsStr) -> Checked<Option<Self>> {
        match stat(dir.as_fd(), Some(name)) {
            Ok(node) => Ok(Some(node)),
            Err(Errno::NOENT) => Ok(None),
            Err(err) => Err(stat_error(err)),
        }
    }
}

fn stat_error(err: Errno) -> RetireError {
    match err {
        Errno::NOTSUP => deferred("mount identity cannot be verified here"),
        Errno::ACCESS => rejected("an entry is inaccessible"),
        other => io_error(other),
    }
}

fn dev_pair(major: u32, minor: u32) -> u64 {
    u64::from(major).wrapping_shl(32) | u64::from(minor)
}

#[cfg(target_os = "linux")]
const STATX_WANT: StatxFlags = StatxFlags::BASIC_STATS.union(StatxFlags::MNT_ID);

#[cfg(target_os = "linux")]
fn stat(dir: BorrowedFd<'_>, name: Option<&OsStr>) -> Result<Node, Errno> {
    let st = match name {
        None => statx(dir, "", AtFlags::EMPTY_PATH, STATX_WANT)?,
        Some(name) => statx(dir, name, AtFlags::SYMLINK_NOFOLLOW, STATX_WANT)?,
    };
    if !StatxFlags::from_bits_retain(st.stx_mask).contains(STATX_WANT) {
        return Err(Errno::NOTSUP);
    }
    let (dev, ino) = (dev_pair(st.stx_dev_major, st.stx_dev_minor), st.stx_ino);
    Ok(Node {
        ident: Ident { dev, ino },
        mount: st.stx_mnt_id,
        kind: FileType::from_raw_mode(u32::from(st.stx_mode)),
        uid: st.stx_uid,
        links: u64::from(st.stx_nlink),
        size: st.stx_size,
    })
}

#[cfg(not(target_os = "linux"))]
fn stat(dir: BorrowedFd<'_>, name: Option<&OsStr>) -> Result<Node, Errno> {
    let st = match name {
        None => fstat(dir)?,
        Some(name) => statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?,
    };
    let (dev, ino) = (dev_pair(major(st.st_dev), minor(st.st_dev)), st.st_ino);
    Ok(Node {
        ident: Ident { dev, ino },
        mount: dev,
        kind: FileType::from_raw_mode(st.st_mode),
        uid: st.st_uid,
        links: u64::from(st.st_nlink),
        size: u64::try_from(st.st_size).map_err(|_negative| Errno::OVERFLOW)?,
    })
}

pub(super) fn open_dir(dir: &OwnedFd, name: &OsStr) -> Checked<Option<OwnedFd>> {
    match openat(dir, name, NOFOLLOW_DIR, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::LOOP | Errno::NOTDIR) => Err(rejected("a link or file stands for a directory")),
        Err(err) => Err(stat_error(err)),
    }
}

pub(super) fn tag_ident(dir: &OwnedFd) -> Checked<Ident> {
    let flags = OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let fd = openat(dir, TAG, flags, Mode::empty())
        .map_err(|err| rejected(format!("CACHEDIR.TAG cannot be opened: {err}")))?;
    let node = Node::of_fd(&fd)?;
    let mut head = [0_u8; 43];
    let read = File::from(fd).read_exact(&mut head).is_ok() && &head == TAG_SIGNATURE;
    if node.kind != FileType::RegularFile || node.links != 1 || !read {
        return Err(rejected("CACHEDIR.TAG is not a private standard tag"));
    }
    Ok(node.ident)
}

pub(super) trait Visit {
    fn dir(&mut self, node: Node) -> Checked<()>;
    fn file(&mut self, dir: &OwnedFd, name: &OsStr, node: Node) -> Checked<()>;
    fn left(&mut self, _parent: &OwnedFd, _name: &OsStr, _ident: Ident) -> Checked<()> {
        Ok(())
    }
}

#[derive(Debug)]
struct Frame {
    fd: OwnedFd,
    ident: Ident,
    name: OsString,
    names: Vec<OsString>,
}

pub(super) fn walk(top: &OwnedFd, mount: u64, visit: &mut impl Visit) -> Checked<()> {
    let mut top_names = sorted_names(top)?;
    let mut stack: Vec<Frame> = Vec::new();
    loop {
        let names = stack
            .last_mut()
            .map_or(&mut top_names, |frame| &mut frame.names);
        if let Some(name) = names.pop() {
            let dir = stack.last().map_or(top, |frame| &frame.fd);
            stack.extend(step(dir, name, mount, visit)?);
        } else if let Some(done) = stack.pop() {
            drop(done.fd);
            visit.left(
                stack.last().map_or(top, |frame| &frame.fd),
                &done.name,
                done.ident,
            )?;
        } else {
            return Ok(());
        }
    }
}

fn step(
    dir: &OwnedFd,
    name: OsString,
    mount: u64,
    visit: &mut impl Visit,
) -> Checked<Option<Frame>> {
    let Some(node) = Node::at(dir, &name)? else {
        return Ok(None);
    };
    if name == ".git" || !node.ours() || node.mount != mount {
        return Err(rejected("an entry is foreign, on another mount or .git"));
    }
    match node.kind {
        FileType::RegularFile => visit.file(dir, &name, node).map(|()| None),
        FileType::Directory => {
            visit.dir(node)?;
            let fd = open_dir(dir, &name)?.ok_or_else(|| conflict("a directory vanished"))?;
            if Node::of_fd(&fd)?.ident != node.ident {
                return Err(conflict("a directory changed while it was opened"));
            }
            let names = sorted_names(&fd)?;
            Ok(Some(Frame {
                fd,
                ident: node.ident,
                name,
                names,
            }))
        }
        FileType::Symlink
        | FileType::Fifo
        | FileType::Socket
        | FileType::CharacterDevice
        | FileType::BlockDevice
        | FileType::Unknown => Err(rejected("the tree holds a link or special entry")),
    }
}

fn sorted_names(fd: &OwnedFd) -> Checked<Vec<OsString>> {
    let mut names = dir_names(fd).map_err(io_error)?;
    names.sort_by(|a, b| b.cmp(a));
    Ok(names)
}

#[derive(Debug, Default)]
pub(super) struct Census {
    pub(super) known: BTreeSet<Ident>,
    pub(super) aliases: BTreeMap<Ident, (u64, u64)>,
}

impl Census {
    pub(super) fn closed(self) -> Checked<BTreeSet<Ident>> {
        if self.aliases.values().any(|(seen, links)| seen != links) {
            return Err(deferred("a hard link aliases a file outside the tree"));
        }
        Ok(self.known)
    }
}

impl Visit for Census {
    fn dir(&mut self, node: Node) -> Checked<()> {
        let fresh = self.known.insert(node.ident);
        fresh
            .then_some(())
            .ok_or_else(|| rejected("a directory repeats in the tree"))
    }

    fn file(&mut self, _dir: &OwnedFd, _name: &OsStr, node: Node) -> Checked<()> {
        self.known.insert(node.ident);
        if node.links > 1 {
            let seen = self.aliases.entry(node.ident).or_insert((0, node.links));
            seen.0 = seen.0.saturating_add(1);
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(super) struct Drain<'known> {
    pub(super) known: &'known BTreeSet<Ident>,
    pub(super) tag: Ident,
    pub(super) removed: u64,
}

impl Drain<'_> {
    fn expect(&self, node: Node) -> Checked<()> {
        let known = self.known.contains(&node.ident);
        known
            .then_some(())
            .ok_or_else(|| conflict("an entry changed in the retired tree"))
    }
}

impl Visit for Drain<'_> {
    fn dir(&mut self, node: Node) -> Checked<()> {
        self.expect(node)
    }

    fn file(&mut self, dir: &OwnedFd, name: &OsStr, node: Node) -> Checked<()> {
        self.expect(node)?;
        if node.ident == self.tag {
            return Ok(());
        }
        unlinkat(dir, name, AtFlags::empty()).map_err(io_error)?;
        self.removed = self.removed.saturating_add(node.size);
        Ok(())
    }

    fn left(&mut self, parent: &OwnedFd, name: &OsStr, ident: Ident) -> Checked<()> {
        if Node::at(parent, name)?.map(|node| node.ident) != Some(ident) {
            return Err(conflict("a directory was replaced before its removal"));
        }
        unlinkat(parent, name, AtFlags::REMOVEDIR).map_err(io_error)
    }
}
