use super::{FilesError, canonical_root_if_present, parse_relative_path};
use rustix::fd::{AsFd, BorrowedFd, OwnedFd};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, fchmod, openat, statat, unlinkat};
use rustix::io::Errno;
use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};

const DIR_OPEN_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

struct DirFrame {
    fd: OwnedFd,
    name: CString,
    pending_subdirs: Vec<CString>,
}

type ParentAndLeaf<'a> = (OwnedFd, &'a OsStr);
type RawEntry = (CString, FileType);

enum Descend {
    Dir(OwnedFd),
    Gone,
    NotDir,
}

pub(super) fn remove_dir_all(root: &Path, relative_path: &str) -> Result<bool, FilesError> {
    let rel = parse_relative_path(relative_path)?;
    let Some(canonical_root) = canonical_root_if_present(root)? else {
        return Ok(false);
    };
    let Some(root_fd) = open_root_dir(&canonical_root, root)? else {
        return Ok(false);
    };
    let Some((parent_fd, leaf)) = walk_to_parent(root_fd, &rel, relative_path)? else {
        return Ok(false);
    };
    let Some(target_fd) = open_target_dir(&parent_fd, leaf, relative_path)? else {
        return Ok(false);
    };
    let target_name = cstring_from_os(leaf, relative_path)?;
    drain_and_remove_tree(&parent_fd, target_fd, target_name)?;
    Ok(true)
}

fn open_root_dir(
    canonical_root: &Path,
    display_root: &Path,
) -> Result<Option<OwnedFd>, FilesError> {
    match openat(CWD, canonical_root, DIR_OPEN_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::LOOP) => Err(FilesError::SymlinkRejected {
            path: display_root.display().to_string(),
        }),
        Err(Errno::NOTDIR) => Err(FilesError::InvalidRoot {
            message: format!("{} is not a directory", canonical_root.display()),
        }),
        Err(err) => Err(io_errno(err)),
    }
}

fn walk_to_parent<'a>(
    mut cur_fd: OwnedFd,
    rel: &'a Path,
    raw: &str,
) -> Result<Option<ParentAndLeaf<'a>>, FilesError> {
    let mut parts = rel.components().filter_map(|comp| match comp {
        Component::Normal(part) => Some(part),
        Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
            None
        }
    });
    let Some(mut prev) = parts.next() else {
        return Err(FilesError::PathEscape {
            path: raw.to_owned(),
        });
    };
    for next in parts {
        match open_step_dir(&cur_fd, prev, raw)? {
            Some(dir_fd) => cur_fd = dir_fd,
            None => return Ok(None),
        }
        prev = next;
    }
    Ok(Some((cur_fd, prev)))
}

fn open_step_dir(
    parent_fd: &OwnedFd,
    name: &OsStr,
    raw: &str,
) -> Result<Option<OwnedFd>, FilesError> {
    match openat(parent_fd, name, DIR_OPEN_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(Errno::LOOP) => Err(FilesError::SymlinkRejected {
            path: raw.to_owned(),
        }),
        Err(Errno::NOTDIR) => Err(classify_notdir(parent_fd.as_fd(), name, raw)),
        Err(err) => Err(io_errno(err)),
    }
}

fn open_target_dir(
    parent_fd: &OwnedFd,
    leaf: &OsStr,
    raw: &str,
) -> Result<Option<OwnedFd>, FilesError> {
    let st = match statat(parent_fd, leaf, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(Errno::NOENT) => return Ok(None),
        Err(err) => return Err(io_errno(err)),
    };
    match FileType::from_raw_mode(st.st_mode) {
        FileType::Directory => {}
        FileType::Symlink => {
            return Err(FilesError::SymlinkRejected {
                path: raw.to_owned(),
            });
        }
        FileType::RegularFile
        | FileType::Fifo
        | FileType::Socket
        | FileType::CharacterDevice
        | FileType::BlockDevice
        | FileType::Unknown => {
            return Err(FilesError::Io {
                message: format!("not a directory under granted root: {raw}"),
            });
        }
    }
    open_step_dir(parent_fd, leaf, raw)
}

fn classify_notdir(parent_fd: BorrowedFd<'_>, name: &OsStr, raw: &str) -> FilesError {
    if let Ok(st) = statat(parent_fd, name, AtFlags::SYMLINK_NOFOLLOW)
        && FileType::from_raw_mode(st.st_mode) == FileType::Symlink
    {
        return FilesError::SymlinkRejected {
            path: raw.to_owned(),
        };
    }
    FilesError::Io {
        message: format!("not a directory under granted root: {raw}"),
    }
}

