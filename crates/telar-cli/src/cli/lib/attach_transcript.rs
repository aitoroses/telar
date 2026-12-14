use super::home::files_for_dir;
use std::path::{Component, Path};
use telar_powers::files::{EntryKind, FileDirty, FileIdentity, FileStamp, FilesError, FilesPower};

pub(super) struct StampedBytes {
    pub(super) stamp: FileStamp,
    pub(super) bytes: Vec<u8>,
}

pub(super) struct Stable {
    pub(super) id: FileIdentity,
    pub(super) bytes: Vec<u8>,
}

pub(super) struct Transcript {
    files: FilesPower,
    rel: String,
}

pub(super) struct Snapshot {
    at: Transcript,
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

impl Transcript {
    pub(super) fn locate(root: &str, path: &str) -> Option<Self> {
        let rel = Path::new(path).strip_prefix(root).ok()?;
        let plain = rel.components().all(|c| matches!(c, Component::Normal(_)));
        let rel = rel.to_str().filter(|r| plain && !r.is_empty())?.to_owned();
        let files = files_for_dir(Path::new(root)).ok()?;
        Some(Self { files, rel })
    }

    fn present(&self) -> Option<bool> {
        match self.files.entry_identity(&self.rel, EntryKind::RegularFile) {
            Err(FilesError::NotFound { .. }) => Some(false),
            Err(_) => None,
            Ok(_) => Some(true),
        }
    }

    pub(super) fn watch(&self) -> Option<FileDirty> {
        self.files.watch_dirty(&self.rel).ok()
    }

    pub(super) fn stamp(&self) -> Option<FileStamp> {
        self.files.regular_stamp(&self.rel).ok()
    }

    pub(super) fn read_range(
        &self,
        offset: u64,
        max_len: usize,
        max_file: u64,
    ) -> Option<StampedBytes> {
        let range = self
            .files
            .read_range_checked(&self.rel, offset, max_len, max_file)
            .ok()?;
        (range.pre == range.post).then_some(StampedBytes {
            stamp: range.pre,
            bytes: range.bytes,
        })
    }

    pub(super) fn read(&self, max: u64) -> Option<Stable> {
        let id = self
            .files
            .entry_identity(&self.rel, EntryKind::RegularFile)
            .ok()?;
        let bytes = self.files.read_bytes_at_most(&self.rel, max).ok()?;
        let same = self
            .files
            .entry_identity(&self.rel, EntryKind::RegularFile)
            .ok()?
            == id;
        same.then_some(Stable { id, bytes })
    }
}

impl Snapshot {
    pub(super) fn capture(root: &str, path: &str) -> Option<Self> {
        let at = Transcript::locate(root, path)?;
        let before = if at.present()? {
            Some(at.read(u64::MAX)?)
        } else {
            None
        };
        let complete = before.as_ref().is_none_or(|b| {
            str::from_utf8(&b.bytes).is_ok() && b.bytes.last().is_none_or(|l| *l == b'\n')
        });
        complete.then_some(Self { at, before })
    }

    pub(super) fn appended(&self) -> Option<Appended> {
        let now = self.at.read(u64::MAX)?;
        let prior_lines = match &self.before {
            None => 0,
            Some(was) if was.id == now.id && now.bytes.starts_with(&was.bytes) => {
                str::from_utf8(&was.bytes).ok()?.lines().count()
            }
            Some(_) => return None,
        };
        Some(Appended {
            text: String::from_utf8(now.bytes).ok()?,
            prior_lines,
        })
    }
}
