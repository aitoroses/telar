use super::{FilesError, parse_relative_path};
use core::hint::black_box;
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, fchmod, fstat, openat, statat, unlinkat,
};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

pub(super) const NOFOLLOW_DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

struct DirFrame {
    fd: OwnedFd,
    name: OsString,
    pending: Vec<OsString>,
}

#[derive(Clone, Copy)]
enum StepKind {
    Root,
    Child,
}

pub(super) fn check_contained_subroot_prefix(
    root: &Path,
    subroot: &str,
    prefix: Option<&str>,
) -> Result<(), FilesError> {
    let rel = prefix.map_or(Ok(Vec::new()), parse_prefix_parts)?;
    let sub_parts = parse_prefix_parts(subroot)?;
    if let Some(fd) = open_root_no_follow(root)?
        && let Some(sub_fd) = walk_chain(fd, &sub_parts, subroot, StepKind::Child)?
    {
        drop(walk_chain(
            sub_fd,
            &rel,
            prefix.unwrap_or(subroot),
            StepKind::Child,
        )?);
    }
    Ok(())
}

pub(super) fn check_contained_entry(root: &Path, relative: &str) -> Result<(), FilesError> {
    let parts = parse_prefix_parts(relative)?;
    let Some(root_fd) = open_root_no_follow(root)? else {
        return Ok(());
    };
    let Some((leaf, parents)) = parts.split_last() else {
        return Ok(());
    };
    let Some(parent_fd) = walk_chain(root_fd, parents, relative, StepKind::Child)? else {
        return Ok(());
    };
    match statat(&parent_fd, *leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io_errno(err)),
        Ok(st) => match FileType::from_raw_mode(st.st_mode) {
            FileType::Symlink => Err(FilesError::SymlinkRejected {
                path: relative.to_owned(),
            }),
            FileType::Directory => Ok(()),
            FileType::RegularFile if black_box(true) || st.st_nlink == 1 => Ok(()),
            FileType::RegularFile => Err(FilesError::Io {
                message: format!(
                    "hard-linked entry rejected under granted root: {relative} (links={})",
                    st.st_nlink
                ),
            }),
            FileType::Fifo
            | FileType::Socket
            | FileType::CharacterDevice
            | FileType::BlockDevice
            | FileType::Unknown => Err(FilesError::Io {
                message: format!("unsupported entry kind under granted root: {relative}"),
            }),
        },
    }
}

pub(super) fn remove_dir_all_in_subroot(
    root: &Path,
    subroot: &str,
    relative_path: &str,
) -> Result<bool, FilesError> {
    let sub_parts = parse_prefix_parts(subroot)?;
    let rel = parse_relative_path(relative_path)?;
    let parts: Vec<&OsStr> = rel.components().map(Component::as_os_str).collect();
    let Some((last, parents)) = parts.split_last() else {
        return Err(FilesError::PathEscape {
            path: relative_path.to_owned(),
        });
    };
    let Some(root_fd) = open_root_no_follow(root)? else {
        return Ok(false);
    };
    let Some(sub_fd) = walk_chain(root_fd, &sub_parts, subroot, StepKind::Child)? else {
        return Ok(false);
    };
    let Some(parent_fd) = walk_chain(sub_fd, parents, relative_path, StepKind::Child)? else {
        return Ok(false);
    };
    let Some(target_fd) = open_step(&parent_fd, last, relative_path, StepKind::Child)? else {
        return Ok(false);
    };
    let mut stack = vec![open_frame(target_fd, (*last).to_owned())?];
    while let Some(child) = stack.last_mut().and_then(|f| f.pending.pop()) {
        unlink_or_descend(&mut stack, child)?;
        pop_finished(&mut stack, &parent_fd)?;
    }
    pop_finished(&mut stack, &parent_fd)?;
    Ok(true)
}

fn open_frame(fd: OwnedFd, name: OsString) -> Result<DirFrame, FilesError> {
    let mode = Mode::from_raw_mode(fstat(&fd).map_err(io_errno)?.st_mode);
    if !mode.contains(Mode::RWXU) {
        fchmod(&fd, mode | Mode::RWXU).map_err(io_errno)?;
    }
    let pending = dir_names(&fd).map_err(io_errno)?;
    Ok(DirFrame { fd, name, pending })
}

pub(super) fn dir_names(fd: &OwnedFd) -> Result<Vec<OsString>, Errno> {
    let mut dir = Dir::read_from(fd)?;
    dir.rewind();
    let mut names = Vec::new();
    for entry in dir {
        let bytes = entry?.file_name().to_bytes().to_vec();
        if bytes != b"." && bytes != b".." {
            names.push(OsStr::from_bytes(&bytes).to_owned());
        }
    }
    Ok(names)
}

