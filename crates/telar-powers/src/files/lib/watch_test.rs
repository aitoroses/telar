#![cfg(unix)]

use super::super::FilesError;
use super::{
    ScopedRoot, build_tree_watcher, is_ignored_access, register_tree_with, scoped_denied_path,
};
use notify::{Config, Event, RecommendedWatcher, Watcher};
use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::io::{Error as IoError, ErrorKind};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use telar_scratch::scratch;

struct ModeGuard(Vec<PathBuf>);

impl ModeGuard {
    fn lock(&mut self, path: &Path, mode: u32) {
        fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
        self.0.push(path.to_path_buf());
    }
}

impl Drop for ModeGuard {
    fn drop(&mut self) {
        for path in self.0.drain(..).rev() {
            drop(fs::set_permissions(&path, Permissions::from_mode(0o700)));
        }
    }
}

fn allow_under_allowed(rel: &Path) -> bool {
    let mut comps = rel.components();
    comps.next().is_some_and(|c| c.as_os_str() == "allowed") && comps.next().is_some()
}

fn new_test_watcher(tx: mpsc::Sender<Vec<PathBuf>>) -> RecommendedWatcher {
    let config = Config::default().with_follow_symlinks(false);
    RecommendedWatcher::new(
        move |res: notify::Result<Event>| {
            if let Ok(event) = res
                && !is_ignored_access(event.kind)
                && tx.send(event.paths).is_err()
            {}
        },
        config,
    )
    .unwrap()
}

fn wait_for_path(rx: &mpsc::Receiver<Vec<PathBuf>>, target: &Path) {
    loop {
        let paths = rx.recv().unwrap();
        if paths.iter().any(|path| path == target) {
            return;
        }
    }
}

#[test]
fn vanished_queued_sibling_root_tolerated_while_healthy_sibling_watches() {
    let dir = scratch("watch-vanished-root").unwrap();
    let root = dir.canonicalize().unwrap();
    let locked = root.join("allowed/locked");
    let sib_a = root.join("allowed/sib-a");
    let sib_b = root.join("allowed/sib-b");
    for path in [&locked, &sib_a.join("deep"), &sib_b.join("deep")] {
        fs::create_dir_all(path).unwrap();
    }
    let mut guard = ModeGuard(Vec::new());
    guard.lock(&locked, 0o300);

    let (tx, rx) = mpsc::channel();
    let mut watcher = new_test_watcher(tx);
    let mut removed_first = false;
    let mut surviving = PathBuf::new();
    register_tree_with(
        &root,
        root.clone(),
        &allow_under_allowed,
        &mut |path, mode| {
            if path == root {
                return Err(
                    notify::Error::io(IoError::from(ErrorKind::PermissionDenied))
                        .add_path(locked.clone()),
                );
            }
            if !removed_first && (path == sib_a || path == sib_b) {
                removed_first = true;
                surviving = if path == sib_a {
                    sib_b.clone()
                } else {
                    sib_a.clone()
                };
                fs::remove_dir_all(path).unwrap();
            }
            watcher.watch(path, mode)
        },
    )
    .unwrap();

    assert!(removed_first);
    let alive = surviving.join("deep/alive.bin");
    fs::write(&alive, b"ok").unwrap();
    wait_for_path(&rx, &alive);
}

fn run_nested_not_found_case(
    root: &Path,
    locked: &Path,
    sibling: &Path,
    injected: impl Fn() -> notify::Error,
) -> FilesError {
    let mut watcher = new_test_watcher(mpsc::channel().0);
    register_tree_with(
        root,
        root.to_path_buf(),
        &allow_under_allowed,
        &mut |path, mode| {
            if path == root {
                return Err(
                    notify::Error::io(IoError::from(ErrorKind::PermissionDenied))
                        .add_path(locked.to_path_buf()),
                );
            }
            if path == sibling {
                return Err(injected());
            }
            watcher.watch(path, mode)
        },
    )
    .unwrap_err()
}