fn drain_and_remove_tree(
    parent_fd: &OwnedFd,
    target_fd: OwnedFd,
    target_name: CString,
) -> Result<(), FilesError> {
    let mut stack = vec![enter_dir(target_fd, target_name)?];
    while let Some(frame) = stack.last_mut() {
        if let Some(child_name) = frame.pending_subdirs.pop() {
            match open_child_dir(frame.fd.as_fd(), &child_name)? {
                Descend::Dir(child_fd) => stack.push(enter_dir(child_fd, child_name)?),
                Descend::Gone => {}
                Descend::NotDir => unlink_non_dir_or_gone(frame.fd.as_fd(), &child_name)?,
            }
            continue;
        }
        if let Some(done) = stack.pop() {
            let parent = stack
                .last()
                .map_or_else(|| parent_fd.as_fd(), |outer| outer.fd.as_fd());
            let DirFrame { fd, name, .. } = done;
            drop(fd);
            unlink_dir_or_gone(parent, &name)?;
        }
    }
    Ok(())
}

fn enter_dir(fd: OwnedFd, name: CString) -> Result<DirFrame, FilesError> {
    if let Err(err) = fchmod(&fd, Mode::RWXU)
        && !matches!(err, Errno::PERM | Errno::ROFS | Errno::OPNOTSUPP)
    {
        return Err(io_errno(err));
    }
    let entries = read_dir_entries(fd.as_fd())?;
    let mut pending_subdirs = Vec::new();
    for (child_name, file_type) in entries {
        if file_type == FileType::Directory || remove_or_defer_dir(fd.as_fd(), &child_name)? {
            pending_subdirs.push(child_name);
        }
    }
    Ok(DirFrame {
        fd,
        name,
        pending_subdirs,
    })
}

fn read_dir_entries(dir_fd: BorrowedFd<'_>) -> Result<Vec<RawEntry>, FilesError> {
    let mut dir = Dir::read_from(dir_fd).map_err(io_errno)?;
    let mut entries = Vec::new();
    while let Some(item) = dir.read() {
        let entry = item.map_err(io_errno)?;
        let bytes = entry.file_name().to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        entries.push((entry.file_name().to_owned(), entry.file_type()));
    }
    Ok(entries)
}

fn remove_or_defer_dir(dir_fd: BorrowedFd<'_>, name: &CString) -> Result<bool, FilesError> {
    match unlinkat(dir_fd, name.as_c_str(), AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(false),
        Err(err @ (Errno::ISDIR | Errno::PERM)) => {
            match statat(dir_fd, name.as_c_str(), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(st) if FileType::from_raw_mode(st.st_mode) == FileType::Directory => Ok(true),
                Ok(_) => Err(io_errno(err)),
                Err(Errno::NOENT) => Ok(false),
                Err(stat_err) => Err(io_errno(stat_err)),
            }
        }
        Err(err) => Err(io_errno(err)),
    }
}

fn open_child_dir(dir_fd: BorrowedFd<'_>, name: &CString) -> Result<Descend, FilesError> {
    match openat(dir_fd, name.as_c_str(), DIR_OPEN_FLAGS, Mode::empty()) {
        Ok(fd) => Ok(Descend::Dir(fd)),
        Err(Errno::NOENT) => Ok(Descend::Gone),
        Err(Errno::LOOP | Errno::NOTDIR) => Ok(Descend::NotDir),
        Err(err) => Err(io_errno(err)),
    }
}

fn unlink_non_dir_or_gone(dir_fd: BorrowedFd<'_>, name: &CString) -> Result<(), FilesError> {
    match unlinkat(dir_fd, name.as_c_str(), AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io_errno(err)),
    }
}

fn unlink_dir_or_gone(parent_fd: BorrowedFd<'_>, name: &CString) -> Result<(), FilesError> {
    match unlinkat(parent_fd, name.as_c_str(), AtFlags::REMOVEDIR) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(err) => Err(io_errno(err)),
    }
}

fn cstring_from_os(name: &OsStr, raw: &str) -> Result<CString, FilesError> {
    CString::new(name.as_bytes()).map_err(|_err| FilesError::PathEscape {
        path: raw.to_owned(),
    })
}

fn io_errno(err: Errno) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}
