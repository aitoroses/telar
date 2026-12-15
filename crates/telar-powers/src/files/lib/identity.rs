use super::{
    FilesError, canonical_root_if_present, parse_relative_path, walk_existing_without_symlinks,
};
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, absolute};

const SYMLINK_HOPS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileIdentity {
    dev: u64,
    ino: u64,
}

impl FileIdentity {
    pub(super) fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) const fn from_dev_ino(dev: u64, ino: u64) -> Self {
        Self { dev, ino }
    }

    #[cfg(all(target_os = "linux", test))]
    pub(super) const fn dev_ino(self) -> (u64, u64) {
        (self.dev, self.ino)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileStamp {
    id: FileIdentity,
    size: u64,
    mtime_sec: i64,
    mtime_nsec: i64,
    ctime_sec: i64,
    ctime_nsec: i64,
}

impl FileStamp {
    pub(super) fn of(meta: &Metadata) -> Self {
        Self {
            id: FileIdentity::of(meta),
            size: meta.len(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
            ctime_sec: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        }
    }

    #[must_use]
    pub const fn id(self) -> FileIdentity {
        self.id
    }

    #[must_use]
    pub const fn size(self) -> u64 {
        self.size
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    RegularFile,
}

pub(super) fn regular_stamp(root: &Path, name: &str) -> Result<(PathBuf, FileStamp), FilesError> {
    let rel = parse_relative_path(name)?;
    let Some(root) = canonical_root_if_present(root)? else {
        return Err(FilesError::NotFound {
            path: name.to_owned(),
        });
    };
    let entry = walk_existing_without_symlinks(&root, &rel)?;
    match fs::symlink_metadata(&entry) {
        Ok(meta) if meta.is_file() => Ok((entry, FileStamp::of(&meta))),
        Ok(_) => Err(FilesError::Io {
            message: format!("not a regular file under granted root: {name}"),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(FilesError::NotFound {
            path: name.to_owned(),
        }),
        Err(err) => Err(io_err(&err)),
    }
}

pub(super) fn entry_identity(
    root: &Path,
    name: &str,
    kind: EntryKind,
) -> Result<FileIdentity, FilesError> {
    let rel = parse_relative_path(name)?;
    let Some(root) = canonical_root_if_present(root)? else {
        return Err(FilesError::NotFound {
            path: name.to_owned(),
        });
    };
    let entry = walk_existing_without_symlinks(&root, &rel)?;
    let noun = match kind {
        EntryKind::Directory => "a directory",
        EntryKind::RegularFile => "a regular file",
    };
    let is_kind = |meta: &Metadata| match kind {
        EntryKind::Directory => meta.is_dir(),
        EntryKind::RegularFile => meta.is_file(),
    };
    match fs::symlink_metadata(&entry) {
        Ok(meta) if is_kind(&meta) => Ok(FileIdentity::of(&meta)),
        Ok(_) => Err(FilesError::Io {
            message: format!("not {noun} under granted root: {name}"),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(FilesError::NotFound {
            path: name.to_owned(),
        }),
        Err(err) => Err(io_err(&err)),
    }
}

pub(super) fn file_identity(root: &Path, relative: &str) -> Result<FileIdentity, FilesError> {
    let path = root.join(parse_relative_path(relative)?);
    fs::metadata(&path)
        .map(|meta| FileIdentity::of(&meta))
        .map_err(|err| missing_or_io(&err, relative))
}

pub(super) fn real_path(root: &Path, relative: &str) -> Result<PathBuf, FilesError> {
    let path = root.join(parse_relative_path(relative)?);
    fs::canonicalize(&path).map_err(|err| missing_or_io(&err, relative))
}

fn missing_or_io(err: &io::Error, relative: &str) -> FilesError {
    if err.kind() == ErrorKind::NotFound {
        FilesError::NotFound {
            path: relative.to_owned(),
        }
    } else {
        io_err(err)
    }
}

pub(super) fn path_identities(
    root: &Path,
    relative: &str,
) -> Result<BTreeSet<FileIdentity>, FilesError> {
    let path = if relative.is_empty() {
        root.to_path_buf()
    } else {
        root.join(parse_relative_path(relative)?)
    };
    let path = absolute(&path).map_err(|err| io_err(&err))?;
    let mut walk = Walk {
        ids: BTreeSet::new(),
        hops: 0,
        dir: PathBuf::new(),
        pending: Vec::new(),
    };
    walk.queue(&path);
    walk.resolve()?;
    Ok(walk.ids)
}

enum Step {
    Root,
    Up,
    Name(OsString),
}

struct Walk {
    ids: BTreeSet<FileIdentity>,
    hops: usize,
    dir: PathBuf,
    pending: Vec<Step>,
}

impl Walk {
    fn queue(&mut self, path: &Path) {
        let steps = path.components().rev().filter_map(|part| match part {
            Component::Prefix(_) | Component::RootDir => Some(Step::Root),
            Component::CurDir => None,
            Component::ParentDir => Some(Step::Up),
            Component::Normal(name) => Some(Step::Name(name.to_owned())),
        });
        self.pending.extend(steps);
    }

    fn resolve(&mut self) -> Result<(), FilesError> {
        while let Some(step) = self.pending.pop() {
            let entered = match step {
                Step::Root => self.enter(PathBuf::from("/"))?,
                Step::Up => {
                    self.dir.pop();
                    true
                }
                Step::Name(name) => self.enter(self.dir.join(name))?,
            };
            if !entered {
                break;
            }
        }
        Ok(())
    }

    fn enter(&mut self, next: PathBuf) -> Result<bool, FilesError> {
        let Some(meta) = present(fs::symlink_metadata(&next))? else {
            return Ok(false);
        };
        if meta.file_type().is_symlink() {
            self.follow(&next)?;
            return Ok(true);
        }
        self.ids.insert(FileIdentity::of(&meta));
        self.dir = next;
        Ok(meta.is_dir() || self.pending.is_empty())
    }

    fn follow(&mut self, link: &Path) -> Result<(), FilesError> {
        self.hops = self.hops.saturating_add(1);
        if self.hops > SYMLINK_HOPS {
            return Err(FilesError::Io {
                message: format!("{} has too many symlinks", link.display()),
            });
        }
        let target = fs::read_link(link).map_err(|err| io_err(&err))?;
        self.queue(&target);
        Ok(())
    }
}

fn present(found: io::Result<Metadata>) -> Result<Option<Metadata>, FilesError> {
    match found {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(err) => Err(io_err(&err)),
    }
}

fn io_err(err: &io::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}
