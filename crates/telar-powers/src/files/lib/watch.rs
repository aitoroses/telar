use super::{
    FilesError, FilesPower, SQLITE_SIDECARS, canonical_root_dir, canonical_root_if_present,
    check_sqlite_and_sidecars, parse_relative_path, reject_if_symlink, resolve_entry_under_root,
    walk_existing_without_symlinks,
};
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use notify::event::{AccessKind, AccessMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

type WatchTarget = (PathBuf, Vec<OsString>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchChange {
    File,
    FileCloseWrite,
    Dir,
}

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

    pub fn add_tree(&mut self, files: &FilesPower, relative_path: &str) -> Result<(), FilesError> {
        let watcher = build_tree_watcher(files.root(), relative_path, self.tx.clone())?;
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

#[derive(Debug)]
pub struct FileDirty {
    _watcher: RecommendedWatcher,
    dirty: Arc<AtomicBool>,
}

impl FileDirty {
    pub(super) fn for_file(root: &Path, rel: &str) -> Result<Self, FilesError> {
        let (parent, names) = resolve_watch_target(root, rel)?;
        let dirty = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&dirty);
        let cb = move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                dispatch_dirty_event(&event, &names, &flag);
            }
        };
        let cfg = Config::default().with_follow_symlinks(false);
        let mut w = RecommendedWatcher::new(cb, cfg).map_err(|e| watch_err(&e))?;
        w.watch(&parent, RecursiveMode::NonRecursive)
            .map_err(|e| watch_err(&e))?;
        Ok(Self { _watcher: w, dirty })
    }

    #[must_use]
    pub fn take(&self) -> bool {
        self.dirty.swap(false, Ordering::AcqRel)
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
    let config = Config::default().with_follow_symlinks(false);
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                dispatch_file_event(&event, &names, &tx);
            }
        },
        config,
    )
    .map_err(|err| watch_err(&err))?;
    watcher
        .watch(&parent, RecursiveMode::NonRecursive)
        .map_err(|err| watch_err(&err))?;
    Ok(watcher)
}

const fn is_close_write(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Access(AccessKind::Close(AccessMode::Write))
    )
}

const fn is_ignored_access(kind: EventKind) -> bool {
    matches!(kind, EventKind::Access(_)) && !is_close_write(kind)
}

fn dispatch_dirty_event(event: &Event, names: &[OsString], dirty: &AtomicBool) {
    if matches_file_event(event, names) {
        dirty.store(true, Ordering::Release);
    }
}

fn dispatch_file_event(event: &Event, names: &[OsString], tx: &Sender<WatchChange>) {
    if matches_file_event(event, names) {
        let change = if is_close_write(event.kind) {
            WatchChange::FileCloseWrite
        } else {
            WatchChange::File
        };
        if tx.send(change).is_err() {}
    }
}

fn matches_file_event(event: &Event, names: &[OsString]) -> bool {
    if is_ignored_access(event.kind) {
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
    let config = Config::default().with_follow_symlinks(false);
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res
                && matches_json_dir_event(&event, &watch_dir, &subdirs)
                && tx.send(WatchChange::Dir).is_err()
            {}
        },
        config,
    )
    .map_err(|err| watch_err(&err))?;
    watcher
        .watch(&target, RecursiveMode::NonRecursive)
        .map_err(|err| watch_err(&err))?;
    Ok(watcher)
}

fn matches_json_dir_event(event: &Event, dir: &Path, subdirs: &[OsString]) -> bool {
    if is_ignored_access(event.kind) {
        return false;
    }
    if event.need_rescan() {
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

fn build_tree_watcher(
    root: &Path,
    relative_path: &str,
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
    let config = Config::default().with_follow_symlinks(false);
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                dispatch_tree_event(&event, &tx);
            }
        },
        config,
    )
    .map_err(|err| watch_err(&err))?;
    watcher
        .watch(&target, RecursiveMode::Recursive)
        .map_err(|err| watch_err(&err))?;
    Ok(watcher)
}

fn dispatch_tree_event(event: &Event, tx: &Sender<WatchChange>) {
    if is_ignored_access(event.kind) {
        return;
    }
    let change = if is_close_write(event.kind) {
        WatchChange::FileCloseWrite
    } else {
        WatchChange::Dir
    };
    if tx.send(change).is_err() {}
}

