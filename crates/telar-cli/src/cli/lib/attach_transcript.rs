#[cfg(test)]
use super::conversation_budget::observe;
use super::home::files_for_dir;
use std::path::{Component, Path};
use telar_powers::files::{EntryKind, FileDirty, FileIdentity, FileStamp, FilesError, FilesPower};

pub(super) struct StampedBytes {
    pub(super) stamp: FileStamp,
    pub(super) bytes: Vec<u8>,
}

pub(super) enum RangeRead {
    Stable(StampedBytes),
    Changed { read_bytes: usize, post: FileStamp },
    Error { reserved: usize },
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

    pub(super) fn present(&self) -> Option<bool> {
        match self.files.entry_identity(&self.rel, EntryKind::RegularFile) {
            Err(FilesError::NotFound { .. }) => Some(false),
            Err(_) => None,
            Ok(_) => Some(true),
        }
    }

    pub(super) fn watch(&self, prior: Option<&FileDirty>) -> Option<FileDirty> {
        prior
            .map_or_else(
                || self.files.watch_dirty(&self.rel),
                |watch| self.files.watch_dirty_alongside(&self.rel, watch),
            )
            .ok()
    }

    pub(super) fn stamp(&self) -> Option<FileStamp> {
        self.files.regular_stamp(&self.rel).ok()
    }

    pub(super) fn read_range_outcome(
        &self,
        offset: u64,
        max_len: usize,
        max_file: u64,
    ) -> RangeRead {
        let Ok(range) = self
            .files
            .read_range_checked(&self.rel, offset, max_len, max_file)
        else {
            #[cfg(test)]
            observe::record_read(max_len);
            return RangeRead::Error { reserved: max_len };
        };
        let read_bytes = range.bytes.len();
        #[cfg(test)]
        observe::record_read(read_bytes);
        #[cfg(test)]
        let post = if observe::fire_post_read_hook() {
            match self.stamp() {
                Some(st) => st,
                None => return RangeRead::Error { reserved: max_len },
            }
        } else {
            range.post
        };
        #[cfg(not(test))]
        let post = range.post;
        if range.pre == post {
            RangeRead::Stable(StampedBytes {
                stamp: range.pre,
                bytes: range.bytes,
            })
        } else {
            RangeRead::Changed { read_bytes, post }
        }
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

#[cfg(test)]
mod tests {
    use super::{Snapshot, Transcript, physical_dir};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::symlink;
    use telar_scratch::scratch;

    #[test]
    fn attach_transcript_priced_worktree_range_stamp_and_no_symlink() {
        let root = scratch("attach-transcript-unit").unwrap();
        let dir = root.join("projects/work");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sess-1.jsonl");
        fs::write(&file, "line-1\nline-2\n").unwrap();

        let root_str = root.display().to_string();
        let file_str = file.display().to_string();
        assert_eq!(
            physical_dir(&dir.display().to_string()),
            Some(fs::canonicalize(&dir).unwrap().display().to_string())
        );

        let tr = Transcript::locate(&root_str, &file_str).unwrap();
        let s1 = tr.stamp().unwrap();
        assert_eq!(s1.size(), 14);
        let super::RangeRead::Stable(r) = tr.read_range_outcome(7, 7, 1024) else {
            panic!("expected stable range read");
        };
        assert_eq!(r.bytes, b"line-2\n");
        assert_eq!(r.stamp, s1);

        let snap = Snapshot::capture(&root_str, &file_str).unwrap();
        let mut f = OpenOptions::new().append(true).open(&file).unwrap();
        f.write_all(b"line-3\n").unwrap();
        let app = snap.appended().unwrap();
        assert_eq!(app.prior_lines, 2);
        assert_eq!(app.text, "line-1\nline-2\nline-3\n");

        let link = dir.join("link.jsonl");
        symlink(&file, &link).unwrap();
        let link_str = link.display().to_string();
        let linked = Transcript::locate(&root_str, &link_str);
        assert!(linked.is_none() || linked.unwrap().stamp().is_none());
    }
}
