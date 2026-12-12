use super::FilesError;
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind};
use std::path::Path;

#[derive(Debug)]
pub struct HeldLock {
    _file: File,
}

fn io_error(err: &io::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}

fn open(target: &Path) -> Result<File, FilesError> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(target)
        .map_err(|err| io_error(&err))
}

pub(super) fn try_lock(target: &Path) -> Result<Option<HeldLock>, FilesError> {
    let file = open(target)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(HeldLock { _file: file })),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(err)) => Err(io_error(&err)),
    }
}

pub(super) fn lock(target: &Path) -> Result<HeldLock, FilesError> {
    let file = open(target)?;
    file.lock().map_err(|err| io_error(&err))?;
    Ok(HeldLock { _file: file })
}

pub(super) fn is_locked(path: &Path) -> Result<bool, FilesError> {
    let file = match OpenOptions::new().read(true).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(io_error(&err)),
    };
    match file.try_lock_shared() {
        Ok(()) => {
            drop(file.unlock());
            Ok(false)
        }
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(err)) => Err(io_error(&err)),
    }
}