fn watch_err(err: &notify::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        WatchChange, dispatch_file_event, dispatch_tree_event, matches_file_event,
        matches_json_dir_event,
    };
    use notify::event::{AccessKind, AccessMode, DataChange, ModifyKind};
    use notify::{Event, EventKind};
    use std::ffi::OsString;
    use std::path::PathBuf;
    use std::sync::mpsc;

    #[test]
    fn wal_close_write_wakes_watcher_while_read_access_stays_silent() {
        let names = vec![
            OsString::from("trail.sqlite"),
            OsString::from("trail.sqlite-wal"),
            OsString::from("trail.sqlite-shm"),
            OsString::from("trail.sqlite-journal"),
        ];
        let wal = PathBuf::from("data/trail.sqlite-wal");
        let other = PathBuf::from("data/other.txt");
        let (tx, rx) = mpsc::channel();

        let early_modify =
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any))).add_path(wal.clone());
        dispatch_file_event(&early_modify, &names, &tx);
        assert_eq!(rx.try_recv().ok(), Some(WatchChange::File));

        let read_open =
            Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any))).add_path(wal.clone());
        let read_close = Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)))
            .add_path(wal.clone());
        let unrelated_close_write =
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write))).add_path(other);
        dispatch_file_event(&read_open, &names, &tx);
        dispatch_file_event(&read_close, &names, &tx);
        dispatch_file_event(&unrelated_close_write, &names, &tx);
        assert_eq!(rx.try_recv().ok(), None);

        let wal_close_write =
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write))).add_path(wal);
        assert!(matches_file_event(&wal_close_write, &names));
        dispatch_file_event(&wal_close_write, &names, &tx);
        assert_eq!(rx.try_recv().ok(), Some(WatchChange::FileCloseWrite));

        let dir = PathBuf::from("state");
        let json_close_write = Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write)))
            .add_path(dir.join("last-pass.json"));
        let json_close_read = Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)))
            .add_path(dir.join("last-pass.json"));
        assert!(matches_json_dir_event(&json_close_write, &dir, &[]));
        assert!(!matches_json_dir_event(&json_close_read, &dir, &[]));
    }

    #[test]
    fn tree_event_wakes_on_log_nested_and_shm_writes_while_ignoring_reads() {
        let dir = PathBuf::from("state");
        let (tx, rx) = mpsc::channel();
        let log_write = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
            .add_path(dir.join("host.log"));
        let nested_write = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
            .add_path(dir.join("roots/work/blob.bin"));
        let shm_write = Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
            .add_path(dir.join("payload-shm"));
        let close_write = Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write)))
            .add_path(PathBuf::from("data/trail.sqlite-shm"));
        let log_read = Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)))
            .add_path(dir.join("host.log"));
        dispatch_tree_event(&log_write, &tx);
        assert_eq!(rx.try_recv().ok(), Some(WatchChange::Dir));
        dispatch_tree_event(&nested_write, &tx);
        assert_eq!(rx.try_recv().ok(), Some(WatchChange::Dir));
        dispatch_tree_event(&shm_write, &tx);
        assert_eq!(rx.try_recv().ok(), Some(WatchChange::Dir));
        dispatch_tree_event(&close_write, &tx);
        assert_eq!(rx.try_recv().ok(), Some(WatchChange::FileCloseWrite));
        dispatch_tree_event(&log_read, &tx);
        assert_eq!(rx.try_recv().ok(), None);
    }

    #[test]
    fn recommended_watcher_never_uses_kqueue_backend() {
        use notify::{RecommendedWatcher, Watcher, WatcherKind};

        assert_ne!(RecommendedWatcher::kind(), WatcherKind::Kqueue);
    }

    #[test]
    fn dirty_event_coalesces_burst_into_one_flag_and_ignores_reads_and_siblings() {
        use super::dispatch_dirty_event;
        use core::sync::atomic::{AtomicBool, Ordering};
        use notify::event::Flag;

        let (names, target) = (
            vec![OsString::from("history.jsonl")],
            PathBuf::from("data/history.jsonl"),
        );
        let dirty = AtomicBool::new(false);
        for ev in [
            Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any)))
                .add_path(target.clone()),
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)))
                .add_path(target.clone()),
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                .add_path(PathBuf::from("data/other.jsonl")),
        ] {
            dispatch_dirty_event(&ev, &names, &dirty);
        }
        assert!(!dirty.swap(false, Ordering::AcqRel));
        let matching = [
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                .add_path(target.clone()),
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write))).add_path(target),
            Event::new(EventKind::Any).set_flag(Flag::Rescan),
        ];
        for _ in 0..100 {
            for i in 0..1_000_usize {
                dispatch_dirty_event(&matching[i % matching.len()], &names, &dirty);
            }
            assert!(dirty.swap(false, Ordering::AcqRel) && !dirty.swap(false, Ordering::AcqRel));
        }
    }
}
