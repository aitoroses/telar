use super::size::allow_child_meta_denial;
use super::{
    FilesError, FilesPower, SQLITE_SIDECARS, canonical_root_dir, canonical_root_if_present,
    check_sqlite_and_sidecars, parse_relative_path, reject_if_symlink, resolve_entry_under_root,
    walk_existing_without_symlinks,
};
use core::fmt;
use core::time::Duration;
use notify::event::{AccessKind, AccessMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

type WatchTarget = (PathBuf, Vec<OsString>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchChange {
    File,
    FileCloseWrite,
    Dir,
}

#[derive(Clone, Copy)]
struct ScopedRoot<'a> {
    canonical_root: &'a Path,
    subtree: &'a Path,
}

#[derive(Clone, Copy)]
struct BranchStep<'a> {
    parent: &'a Path,
    parent_rel: &'a Path,
    skip_name: &'a OsStr,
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
        self.add_tree_with_denied_policy(files, relative_path, |_| false)
    }

    pub fn add_tree_with_denied_policy(
        &mut self,
        files: &FilesPower,
        relative_path: &str,
        allow_denied: impl Fn(&Path) -> bool,
    ) -> Result<(), FilesError> {
        let tx = self.tx.clone();
        let watcher =
            build_tree_watcher(files.root(), relative_path, &allow_denied, move |event| {
                dispatch_tree_event(event, &tx);
            })?;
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
    allow_denied: &impl Fn(&Path) -> bool,
    dispatch: impl Fn(&Event) + Send + 'static,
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
                dispatch(&event);
            }
        },
        config,
    )
    .map_err(|err| watch_err(&err))?;
    register_tree_scoped(&mut watcher, &canonical_root, target, allow_denied)?;
    Ok(watcher)
}

fn has_only_normal_components(rel: &Path) -> bool {
    rel.components()
        .all(|comp| matches!(comp, Component::Normal(_)))
}

fn register_tree_scoped(
    watcher: &mut RecommendedWatcher,
    canonical_root: &Path,
    start: PathBuf,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<(), FilesError> {
    let start_abs = start.clone();
    let mut stack = vec![start];
    while let Some(abs) = stack.pop() {
        match watcher.watch(&abs, RecursiveMode::Recursive) {
            Ok(()) => {}
            Err(err) if abs != start_abs && is_watch_not_found(&err) => {}
            Err(err) => {
                let scope = ScopedRoot {
                    canonical_root,
                    subtree: &abs,
                };
                let Some(denied_path) = scoped_denied_path(&err, scope, allow_denied) else {
                    return Err(watch_err(&err));
                };
                if denied_path != abs {
                    enqueue_failing_branch_siblings(scope, denied_path, &mut stack, allow_denied)?;
                }
            }
        }
    }
    Ok(())
}

fn is_watch_not_found(err: &notify::Error) -> bool {
    matches!(&err.kind, notify::ErrorKind::PathNotFound)
        || matches!(
            &err.kind,
            notify::ErrorKind::Io(io_err) if io_err.kind() == ErrorKind::NotFound
        )
}

fn scoped_denied_path<'a>(
    err: &'a notify::Error,
    scope: ScopedRoot<'_>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Option<&'a Path> {
    let notify::ErrorKind::Io(io_err) = &err.kind else {
        return None;
    };
    if io_err.kind() != ErrorKind::PermissionDenied {
        return None;
    }
    let [path] = err.paths.as_slice() else {
        return None;
    };
    let within_subtree = path.strip_prefix(scope.subtree).ok()?;
    if !has_only_normal_components(within_subtree) {
        return None;
    }
    let rel = path.strip_prefix(scope.canonical_root).ok()?;
    if rel.as_os_str().is_empty() || !has_only_normal_components(rel) {
        return None;
    }
    allow_denied(rel).then_some(path.as_path())
}

fn enqueue_failing_branch_siblings(
    scope: ScopedRoot<'_>,
    denied_path: &Path,
    stack: &mut Vec<PathBuf>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<(), FilesError> {
    let mut current = denied_path;
    while current != scope.subtree {
        let Some(parent) = current.parent() else {
            return Err(FilesError::PathEscape {
                path: denied_path.display().to_string(),
            });
        };
        let Some(skip_name) = current.file_name() else {
            return Err(FilesError::PathEscape {
                path: denied_path.display().to_string(),
            });
        };
        let parent_rel = checked_rel(scope.canonical_root, parent)?;
        let step = BranchStep {
            parent,
            parent_rel,
            skip_name,
        };
        push_sibling_dirs(scope, step, stack, allow_denied)?;
        current = parent;
    }
    Ok(())
}

fn checked_rel<'a>(canonical_root: &Path, path: &'a Path) -> Result<&'a Path, FilesError> {
    let rel = path
        .strip_prefix(canonical_root)
        .map_err(|_err| FilesError::PathEscape {
            path: path.display().to_string(),
        })?;
    if !has_only_normal_components(rel) {
        return Err(FilesError::PathEscape {
            path: path.display().to_string(),
        });
    }
    Ok(rel)
}

