use super::{FileDirty, FileStamp, FilesError, FilesPower, identity, socket};
use rustix::fs::{Mode, OFlags, open};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;

pub(super) fn sum_path_bytes(target: PathBuf) -> Result<u64, FilesError> {
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
        Err(err) => {
            return Err(FilesError::Io {
                message: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() {
        return Ok(0);
    }
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    walk(target, &sum_dir_entries, || {
        thread::available_parallelism().map_or(1, usize::from)
    })
}

fn walk(
    target: PathBuf,
    visit: &(impl Fn(&Path, &mut Vec<PathBuf>) -> Result<u64, FilesError> + Sync),
    parallelism: impl FnOnce() -> usize,
) -> Result<u64, FilesError> {
    let mut total: u64 = 0;
    let mut stack = vec![target];
    while let Some(dir) = stack.pop() {
        total = total.saturating_add(visit(&dir, &mut stack)?);
        if stack.len() >= 16 {
            let queue = Mutex::new(stack);
            let workers = parallelism().min(4);
            let rest = sum_subtrees(workers, || drain_directories(&queue, visit))?;
            return Ok(total.saturating_add(rest));
        }
    }
    Ok(total)
}

fn sum_subtrees(
    workers: usize,
    drain: impl Fn() -> Result<u64, FilesError> + Sync,
) -> Result<u64, FilesError> {
    thread::scope(|scope| {
        let handles: Vec<_> = (1..workers)
            .filter_map(|_| thread::Builder::new().spawn_scoped(scope, &drain).ok())
            .collect();
        let mut total = drain()?;
        for handle in handles {
            let subtotal = handle.join().map_err(|_panic| FilesError::Io {
                message: String::from("directory scan worker failed"),
            })??;
            total = total.saturating_add(subtotal);
        }
        Ok(total)
    })
}

fn drain_directories(
    queue: &Mutex<Vec<PathBuf>>,
    visit: &impl Fn(&Path, &mut Vec<PathBuf>) -> Result<u64, FilesError>,
) -> Result<u64, FilesError> {
    let mut total = 0_u64;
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
        total = total.saturating_add(visit(&dir, &mut children)?);
        if !children.is_empty() {
            pending()?.append(&mut children);
        }
    }
}

fn sum_dir_entries(dir: &Path, stack: &mut Vec<PathBuf>) -> Result<u64, FilesError> {
    let io = |err: io::Error| FilesError::Io {
        message: err.to_string(),
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(io(err)),
    };
    let mut subtotal: u64 = 0;
    for entry in entries {
        let entry = entry.map_err(io)?;
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(io(err)),
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            stack.push(entry.path());
        } else {
            subtotal = subtotal.saturating_add(meta.len());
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

    #[test]
    fn wide_walk_shares_pending_work_and_visits_each_directory_once() {
        let visited = Mutex::new(BTreeSet::new());
        let mut split_at = None;
        let visit = |dir: &Path, pending: &mut Vec<PathBuf>| {
            assert!(visited.lock().unwrap().insert(dir.to_owned()));
            match dir.components().count() {
                1 => pending.extend((0..32).map(|i| dir.join(i.to_string()))),
                2 => pending.push(dir.join("objects")),
                _ => {}
            }
            Ok(10)
        };
        let bytes = walk(PathBuf::from("root"), &visit, || {
            split_at = Some(visited.lock().unwrap().len());
            4
        })
        .unwrap();
        assert_eq!(split_at, Some(1));
        assert_eq!(visited.into_inner().unwrap().len(), 65);
        assert_eq!(bytes, 650);
    }
}
