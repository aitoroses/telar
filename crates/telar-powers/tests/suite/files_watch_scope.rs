#![cfg(unix)]

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use std::collections::BTreeSet;
    use std::fs::{self, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Component, Path, PathBuf};
    #[cfg(target_os = "linux")]
    use std::thread;
    use telar_core::world::{GrantIssuer, PowerKind};
    #[cfg(target_os = "linux")]
    use telar_powers::files::WatchChange;
    use telar_powers::files::{FileWatcher, FilesError, FilesPower};
    use telar_scratch::scratch;

    struct ModeGuard(Vec<PathBuf>);

    impl ModeGuard {
        fn lock(&mut self, path: &Path, mode: u32) {
            fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
            self.0.push(path.to_path_buf());
        }

        fn restore(&mut self) {
            for path in self.0.drain(..).rev() {
                drop(fs::set_permissions(&path, Permissions::from_mode(0o700)));
            }
        }
    }

    impl Drop for ModeGuard {
        fn drop(&mut self) {
            self.restore();
        }
    }

    fn files_power_for(dir: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn is_under_allowed(rel: &Path) -> bool {
        let mut comps = rel.components();
        matches!(comps.next(), Some(Component::Normal(c)) if c == "allowed")
            && comps.next().is_some()
    }

    #[cfg(target_os = "linux")]
    fn parse_inotify_inodes(raw: &str, inodes: &mut BTreeSet<u64>) {
        inodes.extend(
            raw.lines()
                .filter(|line| line.starts_with("inotify "))
                .flat_map(str::split_whitespace)
                .filter_map(|token| token.strip_prefix("ino:"))
                .filter_map(|hex| u64::from_str_radix(hex, 16).ok()),
        );
    }

    #[cfg(target_os = "linux")]
    fn self_watched_inodes() -> BTreeSet<u64> {
        let mut inodes = BTreeSet::new();
        let Ok(entries) = fs::read_dir("/proc/self/fdinfo") else {
            return inodes;
        };
        for entry in entries.flatten() {
            if let Ok(raw) = fs::read_to_string(entry.path()) {
                parse_inotify_inodes(&raw, &mut inodes);
            }
        }
        inodes
    }

    fn assert_denial_mode(locked: &Path, inner: &Path, mode: u32) {
        if mode == 0o400 {
            assert!(fs::read_dir(locked).is_ok());
            assert_eq!(
                fs::symlink_metadata(inner).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        } else {
            assert_eq!(
                fs::read_dir(locked).unwrap_err().kind(),
                ErrorKind::PermissionDenied
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn dir_ino(path: &Path) -> u64 {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).unwrap().ino()
    }

    fn assert_restarted_watcher_covers_inner(
        seed: &FilesPower,
        files: &FilesPower,
        locked: &Path,
        inner: &Path,
    ) {
        let mut restarted = seed.watch("seed.txt").unwrap();
        restarted
            .add_tree_with_denied_policy(files, ".", is_under_allowed)
            .unwrap();
        #[cfg(target_os = "linux")]
        {
            let after = self_watched_inodes();
            assert!(after.contains(&dir_ino(locked)));
            assert!(after.contains(&dir_ino(inner)));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = locked;
        fs::write(inner.join("after-restart.bin"), b"grown").unwrap();
        assert!(restarted.recv().is_ok());
    }

    fn wait_for_write(watcher: &FileWatcher) {
        #[cfg(target_os = "linux")]
        assert!(matches!(
            watcher.recv().unwrap(),
            WatchChange::Dir | WatchChange::FileCloseWrite
        ));
        #[cfg(not(target_os = "linux"))]
        assert!(watcher.recv().is_ok());
    }

    #[cfg(target_os = "linux")]
    fn assert_same_watch_recovers_inner(
        scoped: &FileWatcher,
        locked_ino: u64,
        inner_ino: u64,
        inner: &Path,
    ) {
        while !self_watched_inodes().contains(&inner_ino) {
            thread::yield_now();
        }
        let recovered = self_watched_inodes();
        assert!(recovered.contains(&locked_ino));
        assert!(recovered.contains(&inner_ino));
        while scoped.try_recv().is_some() {}
        fs::write(inner.join("same-watch.bin"), b"same-watch").unwrap();
        wait_for_write(scoped);
    }

    fn assert_startup_denial_and_explicit_restart(tag: &str, mode: u32) {
        let dir = scratch(tag).unwrap();
        let seed_dir = scratch(&format!("{tag}-seed")).unwrap();
        fs::write(seed_dir.join("seed.txt"), "seed").unwrap();
        let locked = dir.join("allowed/locked");
        let inner = locked.join("inner");
        let sibling = dir.join("allowed/sibling");
        let other = dir.join("other/branch");
        for path in [&inner, &sibling, &other] {
            fs::create_dir_all(path).unwrap();
        }
        #[cfg(target_os = "linux")]
        let inodes = (
            dir_ino(&locked),
            dir_ino(&inner),
            dir_ino(&sibling),
            dir_ino(&other),
        );
        let (seed, files) = (files_power_for(&seed_dir), files_power_for(&dir));
        let mut guard = ModeGuard(Vec::new());
        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &inner, mode);
        if cfg!(target_os = "linux") && mode == 0o300 {
            let mut strict = seed.watch("seed.txt").unwrap();
            assert!(matches!(
                strict.add_tree(&files, "."),
                Err(FilesError::Io { .. })
            ));
        }
        let mut scoped = seed.watch("seed.txt").unwrap();
        scoped
            .add_tree_with_denied_policy(&files, ".", is_under_allowed)
            .unwrap();
        #[cfg(target_os = "linux")]
        {
            let before = self_watched_inodes();
            assert_eq!(before.contains(&inodes.0), mode == 0o400);
            assert!(!before.contains(&inodes.1));
            assert!(before.contains(&inodes.2));
            assert!(before.contains(&inodes.3));
        }
        for target in [sibling.join("wake.bin"), other.join("branch.bin")] {
            while scoped.try_recv().is_some() {}
            fs::write(target, b"ok").unwrap();
            wait_for_write(&scoped);
        }
        guard.restore();
        #[cfg(target_os = "linux")]
        assert_same_watch_recovers_inner(&scoped, inodes.0, inodes.1, &inner);
        drop(scoped);
        assert_restarted_watcher_covers_inner(&seed, &files, &locked, &inner);
    }

    #[test]
    fn denied_scope_tree_watcher_startup_0300_keeps_siblings_and_restart_watches_nested() {
        assert_startup_denial_and_explicit_restart("files-watch-0300", 0o300);
    }

    #[test]
    fn denied_scope_tree_watcher_startup_0400_keeps_siblings_and_restart_watches_nested() {
        assert_startup_denial_and_explicit_restart("files-watch-0400", 0o400);
    }

    #[test]
    fn denied_scope_tree_watcher_splits_multiple_denials_and_refuses_out_of_scope() {
        let dir = scratch("files-watch-multi-split").unwrap();
        let seed_dir = scratch("files-watch-multi-split-seed").unwrap();
        fs::write(seed_dir.join("seed.txt"), "seed").unwrap();
        let locked_a = dir.join("allowed/locked-a");
        let locked_b = dir.join("allowed/locked-b");
        let ok = dir.join("allowed/ok");
        let other_ok = dir.join("other/ok");
        let forbidden = dir.join("other/forbidden");
        for path in [&locked_a, &locked_b, &ok, &other_ok, &forbidden] {
            fs::create_dir_all(path).unwrap();
        }
        let seed = files_power_for(&seed_dir);
        let files = files_power_for(&dir);
        let mut guard = ModeGuard(Vec::new());
        guard.lock(&locked_a, 0o300);
        guard.lock(&locked_b, 0o300);

        let mut scoped = seed.watch("seed.txt").unwrap();
        scoped
            .add_tree_with_denied_policy(&files, ".", is_under_allowed)
            .unwrap();
        for target in [ok.join("a.bin"), other_ok.join("b.bin")] {
            while scoped.try_recv().is_some() {}
            fs::write(target, b"ok").unwrap();
            wait_for_write(&scoped);
        }
        drop(scoped);

        #[cfg(target_os = "linux")]
        {
            guard.lock(&forbidden, 0o300);
            assert!(matches!(
                seed.watch("seed.txt").unwrap().add_tree_with_denied_policy(
                    &files,
                    ".",
                    is_under_allowed
                ),
                Err(FilesError::Io { .. })
            ));
            guard.restore();

            guard.lock(&dir.join("allowed"), 0o300);
            assert!(matches!(
                seed.watch("seed.txt").unwrap().add_tree_with_denied_policy(
                    &files,
                    ".",
                    is_under_allowed
                ),
                Err(FilesError::Io { .. })
            ));
        }
        #[cfg(not(target_os = "linux"))]
        drop(forbidden);
    }

    #[test]
    fn denied_scope_tree_watcher_burst_over_256_dirs_keeps_coverage() {
        let dir = scratch("files-watch-burst-256").unwrap();
        let seed_dir = scratch("files-watch-burst-256-seed").unwrap();
        fs::write(seed_dir.join("seed.txt"), "seed").unwrap();
        let healthy = dir.join("healthy");
        fs::create_dir_all(&healthy).unwrap();
        let seed = files_power_for(&seed_dir);
        let files = files_power_for(&dir);
        let mut watcher = seed.watch("seed.txt").unwrap();
        watcher
            .add_tree_with_denied_policy(&files, ".", is_under_allowed)
            .unwrap();
        let mut last = PathBuf::new();
        for i in 0..260 {
            let sub = healthy.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            last = sub;
        }
        #[cfg(target_os = "linux")]
        {
            let last_ino = dir_ino(&last);
            while !self_watched_inodes().contains(&last_ino) {
                thread::yield_now();
            }
        }
        let _ = watcher.recv().unwrap();
        while watcher.try_recv().is_some() {}
        fs::write(last.join("probe.bin"), b"ok").unwrap();
        wait_for_write(&watcher);
    }

    #[test]
    fn denied_scope_tree_watcher_queued_arrival_then_chmod_never_errors() {
        let dir = scratch("files-watch-queued-chmod").unwrap();
        let seed_dir = scratch("files-watch-queued-chmod-seed").unwrap();
        fs::write(seed_dir.join("seed.txt"), "seed").unwrap();
        let locked = dir.join("allowed/locked");
        fs::create_dir_all(&locked).unwrap();
        let seed = files_power_for(&seed_dir);
        let files = files_power_for(&dir);
        let mut watcher = seed.watch("seed.txt").unwrap();
        watcher
            .add_tree_with_denied_policy(&files, ".", is_under_allowed)
            .unwrap();
        fs::create_dir(locked.join("new")).unwrap();
        while watcher.try_recv().is_none() {}
        let mut guard = ModeGuard(Vec::new());
        guard.lock(&locked, 0o400);
        fs::write(dir.join("ping.txt"), "wake").unwrap();
        assert!(watcher.recv().is_ok());
    }
}