fn open_sibling_dir(
    scope: ScopedRoot<'_>,
    step: BranchStep<'_>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<fs::ReadDir>, FilesError> {
    let io = |err: io::Error| FilesError::Io {
        message: err.to_string(),
    };
    let meta = match fs::symlink_metadata(step.parent) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound && step.parent != scope.subtree => {
            return Ok(None);
        }
        Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(step.parent_rel) => {
            return Ok(None);
        }
        Err(err) => return Err(io(err)),
    };
    if meta.file_type().is_symlink() {
        return Err(FilesError::SymlinkRejected {
            path: step.parent_rel.display().to_string(),
        });
    }
    match fs::read_dir(step.parent) {
        Ok(entries) => Ok(Some(entries)),
        Err(err) if err.kind() == ErrorKind::NotFound && step.parent != scope.subtree => Ok(None),
        Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(step.parent_rel) => {
            Ok(None)
        }
        Err(err) => Err(io(err)),
    }
}

fn checked_sibling_dir(
    scope: ScopedRoot<'_>,
    step: BranchStep<'_>,
    entry: &fs::DirEntry,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, FilesError> {
    let name = entry.file_name();
    if name == step.skip_name {
        return Ok(None);
    }
    let meta = match entry.metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                && allow_child_meta_denial(step.parent, step.parent_rel, &name, allow_denied) =>
        {
            return Ok(None);
        }
        Err(err) => {
            return Err(FilesError::Io {
                message: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(None);
    }
    let child_abs = entry.path();
    let child_rel = checked_rel(scope.canonical_root, &child_abs)?;
    if child_abs.strip_prefix(scope.subtree).is_err() || child_rel != step.parent_rel.join(&name) {
        return Err(FilesError::PathEscape {
            path: child_abs.display().to_string(),
        });
    }
    Ok(Some(child_abs))
}

fn push_sibling_dirs(
    scope: ScopedRoot<'_>,
    step: BranchStep<'_>,
    stack: &mut Vec<PathBuf>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<(), FilesError> {
    let Some(entries) = open_sibling_dir(scope, step, allow_denied)? else {
        return Ok(());
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err)
                if err.kind() == ErrorKind::PermissionDenied && allow_denied(step.parent_rel) =>
            {
                break;
            }
            Err(err) => {
                return Err(FilesError::Io {
                    message: err.to_string(),
                });
            }
        };
        if let Some(child_abs) = checked_sibling_dir(scope, step, &entry, allow_denied)? {
            stack.push(child_abs);
        }
    }
    Ok(())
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
        ScopedRoot, WatchChange, build_tree_watcher, dispatch_file_event, dispatch_tree_event,
        is_ignored_access, matches_file_event, matches_json_dir_event, scoped_denied_path,
    };
    use notify::event::{AccessKind, AccessMode, DataChange, ModifyKind};
    use notify::{Config, Event, EventKind, Watcher};
    #[cfg(unix)]
    use std::collections::BTreeSet;
    use std::ffi::OsString;
    use std::fs::{self, Permissions};
    use std::io::{Error as IoError, ErrorKind};
    #[cfg(unix)]
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use telar_scratch::scratch;

    #[test]
    fn files_watcher_add_tree_does_not_follow_symlinks_outside_root() {
        let state = scratch("watch-tree-state").unwrap();
        let root = state.canonicalize().unwrap();
        let outside = scratch("watch-tree-outside").unwrap();
        let outside_file = outside.join("target.txt");
        fs::write(&outside_file, "before").unwrap();
        symlink("/", root.join("loop")).unwrap();
        symlink(&outside, root.join("outside-link")).unwrap();
        symlink(&outside_file, root.join("outside-file-link")).unwrap();
        symlink(outside.join("missing.txt"), root.join("dangling")).unwrap();

        let (tx, rx) = mpsc::channel();
        let _watcher = build_tree_watcher(&root, ".", &|_| false, move |event| {
            if !is_ignored_access(event.kind) {
                drop(tx.send(event.paths.clone()));
            }
        })
        .unwrap();
        let mut paths = rx.into_iter().flatten();
        let ready = root.join("ready");
        fs::write(&ready, "ready").unwrap();
        assert!(paths.any(|path| path == ready));
        fs::write(&outside_file, "outside-file").unwrap();
        fs::write(outside.join("external.txt"), "outside-dir").unwrap();
        let marker = root.join("inside.txt");
        fs::write(&marker, "ok").unwrap();
        assert_eq!(paths.find(|path| path != &ready), Some(marker));
    }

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
    fn scoped_denied_path_accepts_only_single_contained_typed_permission_denial() {
        let root = PathBuf::from("/state");
        let subtree = root.join("seat-roots");
        let scope = ScopedRoot {
            canonical_root: &root,
            subtree: &subtree,
        };
        let allow = |rel: &Path| {
            let mut comps = rel.components();
            comps.next().is_some_and(|c| c.as_os_str() == "seat-roots")
                && comps.next().is_some_and(|c| c.as_os_str() == "s-000001")
                && comps.next().is_some_and(|c| c.as_os_str() == "tmp")
                && comps.next().is_some()
        };
        let ok = root.join("seat-roots/s-000001/tmp/locked");
        let denied = || notify::Error::io(IoError::from(ErrorKind::PermissionDenied));
        assert_eq!(
            scoped_denied_path(&denied().add_path(ok.clone()), scope, &allow),
            Some(ok.as_path())
        );
        for err in [
            notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path(ok.clone()),
            notify::Error::path_not_found().add_path(ok.clone()),
            notify::Error::generic("Permission denied").add_path(ok.clone()),
            notify::Error::io(IoError::from(ErrorKind::Other)).add_path(ok.clone()),
            denied(),
            denied()
                .add_path(ok)
                .add_path(root.join("seat-roots/s-000001/tmp/other")),
            denied().add_path(root.join("other/locked")),
            denied().add_path(PathBuf::from("/elsewhere/seat-roots/s-000001/tmp/locked")),
            denied().add_path(root.join("seat-roots/s-000001/tmp/../tmp/locked")),
            denied().add_path(root.join("seat-roots/s-000001/tmp")),
            denied().add_path(root.join("seat-roots/s-000001/work/locked")),
        ] {
            assert_eq!(scoped_denied_path(&err, scope, &allow), None, "{err:?}");
        }
    }

    #[cfg(unix)]
    struct TestModeGuard(Vec<PathBuf>);

    #[cfg(unix)]
    impl TestModeGuard {
        fn lock(&mut self, path: &Path, mode: u32) {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
            self.0.push(path.to_path_buf());
        }
    }

    #[cfg(unix)]
    impl Drop for TestModeGuard {
        fn drop(&mut self) {
            for path in self.0.drain(..).rev() {
                drop(fs::set_permissions(&path, Permissions::from_mode(0o700)));
            }
        }
    }

    #[cfg(unix)]
    fn allow_under_allowed(rel: &Path) -> bool {
        let mut comps = rel.components();
        comps.next().is_some_and(|c| c.as_os_str() == "allowed") && comps.next().is_some()
    }

    #[cfg(target_os = "linux")]
    fn parse_inotify_inodes(raw: &str, watched: &mut BTreeSet<u64>) {
        watched.extend(
            raw.lines()
                .filter(|line| line.starts_with("inotify "))
                .flat_map(str::split_whitespace)
                .filter_map(|tok| tok.strip_prefix("ino:"))
                .filter_map(|hex| u64::from_str_radix(hex, 16).ok()),
        );
    }

    #[cfg(target_os = "linux")]
    fn assert_dirs_have_inotify_marks(dirs: &[PathBuf]) {
        use std::os::unix::fs::MetadataExt;
        let mut watched = BTreeSet::new();
        for entry in fs::read_dir("/proc/self/fdinfo").unwrap().flatten() {
            if let Ok(raw) = fs::read_to_string(entry.path()) {
                parse_inotify_inodes(&raw, &mut watched);
            }
        }
        for sub in dirs {
            let ino = fs::metadata(sub).unwrap().ino();
            assert!(
                watched.contains(&ino),
                "missing watch mark on {}",
                sub.display()
            );
        }
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    fn assert_dirs_have_inotify_marks(_dirs: &[PathBuf]) {}

    #[cfg(unix)]
    fn create_burst_and_move_in(healthy: &Path, outside: &Path) -> Vec<PathBuf> {
        let mut created = Vec::with_capacity(261);
        for i in 0..260 {
            let sub = healthy.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            created.push(sub);
        }
        let moved_src = outside.join("moved-in");
        fs::create_dir_all(&moved_src).unwrap();
        let moved_dst = healthy.join("moved-in");
        fs::rename(&moved_src, &moved_dst).unwrap();
        created.push(moved_dst);
        created
    }

    #[cfg(unix)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BurstMode {
        HealthyOnly,
        BesideDenial,
    }

    #[cfg(unix)]
    fn assert_burst_keeps_all_coverage(tag: &str, mode: BurstMode) {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let outside = scratch(&format!("{tag}-move")).unwrap();
        let healthy = root.join("allowed/healthy");
        fs::create_dir_all(&healthy).unwrap();
        let mut guard = TestModeGuard(Vec::new());
        if mode == BurstMode::BesideDenial {
            let locked = root.join("allowed/locked");
            fs::create_dir_all(&locked).unwrap();
            guard.lock(&locked, 0o300);
        }
        let observed = Arc::new(Mutex::new(BTreeSet::new()));
        let observed_cb = Arc::clone(&observed);
        let (tx, rx) = mpsc::channel();
        let mut watcher = build_tree_watcher(&root, ".", &allow_under_allowed, move |event| {
            if is_ignored_access(event.kind) {
                return;
            }
            if let Ok(mut seen) = observed_cb.lock() {
                seen.extend(event.paths.iter().cloned());
            }
            drop(tx.send(event.paths.clone()));
        })
        .unwrap();

        let created = create_burst_and_move_in(&healthy, &outside);
        let moved_dst = created.last().unwrap().clone();
        while !observed.lock().unwrap().contains(&moved_dst) {
            thread::yield_now();
        }
        drop(watcher.configure(Config::default()));
        assert_dirs_have_inotify_marks(&created);
        while rx.try_recv().is_ok() {}
        let last_file = healthy.join("d259/last.bin");
        fs::write(&last_file, b"last").unwrap();
        let mut paths = rx.into_iter().flatten();
        assert!(paths.any(|p| p == last_file));
        let moved_file = moved_dst.join("after-move.bin");
        fs::write(&moved_file, b"moved").unwrap();
        assert!(paths.any(|p| p == moved_file));
    }

    #[test]
    #[cfg(unix)]
    fn tree_watcher_burst_over_256_dirs_and_move_in_before_drain_keeps_coverage() {
        assert_burst_keeps_all_coverage("watch-burst-healthy", BurstMode::HealthyOnly);
        assert_burst_keeps_all_coverage("watch-burst-beside-denial", BurstMode::BesideDenial);
    }

    #[cfg(unix)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DrainOrder {
        ChmodFirst,
        DrainFirst,
    }

    #[cfg(unix)]
    fn run_queued_arrival_chmod_case(tag: &str, order: DrainOrder) {
        let dir = scratch(tag).unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let sibling = root.join("allowed/sibling");
        fs::create_dir_all(&locked).unwrap();
        fs::create_dir_all(&sibling).unwrap();
        let saw_new = Arc::new(Mutex::new(false));
        let saw_new_cb = Arc::clone(&saw_new);
        let arrival = locked.join("new");
        let arrival_cb = arrival.clone();
        let (tx, rx) = mpsc::channel();
        let _watcher = build_tree_watcher(&root, ".", &allow_under_allowed, move |event| {
            if is_ignored_access(event.kind) {
                return;
            }
            if event.paths.iter().any(|p| p == &arrival_cb) {
                *saw_new_cb.lock().unwrap() = true;
            }
            drop(tx.send(event.paths.clone()));
        })
        .unwrap();
        fs::create_dir(&arrival).unwrap();
        while !*saw_new.lock().unwrap() {
            thread::yield_now();
        }
        if order == DrainOrder::DrainFirst {
            while rx.try_recv().is_ok() {}
        }
        let mut guard = TestModeGuard(Vec::new());
        guard.lock(&locked, 0o400);
        while rx.try_recv().is_ok() {}
        let sibling_file = sibling.join("ok.bin");
        fs::write(&sibling_file, b"ok").unwrap();
        assert!(rx.into_iter().flatten().any(|p| p == sibling_file));
    }

    #[test]
    #[cfg(unix)]
    fn tree_watcher_queued_arrival_then_chmod_keeps_sibling_coverage() {
        run_queued_arrival_chmod_case("watch-race-chmod-first", DrainOrder::ChmodFirst);
        run_queued_arrival_chmod_case("watch-race-drain-first", DrainOrder::DrainFirst);
    }
}
