use super::size::allow_child_meta_denial;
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
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};

type WatchTarget = (PathBuf, Vec<OsString>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchChange {
    File,
    FileCloseWrite,
    Dir,
}

#[derive(Clone, Copy)]
pub(super) struct ScopedRoot<'a> {
    pub(super) canonical_root: &'a Path,
    pub(super) subtree: &'a Path,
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

#[derive(Debug)]
pub struct FileDirty {
    _watcher: RecommendedWatcher,
    dirty: Arc<AtomicBool>,
}

impl FileDirty {
    pub(super) fn for_file(root: &Path, rel: &str) -> Result<Self, FilesError> {
        Self::build(root, rel, || {})
    }

    fn build(
        root: &Path,
        rel: &str,
        on_dirty: impl Fn() + Send + 'static,
    ) -> Result<Self, FilesError> {
        let (parent, names) = resolve_watch_target(root, rel)?;
        let dirty = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&dirty);
        let cb = move |res: notify::Result<Event>| {
            if let Ok(event) = res
                && dispatch_dirty_event(&event, &names, &flag)
            {
                on_dirty();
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

pub(super) const fn is_ignored_access(kind: EventKind) -> bool {
    matches!(kind, EventKind::Access(_)) && !is_close_write(kind)
}

fn dispatch_dirty_event(event: &Event, names: &[OsString], dirty: &AtomicBool) -> bool {
    if matches_file_event(event, names) {
        dirty.store(true, Ordering::Release);
        true
    } else {
        false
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

pub(super) fn build_tree_watcher(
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

pub(super) fn register_tree_scoped(
    watcher: &mut RecommendedWatcher,
    canonical_root: &Path,
    start: PathBuf,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<(), FilesError> {
    register_tree_with(canonical_root, start, allow_denied, &mut |path, mode| {
        watcher.watch(path, mode)
    })
}

pub(super) fn register_tree_with(
    canonical_root: &Path,
    start: PathBuf,
    allow_denied: &impl Fn(&Path) -> bool,
    watch_path: &mut impl FnMut(&Path, RecursiveMode) -> notify::Result<()>,
) -> Result<(), FilesError> {
    let start_abs = start.clone();
    let mut stack = vec![start];
    while let Some(abs) = stack.pop() {
        let is_continuation = abs != start_abs;
        let checked = if is_continuation {
            let Some(verified) = revalidate_queued_root(canonical_root, &abs, allow_denied)? else {
                continue;
            };
            verified
        } else {
            abs
        };
        match watch_path(&checked, RecursiveMode::Recursive) {
            Ok(()) => {}
            Err(err) if is_continuation && is_missing_queued_root(&err, &checked) => {}
            Err(err) => {
                let scope = ScopedRoot {
                    canonical_root,
                    subtree: &checked,
                };
                let Some(denied_path) = scoped_denied_path(&err, scope, allow_denied) else {
                    return Err(watch_err(&err));
                };
                if denied_path != checked {
                    enqueue_failing_branch_siblings(scope, denied_path, &mut stack, allow_denied)?;
                }
            }
        }
    }
    Ok(())
}

fn check_dir_component(
    parent: &Path,
    parent_rel: &Path,
    comp: Component<'_>,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<bool, FilesError> {
    let name = comp.as_os_str();
    let current = parent.join(name);
    let current_rel = parent_rel.join(name);
    match fs::symlink_metadata(&current) {
        Ok(meta) if meta.file_type().is_symlink() => Err(FilesError::SymlinkRejected {
            path: current_rel.display().to_string(),
        }),
        Ok(meta) if !meta.is_dir() => Err(FilesError::Io {
            message: format!("{} is not a directory", current.display()),
        }),
        Ok(_) => Ok(true),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                && allow_child_meta_denial(parent, parent_rel, name, allow_denied) =>
        {
            Ok(false)
        }
        Err(err) => Err(FilesError::Io {
            message: err.to_string(),
        }),
    }
}

fn verify_canonical_dir(
    canonical_root: &Path,
    rel: &Path,
    current: PathBuf,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, FilesError> {
    match fs::canonicalize(&current) {
        Ok(canon) if canon == current && canon.starts_with(canonical_root) => Ok(Some(current)),
        Ok(_) => Err(FilesError::PathEscape {
            path: current.display().to_string(),
        }),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err)
            if err.kind() == ErrorKind::PermissionDenied
                && let (Some(parent), Some(parent_rel), Some(name)) =
                    (current.parent(), rel.parent(), current.file_name())
                && allow_child_meta_denial(parent, parent_rel, name, allow_denied) =>
        {
            Ok(None)
        }
        Err(err) => Err(FilesError::Io {
            message: err.to_string(),
        }),
    }
}

fn revalidate_queued_root(
    canonical_root: &Path,
    abs: &Path,
    allow_denied: &impl Fn(&Path) -> bool,
) -> Result<Option<PathBuf>, FilesError> {
    let rel = checked_rel(canonical_root, abs)?;
    if rel.as_os_str().is_empty() {
        return Err(FilesError::PathEscape {
            path: abs.display().to_string(),
        });
    }
    let mut current = canonical_root.to_path_buf();
    let mut current_rel = PathBuf::new();
    for comp in rel.components() {
        if !check_dir_component(&current, &current_rel, comp, allow_denied)? {
            return Ok(None);
        }
        current.push(comp);
        current_rel.push(comp);
    }
    verify_canonical_dir(canonical_root, rel, current, allow_denied)
}

fn is_missing_queued_root(err: &notify::Error, root_abs: &Path) -> bool {
    if !is_watch_not_found(err) {
        return false;
    }
    match err.paths.as_slice() {
        [path] => path == root_abs,
        [] => {
            matches!(err.kind, notify::ErrorKind::PathNotFound)
                && matches!(fs::symlink_metadata(root_abs), Err(io_err) if io_err.kind() == ErrorKind::NotFound)
        }
        _ => false,
    }
}

fn is_watch_not_found(err: &notify::Error) -> bool {
    matches!(&err.kind, notify::ErrorKind::PathNotFound)
        || matches!(
            &err.kind,
            notify::ErrorKind::Io(io_err) if io_err.kind() == ErrorKind::NotFound
        )
}

pub(super) fn scoped_denied_path<'a>(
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
        WatchChange, build_tree_watcher, dispatch_file_event, dispatch_tree_event,
        is_ignored_access, matches_file_event, matches_json_dir_event,
    };
    use notify::event::{AccessKind, AccessMode, DataChange, ModifyKind};
    use notify::{Event, EventKind};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::mpsc;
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

    use std::sync::{Arc, Condvar, Mutex};

    #[derive(Default, PartialEq, Eq)]
    enum GatePhase {
        #[default]
        Armed,
        Paused,
        Released,
    }

    type GateSync = Arc<(Mutex<GatePhase>, Condvar)>;

    struct CallbackGate {
        inner: GateSync,
    }

    impl CallbackGate {
        fn new() -> Self {
            Self {
                inner: Arc::new((Mutex::new(GatePhase::Armed), Condvar::new())),
            }
        }

        fn arm_pause(&self) -> bool {
            let mut phase = self.inner.0.lock().unwrap();
            let armed = *phase == GatePhase::Armed;
            if armed {
                *phase = GatePhase::Paused;
            }
            armed
        }

        fn pause_once(&self) {
            if !self.arm_pause() {
                return;
            }
            let (lock, cvar) = &*self.inner;
            cvar.notify_all();
            let guard = cvar
                .wait_while(lock.lock().unwrap(), |p| *p != GatePhase::Released)
                .unwrap();
            drop(guard);
        }

        fn wait_entered(&self) {
            let (lock, cvar) = &*self.inner;
            let phase = lock.lock().unwrap();
            let guard = cvar.wait_while(phase, |p| *p == GatePhase::Armed).unwrap();
            drop(guard);
        }

        fn release(&self) {
            let (lock, cvar) = &*self.inner;
            let mut phase = lock.lock().unwrap();
            *phase = GatePhase::Released;
            drop(phase);
            cvar.notify_all();
        }
    }

    impl Drop for CallbackGate {
        fn drop(&mut self) {
            self.release();
        }
    }

    #[test]
    fn dirty_callback_rendezvous_gates_take_true_then_false() {
        use super::FileDirty;
        use std::io::Write;

        let dir = scratch("watch-dirty-cb").unwrap();
        let file = dir.join("history.jsonl");
        fs::write(&file, "seed\n").unwrap();
        let gate = CallbackGate::new();
        let hook = CallbackGate {
            inner: Arc::clone(&gate.inner),
        };
        let dirty = FileDirty::build(&dir, "history.jsonl", move || hook.pause_once()).unwrap();
        let _initial = dirty.take();
        let mut handle = fs::OpenOptions::new().append(true).open(&file).unwrap();
        handle.write_all(b"line-1\n").unwrap();
        handle.flush().unwrap();
        drop(handle);
        gate.wait_entered();
        assert!(dirty.take());
        assert!(!dirty.take());
        gate.release();
        drop(dirty);
    }

    #[test]
    fn dirty_callback_coalesces_bursts_reads_siblings_rescan_and_refuses_escape() {
        use super::{FileDirty, FilesError, dispatch_dirty_event};
        use notify::event::Flag;

        let dir = scratch("watch-dirty-burst").unwrap();
        let file = dir.join("history.jsonl");
        fs::write(&file, "seed\n").unwrap();
        let dirty = FileDirty::for_file(&dir, "history.jsonl").unwrap();
        let _initial = dirty.take();
        let (names, target) = (
            vec![OsString::from("history.jsonl")],
            PathBuf::from("data/history.jsonl"),
        );
        for ev in [
            Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any)))
                .add_path(target.clone()),
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)))
                .add_path(target.clone()),
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                .add_path(PathBuf::from("data/other.jsonl")),
        ] {
            assert!(!dispatch_dirty_event(&ev, &names, &dirty.dirty));
        }
        assert!(!dirty.take());
        let matching = [
            Event::new(EventKind::Modify(ModifyKind::Data(DataChange::Any)))
                .add_path(target.clone()),
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write))).add_path(target),
            Event::new(EventKind::Any).set_flag(Flag::Rescan),
        ];
        for _ in 0..100 {
            for i in 0..1_000_usize {
                assert!(dispatch_dirty_event(
                    &matching[i % matching.len()],
                    &names,
                    &dirty.dirty
                ));
            }
            assert!(dirty.take());
            assert!(!dirty.take());
        }
        assert!(matches!(
            FileDirty::for_file(&dir, "../escape.jsonl"),
            Err(FilesError::PathEscape { .. })
        ));
    }
}

#[cfg(test)]
#[path = "watch_test.rs"]
mod watch_test;
