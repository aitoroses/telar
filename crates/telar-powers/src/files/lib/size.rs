use super::FilesError;
use std::fs;
use std::io::{self, ErrorKind};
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
    let mut total: u64 = 0;
    let mut stack = vec![target];
    while let Some(dir) = stack.pop() {
        total = total.saturating_add(sum_dir_entries(&dir, &mut stack)?);
        if stack.len() >= 16 {
            return Ok(total.saturating_add(sum_subtrees(stack)?));
        }
    }
    Ok(total)
}

fn sum_subtrees(directories: Vec<PathBuf>) -> Result<u64, FilesError> {
    let queue = Mutex::new(directories);
    let workers = thread::available_parallelism().map_or(1, |n| n.get().min(4));
    thread::scope(|scope| {
        let handles: Vec<_> = (1..workers)
            .filter_map(|_| {
                thread::Builder::new()
                    .spawn_scoped(scope, || drain_directories(&queue))
                    .ok()
            })
            .collect();
        let mut total = drain_directories(&queue)?;
        for handle in handles {
            let subtotal = handle.join().map_err(|_panic| FilesError::Io {
                message: String::from("directory scan worker failed"),
            })??;
            total = total.saturating_add(subtotal);
        }
        Ok(total)
    })
}

fn drain_directories(queue: &Mutex<Vec<PathBuf>>) -> Result<u64, FilesError> {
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
        total = total.saturating_add(sum_dir_entries(&dir, &mut children)?);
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
