use super::FilesError;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

const SYMLINK_HOPS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootLookup {
    pub resolved: PathBuf,
    pub entries: Vec<PathBuf>,
}

pub(super) fn root_lookup(root: &Path) -> Result<RootLookup, FilesError> {
    let mut pending = Vec::new();
    push_components(&mut pending, root);
    let mut lookup = RootLookup {
        resolved: PathBuf::new(),
        entries: Vec::new(),
    };
    let mut hops = 0_usize;
    while let Some(part) = pending.pop() {
        match part.components().next() {
            Some(Component::Normal(name)) => {
                let Some(target) = lookup.enter(name)? else {
                    continue;
                };
                hops = hops.saturating_add(1);
                if hops > SYMLINK_HOPS {
                    return Err(too_many_links(root));
                }
                push_components(&mut pending, &target);
            }
            Some(Component::ParentDir) => {
                lookup.resolved.pop();
            }
            Some(Component::RootDir | Component::Prefix(_)) => lookup.resolved = part,
            Some(Component::CurDir) | None => {}
        }
    }
    Ok(lookup)
}

impl RootLookup {
    fn enter(&mut self, name: &OsStr) -> Result<Option<PathBuf>, FilesError> {
        let entry = self.resolved.join(name);
        self.entries.push(entry.clone());
        match fs::read_link(&entry) {
            Ok(target) => Ok(Some(target)),
            Err(err) if not_a_link(&err) => {
                self.resolved = entry;
                Ok(None)
            }
            Err(err) => Err(FilesError::Io {
                message: err.to_string(),
            }),
        }
    }
}

fn push_components(pending: &mut Vec<PathBuf>, path: &Path) {
    pending.extend(
        path.components()
            .rev()
            .map(|part| PathBuf::from(part.as_os_str())),
    );
}

fn not_a_link(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        ErrorKind::InvalidInput | ErrorKind::NotFound | ErrorKind::NotADirectory
    )
}

fn too_many_links(root: &Path) -> FilesError {
    FilesError::InvalidRoot {
        message: format!("{} has too many symlinks", root.display()),
    }
}
