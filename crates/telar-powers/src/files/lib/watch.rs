use super::{
    FilesError, FilesPower, SQLITE_SIDECARS, canonical_root_dir, canonical_root_if_present,
    check_sqlite_and_sidecars, parse_relative_path, reject_if_symlink, resolve_entry_under_root,
    walk_existing_without_symlinks,
};
use core::fmt;
use core::time::Duration;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher, recommended_watcher};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

type WatchTarget = (PathBuf, Vec<OsString>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WatchChange;

pub struct FileWatcher {
    watchers: Vec<RecommendedWatcher>,
    tx: Sender<WatchChange>,
    rx: Receiver<WatchChange>,
}

impl fmt::Debug for FileWatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileWatcher")
            .field("watchers", &self.watchers.len())
            .finish_non_exhaustive()
    }
}

impl FileWatcher {
    pub(super) fn for_file(root: &Path, relative_path: &str) -> Result<Self, FilesError> {
        let (tx, rx) = mpsc::channel();
        let watcher = build_file_watcher(root, relative_path, tx.clone())?;
        Ok(Self {
            watchers: vec![watcher],
            tx,
            rx,
        })
    }

    pub fn add(&mut self, files: &FilesPower, relative_path: &str) -> Result<(), FilesError> {
        let watcher = build_file_watcher(files.root(), relative_path, self.tx.clone())?;
        self.watchers.push(watcher);
        Ok(())
    }

    pub fn add_dir_json(
        &mut self,
        files: &FilesPower,
        relative_path: &str,
        watch_subdirs: &[&str],
    ) -> Result<(), FilesError> {
        let watcher =
            build_dir_json_watcher(files.root(), relative_path, watch_subdirs, self.tx.clone())?;
        self.watchers.push(watcher);
        Ok(())
    }

    pub fn recv(&self) -> Result<WatchChange, FilesError> {
        self.rx.recv().map_err(|err| FilesError::Io {
            message: err.to_string(),
        })
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<WatchChange>, FilesError> {
        match self.rx.recv_timeout(timeout) {
            Ok(change) => Ok(Some(change)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(FilesError::Io {
                message: String::from("file watcher disconnected"),
            }),
        }
    }

    #[must_use]
    pub fn try_recv(&self) -> Option<WatchChange> {
        self.rx.try_recv().ok()
    }
}

fn resolve_watch_target(root: &Path, relative_path: &str) -> Result<WatchTarget, FilesError> {
    let rel = parse_relative_path(relative_path)?;
    reject_if_symlink(root)?;
    let canonical_root = canonical_root_dir(root)?;
    let candidate = walk_existing_without_symlinks(&canonical_root, &rel)?;
    check_sqlite_and_sidecars(&candidate)?;
    let parent = candidate.parent().ok_or_else(|| FilesError::PathEscape {
        path: relative_path.to_owned(),
    })?;
    let canonical_parent = fs::canonicalize(parent).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            FilesError::NotFound {
                path: relative_path.to_owned(),
            }
        } else {
            FilesError::Io {
                message: err.to_string(),
            }
        }
    })?;
    if !canonical_parent.starts_with(&canonical_root) {
        return Err(FilesError::PathEscape {
            path: relative_path.to_owned(),
        });
    }
    let base = candidate
        .file_name()
        .ok_or_else(|| FilesError::PathEscape {
            path: relative_path.to_owned(),
        })?;
    let mut names = Vec::with_capacity(SQLITE_SIDECARS.len().saturating_add(1));
    names.push(base.to_os_string());
    for suffix in SQLITE_SIDECARS {
        let mut sibling = base.to_os_string();
        sibling.push(suffix);
        names.push(sibling);
    }
    Ok((canonical_parent, names))
}

