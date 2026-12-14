use super::super::remove::{NOFOLLOW_DIR, dir_names};
use super::Checked;
use super::RetireError::{self, Conflict, Deferred, Rejected};
use rustix::fs::{AtFlags, FileType, Mode, OFlags, RawMode, openat};
use rustix::io::Errno;
use rustix::process::geteuid;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::FileExt;

#[cfg(target_os = "linux")]
use rustix::fs::{StatxFlags, statx};
#[cfg(not(target_os = "linux"))]
use rustix::fs::{fstat, major, minor, statat};

pub(super) type Pinned = (OwnedFd, Node);

pub(super) const OVERFLOW: RetireError = Deferred("the byte count overflows");
const MAX_ANCESTRY: usize = 4096;
pub(super) const TAG: &str = "CACHEDIR.TAG";
const SIGNATURE: &[u8; 43] = b"Signature: 8a477f597d28d172789f06886806bc55";
const OPEN_DIR: OFlags = NOFOLLOW_DIR.union(OFlags::NONBLOCK);
const OPEN_FILE: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Ident(pub(super) u64, pub(super) u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Node {
    pub(super) ident: Ident,
    pub(super) mount: u64,
    pub(super) mode: RawMode,
    pub(super) uid: u32,
    pub(super) links: u64,
    pub(super) size: u64,
}

impl Node {
    fn settled(mut self) -> Self {
        if FileType::from_raw_mode(self.mode) == FileType::Directory {
            (self.links, self.size) = (0, 0);
        }
        self
    }

    pub(super) fn of(fd: impl AsFd) -> Checked<Self> {
        stat(fd.as_fd(), None).map_err(errno)
    }

    pub(super) fn at(dir: &OwnedFd, name: &OsStr) -> Checked<Option<Self>> {
        match stat(dir.as_fd(), Some(name)) {
            Ok(node) => Ok(Some(node)),
            Err(Errno::NOENT) => Ok(None),
            Err(err) => Err(errno(err)),
        }
    }

    pub(super) fn admit(self, mount: u64, kind: FileType) -> Checked<Self> {
        if self.uid != geteuid().as_raw() {
            return Err(Rejected("an entry has another owner"));
        }
        if self.mount != mount {
            return Err(Rejected("an entry lies on another mount"));
        }
        if FileType::from_raw_mode(self.mode) != kind {
            return Err(Rejected("an entry is a link, special or of another type"));
        }
        Ok(self)
    }
}

pub(super) fn errno(err: Errno) -> RetireError {
    match err {
        Errno::NOTSUP => Deferred("mount identity cannot be verified here"),
        Errno::ACCESS | Errno::PERM => Rejected("an entry is inaccessible"),
        other => RetireError::Io(other.to_string()),
    }
}

pub(super) fn checked_mode(raw: u64) -> Result<RawMode, Errno> {
    RawMode::try_from(raw).map_err(|_wide| Errno::OVERFLOW)
}

fn dev_pair(major: u32, minor: u32) -> u64 {
    u64::from(major).wrapping_shl(32) | u64::from(minor)
}

#[cfg(target_os = "linux")]
fn stat(dir: BorrowedFd<'_>, name: Option<&OsStr>) -> Result<Node, Errno> {
    let want = StatxFlags::BASIC_STATS | StatxFlags::MNT_ID;
    let st = match name {
        None => statx(dir, "", AtFlags::EMPTY_PATH, want)?,
        Some(name) => statx(dir, name, AtFlags::SYMLINK_NOFOLLOW, want)?,
    };
    if !StatxFlags::from_bits_retain(st.stx_mask).contains(want) {
        return Err(Errno::NOTSUP);
    }
    let dev = dev_pair(st.stx_dev_major, st.stx_dev_minor);
    let node = Node {
        ident: Ident(dev, st.stx_ino),
        mount: st.stx_mnt_id,
        mode: checked_mode(u64::from(st.stx_mode))?,
        uid: st.stx_uid,
        links: u64::from(st.stx_nlink),
        size: st.stx_size,
    };
    Ok(node.settled())
}

#[cfg(not(target_os = "linux"))]
fn stat(dir: BorrowedFd<'_>, name: Option<&OsStr>) -> Result<Node, Errno> {
    let st = match name {
        None => fstat(dir)?,
        Some(name) => statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?,
    };
    let dev = dev_pair(major(st.st_dev), minor(st.st_dev));
    let node = Node {
        ident: Ident(dev, st.st_ino),
        mount: dev,
        mode: checked_mode(u64::from(st.st_mode))?,
        uid: st.st_uid,
        links: u64::from(st.st_nlink),
        size: u64::try_from(st.st_size).map_err(|_negative| Errno::OVERFLOW)?,
    };
    Ok(node.settled())
}

pub(super) fn open_dir(dir: &OwnedFd, name: &OsStr, mount: u64) -> Checked<Option<Pinned>> {
    let Some(named) = Node::at(dir, name)? else {
        return Ok(None);
    };
    let named = named.admit(mount, FileType::Directory)?;
    Ok(Some((open_as(dir, name, named, OPEN_DIR)?, named)))
}

pub(super) fn open_as(dir: &OwnedFd, name: &OsStr, named: Node, flags: OFlags) -> Checked<OwnedFd> {
    let fd = openat(dir, name, flags, Mode::empty()).map_err(|err| match err {
        Errno::NOENT | Errno::LOOP | Errno::NOTDIR => changed(),
        other => errno(other),
    })?;
    if Node::of(&fd)? != named {
        return Err(changed());
    }
    Ok(fd)
}

pub(super) fn open_tag(leaf: &OwnedFd, mount: u64) -> Checked<Pinned> {
    let named = Node::at(leaf, OsStr::new(TAG))?.ok_or(Rejected("CACHEDIR.TAG is missing"))?;
    let named = named.admit(mount, FileType::RegularFile)?;
    let file = File::from(open_as(leaf, OsStr::new(TAG), named, OPEN_FILE)?);
    let mut head = [0_u8; 43];
    let signed = file.read_exact_at(&mut head, 0).is_ok() && &head == SIGNATURE;
    if named.links != 1 || !signed {
        return Err(Rejected("CACHEDIR.TAG is not a private standard tag"));
    }
    Ok((OwnedFd::from(file), named))
}

pub(super) fn ancestry(fd: &OwnedFd) -> Checked<Vec<Ident>> {
    let (mut up, mut idents) = (String::from(".."), vec![Node::of(fd)?.ident]);
    while up.len() < MAX_ANCESTRY {
        let node = Node::at(fd, OsStr::new(&up))?.ok_or(changed())?;
        if idents.last() == Some(&node.ident) {
            return Ok(idents);
        }
        idents.push(node.ident);
        up.push_str("/..");
    }
    Err(Deferred(
        "the candidate is too deep to prove its separation",
    ))
}

pub(super) const fn changed() -> RetireError {
    Conflict("an entry changed while it was opened")
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Census {
    pub(super) entries: Vec<(Ident, OsString, Node)>,
    pub(super) dirs: BTreeSet<Ident>,
    aliases: BTreeMap<Ident, (u64, u64)>,
    pub(super) bytes: u64,
}

struct Frame {
    fd: OwnedFd,
    ident: Ident,
    names: Vec<OsString>,
}

impl Census {
    pub(super) fn take(leaf: &OwnedFd, node: Node, tag: Node) -> Checked<Self> {
        let mut census = Self::default();
        census.dirs.insert(node.ident);
        let mut top = sorted_names(leaf)?;
        let mut stack: Vec<Frame> = Vec::new();
        loop {
            let names = stack.last_mut().map_or(&mut top, |frame| &mut frame.names);
            if let Some(name) = names.pop() {
                let (dir, parent) = stack
                    .last()
                    .map_or((leaf, node.ident), |f| (&f.fd, f.ident));
                let next = census.visit(dir, parent, name, node.mount)?;
                stack.extend(next);
            } else if stack.pop().is_none() {
                break;
            }
        }
        if !census
            .entries
            .contains(&(node.ident, OsString::from(TAG), tag))
        {
            return Err(changed());
        }
        census.closed()
    }

    fn visit(
        &mut self,
        dir: &OwnedFd,
        parent: Ident,
        name: OsString,
        mount: u64,
    ) -> Checked<Option<Frame>> {
        if name == ".git" {
            return Err(Rejected("the tree holds worktree metadata"));
        }
        let node = Node::at(dir, &name)?.ok_or(Conflict("an entry vanished during the census"))?;
        let frame = if FileType::from_raw_mode(node.mode) == FileType::Directory {
            let fd = open_as(
                dir,
                &name,
                node.admit(mount, FileType::Directory)?,
                OPEN_DIR,
            )?;
            if !self.dirs.insert(node.ident) {
                return Err(Rejected("a directory repeats in the tree"));
            }
            let names = sorted_names(&fd)?;
            Some(Frame {
                fd,
                ident: node.ident,
                names,
            })
        } else {
            drop(open_as(
                dir,
                &name,
                node.admit(mount, FileType::RegularFile)?,
                OPEN_FILE,
            )?);
            self.file(node)?;
            None
        };
        self.entries.push((parent, name, node));
        Ok(frame)
    }

    pub(super) fn file(&mut self, node: Node) -> Checked<()> {
        self.bytes = self.bytes.checked_add(node.size).ok_or(OVERFLOW)?;
        let (seen, links) = self.aliases.entry(node.ident).or_insert((0, node.links));
        if *links != node.links {
            return Err(Conflict("a link count changed during the census"));
        }
        *seen = seen.checked_add(1).ok_or(OVERFLOW)?;
        Ok(())
    }

    pub(super) fn closed(self) -> Checked<Self> {
        if self.aliases.values().any(|(seen, links)| seen != links) {
            return Err(Deferred("a hard link aliases a file outside the tree"));
        }
        Ok(self)
    }
}

pub(super) fn sorted_names(fd: &OwnedFd) -> Checked<Vec<OsString>> {
    let mut names = dir_names(fd).map_err(errno)?;
    names.sort_by(|a, b| b.cmp(a));
    Ok(names)
}
