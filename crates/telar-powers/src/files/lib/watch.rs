use super::{
    FilesError, FilesPower, SQLITE_SIDECARS, canonical_root_dir, canonical_root_if_present,
    check_sqlite_and_sidecars, parse_relative_path, reject_if_symlink, resolve_entry_under_root,
    walk_existing_without_symlinks,
};
use core::fmt;
use core::time::Duration;
use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind, RenameMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};

type WatchTarget = (PathBuf, Vec<OsString>);
type AllowDenied = Box<dyn Fn(&Path) -> bool + Send>;
type AllowDeniedRef<'a> = &'a dyn Fn(&Path) -> bool;

const MAX_SKIPPED_SUBTREES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchChange {
    File,
    FileCloseWrite,
    Dir,
}

#[derive(Default)]
struct SkippedState {
    watched: BTreeSet<PathBuf>,
    parents: BTreeSet<PathBuf>,
    pending: BTreeSet<PathBuf>,
    created: BTreeSet<PathBuf>,
}

struct ScopedTree {
    watcher: RecommendedWatcher,
    canonical_root: PathBuf,
    allow_denied: AllowDenied,
    skipped: BTreeMap<PathBuf, PathBuf>,
    shared: Arc<Mutex<SkippedState>>,
}

pub struct FileWatcher {
    watchers: Vec<RecommendedWatcher>,
    scoped_trees: Mutex<Vec<ScopedTree>>,
    tx: Sender<WatchChange>,
    rx: Receiver<WatchChange>,
}

impl fmt::Debug for FileWatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let scoped = self.scoped_trees.lock().map_or(0, |trees| trees.len());
        f.debug_struct("FileWatcher")
            .field("watchers", &self.watchers.len().saturating_add(scoped))
            .finish_non_exhaustive()
    }
}