fn build_file_watcher(
    root: &Path,
    relative_path: &str,
    tx: Sender<WatchChange>,
) -> Result<RecommendedWatcher, FilesError> {
    let (parent, names) = resolve_watch_target(root, relative_path)?;
    #[cfg(target_os = "macos")]
    let macos_names = names.clone();
    let mut watcher = recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res
            && matches_file_event(&event, &names)
            && tx.send(WatchChange).is_err()
        {}
    })
    .map_err(|err| watch_err(&err))?;
    watcher
        .watch(&parent, RecursiveMode::NonRecursive)
        .map_err(|err| watch_err(&err))?;
    #[cfg(target_os = "macos")]
    watch_existing_siblings(&mut watcher, &parent, &macos_names)?;
    Ok(watcher)
}

#[cfg(target_os = "macos")]
fn watch_existing_siblings(
    watcher: &mut RecommendedWatcher,
    parent: &Path,
    names: &[OsString],
) -> Result<(), FilesError> {
    for name in names {
        let candidate = parent.join(name);
        if fs::symlink_metadata(&candidate).is_ok_and(|meta| !meta.file_type().is_symlink()) {
            watcher
                .watch(&candidate, RecursiveMode::NonRecursive)
                .map_err(|err| watch_err(&err))?;
        }
    }
    Ok(())
}

fn matches_file_event(event: &Event, names: &[OsString]) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    if event.need_rescan() {
        return true;
    }
    event.paths.iter().any(|path| {
        path.file_name()
            .is_some_and(|name| names.iter().any(|allowed| allowed == name))
    })
}

fn build_dir_json_watcher(
    root: &Path,
    relative_path: &str,
    watch_subdirs: &[&str],
    tx: Sender<WatchChange>,
) -> Result<RecommendedWatcher, FilesError> {
    let Some(canonical_root) = canonical_root_if_present(root)? else {
        return Err(FilesError::NotFound {
            path: relative_path.to_owned(),
        });
    };
    let (target, _) = resolve_entry_under_root(&canonical_root, relative_path)?;
    if !target.is_dir() {
        return Err(FilesError::InvalidRoot {
            message: format!("{} is not a directory", target.display()),
        });
    }
    let watch_dir = target.clone();
    let subdirs: Vec<OsString> = watch_subdirs.iter().map(OsString::from).collect();
    let mut watcher = recommended_watcher(move |res: notify::Result<Event>| {
        if let Ok(event) = res
            && matches_json_dir_event(&event, &watch_dir, &subdirs)
            && tx.send(WatchChange).is_err()
        {}
    })
    .map_err(|err| watch_err(&err))?;
    watcher
        .watch(&target, RecursiveMode::NonRecursive)
        .map_err(|err| watch_err(&err))?;
    #[cfg(target_os = "macos")]
    if relative_path == "." {
        watch_existing_json_files(&mut watcher, &target)?;
    }
    Ok(watcher)
}

#[cfg(target_os = "macos")]
fn watch_existing_json_files(
    watcher: &mut RecommendedWatcher,
    dir: &Path,
) -> Result<(), FilesError> {
    let entries = fs::read_dir(dir).map_err(|err| FilesError::Io {
        message: err.to_string(),
    })?;
    for entry in entries {
        let path = entry
            .map_err(|err| FilesError::Io {
                message: err.to_string(),
            })?
            .path();
        if path.extension().is_some_and(|ext| ext == "json")
            && fs::symlink_metadata(&path)
                .is_ok_and(|meta| !meta.file_type().is_symlink() && !meta.file_type().is_dir())
        {
            watcher
                .watch(&path, RecursiveMode::NonRecursive)
                .map_err(|err| watch_err(&err))?;
        }
    }
    Ok(())
}

fn matches_json_dir_event(event: &Event, dir: &Path, subdirs: &[OsString]) -> bool {
    if matches!(event.kind, EventKind::Access(_)) {
        return false;
    }
    if event.need_rescan() {
        return true;
    }
    #[cfg(target_os = "macos")]
    if matches!(event.kind, EventKind::Create(_)) {
        return true;
    }
    event.paths.iter().any(|path| {
        path == dir
            || path.extension().is_some_and(|ext| ext == "json")
            || path
                .file_name()
                .is_some_and(|name| subdirs.iter().any(|sub| sub == name))
    })
}

fn watch_err(err: &notify::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}
