use super::{
    FilesError, canonical_root_if_present, parse_relative_path, walk_existing_without_symlinks,
};
use std::collections::BTreeSet;
use std::fs::{self, Metadata};
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const SYMLINK_HOPS: usize = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileIdentity {
    dev: u64,
    ino: u64,
}

impl FileIdentity {
    fn of(meta: &Metadata) -> Self {
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }
}

pub(super) fn entry_identity(root: &Path, name: &str) -> Result<FileIdentity, FilesError> {
    let rel = parse_relative_path(name)?;
    let Some(root) = canonical_root_if_present(root)? else {
        return Err(FilesError::NotFound {
            path: name.to_owned(),
        });
    };
    let entry = walk_existing_without_symlinks(&root, &rel)?;
    match fs::symlink_metadata(&entry) {
        Ok(meta) if meta.is_dir() => Ok(FileIdentity::of(&meta)),
        Ok(_) => Err(FilesError::Io {
            message: format!("not a directory under granted root: {name}"),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Err(FilesError::NotFound {
            path: name.to_owned(),
        }),
        Err(err) => Err(io_err(&err)),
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
    let mut walk = Walk {
        ids: BTreeSet::new(),
        hops: 0,
    };
    walk.path(&path)?;
    Ok(walk.ids)
}

struct Walk {
    ids: BTreeSet<FileIdentity>,
    hops: usize,
}

impl Walk {
    fn path(&mut self, path: &Path) -> Result<(), FilesError> {
        let mut prefix = PathBuf::new();
        for part in path.components() {
            prefix.push(part);
            if !self.prefix(&prefix)? {
                break;
            }
        }
        Ok(())
    }

    fn prefix(&mut self, prefix: &Path) -> Result<bool, FilesError> {
        let Some(entry) = present(fs::symlink_metadata(prefix))? else {
            return Ok(false);
        };
        if entry.file_type().is_symlink() {
            self.follow(prefix)?;
        }
        let Some(meta) = present(fs::metadata(prefix))? else {
            return Ok(false);
        };
        self.ids.insert(FileIdentity::of(&meta));
        let canonical = fs::canonicalize(prefix).map_err(|err| io_err(&err))?;
        for ancestor in canonical.ancestors() {
            if let Some(meta) = present(fs::metadata(ancestor))? {
                self.ids.insert(FileIdentity::of(&meta));
            }
        }
        Ok(true)
    }

    fn follow(&mut self, link: &Path) -> Result<(), FilesError> {
        self.hops = self.hops.saturating_add(1);
        if self.hops > SYMLINK_HOPS {
            return Err(FilesError::Io {
                message: format!("{} has too many symlinks", link.display()),
            });
        }
        let target = fs::read_link(link).map_err(|err| io_err(&err))?;
        let resolved = link
            .parent()
            .map_or_else(|| target.clone(), |parent| parent.join(&target));
        self.path(&resolved)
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
