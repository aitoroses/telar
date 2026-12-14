use super::{
    FileDirty, FileStamp, FilesError, FilesPower, canonical_root_if_present, identity,
    parse_relative_path, socket, walk_existing_without_symlinks,
};
use rustix::fs::{Mode, OFlags, open};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirSize {
    pub bytes: u64,
    pub incomplete: bool,
}

impl DirSize {
    pub const ZERO: Self = Self {
        bytes: 0,
        incomplete: false,
    };

    const INCOMPLETE: Self = Self {
        bytes: 0,
        incomplete: true,
    };

    const fn combine(self, other: Self) -> Self {
        Self {
            bytes: self.bytes.saturating_add(other.bytes),
            incomplete: self.incomplete || other.incomplete,
        }
    }
}

struct DirWork {
    abs: PathBuf,
    rel: PathBuf,
}

pub(super) fn measure_dir(
    root: &Path,
    relative_path: &str,
    allow_denied: &(impl Fn(&Path) -> bool + Sync),
) -> Result<DirSize, FilesError> {
    let rel = if relative_path.is_empty() || relative_path == "." {
        None
    } else {
        Some(parse_relative_path(relative_path)?)
    };
    let Some(canonical_root) = canonical_root_if_present(root)? else {
        return Ok(DirSize::ZERO);
    };
    let (target, start_rel) = match rel {
        None => (canonical_root, PathBuf::new()),
        Some(path) => (
            walk_existing_without_symlinks(&canonical_root, &path)?,
            path,
        ),
    };
    sum_path_bytes(target, start_rel, allow_denied)
}

