use super::super::cursor::{CursorOp, DenialContext, ScopedDenial, classify_denial};
use super::super::{FileIdentity, FilesError};
use rustix::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, Stat, fstat, openat, statat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

pub(super) struct PinnedDir {
    fd: OwnedFd,
    identity: FileIdentity,
}

impl PinnedDir {
    pub(super) fn as_fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub(super) const fn identity(&self) -> FileIdentity {
        self.identity
    }

    pub(super) fn proc_fd_path(&self) -> PathBuf {
        PathBuf::from(format!("/proc/self/fd/{}", self.fd.as_raw_fd()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PinMode {
    StrictRoot,
    ExistingNode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChildPinMode {
    Strict,
    Live,
}

#[derive(Clone, Copy)]
pub(super) struct ChildTarget<'a> {
    pub(super) parent_fd: BorrowedFd<'a>,
    pub(super) parent_rel: &'a Path,
    pub(super) name: &'a OsStr,
}

pub(super) enum PinOutcome {
    Pinned(PinnedDir),
    Disappeared,
    ScopedDenied(ScopedDenial),
}

pub(super) enum VerifyOutcome {
    Matched(PinnedDir),
    ReplacedOrGone,
    ScopedDenied(ScopedDenial),
}

pub(super) enum SearchProbe {
    Searchable,
    Disappeared,
    ScopedDenied(ScopedDenial),
}

fn dir_open_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

const fn stat_identity(st: &Stat) -> FileIdentity {
    FileIdentity::from_dev_ino(st.st_dev, st.st_ino)
}

pub(super) fn classify_search_probe_io(
    self_stat: Result<Stat, Errno>,
    dot_stat: Result<Stat, Errno>,
    rel: &Path,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<SearchProbe, FilesError> {
    let self_st = self_stat.map_err(errno_io)?;
    match dot_stat {
        Ok(dot_st) if stat_identity(&self_st) == stat_identity(&dot_st) => {
            Ok(SearchProbe::Searchable)
        }
        Ok(_) => Err(FilesError::Io {
            message: String::from("directory search probe identity mismatch"),
        }),
        Err(Errno::NOENT) => Ok(SearchProbe::Disappeared),
        Err(err) if is_permission_denied(err) => classify_denial(
            &DenialContext {
                op: CursorOp::SearchProbe,
                parent_rel: rel,
                component: Some(OsStr::new(".")),
                kind: ErrorKind::PermissionDenied,
            },
            || false,
            allow_denied,
        )
        .map_or_else(
            || Err(errno_io(err)),
            |denial| Ok(SearchProbe::ScopedDenied(denial)),
        ),
        Err(err) => Err(errno_io(err)),
    }
}

pub(super) fn probe_searchable_fd(
    dir_fd: BorrowedFd<'_>,
    rel: &Path,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<SearchProbe, FilesError> {
    classify_search_probe_io(
        fstat(dir_fd),
        statat(dir_fd, ".", AtFlags::SYMLINK_NOFOLLOW),
        rel,
        allow_denied,
    )
}

fn open_canonical_root(canonical_root: &Path) -> Result<PinnedDir, FilesError> {
    let fd = openat(CWD, canonical_root, dir_open_flags(), Mode::empty()).map_err(|err| {
        if err == Errno::NOENT {
            FilesError::NotFound {
                path: canonical_root.display().to_string(),
            }
        } else if err == Errno::LOOP {
            FilesError::SymlinkRejected {
                path: canonical_root.display().to_string(),
            }
        } else {
            errno_io(err)
        }
    })?;
    let st = fstat(&fd).map_err(errno_io)?;
    Ok(PinnedDir {
        fd,
        identity: stat_identity(&st),
    })
}

pub(super) fn pin_direct_child(
    parent_fd: BorrowedFd<'_>,
    parent_rel: &Path,
    name: &OsStr,
    allow_denied: &impl Fn(&Path) -> bool,
    mode: ChildPinMode,
) -> Result<PinOutcome, FilesError> {
    let target = ChildTarget {
        parent_fd,
        parent_rel,
        name,
    };
    let fd = match openat(parent_fd, name, dir_open_flags(), Mode::empty()) {
        Ok(fd) => fd,
        Err(Errno::NOENT) => return Ok(PinOutcome::Disappeared),
        Err(Errno::LOOP) => return Err(symlink_rejected(parent_rel, name, allow_denied)),
        Err(Errno::NOTDIR) => {
            return classify_notdir_stat(
                statat(parent_fd, name, AtFlags::SYMLINK_NOFOLLOW),
                target,
                allow_denied,
                mode,
            );
        }
        Err(err) if is_permission_denied(err) => {
            return classify_child_denial(parent_fd, parent_rel, name, err, allow_denied);
        }
        Err(err) => return Err(errno_io(err)),
    };
    confirm_child_identity(target, fd, allow_denied, mode)
}

pub(super) fn classify_notdir_stat(
    stat_res: Result<Stat, Errno>,
    target: ChildTarget<'_>,
    allow_denied: &impl Fn(&Path) -> bool,
    mode: ChildPinMode,
) -> Result<PinOutcome, FilesError> {
    match stat_res {
        Ok(st) => {
            let file_type = FileType::from_raw_mode(st.st_mode);
            if file_type == FileType::Symlink {
                return Err(symlink_rejected(
                    target.parent_rel,
                    target.name,
                    allow_denied,
                ));
            }
            if mode == ChildPinMode::Live
                && matches!(file_type, FileType::RegularFile | FileType::Directory)
            {
                return Ok(PinOutcome::Disappeared);
            }
            Err(errno_io(Errno::NOTDIR))
        }
        Err(Errno::NOENT) => Ok(PinOutcome::Disappeared),
        Err(Errno::LOOP) => Err(symlink_rejected(
            target.parent_rel,
            target.name,
            allow_denied,
        )),
        Err(err) if is_permission_denied(err) => classify_child_denial(
            target.parent_fd,
            target.parent_rel,
            target.name,
            err,
            allow_denied,
        ),
        Err(err) => Err(errno_io(err)),
    }
}

fn symlink_rejected(
    parent_rel: &Path,
    name: &OsStr,
    allow_denied: &impl Fn(&Path) -> bool,
) -> FilesError {
    let child_rel = parent_rel.join(name);
    let path = if allow_denied(&child_rel) {
        String::from("scoped temporary directory")
    } else {
        child_rel.display().to_string()
    };
    FilesError::SymlinkRejected { path }
}

pub(super) fn confirm_child_identity(
    target: ChildTarget<'_>,
    fd: OwnedFd,
    allow_denied: &impl Fn(&Path) -> bool,
    mode: ChildPinMode,
) -> Result<PinOutcome, FilesError> {
    let fd_stat = fstat(&fd).map_err(errno_io)?;
    let entry_stat = match statat(target.parent_fd, target.name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(Errno::NOENT) => return Ok(PinOutcome::Disappeared),
        Err(err) if is_permission_denied(err) => {
            return classify_child_denial(
                target.parent_fd,
                target.parent_rel,
                target.name,
                err,
                allow_denied,
            );
        }
        Err(err) => return Err(errno_io(err)),
    };
    if FileType::from_raw_mode(entry_stat.st_mode) == FileType::Symlink {
        return Err(symlink_rejected(
            target.parent_rel,
            target.name,
            allow_denied,
        ));
    }
    let identity = stat_identity(&fd_stat);
    if identity != stat_identity(&entry_stat) {
        if mode == ChildPinMode::Live {
            return Ok(PinOutcome::Disappeared);
        }
        return Err(FilesError::Io {
            message: String::from("directory identity changed during watch registration"),
        });
    }
    Ok(PinOutcome::Pinned(PinnedDir { fd, identity }))
}

pub(super) fn classify_child_denial(
    parent_fd: BorrowedFd<'_>,
    parent_rel: &Path,
    name: &OsStr,
    err: Errno,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<PinOutcome, FilesError> {
    if !is_permission_denied(err) {
        return Err(errno_io(err));
    }
    if allow_denied(parent_rel) {
        return Ok(PinOutcome::ScopedDenied(ScopedDenial {
            op: CursorOp::OpenDir,
            parent_rel: parent_rel.to_path_buf(),
            component: Some(name.to_os_string()),
            kind: ErrorKind::PermissionDenied,
        }));
    }
    let child_rel = parent_rel.join(name);
    if !allow_denied(&child_rel) {
        return Err(errno_io(err));
    }
    match probe_searchable_fd(parent_fd, parent_rel, &|_| false)? {
        SearchProbe::Searchable => Ok(PinOutcome::ScopedDenied(ScopedDenial {
            op: CursorOp::OpenDir,
            parent_rel: parent_rel.to_path_buf(),
            component: Some(name.to_os_string()),
            kind: ErrorKind::PermissionDenied,
        })),
        SearchProbe::Disappeared => Ok(PinOutcome::Disappeared),
        SearchProbe::ScopedDenied(_) => Err(errno_io(err)),
    }
}

pub(super) fn pin_dir_from_root(
    canonical_root: &Path,
    rel: &Path,
    allow_denied: &impl Fn(&Path) -> bool,
    mode: PinMode,
    final_mode: ChildPinMode,
) -> Result<PinOutcome, FilesError> {
    let mut current = open_canonical_root(canonical_root)?;
    let mut current_rel = PathBuf::new();
    let mut comps = rel.components().peekable();
    while let Some(comp) = comps.next() {
        let Component::Normal(name) = comp else {
            return Err(FilesError::PathEscape {
                path: rel.display().to_string(),
            });
        };
        let step_mode = if comps.peek().is_none() {
            final_mode
        } else {
            ChildPinMode::Strict
        };
        match pin_direct_child(current.as_fd(), &current_rel, name, allow_denied, step_mode)? {
            PinOutcome::Pinned(next) => {
                current = next;
                current_rel.push(name);
            }
            PinOutcome::Disappeared if mode == PinMode::StrictRoot => {
                return Err(FilesError::NotFound {
                    path: rel.display().to_string(),
                });
            }
            PinOutcome::Disappeared => return Ok(PinOutcome::Disappeared),
            PinOutcome::ScopedDenied(denial) => return Ok(PinOutcome::ScopedDenied(denial)),
        }
    }
    Ok(PinOutcome::Pinned(current))
}

pub(super) fn verify_node_anchor(
    canonical_root: &Path,
    rel: &Path,
    expected: FileIdentity,
    allow_denied: &impl Fn(&Path) -> bool,
    final_mode: ChildPinMode,
) -> Result<VerifyOutcome, FilesError> {
    match pin_dir_from_root(
        canonical_root,
        rel,
        allow_denied,
        PinMode::ExistingNode,
        final_mode,
    )? {
        PinOutcome::Pinned(pinned) if pinned.identity() == expected => {
            Ok(VerifyOutcome::Matched(pinned))
        }
        PinOutcome::Pinned(_) | PinOutcome::Disappeared => Ok(VerifyOutcome::ReplacedOrGone),
        PinOutcome::ScopedDenied(denial) => Ok(VerifyOutcome::ScopedDenied(denial)),
    }
}

pub(super) const fn is_permission_denied(err: Errno) -> bool {
    matches!(err, Errno::ACCESS | Errno::PERM)
}

pub(super) fn errno_io(err: Errno) -> FilesError {
    FilesError::Io {
        message: io::Error::from_raw_os_error(err.raw_os_error()).to_string(),
    }
}
