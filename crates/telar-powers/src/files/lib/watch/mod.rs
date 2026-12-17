use super::{
    FileStamp, FilesError, FilesPower, SQLITE_SIDECARS, canonical_root_dir,
    canonical_root_if_present, check_sqlite_and_sidecars, parse_relative_path, reject_if_symlink,
    resolve_entry_under_root, walk_existing_without_symlinks,
};
use core::fmt;
#[cfg(any(target_os = "linux", test))]
use core::sync::atomic::AtomicU8;
use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration;
use notify::event::{AccessKind, AccessMode};
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
mod anchor;
#[cfg(target_os = "linux")]
mod backend;
#[cfg(target_os = "linux")]
mod engine;
#[cfg(target_os = "linux")]
mod engine_events;
#[cfg(target_os = "linux")]
mod engine_scan;
#[cfg(target_os = "linux")]
mod handle;
#[cfg(not(target_os = "linux"))]
mod non_linux;
mod publication;
pub use publication::watch_publication;

#[cfg(target_os = "linux")]
use self::handle::{LinuxTreeHandle, spawn_linux_tree};

type WatchTarget = (PathBuf, Vec<OsString>);

#[cfg(any(target_os = "linux", test))]
const WAKE_IDLE: u8 = 0;
#[cfg(any(target_os = "linux", test))]
const WAKE_CLOSE_WRITE: u8 = 1;
#[cfg(any(target_os = "linux", test))]
const WAKE_DIR: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchChange {
    File,
    FileCloseWrite,
    Dir,
}

#[cfg(any(target_os = "linux", test))]
pub(super) struct CoalescedWake {
    state: AtomicU8,
}

#[cfg(any(target_os = "linux", test))]
impl CoalescedWake {
    pub(super) const fn new() -> Self {
        Self {
            state: AtomicU8::new(WAKE_IDLE),
        }
    }

    pub(super) fn signal(self: &Arc<Self>, change: WatchChange, tx: &Sender<WatchSignal>) {
        let want = match change {
            WatchChange::FileCloseWrite => WAKE_CLOSE_WRITE,
            WatchChange::File | WatchChange::Dir => WAKE_DIR,
        };
        let prev = self.state.fetch_max(want, Ordering::AcqRel);
        if prev == WAKE_IDLE {
            drop(tx.send(WatchSignal::TreeWake(Arc::clone(self))));
        }
    }

    pub(super) fn consume(&self) -> WatchChange {
        match self.state.swap(WAKE_IDLE, Ordering::AcqRel) {
            WAKE_CLOSE_WRITE => WatchChange::FileCloseWrite,
            _ => WatchChange::Dir,
        }
    }
}

pub(super) enum WatchSignal {
    Change(WatchChange),
    #[cfg(any(target_os = "linux", test))]
    TreeWake(Arc<CoalescedWake>),
    #[cfg(any(target_os = "linux", test))]
    Fatal,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone)]
pub(super) struct WatchSink {
    tx: Sender<WatchSignal>,
    sticky_error: Arc<Mutex<Option<FilesError>>>,
    wake: Arc<CoalescedWake>,
}

#[cfg(any(target_os = "linux", test))]
impl WatchSink {
    pub(super) fn new(
        tx: Sender<WatchSignal>,
        sticky_error: Arc<Mutex<Option<FilesError>>>,
    ) -> Self {
        Self {
            tx,
            sticky_error,
            wake: Arc::new(CoalescedWake::new()),
        }
    }

    pub(super) fn wake_dir(&self) {
        self.wake.signal(WatchChange::Dir, &self.tx);
    }

    pub(super) fn wake_close_write(&self) {
        self.wake.signal(WatchChange::FileCloseWrite, &self.tx);
    }

    pub(super) fn set_fatal(&self, err: FilesError) {
        if let Ok(mut guard) = self.sticky_error.lock()
            && guard.is_none()
        {
            *guard = Some(err);
        }
        drop(self.tx.send(WatchSignal::Fatal));
    }
}

pub struct FileWatcher {
    watchers: Vec<RecommendedWatcher>,
    #[cfg(target_os = "linux")]
    linux_trees: Vec<LinuxTreeHandle>,
    tx: Sender<WatchSignal>,
    rx: Receiver<WatchSignal>,
    sticky_error: Arc<Mutex<Option<FilesError>>>,
}

impl fmt::Debug for FileWatcher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        #[cfg(target_os = "linux")]
        let count = self.watchers.len().saturating_add(self.linux_trees.len());
        #[cfg(not(target_os = "linux"))]
        let count = self.watchers.len();
        f.debug_struct("FileWatcher")
            .field("watchers", &count)
            .finish_non_exhaustive()
    }
}