fn sum_path_bytes(
    target: PathBuf,
    start_rel: PathBuf,
    allow_denied: &(impl Fn(&Path) -> bool + Sync),
) -> Result<DirSize, FilesError> {
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(DirSize::ZERO),
        Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(&start_rel) => {
            return Ok(DirSize::INCOMPLETE);
        }
        Err(err) => {
            return Err(FilesError::Io {
                message: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() {
        return Ok(DirSize::ZERO);
    }
    if !meta.is_dir() {
        return Ok(DirSize {
            bytes: meta.len(),
            incomplete: false,
        });
    }
    let visit =
        |work: &DirWork, pending: &mut Vec<DirWork>| sum_dir_entries(work, pending, allow_denied);
    walk(
        DirWork {
            abs: target,
            rel: start_rel,
        },
        &visit,
        || thread::available_parallelism().map_or(1, usize::from),
    )
}

fn walk(
    start: DirWork,
    visit: &(impl Fn(&DirWork, &mut Vec<DirWork>) -> Result<DirSize, FilesError> + Sync),
    parallelism: impl FnOnce() -> usize,
) -> Result<DirSize, FilesError> {
    let mut total = DirSize::ZERO;
    let mut stack = vec![start];
    while let Some(dir) = stack.pop() {
        total = total.combine(visit(&dir, &mut stack)?);
        if stack.len() >= 16 {
            let queue = Mutex::new(stack);
            let workers = parallelism().min(4);
            let rest = sum_subtrees(workers, || drain_directories(&queue, visit))?;
            return Ok(total.combine(rest));
        }
    }
    Ok(total)
}

fn sum_subtrees(
    workers: usize,
    drain: impl Fn() -> Result<DirSize, FilesError> + Sync,
) -> Result<DirSize, FilesError> {
    thread::scope(|scope| {
        let handles: Vec<_> = (1..workers)
            .filter_map(|_| thread::Builder::new().spawn_scoped(scope, &drain).ok())
            .collect();
        let mut result = drain();
        for handle in handles {
            let worker = match handle.join() {
                Ok(res) => res,
                Err(_panic) => Err(FilesError::Io {
                    message: String::from("directory scan worker failed"),
                }),
            };
            result = match (result, worker) {
                (Ok(a), Ok(b)) => Ok(a.combine(b)),
                (Err(err), _) | (_, Err(err)) => Err(err),
            };
        }
        result
    })
}

fn drain_directories(
    queue: &Mutex<Vec<DirWork>>,
    visit: &impl Fn(&DirWork, &mut Vec<DirWork>) -> Result<DirSize, FilesError>,
) -> Result<DirSize, FilesError> {
    let mut total = DirSize::ZERO;
    let mut children = Vec::new();
    let pending = || {
        queue.lock().map_err(|error| FilesError::Io {
            message: format!("directory scan queue: {error}"),
        })
    };
    loop {
        let Some(dir) = pending()?.pop() else {
            return Ok(total);
        };
        total = total.combine(visit(&dir, &mut children)?);
        if !children.is_empty() {
            pending()?.append(&mut children);
        }
    }
}

fn sum_dir_entries(
    work: &DirWork,
    stack: &mut Vec<DirWork>,
    allow_denied: &(impl Fn(&Path) -> bool + Sync),
) -> Result<DirSize, FilesError> {
    let io = |err: io::Error| FilesError::Io {
        message: err.to_string(),
    };
    let entries = match fs::read_dir(&work.abs) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(DirSize::ZERO),
        Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(&work.rel) => {
            return Ok(DirSize::INCOMPLETE);
        }
        Err(err) => return Err(io(err)),
    };
    sum_read_dir(entries, work, stack, allow_denied)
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

#[cfg(unix)]
fn same_dir_identity(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
const fn same_dir_identity(_a: &fs::Metadata, _b: &fs::Metadata) -> bool {
    true
}

pub(super) fn allow_child_meta_denial(
    parent_abs: &Path,
    parent_rel: &Path,
    name: &OsStr,
    allow_denied: &impl Fn(&Path) -> bool,
) -> bool {
    allow_denied(parent_rel)
        || (allow_denied(&parent_rel.join(name)) && is_searchable_dir(parent_abs))
}

fn sum_read_dir(
    entries: fs::ReadDir,
    work: &DirWork,
    stack: &mut Vec<DirWork>,
    allow_denied: &(impl Fn(&Path) -> bool + Sync),
) -> Result<DirSize, FilesError> {
    let io = |err: io::Error| FilesError::Io {
        message: err.to_string(),
    };
    let mut subtotal = DirSize::ZERO;
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(&work.rel) => {
                subtotal.incomplete = true;
                break;
            }
            Err(err) => return Err(io(err)),
        };
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err)
                if err.kind() == ErrorKind::PermissionDenied
                    && allow_child_meta_denial(
                        &work.abs,
                        &work.rel,
                        &entry.file_name(),
                        allow_denied,
                    ) =>
            {
                subtotal.incomplete = true;
                continue;
            }
            Err(err) => return Err(io(err)),
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            stack.push(DirWork {
                abs: entry.path(),
                rel: work.rel.join(entry.file_name()),
            });
        } else {
            subtotal.bytes = subtotal.bytes.saturating_add(meta.len());
        }
    }
    Ok(subtotal)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedRange {
    pub pre: FileStamp,
    pub bytes: Vec<u8>,
    pub post: FileStamp,
}

#[expect(clippy::multiple_inherent_impl, reason = "file-size ratchet")]
impl FilesPower {
    pub fn read_bytes_at_most(&self, path: &str, max: u64) -> Result<Vec<u8>, FilesError> {
        let mut bytes = Vec::new();
        File::open(self.resolve_readable_file(path)?)
            .and_then(|f| f.take(max.saturating_add(1)).read_to_end(&mut bytes))
            .map_err(|e| socket::io_err(&e))?;
        let ok = u64::try_from(bytes.len()).unwrap_or(u64::MAX) <= max;
        ok.then_some(bytes).ok_or_else(|| FilesError::Io {
            message: format!("{path} is larger than {max} bytes"),
        })
    }

    pub fn regular_stamp(&self, path: &str) -> Result<FileStamp, FilesError> {
        identity::regular_stamp(&self.root, path).map(|(_, stamp)| stamp)
    }

    pub fn read_range_checked(
        &self,
        path: &str,
        offset: u64,
        max_len: usize,
        max_file: u64,
    ) -> Result<CheckedRange, FilesError> {
        let (entry, pre) = identity::regular_stamp(&self.root, path)?;
        if pre.size() > max_file {
            return Err(FilesError::Io {
                message: format!("{path} is larger than {max_file} bytes"),
            });
        }
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut file = File::from(open(&entry, flags, Mode::empty()).map_err(|e| {
            let io_e: io::Error = e.into();
            socket::io_err(&io_e)
        })?);
        let meta = file.metadata().map_err(|e| socket::io_err(&e))?;
        if !meta.is_file() || FileStamp::of(&meta).id() != pre.id() {
            return Err(FilesError::Io {
                message: format!("{path} changed while opening"),
            });
        }
        let mut bytes = Vec::new();
        if offset < pre.size() && max_len > 0 {
            let cap = u64::try_from(max_len).unwrap_or(u64::MAX);
            file.seek(SeekFrom::Start(offset))
                .and_then(|_| file.take(cap).read_to_end(&mut bytes))
                .map_err(|e| socket::io_err(&e))?;
        }
        let (_, post) = identity::regular_stamp(&self.root, path)?;
        Ok(CheckedRange { pre, bytes, post })
    }

    pub fn watch_dirty(&self, relative_path: &str) -> Result<FileDirty, FilesError> {
        FileDirty::for_file(&self.root, relative_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn root_work() -> DirWork {
        DirWork {
            abs: PathBuf::from("root"),
            rel: PathBuf::new(),
        }
    }

    #[test]
    fn wide_walk_shares_pending_work_and_visits_each_directory_once() {
        let visited = Mutex::new(BTreeSet::new());
        let mut split_at = None;
        let visit = |work: &DirWork, pending: &mut Vec<DirWork>| {
            assert!(visited.lock().unwrap().insert(work.abs.clone()));
            match work.abs.components().count() {
                1 => pending.extend((0..32).map(|i| {
                    let name = i.to_string();
                    DirWork {
                        abs: work.abs.join(&name),
                        rel: work.rel.join(name),
                    }
                })),
                2 => pending.push(DirWork {
                    abs: work.abs.join("objects"),
                    rel: work.rel.join("objects"),
                }),
                _ => {}
            }
            Ok(DirSize {
                bytes: 10,
                incomplete: false,
            })
        };
        let size = walk(root_work(), &visit, || {
            split_at = Some(visited.lock().unwrap().len());
            4
        })
        .unwrap();
        assert_eq!(split_at, Some(1));
        assert_eq!(visited.into_inner().unwrap().len(), 65);
        assert_eq!(
            size,
            DirSize {
                bytes: 650,
                incomplete: false,
            }
        );
    }

    fn push_numbered_children(work: &DirWork, pending: &mut Vec<DirWork>, count: usize) {
        if work.abs.components().count() != 1 {
            return;
        }
        for i in 0..count {
            let name = i.to_string();
            pending.push(DirWork {
                abs: work.abs.join(&name),
                rel: work.rel.join(name),
            });
        }
    }

    #[test]
    fn denied_scope_wide_walk_combines_incomplete_and_fatal_error_wins() {
        let visit_partial = |work: &DirWork, pending: &mut Vec<DirWork>| {
            push_numbered_children(work, pending, 24);
            let incomplete = work.rel == Path::new("7");
            Ok(DirSize {
                bytes: if incomplete { 0 } else { 5 },
                incomplete,
            })
        };
        let partial = walk(root_work(), &visit_partial, || 4).unwrap();
        assert_eq!(
            partial,
            DirSize {
                bytes: 120,
                incomplete: true,
            }
        );

        let visit_fatal = |work: &DirWork, pending: &mut Vec<DirWork>| {
            push_numbered_children(work, pending, 24);
            if work.rel == Path::new("3") {
                return Ok(DirSize::INCOMPLETE);
            }
            if work.rel == Path::new("19") {
                return Err(FilesError::Io {
                    message: String::from("fatal io"),
                });
            }
            Ok(DirSize {
                bytes: 5,
                incomplete: false,
            })
        };
        assert!(matches!(
            walk(root_work(), &visit_fatal, || 4),
            Err(FilesError::Io { message }) if message == "fatal io"
        ));
    }
}