#[test]
fn missing_nested_descendant_in_queued_sibling_fails_instead_of_truncating_coverage() {
    let dir = scratch("watch-vanished-descendant").unwrap();
    let root = dir.canonicalize().unwrap();
    let locked = root.join("allowed/locked");
    let sibling = root.join("allowed/sibling");
    let vanished = sibling.join("vanished");
    let later = sibling.join("later");
    for path in [&locked, &vanished, &later] {
        fs::create_dir_all(path).unwrap();
    }
    let mut guard = ModeGuard(Vec::new());
    guard.lock(&locked, 0o300);

    let err = run_nested_not_found_case(&root, &locked, &sibling, || {
        notify::Error::path_not_found().add_path(vanished.clone())
    });
    assert!(matches!(err, FilesError::Io { .. }), "{err:?}");

    let err_pathless = run_nested_not_found_case(&root, &locked, &sibling, || {
        notify::Error::io(IoError::from(ErrorKind::NotFound))
    });
    assert!(
        matches!(err_pathless, FilesError::Io { .. }),
        "{err_pathless:?}"
    );

    let (tx, rx) = mpsc::channel();
    let mut watcher = new_test_watcher(tx);
    register_tree_with(
        &root,
        root.clone(),
        &allow_under_allowed,
        &mut |path, mode| watcher.watch(path, mode),
    )
    .unwrap();
    let alive = later.join("alive.bin");
    fs::write(&alive, b"ok").unwrap();
    wait_for_path(&rx, &alive);
}

#[test]
fn queued_sibling_swapped_for_symlink_before_registration_is_rejected() {
    let dir = scratch("watch-swap-symlink").unwrap();
    let root = dir.canonicalize().unwrap();
    let outside = scratch("watch-swap-symlink-out").unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    let locked = root.join("allowed/locked");
    let sib_a = root.join("allowed/sib-a");
    let sib_b = root.join("allowed/sib-b");
    for path in [&locked, &sib_a, &sib_b] {
        fs::create_dir_all(path).unwrap();
    }
    let mut guard = ModeGuard(Vec::new());
    guard.lock(&locked, 0o300);

    let (tx, _rx) = mpsc::channel();
    let mut watcher = new_test_watcher(tx);
    let mut swapped_target = PathBuf::new();
    let mut submitted = BTreeSet::new();
    let err = register_tree_with(
        &root,
        root.clone(),
        &allow_under_allowed,
        &mut |path, mode| {
            submitted.insert(path.to_path_buf());
            if path == root {
                return Err(
                    notify::Error::io(IoError::from(ErrorKind::PermissionDenied))
                        .add_path(locked.clone()),
                );
            }
            if swapped_target.as_os_str().is_empty() && (path == sib_a || path == sib_b) {
                swapped_target = if path == sib_a {
                    sib_b.clone()
                } else {
                    sib_a.clone()
                };
                fs::remove_dir_all(&swapped_target).unwrap();
                symlink(&outside, &swapped_target).unwrap();
            }
            watcher.watch(path, mode)
        },
    )
    .unwrap_err();

    assert!(matches!(err, FilesError::SymlinkRejected { .. }), "{err:?}");
    assert!(
        !submitted.contains(&swapped_target),
        "swapped symlink {} was passed to watch_path",
        swapped_target.display()
    );
}

fn swap_queued_sibling_and_expect_err(
    root: &Path,
    locked: &Path,
    sib_a: &Path,
    sib_b: &Path,
    swap: impl Fn(&Path),
) -> (FilesError, PathBuf, BTreeSet<PathBuf>) {
    let mut watcher = new_test_watcher(mpsc::channel().0);
    let mut swapped_target = PathBuf::new();
    let mut submitted = BTreeSet::new();
    let err = register_tree_with(
        root,
        root.to_path_buf(),
        &allow_under_allowed,
        &mut |path, mode| {
            submitted.insert(path.to_path_buf());
            if path == root {
                return Err(
                    notify::Error::io(IoError::from(ErrorKind::PermissionDenied))
                        .add_path(locked.to_path_buf()),
                );
            }
            if swapped_target.as_os_str().is_empty() && (path == sib_a || path == sib_b) {
                swapped_target = if path == sib_a {
                    sib_b.to_path_buf()
                } else {
                    sib_a.to_path_buf()
                };
                swap(&swapped_target);
            }
            watcher.watch(path, mode)
        },
    )
    .unwrap_err();
    (err, swapped_target, submitted)
}

