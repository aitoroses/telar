#![cfg(unix)]

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use std::collections::BTreeSet;
    use std::fs::{self, Permissions};
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Component, Path, PathBuf};
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::{FilesError, FilesPower, WatchChange};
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

    fn assert_nested_recovery(tag: &str, mode: u32) {
        let dir = scratch(tag).unwrap();
        let seed_dir = scratch(&format!("{tag}-seed")).unwrap();
        fs::write(seed_dir.join("seed.txt"), "seed").unwrap();
        let locked = dir.join("allowed/locked");
        let inner = locked.join("inner");
        fs::create_dir_all(&inner).unwrap();
        fs::create_dir_all(dir.join("allowed/sibling")).unwrap();
        #[cfg(target_os = "linux")]
        let (locked_ino, inner_ino) = (dir_ino(&locked), dir_ino(&inner));

        let seed = files_power_for(&seed_dir);
        let files = files_power_for(&dir);
        let mut guard = ModeGuard(Vec::new());
        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &inner, mode);

        let mut strict = seed.watch("seed.txt").unwrap();
        assert!(matches!(
            strict.add_tree(&files, "."),
            Err(FilesError::Io { .. })
        ));

        let mut scoped = seed.watch("seed.txt").unwrap();
        scoped
            .add_tree_with_denied_policy(&files, ".", is_under_allowed)
            .unwrap();
        #[cfg(target_os = "linux")]
        {
            let before = self_watched_inodes();
            assert_eq!(before.contains(&locked_ino), mode == 0o400);
            assert!(!before.contains(&inner_ino));
        }
        fs::write(dir.join("allowed/sibling/wake.bin"), b"ok").unwrap();
        while scoped.recv().unwrap() != WatchChange::FileCloseWrite {}
        while scoped.try_recv().is_some() {}

        guard.restore();
        assert_eq!(scoped.recv().unwrap(), WatchChange::Dir);
        while scoped.try_recv().is_some() {}
        #[cfg(target_os = "linux")]
        {
            let after = self_watched_inodes();
            assert!(after.contains(&locked_ino));
            assert!(after.contains(&inner_ino));
        }
        fs::write(inner.join("after-restore.bin"), b"grown").unwrap();
        assert!(scoped.recv().is_ok());
    }

    #[test]
    fn denied_scope_tree_watcher_recovers_0300_nested_descendant() {
        assert_nested_recovery("files-watch-0300", 0o300);
    }

    #[test]
    fn denied_scope_tree_watcher_recovers_0400_non_searchable_nested_descendant() {
        assert_nested_recovery("files-watch-0400", 0o400);
    }

    #[test]
    fn denied_scope_tree_watcher_refuses_out_of_scope_0400_search_denial() {
        let dir = scratch("files-watch-out-0400").unwrap();
        let seed_dir = scratch("files-watch-out-0400-seed").unwrap();
        fs::write(seed_dir.join("seed.txt"), "seed").unwrap();
        fs::create_dir_all(dir.join("allowed/locked")).unwrap();
        fs::create_dir_all(dir.join("other/inner")).unwrap();

        let seed = files_power_for(&seed_dir);
        let files = files_power_for(&dir);
        let mut guard = ModeGuard(Vec::new());

        guard.lock(&dir.join("allowed"), 0o400);
        assert!(matches!(
            seed.watch("seed.txt").unwrap().add_tree_with_denied_policy(
                &files,
                ".",
                is_under_allowed
            ),
            Err(FilesError::Io { .. })
        ));
        guard.restore();

        guard.lock(&dir.join("other"), 0o400);
        assert!(matches!(
            seed.watch("seed.txt").unwrap().add_tree_with_denied_policy(
                &files,
                ".",
                is_under_allowed
            ),
            Err(FilesError::Io { .. })
        ));
    }
}
