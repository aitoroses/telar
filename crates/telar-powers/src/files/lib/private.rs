use super::socket::{
    child, io_err, open_private, owned_private, private_dir, read_bounded, refused,
};
use super::{FilesError, FilesPower, PublishMode};
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

pub(super) fn stage(parent: &Path, target: &Path) -> io::Result<NamedTempFile> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .tempfile_in(parent)
}

pub(super) fn sync_dir(dir: &Path) -> Result<(), FilesError> {
    #[cfg(test)]
    tests::check_sync(dir)?;
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| io_err(&e))
}

fn private_file(path: &Path) -> Result<bool, FilesError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.nlink() == 1 && owned_private(&m) => Ok(true),
        Ok(_) => Err(refused(path, "is not a private file of this user")),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(&e)),
    }
}

fn sweep(root: &Path, name: &str) -> Result<(), FilesError> {
    let prefix = format!(".{name}.");
    for entry in fs::read_dir(root).map_err(|e| io_err(&e))? {
        let path = entry.map_err(|e| io_err(&e))?.path();
        let ours = path.file_name().and_then(|n| n.to_str());
        if ours.is_some_and(|n| n.starts_with(&prefix)) && private_file(&path)? {
            fs::remove_file(&path).map_err(|e| io_err(&e))?;
        }
    }
    Ok(())
}

fn prepare_private(files: &FilesPower, name: &str) -> Result<PathBuf, FilesError> {
    let root = files.root();
    let target = child(root, name)?;
    match DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io_err(&e)),
    }
    private_dir(root)?;
    sync_dir(root.parent().unwrap_or(root))?;
    sweep(root, name)?;
    private_file(&target).map(|_| target)
}

pub fn replace_private(files: &FilesPower, name: &str, content: &[u8]) -> Result<(), FilesError> {
    drop(prepare_private(files, name)?);
    files.publish(name, content, PublishMode::Durable).map(drop)
}

pub fn replace_private_on(
    files: &FilesPower,
    name: &str,
    content: &[u8],
    before_persist: impl FnOnce() -> Result<(), FilesError>,
) -> Result<(), FilesError> {
    let target = prepare_private(files, name)?;
    let mut staged = stage(files.root(), &target).map_err(|e| io_err(&e))?;
    staged.write_all(content).map_err(|e| io_err(&e))?;
    staged.as_file().sync_all().map_err(|e| io_err(&e))?;
    before_persist()?;
    staged.persist(&target).map_err(|e| io_err(&e.error))?;
    sync_dir(files.root())
}

pub fn read_durable_private(
    files: &FilesPower,
    name: &str,
    max: u64,
) -> Result<Vec<u8>, FilesError> {
    let (file, path) = open_private(files, name)?;
    let raw = read_bounded(&file, &path, max)?;
    file.sync_all().map_err(|e| io_err(&e))?;
    sync_dir(files.root())?;
    sync_dir(files.root().parent().unwrap_or_else(|| files.root()))?;
    Ok(raw)
}

pub fn list_private_names(files: &FilesPower) -> Result<Vec<String>, FilesError> {
    let root = files.root();
    match private_dir(root) {
        Err(FilesError::NotFound { .. }) => return Ok(Vec::new()),
        other => other?,
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(root).map_err(|e| io_err(&e))? {
        let entry = entry.map_err(|e| io_err(&e))?;
        if let Some(name) = entry.file_name().to_str() {
            names.push(name.to_owned());
        }
    }
    names.sort();
    Ok(names)
}

pub fn remove_private(files: &FilesPower, name: &str) -> Result<bool, FilesError> {
    let root = files.root();
    let target = child(root, name)?;
    match private_dir(root) {
        Err(FilesError::NotFound { .. }) => return Ok(false),
        other => other?,
    }
    sweep(root, name)?;
    let present = private_file(&target)?;
    if present {
        fs::remove_file(&target).map_err(|e| io_err(&e))?;
    }
    sync_dir(root)?;
    sync_dir(root.parent().unwrap_or(root)).map(|()| present)
}

#[cfg(test)]
#[path = "private_test.rs"]
mod tests;
