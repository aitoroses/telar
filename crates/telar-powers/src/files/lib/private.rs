use super::socket::{child, io_err, owned_private, private_dir, refused};
use super::{FilesError, FilesPower, PublishMode};
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::Path;
use tempfile::NamedTempFile;

pub(super) fn stage(parent: &Path, target: &Path) -> io::Result<NamedTempFile> {
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .tempfile_in(parent)
}

pub(super) fn sync_dir(dir: &Path) -> Result<(), FilesError> {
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

pub fn replace_private(files: &FilesPower, name: &str, content: &[u8]) -> Result<(), FilesError> {
    let root = files.root();
    let target = child(root, name)?;
    match DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => sync_dir(root.parent().unwrap_or(root))?,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io_err(&e)),
    }
    private_dir(root)?;
    sweep(root, name)?;
    private_file(&target)?;
    files.publish(name, content, PublishMode::Durable).map(drop)
}

pub fn remove_private(files: &FilesPower, name: &str) -> Result<bool, FilesError> {
    let root = files.root();
    let target = child(root, name)?;
    match fs::symlink_metadata(root) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(io_err(&e)),
        Ok(_) => private_dir(root)?,
    }
    sweep(root, name)?;
    let present = private_file(&target)?;
    if present {
        fs::remove_file(&target).map_err(|e| io_err(&e))?;
    }
    sync_dir(root).map(|()| present)
}