impl FileWatcher {
    pub(super) fn for_file(root: &Path, relative_path: &str) -> Result<Self, FilesError> {
        let (tx, rx) = mpsc::channel();
        let watcher = build_file_watcher(root, relative_path, tx.clone())?;
        Ok(Self {
            watchers: vec![watcher],
            scoped_trees: Mutex::new(Vec::new()),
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
        allow_denied: impl Fn(&Path) -> bool + Send + 'static,
    ) -> Result<(), FilesError> {
        let tx = self.tx.clone();
        let tree = build_scoped_tree_watcher(
            files.root(),
            relative_path,
            Box::new(allow_denied),
            move |event| {
                dispatch_tree_event(event, &tx);
            },
        )?;
        self.scoped_trees
            .get_mut()
            .map_err(|err| FilesError::Io {
                message: format!("file watcher state poisoned: {err}"),
            })?
            .push(tree);
        Ok(())
    }

    pub fn recover_skipped(&self) -> Result<(), FilesError> {
        let mut trees = self.scoped_trees.lock().map_err(|err| FilesError::Io {
            message: format!("file watcher state poisoned: {err}"),
        })?;
        for tree in trees.iter_mut() {
            recover_tree(tree)?;
        }
        drop(trees);
        Ok(())
    }

    pub fn recv(&self) -> Result<WatchChange, FilesError> {
        let change = self.rx.recv().map_err(|err| FilesError::Io {
            message: err.to_string(),
        })?;
        self.recover_skipped()?;
        Ok(change)
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<WatchChange>, FilesError> {
        match self.rx.recv_timeout(timeout) {
            Ok(change) => {
                self.recover_skipped()?;
                Ok(Some(change))
            }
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

fn build_scoped_tree_watcher(
    root: &Path,
    relative_path: &str,
    allow_denied: AllowDenied,
    dispatch: impl Fn(&Event) + Send + 'static,
) -> Result<ScopedTree, FilesError> {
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
    let start_rel = target
        .strip_prefix(&canonical_root)
        .map_or_else(|_| PathBuf::new(), Path::to_path_buf);
    let shared = Arc::new(Mutex::new(SkippedState::default()));
    let shared_cb = Arc::clone(&shared);
    let root_cb = canonical_root.clone();
    let config = Config::default().with_follow_symlinks(false);
    let mut watcher = RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                note_recovery_candidates(&event, &root_cb, &shared_cb);
                dispatch(&event);
            }
        },
        config,
    )
    .map_err(|err| watch_err(&err))?;
    let mut skipped = BTreeMap::new();
    register_tree_scoped(
        &mut watcher,
        (target, start_rel),
        &*allow_denied,
        &mut skipped,
    )?;
    let tree = ScopedTree {
        watcher,
        canonical_root,
        allow_denied,
        skipped,
        shared,
    };
    sync_skipped_state(&tree)?;
    Ok(tree)
}

const fn is_dir_arrival(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(CreateKind::Folder | CreateKind::Any)
            | EventKind::Modify(ModifyKind::Name(
                RenameMode::To | RenameMode::Both | RenameMode::Any
            ))
    )
}

fn note_recovery_candidates(
    event: &Event,
    canonical_root: &Path,
    shared: &Arc<Mutex<SkippedState>>,
) {
    if is_ignored_access(event.kind) {
        return;
    }
    let Ok(mut state) = shared.lock() else {
        return;
    };
    if is_dir_arrival(event.kind) {
        for path in &event.paths {
            if path.starts_with(canonical_root) && state.created.len() < MAX_SKIPPED_SUBTREES {
                state.created.insert(path.clone());
            }
        }
    }
    if state.watched.is_empty() {
        return;
    }
    if event.need_rescan() {
        let all: Vec<PathBuf> = state.watched.iter().cloned().collect();
        state.pending.extend(all);
        return;
    }
    for path in &event.paths {
        if state.watched.contains(path) {
            state.pending.insert(path.clone());
        }
        if state.parents.contains(path) {
            let children: Vec<PathBuf> = state
                .watched
                .iter()
                .filter(|skipped| skipped.parent() == Some(path.as_path()))
                .cloned()
                .collect();
            state.pending.extend(children);
        }
    }
}

fn sync_skipped_state(tree: &ScopedTree) -> Result<(), FilesError> {
    let mut state = tree.shared.lock().map_err(|err| FilesError::Io {
        message: format!("file watcher state poisoned: {err}"),
    })?;
    state.watched.clear();
    state.parents.clear();
    for abs in tree.skipped.keys() {
        state.watched.insert(abs.clone());
        if let Some(parent) = abs.parent() {
            state.parents.insert(parent.to_path_buf());
        }
    }
    drop(state);
    Ok(())
}

fn recover_tree(tree: &mut ScopedTree) -> Result<(), FilesError> {
    let (candidates, created): (Vec<PathBuf>, Vec<PathBuf>) = {
        let mut state = tree.shared.lock().map_err(|err| FilesError::Io {
            message: format!("file watcher state poisoned: {err}"),
        })?;
        if state.pending.is_empty() && state.created.is_empty() {
            return Ok(());
        }
        let pending = state.pending.iter().cloned().collect();
        let arrived = state.created.iter().cloned().collect();
        state.pending.clear();
        state.created.clear();
        drop(state);
        (pending, arrived)
    };
    for abs in candidates {
        let Some(rel) = tree.skipped.remove(&abs) else {
            continue;
        };
        retry_skipped_subtree(tree, abs, rel)?;
    }
    for abs in created {
        if let Ok(rel) = abs.strip_prefix(&tree.canonical_root)
            && !rel.as_os_str().is_empty()
        {
            retry_skipped_subtree(tree, abs.clone(), rel.to_path_buf())?;
        }
    }
    sync_skipped_state(tree)
}

fn retry_skipped_subtree(
    tree: &mut ScopedTree,
    abs: PathBuf,
    rel: PathBuf,
) -> Result<(), FilesError> {
    let checked = match walk_existing_without_symlinks(&tree.canonical_root, &rel) {
        Ok(path) => path,
        Err(FilesError::SymlinkRejected { .. } | FilesError::NotFound { .. }) => return Ok(()),
        Err(err) => return Err(err),
    };
    let meta = match fs::symlink_metadata(&checked) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) if err.kind() == ErrorKind::PermissionDenied && (tree.allow_denied)(&rel) => {
            return record_skipped(&mut tree.skipped, abs, rel);
        }
        Err(err) => {
            return Err(FilesError::Io {
                message: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Ok(());
    }
    register_tree_scoped(
        &mut tree.watcher,
        (checked, rel),
        &*tree.allow_denied,
        &mut tree.skipped,
    )
}

fn record_skipped(
    skipped: &mut BTreeMap<PathBuf, PathBuf>,
    abs: PathBuf,
    rel: PathBuf,
) -> Result<(), FilesError> {
    if !skipped.contains_key(&abs) && skipped.len() >= MAX_SKIPPED_SUBTREES {
        return Err(FilesError::Io {
            message: String::from("too many skipped watch subtrees"),
        });
    }
    skipped.insert(abs, rel);
    Ok(())
}

fn register_tree_scoped(
    watcher: &mut RecommendedWatcher,
    start: (PathBuf, PathBuf),
    allow_denied: AllowDeniedRef<'_>,
    skipped: &mut BTreeMap<PathBuf, PathBuf>,
) -> Result<(), FilesError> {
    let start_abs = start.0.clone();
    let mut stack = vec![start];
    while let Some((abs, rel)) = stack.pop() {
        match watcher.watch(&abs, RecursiveMode::NonRecursive) {
            Ok(()) => push_child_dirs(&abs, &rel, &mut stack, allow_denied, skipped)?,
            Err(err) if abs != start_abs && is_watch_not_found(&err) => {}
            Err(err) if is_watch_permission_denied(&err) && allow_denied(&rel) => {
                record_skipped(skipped, abs, rel)?;
            }
            Err(err) => return Err(watch_err(&err)),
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

fn is_watch_permission_denied(err: &notify::Error) -> bool {
    matches!(
        &err.kind,
        notify::ErrorKind::Io(io_err) if io_err.kind() == ErrorKind::PermissionDenied
    )
}

fn push_child_dirs(
    abs: &Path,
    rel: &Path,
    stack: &mut Vec<(PathBuf, PathBuf)>,
    allow_denied: AllowDeniedRef<'_>,
    skipped: &mut BTreeMap<PathBuf, PathBuf>,
) -> Result<(), FilesError> {
    let io = |err: io::Error| FilesError::Io {
        message: err.to_string(),
    };
    let entries = match fs::read_dir(abs) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
        Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(rel) => {
            return record_skipped(skipped, abs.to_path_buf(), rel.to_path_buf());
        }
        Err(err) => return Err(io(err)),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(rel) => {
                record_skipped(skipped, abs.to_path_buf(), rel.to_path_buf())?;
                break;
            }
            Err(err) => return Err(io(err)),
        };
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) if err.kind() == ErrorKind::PermissionDenied && allow_denied(rel) => {
                record_skipped(skipped, abs.to_path_buf(), rel.to_path_buf())?;
                break;
            }
            Err(err) => return Err(io(err)),
        };
        if !meta.file_type().is_symlink() && meta.is_dir() {
            stack.push((entry.path(), rel.join(entry.file_name())));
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
        WatchChange, build_scoped_tree_watcher, dispatch_file_event, dispatch_tree_event,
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
        let _watcher = build_scoped_tree_watcher(&root, ".", Box::new(|_| false), move |event| {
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
}
