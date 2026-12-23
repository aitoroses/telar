#[cfg(target_os = "linux")]
use super::FileIdentity;
use super::FilesError;
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, Stat, open, statat};
use rustix::io::Errno;
use std::ffi::{OsStr, OsString};
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CursorOp {
    OpenDir,
    ReadEntry,
    EntryMetadata,
    #[cfg(target_os = "linux")]
    SearchProbe,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScopedDenial {
    pub(super) op: CursorOp,
    pub(super) parent_rel: PathBuf,
    pub(super) component: Option<OsString>,
    pub(super) kind: ErrorKind,
}

impl ScopedDenial {
    pub(super) const fn is_typed_denial(&self) -> bool {
        let _ = (&self.op, &self.parent_rel, &self.component);
        matches!(self.kind, ErrorKind::PermissionDenied)
    }
}

pub(super) struct DenialContext<'a> {
    pub(super) op: CursorOp,
    pub(super) parent_rel: &'a Path,
    pub(super) component: Option<&'a OsStr>,
    pub(super) kind: ErrorKind,
}

pub(super) fn classify_denial(
    ctx: &DenialContext<'_>,
    parent_searchable: impl FnOnce() -> bool,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Option<ScopedDenial> {
    if ctx.kind != ErrorKind::PermissionDenied {
        return None;
    }
    let allowed = match (ctx.op, ctx.component) {
        (CursorOp::OpenDir | CursorOp::ReadEntry, None) => allow_denied(ctx.parent_rel),
        #[cfg(target_os = "linux")]
        (CursorOp::SearchProbe, _) => allow_denied(ctx.parent_rel),
        (CursorOp::OpenDir | CursorOp::ReadEntry | CursorOp::EntryMetadata, Some(name)) => {
            allow_denied(ctx.parent_rel)
                || (allow_denied(&ctx.parent_rel.join(name)) && parent_searchable())
        }
        (CursorOp::EntryMetadata, None) => false,
    };
    allowed.then(|| ScopedDenial {
        op: ctx.op,
        parent_rel: ctx.parent_rel.to_path_buf(),
        component: ctx.component.map(OsStr::to_os_string),
        kind: ctx.kind,
    })
}

pub(super) enum OpenCursor {
    Ready(DirCursor),
    Disappeared,
    ScopedDenied(ScopedDenial),
}

pub(super) enum CursorItem {
    Dir {
        abs: PathBuf,
        rel: PathBuf,
        #[cfg(target_os = "linux")]
        name: OsString,
        #[cfg(target_os = "linux")]
        identity: FileIdentity,
    },
    File {
        len: u64,
    },
    Disappeared,
    SkippedSymlink,
    ScopedDenied(ScopedDenial),
}

pub(super) struct DirCursor {
    abs: PathBuf,
    rel: PathBuf,
    entries: Option<Dir>,
}

fn open_entries(path: &Path) -> Result<Dir, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    Dir::new(open(path, flags, Mode::empty())?)
}

impl DirCursor {
    pub(super) fn open(
        abs: PathBuf,
        rel: PathBuf,
        allow_denied: &impl Fn(&Path) -> bool,
    ) -> Result<OpenCursor, FilesError> {
        let probe = abs.clone();
        Self::open_from(&probe, abs, rel, allow_denied)
    }

    pub(super) fn open_from(
        read_path: &Path,
        abs: PathBuf,
        rel: PathBuf,
        allow_denied: &impl Fn(&Path) -> bool,
    ) -> Result<OpenCursor, FilesError> {
        match open_entries(read_path).map_err(io::Error::from) {
            Ok(entries) => Ok(OpenCursor::Ready(Self {
                abs,
                rel,
                entries: Some(entries),
            })),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(OpenCursor::Disappeared),
            Err(err) => classify_denial(
                &DenialContext {
                    op: CursorOp::OpenDir,
                    parent_rel: &rel,
                    component: None,
                    kind: err.kind(),
                },
                || false,
                allow_denied,
            )
            .map_or_else(
                || Err(io_err(&err)),
                |denial| Ok(OpenCursor::ScopedDenied(denial)),
            ),
        }
    }

    pub(super) fn next_item(
        &mut self,
        allow_denied: &impl Fn(&Path) -> bool,
    ) -> Result<Option<CursorItem>, FilesError> {
        let Some(entries) = self.entries.as_mut() else {
            return Ok(None);
        };
        let Some(next) = entries.find(|item| {
            !matches!(item, Ok(entry) if matches!(entry.file_name().to_bytes(), b"." | b".."))
        }) else {
            self.entries = None;
            return Ok(None);
        };
        match next {
            Ok(entry) => {
                let name = entry.file_name();
                let meta = entries
                    .fd()
                    .and_then(|fd| statat(fd, name, AtFlags::SYMLINK_NOFOLLOW));
                self.classify_entry(OsStr::from_bytes(name.to_bytes()), meta, allow_denied)
                    .map(Some)
            }
            Err(err) => {
                self.entries = None;
                let err = io::Error::from(err);
                classify_denial(
                    &DenialContext {
                        op: CursorOp::ReadEntry,
                        parent_rel: &self.rel,
                        component: None,
                        kind: err.kind(),
                    },
                    || false,
                    allow_denied,
                )
                .map_or_else(
                    || Err(io_err(&err)),
                    |denial| Ok(Some(CursorItem::ScopedDenied(denial))),
                )
            }
        }
    }

    fn classify_entry(
        &self,
        name: &OsStr,
        metadata: Result<Stat, Errno>,
        allow_denied: &impl Fn(&Path) -> bool,
    ) -> Result<CursorItem, FilesError> {
        let meta = match metadata.map_err(io::Error::from) {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(CursorItem::Disappeared),
            Err(err) => {
                return classify_denial(
                    &DenialContext {
                        op: CursorOp::EntryMetadata,
                        parent_rel: &self.rel,
                        component: Some(name),
                        kind: err.kind(),
                    },
                    || is_searchable_dir(&self.abs),
                    allow_denied,
                )
                .map_or_else(
                    || Err(io_err(&err)),
                    |denial| Ok(CursorItem::ScopedDenied(denial)),
                );
            }
        };
        let kind = FileType::from_raw_mode(meta.st_mode);
        if kind == FileType::Symlink {
            return Ok(CursorItem::SkippedSymlink);
        }
        if kind == FileType::Directory {
            return Ok(CursorItem::Dir {
                abs: self.abs.join(name),
                rel: self.rel.join(name),
                #[cfg(target_os = "linux")]
                name: name.to_os_string(),
                #[cfg(target_os = "linux")]
                identity: FileIdentity::from_dev_ino(meta.st_dev, meta.st_ino),
            });
        }
        Ok(CursorItem::File {
            len: meta.st_size.cast_unsigned(),
        })
    }
}

pub(super) fn is_searchable_dir(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    let Ok(dot) = fs::symlink_metadata(path.join(".")) else {
        return false;
    };
    same_dir_identity(&meta, &dot)
}

fn same_dir_identity(a: &Metadata, b: &Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(target_os = "linux"))]
pub(super) fn allow_child_meta_denial(
    parent_abs: &Path,
    parent_rel: &Path,
    name: &OsStr,
    allow_denied: &impl Fn(&Path) -> bool,
) -> bool {
    allow_denied(parent_rel)
        || (allow_denied(&parent_rel.join(name)) && is_searchable_dir(parent_abs))
}

fn io_err(err: &io::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}

#[cfg(test)]
#[path = "cursor_test.rs"]
mod tests;
