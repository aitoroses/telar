#[cfg(test)]
mod tests {
    use super::super::super::FilesError;
    use super::super::is_ignored_access;
    use super::super::non_linux::{ScopedRoot, register_tree_with, scoped_denied_path};
    use notify::{Config, Event, RecommendedWatcher, Watcher};
    use std::collections::BTreeSet;
    use std::fs::{self, Permissions};
    use std::io::{Error as IoError, ErrorKind};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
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

    #[test]
    fn non_linux_scoped_denied_path_accepts_only_single_contained_typed_permission_denial() {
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
        assert_eq!(
            scoped_denied_path(
                &notify::Error::new(notify::ErrorKind::MaxFilesWatch).add_path(ok),
                scope,
                &allow
            ),
            None
        );
    }

    fn other_sibling(path: &Path, sib_a: &Path, sib_b: &Path) -> PathBuf {
        if path == sib_a {
            sib_b.to_path_buf()
        } else {
            sib_a.to_path_buf()
        }
    }

    #[test]
    fn non_linux_queued_sibling_swapped_for_symlink_before_registration_is_rejected() {
        let dir = scratch("watch-swap-symlink-nonlinux").unwrap();
        let root = dir.canonicalize().unwrap();
        let outside = scratch("watch-swap-symlink-nonlinux-out").unwrap();
        fs::write(outside.join("secret.txt"), "secret").unwrap();
        let locked = root.join("allowed/locked");
        let sib_a = root.join("allowed/sib-a");
        let sib_b = root.join("allowed/sib-b");
        for path in [&locked, &sib_a, &sib_b] {
            fs::create_dir_all(path).unwrap();
        }
        let mut guard = ModeGuard(Vec::new());
        guard.lock(&locked, 0o300);

        let mut watcher = new_test_watcher(mpsc::channel().0);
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
                    swapped_target = other_sibling(path, &sib_a, &sib_b);
                    fs::remove_dir_all(&swapped_target).unwrap();
                    symlink(&outside, &swapped_target).unwrap();
                }
                watcher.watch(path, mode)
            },
        )
        .unwrap_err();
        assert!(matches!(err, FilesError::SymlinkRejected { .. }), "{err:?}");
        assert!(!submitted.contains(&swapped_target));
    }
}
