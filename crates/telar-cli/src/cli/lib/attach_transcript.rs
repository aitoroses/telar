use super::home::files_for_dir;
use std::path::{Component, Path};
use telar_powers::files::{EntryKind, FileIdentity, FilesError, FilesPower};

struct Stable {
    id: FileIdentity,
    text: String,
}

pub(super) struct Snapshot {
    files: FilesPower,
    rel: String,
    before: Option<Stable>,
}

pub(super) struct Appended {
    pub text: String,
    pub prior_lines: usize,
}

pub(super) fn physical_dir(dir: &str) -> Option<String> {
    let path = Path::new(dir);
    let (parent, name) = path.parent().zip(path.file_name())?;
    let real = files_for_dir(parent).ok()?.real_path(name.to_str()?).ok()?;
    real.to_str().map(ToOwned::to_owned)
}

fn read_stable(files: &FilesPower, rel: &str) -> Option<Stable> {
    let id = files.entry_identity(rel, EntryKind::RegularFile).ok()?;
    let bytes = files.read_bytes(rel).ok()?;
    let same = files.entry_identity(rel, EntryKind::RegularFile).ok()? == id;
    let text = String::from_utf8(bytes).ok()?;
    same.then_some(Stable { id, text })
}

impl Snapshot {
    pub(super) fn capture(root: &str, path: &str) -> Option<Self> {
        let rel = Path::new(path).strip_prefix(root).ok()?;
        let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
        let rel = rel.to_str().filter(|r| plain && !r.is_empty())?.to_owned();
        let files = files_for_dir(Path::new(root)).ok()?;
        let before = match files.entry_identity(&rel, EntryKind::RegularFile) {
            Err(FilesError::NotFound { .. }) => None,
            Err(_) => return None,
            Ok(_) => Some(read_stable(&files, &rel)?),
        };
        let complete = before
            .as_ref()
            .is_none_or(|b| b.text.is_empty() || b.text.ends_with('\n'));
        complete.then_some(Self { files, rel, before })
    }

    pub(super) fn appended(&self) -> Option<Appended> {
        let now = read_stable(&self.files, &self.rel)?;
        let prior_lines = match &self.before {
            None => 0,
            Some(was) if was.id == now.id && now.text.starts_with(&was.text) => {
                was.text.lines().count()
            }
            Some(_) => return None,
        };
        Some(Appended {
            text: now.text,
            prior_lines,
        })
    }
}