#[test]
fn queued_sibling_file_swap_before_registration_is_rejected() {
    let dir = scratch("watch-swap-file").unwrap();
    let root = dir.canonicalize().unwrap();
    let locked = root.join("allowed/sub/locked");
    let sib_a = root.join("allowed/sub/sib-a");
    let sib_b = root.join("allowed/sub/sib-b");
    for path in [&locked, &sib_a, &sib_b] {
        fs::create_dir_all(path).unwrap();
    }
    let mut guard = ModeGuard(Vec::new());
    guard.lock(&locked, 0o300);

    let (err_file, swapped_file, submitted) =
        swap_queued_sibling_and_expect_err(&root, &locked, &sib_a, &sib_b, |target| {
            fs::remove_dir_all(target).unwrap();
            fs::write(target, b"regular-file").unwrap();
        });
    assert!(matches!(err_file, FilesError::Io { .. }), "{err_file:?}");
    assert!(!submitted.contains(&swapped_file));
}

#[test]
fn queued_sibling_ancestor_symlink_swap_before_registration_is_rejected() {
    let dir = scratch("watch-swap-ancestor").unwrap();
    let root = dir.canonicalize().unwrap();
    let outside = scratch("watch-swap-ancestor-out").unwrap();
    fs::create_dir_all(outside.join("leaf")).unwrap();
    let locked = root.join("allowed/sub/locked");
    let sib_a = root.join("allowed/sub/sib-a");
    let sib_b = root.join("allowed/sub/sib-b");
    let other_top = root.join("other-top");
    for path in [&locked, &sib_a, &sib_b, &other_top] {
        fs::create_dir_all(path).unwrap();
    }
    let mut guard = ModeGuard(Vec::new());
    guard.lock(&locked, 0o300);

    let sub_dir = root.join("allowed/sub");
    let mut watcher_ancestor = new_test_watcher(mpsc::channel().0);
    let mut swapped_ancestor = false;
    let mut submitted_ancestor = BTreeSet::new();
    let err_ancestor = register_tree_with(
        &root,
        root.clone(),
        &allow_under_allowed,
        &mut |path, mode| {
            submitted_ancestor.insert(path.to_path_buf());
            if path == root {
                return Err(
                    notify::Error::io(IoError::from(ErrorKind::PermissionDenied))
                        .add_path(locked.clone()),
                );
            }
            if !swapped_ancestor && path == other_top {
                swapped_ancestor = true;
                guard = ModeGuard(Vec::new());
                fs::set_permissions(&locked, Permissions::from_mode(0o700)).unwrap();
                fs::remove_dir_all(&sub_dir).unwrap();
                symlink(&outside, &sub_dir).unwrap();
            }
            watcher_ancestor.watch(path, mode)
        },
    )
    .unwrap_err();
    assert!(swapped_ancestor);
    assert!(
        matches!(err_ancestor, FilesError::SymlinkRejected { .. }),
        "{err_ancestor:?}"
    );
    assert!(!submitted_ancestor.contains(&sib_a));
    assert!(!submitted_ancestor.contains(&sib_b));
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

#[cfg(not(target_os = "linux"))]
fn assert_dirs_have_inotify_marks(_dirs: &[PathBuf]) {}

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum BurstMode {
    HealthyOnly,
    BesideDenial,
}

fn assert_burst_keeps_all_coverage(tag: &str, mode: BurstMode) {
    let dir = scratch(tag).unwrap();
    let root = dir.canonicalize().unwrap();
    let outside = scratch(&format!("{tag}-move")).unwrap();
    let healthy = root.join("allowed/healthy");
    fs::create_dir_all(&healthy).unwrap();
    let mut guard = ModeGuard(Vec::new());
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
fn tree_watcher_burst_over_256_dirs_and_move_in_before_drain_keeps_coverage() {
    assert_burst_keeps_all_coverage("watch-burst-healthy", BurstMode::HealthyOnly);
    assert_burst_keeps_all_coverage("watch-burst-beside-denial", BurstMode::BesideDenial);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DrainOrder {
    ChmodFirst,
    DrainFirst,
}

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
    let mut guard = ModeGuard(Vec::new());
    guard.lock(&locked, 0o400);
    while rx.try_recv().is_ok() {}
    let sibling_file = sibling.join("ok.bin");
    fs::write(&sibling_file, b"ok").unwrap();
    assert!(rx.into_iter().flatten().any(|p| p == sibling_file));
}

#[test]
fn tree_watcher_queued_arrival_then_chmod_keeps_sibling_coverage() {
    run_queued_arrival_chmod_case("watch-race-chmod-first", DrainOrder::ChmodFirst);
    run_queued_arrival_chmod_case("watch-race-drain-first", DrainOrder::DrainFirst);
}