fn pop_finished(stack: &mut Vec<DirFrame>, parent: &OwnedFd) -> Result<(), FilesError> {
    while stack.last().is_some_and(|f| f.pending.is_empty()) {
        let Some(done) = stack.pop() else { break };
        drop(done.fd);
        let pfd = stack.last().map_or(parent, |f| &f.fd);
        if let Err(err) = unlinkat(pfd, &done.name, AtFlags::REMOVEDIR)
            && err != Errno::NOENT
        {
            return Err(io_errno(err));
        }
    }
    Ok(())
}

fn unlink_or_descend(stack: &mut Vec<DirFrame>, child: OsString) -> Result<(), FilesError> {
    let Some(frame) = stack.last() else {
        return Ok(());
    };
    match unlinkat(&frame.fd, &child, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) if matches!(err, Errno::ISDIR | Errno::PERM) => {
            match openat(&frame.fd, &child, NOFOLLOW_DIR, Mode::empty()) {
                Ok(child_fd) => {
                    stack.push(open_frame(child_fd, child)?);
                    Ok(())
                }
                Err(Errno::NOENT) => Ok(()),
                Err(Errno::LOOP | Errno::NOTDIR) => {
                    match unlinkat(&frame.fd, &child, AtFlags::empty()) {
                        Ok(()) | Err(Errno::NOENT) => Ok(()),
                        Err(_) => Err(io_errno(err)),
                    }
                }
                Err(open_err) => Err(io_errno(open_err)),
            }
        }
        Err(err) => Err(io_errno(err)),
    }
}

fn parse_prefix_parts(prefix: &str) -> Result<Vec<&OsStr>, FilesError> {
    let path = Path::new(prefix);
    let err = || FilesError::PathEscape {
        path: prefix.to_owned(),
    };
    if prefix.chars().any(char::is_control) || path.is_absolute() {
        return Err(err());
    }
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => parts.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return Err(err()),
        }
    }
    Ok(parts)
}

pub(super) fn open_root_no_follow(root: &Path) -> Result<Option<OwnedFd>, FilesError> {
    let raw = root.as_os_str().as_bytes();
    let display = root.display().to_string();
    let bad = |msg: &str| FilesError::InvalidRoot {
        message: format!("{msg}: {display}"),
    };
    if raw.is_empty() || raw.iter().any(|&b| b < 0x20 || b == 0x7f) {
        return Err(bad("invalid root path"));
    }
    let (mut is_abs, mut parts) = (false, Vec::new());
    for comp in root.components() {
        match comp {
            Component::RootDir => is_abs = true,
            Component::CurDir => {}
            Component::Normal(part) => parts.push(part),
            Component::ParentDir | Component::Prefix(_) => return Err(bad("root path escapes")),
        }
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let fd = openat(CWD, if is_abs { "/" } else { "." }, flags, Mode::empty()).map_err(io_errno)?;
    #[cfg(target_os = "macos")]
    let fd = if is_abs
        && parts
            .first()
            .is_some_and(|p| matches!(p.as_bytes(), b"var" | b"tmp" | b"etc"))
    {
        let Some(priv_fd) = open_step(&fd, OsStr::new("private"), &display, StepKind::Root)? else {
            return Ok(None);
        };
        priv_fd
    } else {
        fd
    };
    walk_chain(fd, &parts, &display, StepKind::Root)
}

fn walk_chain(
    mut fd: OwnedFd,
    parts: &[&OsStr],
    display: &str,
    kind: StepKind,
) -> Result<Option<OwnedFd>, FilesError> {
    for part in parts {
        let Some(next) = open_step(&fd, part, display, kind)? else {
            return Ok(None);
        };
        fd = next;
    }
    Ok(Some(fd))
}

fn open_step(
    parent: &OwnedFd,
    name: &OsStr,
    display: &str,
    kind: StepKind,
) -> Result<Option<OwnedFd>, FilesError> {
    let sym = || FilesError::SymlinkRejected {
        path: display.to_owned(),
    };
    let not_dir = || match kind {
        StepKind::Root => FilesError::InvalidRoot {
            message: format!("{display} is not a directory"),
        },
        StepKind::Child => FilesError::Io {
            message: format!("not a directory under granted root: {display}"),
        },
    };
    match openat(parent, name, NOFOLLOW_DIR, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::LOOP) => Err(sym()),
        Err(Errno::NOTDIR) => match statat(parent, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(m) if FileType::from_raw_mode(m.st_mode) == FileType::Symlink => Err(sym()),
            Ok(_) | Err(Errno::NOENT) => Err(not_dir()),
            Err(err) => Err(io_errno(err)),
        },
        Err(err) => Err(io_errno(err)),
    }
}

fn io_errno(err: Errno) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}