impl FileWatcher {
    pub(super) fn for_file(root: &Path, relative_path: &str) -> Result<Self, FilesError> {
        let (tx, rx) = mpsc::channel();
        let watcher = build_file_watcher(root, relative_path, tx.clone())?;
        Ok(Self {
            watchers: vec![watcher],
            #[cfg(target_os = "linux")]
            linux_trees: Vec::new(),
            tx,
            rx,
            sticky_error: Arc::new(Mutex::new(None)),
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
        let tx = self.tx.clone();
        let watcher = build_strict_tree_watcher(files.root(), relative_path, move |event| {
            dispatch_tree_event(event, &tx);
        })?;
        self.watchers.push(watcher);
        Ok(())
    }

    pub fn add_tree_with_denied_policy(
        &mut self,
        files: &FilesPower,
        relative_path: &str,
        allow_denied: impl Fn(&Path) -> bool + Send + 'static,
    ) -> Result<(), FilesError> {
        #[cfg(target_os = "linux")]
        {
            let sink = WatchSink::new(self.tx.clone(), Arc::clone(&self.sticky_error));
            let handle = spawn_linux_tree(files.root(), relative_path, allow_denied, sink)?;
            self.linux_trees.push(handle);
            Ok(())
        }
        #[cfg(not(target_os = "linux"))]
        {
            let tx = self.tx.clone();
            let watcher = non_linux::build_tree_watcher(
                files.root(),
                relative_path,
                &allow_denied,
                move |event| {
                    dispatch_tree_event(event, &tx);
                },
            )?;
            self.watchers.push(watcher);
            Ok(())
        }
    }

    fn take_sticky_error(&self) -> Result<(), FilesError> {
        self.sticky_error.lock().map_or_else(
            |_| {
                Err(FilesError::Io {
                    message: String::from("file watcher state lock poisoned"),
                })
            },
            |guard| guard.as_ref().map_or(Ok(()), |err| Err(err.clone())),
        )
    }

    fn has_sticky_error(&self) -> bool {
        !self.sticky_error.lock().is_ok_and(|guard| guard.is_none())
    }

    pub fn recv(&self) -> Result<WatchChange, FilesError> {
        self.take_sticky_error()?;
        match self.rx.recv() {
            Ok(WatchSignal::Change(change)) => {
                self.take_sticky_error()?;
                Ok(change)
            }
            #[cfg(any(target_os = "linux", test))]
            Ok(WatchSignal::TreeWake(wake)) => {
                self.take_sticky_error()?;
                Ok(wake.consume())
            }
            #[cfg(any(target_os = "linux", test))]
            Ok(WatchSignal::Fatal) => {
                self.take_sticky_error()?;
                Err(FilesError::Io {
                    message: String::from("file watcher fatal error"),
                })
            }
            Err(_) => {
                self.take_sticky_error()?;
                Err(FilesError::Io {
                    message: String::from("file watcher disconnected"),
                })
            }
        }
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<Option<WatchChange>, FilesError> {
        self.take_sticky_error()?;
        match self.rx.recv_timeout(timeout) {
            Ok(WatchSignal::Change(change)) => {
                self.take_sticky_error()?;
                Ok(Some(change))
            }
            #[cfg(any(target_os = "linux", test))]
            Ok(WatchSignal::TreeWake(wake)) => {
                self.take_sticky_error()?;
                Ok(Some(wake.consume()))
            }
            #[cfg(any(target_os = "linux", test))]
            Ok(WatchSignal::Fatal) => {
                self.take_sticky_error()?;
                Err(FilesError::Io {
                    message: String::from("file watcher fatal error"),
                })
            }
            Err(RecvTimeoutError::Timeout) => {
                self.take_sticky_error()?;
                Ok(None)
            }
            Err(RecvTimeoutError::Disconnected) => {
                self.take_sticky_error()?;
                Err(FilesError::Io {
                    message: String::from("file watcher disconnected"),
                })
            }
        }
    }

    #[must_use]
    pub fn try_recv(&self) -> Option<WatchChange> {
        if self.has_sticky_error() {
            return None;
        }
        match self.rx.try_recv() {
            Ok(WatchSignal::Change(change)) => (!self.has_sticky_error()).then_some(change),
            #[cfg(any(target_os = "linux", test))]
            Ok(WatchSignal::TreeWake(wake)) => (!self.has_sticky_error()).then(|| wake.consume()),
            #[cfg(any(target_os = "linux", test))]
            Ok(WatchSignal::Fatal) => None,
            Err(_) => None,
        }
    }
}

#[derive(Debug)]
struct DirtyRegistration {
    _watcher: RecommendedWatcher,
    target: WatchTarget,
    parent: Option<FileStamp>,
    revision: Arc<AtomicU64>,
}

#[derive(Debug)]
pub struct FileDirty {
    registration: Arc<DirtyRegistration>,
    observed: AtomicU64,
}

fn parent_stamp(path: &Path) -> Option<FileStamp> {
    let meta = fs::symlink_metadata(path).ok()?;
    meta.is_dir().then(|| FileStamp::of(&meta))
}

impl FileDirty {
    pub(super) fn for_file(root: &Path, rel: &str) -> Result<Self, FilesError> {
        Self::build(root, rel, None, || {})
    }

    pub(super) fn alongside(&self, root: &Path, rel: &str) -> Result<Self, FilesError> {
        Self::build(root, rel, Some(self), || {})
    }

    fn build(
        root: &Path,
        rel: &str,
        prior: Option<&Self>,
        on_dirty: impl Fn() + Send + 'static,
    ) -> Result<Self, FilesError> {
        let target = resolve_watch_target(root, rel)?;
        let parent = parent_stamp(&target.0);
        if let Some(prior) = prior
            && parent.is_some()
            && prior.registration.parent == parent
            && prior.registration.target == target
        {
            return Ok(Self {
                registration: Arc::clone(&prior.registration),
                observed: AtomicU64::new(prior.registration.revision.load(Ordering::Acquire)),
            });
        }
        let revision = Arc::new(AtomicU64::new(0));
        let flag = Arc::clone(&revision);
        let names = target.1.clone();
        let cb = move |res: notify::Result<Event>| {
            if let Ok(event) = res
                && dispatch_dirty_event(&event, &names, &flag)
            {
                on_dirty();
            }
        };
        let cfg = Config::default().with_follow_symlinks(false);
        let mut w = RecommendedWatcher::new(cb, cfg).map_err(|e| watch_err(&e))?;
        w.watch(&target.0, RecursiveMode::NonRecursive)
            .map_err(|e| watch_err(&e))?;
        let registration = DirtyRegistration {
            _watcher: w,
            parent: parent.filter(|stamp| Some(*stamp) == parent_stamp(&target.0)),
            target,
            revision,
        };
        Ok(Self {
            registration: Arc::new(registration),
            observed: AtomicU64::new(0),
        })
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.observed.load(Ordering::Acquire) != self.registration.revision.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn take(&self) -> bool {
        self.observed
            .try_update(Ordering::AcqRel, Ordering::Acquire, |seen| {
                let current = self.registration.revision.load(Ordering::Acquire);
                (current != seen).then_some(current)
            })
            .is_ok()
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
    tx: Sender<WatchSignal>,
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

fn dispatch_dirty_event(event: &Event, names: &[OsString], dirty: &AtomicU64) -> bool {
    if matches_file_event(event, names) {
        let _previous = dirty.fetch_add(1, Ordering::Release);
        true
    } else {
        false
    }
}

fn dispatch_file_event(event: &Event, names: &[OsString], tx: &Sender<WatchSignal>) {
    if matches_file_event(event, names) {
        let change = if is_close_write(event.kind) {
            WatchChange::FileCloseWrite
        } else {
            WatchChange::File
        };
        if tx.send(WatchSignal::Change(change)).is_err() {}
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
    tx: Sender<WatchSignal>,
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
                && tx.send(WatchSignal::Change(WatchChange::Dir)).is_err()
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

fn build_strict_tree_watcher(
    root: &Path,
    relative_path: &str,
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
    watcher
        .watch(&target, RecursiveMode::Recursive)
        .map_err(|err| watch_err(&err))?;
    Ok(watcher)
}

fn dispatch_tree_event(event: &Event, tx: &Sender<WatchSignal>) {
    if is_ignored_access(event.kind) {
        return;
    }
    let change = if is_close_write(event.kind) {
        WatchChange::FileCloseWrite
    } else {
        WatchChange::Dir
    };
    if tx.send(WatchSignal::Change(change)).is_err() {}
}

fn watch_err(err: &notify::Error) -> FilesError {
    FilesError::Io {
        message: err.to_string(),
    }
}

mod dirty_test;

#[cfg(test)]
mod tests {
    use super::{
        CoalescedWake, FileWatcher, FilesError, WatchChange, WatchSignal, WatchSink,
        build_strict_tree_watcher, dispatch_file_event, dispatch_tree_event, is_ignored_access,
        matches_file_event, matches_json_dir_event,
    };
    use core::time::Duration;
    use notify::event::{AccessKind, AccessMode, DataChange, ModifyKind};
    use notify::{Event, EventKind};
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, mpsc};
    use telar_scratch::scratch;

    fn unwrap_signal(sig: WatchSignal) -> Option<WatchChange> {
        match sig {
            WatchSignal::Change(c) => Some(c),
            WatchSignal::TreeWake(w) => Some(w.consume()),
            WatchSignal::Fatal => None,
        }
    }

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
        let _watcher = build_strict_tree_watcher(&root, ".", move |event| {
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
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::File)
        );

        let read_open =
            Event::new(EventKind::Access(AccessKind::Open(AccessMode::Any))).add_path(wal.clone());
        let read_close = Event::new(EventKind::Access(AccessKind::Close(AccessMode::Read)))
            .add_path(wal.clone());
        let unrelated_close_write =
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write))).add_path(other);
        dispatch_file_event(&read_open, &names, &tx);
        dispatch_file_event(&read_close, &names, &tx);
        dispatch_file_event(&unrelated_close_write, &names, &tx);
        assert!(rx.try_recv().is_err());

        let wal_close_write =
            Event::new(EventKind::Access(AccessKind::Close(AccessMode::Write))).add_path(wal);
        assert!(matches_file_event(&wal_close_write, &names));
        dispatch_file_event(&wal_close_write, &names, &tx);
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::FileCloseWrite)
        );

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
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::Dir)
        );
        dispatch_tree_event(&nested_write, &tx);
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::Dir)
        );
        dispatch_tree_event(&shm_write, &tx);
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::Dir)
        );
        dispatch_tree_event(&close_write, &tx);
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::FileCloseWrite)
        );
        dispatch_tree_event(&log_read, &tx);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn coalesced_wake_limits_queue_to_one_and_dir_dominates_close_write() {
        let (tx, rx) = mpsc::channel();
        let wake = Arc::new(CoalescedWake::new());
        wake.signal(WatchChange::FileCloseWrite, &tx);
        wake.signal(WatchChange::Dir, &tx);
        wake.signal(WatchChange::FileCloseWrite, &tx);
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::Dir)
        );
        assert!(rx.try_recv().is_err());

        wake.signal(WatchChange::FileCloseWrite, &tx);
        assert_eq!(
            rx.try_recv().ok().and_then(unwrap_signal),
            Some(WatchChange::FileCloseWrite)
        );
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn fatal_error_surfaces_even_with_queued_ordinary_wake_and_stopped_worker() {
        let (tx, rx) = mpsc::channel();
        let sticky_error = Arc::new(Mutex::new(None));
        let sink = WatchSink::new(tx.clone(), Arc::clone(&sticky_error));
        sink.wake_close_write();
        sink.wake_dir();
        sink.set_fatal(FilesError::Io {
            message: String::from("inotify event queue overflow"),
        });
        drop(sink);

        let watcher = FileWatcher {
            watchers: Vec::new(),
            #[cfg(target_os = "linux")]
            linux_trees: Vec::new(),
            tx,
            rx,
            sticky_error,
        };
        assert_eq!(watcher.try_recv(), None);
        assert!(matches!(
            watcher.recv(),
            Err(FilesError::Io { message }) if message.contains("overflow")
        ));
        assert!(matches!(
            FileWatcher::recv_timeout(&watcher, Duration::ZERO),
            Err(FilesError::Io { message }) if message.contains("overflow")
        ));
    }

    #[test]
    fn recommended_watcher_never_uses_kqueue_backend() {
        use notify::{RecommendedWatcher, Watcher, WatcherKind};

        assert_ne!(RecommendedWatcher::kind(), WatcherKind::Kqueue);
    }

    use std::sync::Condvar;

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
        let dirty =
            FileDirty::build(&dir, "history.jsonl", None, move || hook.pause_once()).unwrap();
        let other = FileDirty::build(&dir, "history.jsonl", Some(&dirty), || {}).unwrap();
        assert!(Arc::ptr_eq(&dirty.registration, &other.registration));
        let _initial = (dirty.take(), other.take());
        let mut handle = fs::OpenOptions::new().append(true).open(&file).unwrap();
        handle.write_all(b"line-1\n").unwrap();
        handle.flush().unwrap();
        drop(handle);
        gate.wait_entered();
        assert!(dirty.take());
        assert!(!dirty.take());
        let late = FileDirty::build(&dir, "history.jsonl", Some(&dirty), || {}).unwrap();
        assert!(!late.is_dirty());
        assert!(other.take());
        assert!(!other.take());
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
            assert!(!dispatch_dirty_event(
                &ev,
                &names,
                &dirty.registration.revision
            ));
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
                    &dirty.registration.revision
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

#[cfg(all(test, target_os = "linux"))]
mod linux_controls_test;
#[cfg(all(test, target_os = "linux"))]
mod linux_reconcile_test;
#[cfg(all(test, target_os = "linux"))]
mod linux_redesign_test;
#[cfg(all(test, target_os = "linux"))]
mod linux_test;
#[cfg(all(test, not(target_os = "linux")))]
mod non_linux_test;
