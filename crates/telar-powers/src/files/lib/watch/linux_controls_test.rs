#[cfg(test)]
mod tests {
    use super::super::super::cursor::{CursorOp, DenialContext, classify_denial};
    use super::super::linux_test::tests::{
        ModeGuard, allow_under_allowed, dir_dev_ino, drain_engine, real_engine, watched_identities,
    };
    use core::slice;
    use std::collections::BTreeSet;
    use std::ffi::OsStr;
    use std::fs;
    use std::io::ErrorKind;
    use std::path::{Path, PathBuf};
    use telar_scratch::scratch;

    fn assert_all_marked(
        watched: &BTreeSet<(u64, u64)>,
        required: &[PathBuf],
    ) -> Result<(), String> {
        for path in required {
            let id = dir_dev_ino(path);
            if !watched.contains(&id) {
                return Err(format!("missing mark for {}", path.display()));
            }
        }
        Ok(())
    }

    fn verify_fixture_denial(locked: &Path, nested: &Path, mode: u32) -> Result<(), String> {
        if !locked.is_dir() {
            return Err(String::from("missing fixture locked dir"));
        }
        if mode == 0o400 {
            if fs::read_dir(locked).is_err() {
                return Err(String::from("0400 dir unexpectedly unreadable"));
            }
            match fs::symlink_metadata(nested) {
                Err(err) if err.kind() == ErrorKind::PermissionDenied => Ok(()),
                other => Err(format!("expected 0400 PermissionDenied, got {other:?}")),
            }
        } else {
            match fs::read_dir(locked) {
                Err(err) if err.kind() == ErrorKind::PermissionDenied => Ok(()),
                other => Err(format!("expected 0300 PermissionDenied, got {other:?}")),
            }
        }
    }

    #[test]
    fn control_queue_truncation_after_256_is_detected() {
        let dir = scratch("ctl-trunc-256").unwrap();
        let root = dir.canonicalize().unwrap();
        let burst = root.join("allowed/burst");
        fs::create_dir_all(&burst).unwrap();
        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();

        let mut dirs = Vec::with_capacity(300);
        for i in 1..=300 {
            let sub = burst.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            dirs.push(sub);
        }
        drain_engine(&mut engine);

        let full_watched = watched_identities(&engine);
        assert!(assert_all_marked(&full_watched, &dirs).is_ok());

        let mut truncated = full_watched;
        for dropped in dirs.iter().skip(256) {
            truncated.remove(&dir_dev_ino(dropped));
        }
        let err = assert_all_marked(&truncated, &dirs).unwrap_err();
        assert!(err.contains("d257"), "{err}");
    }

    #[test]
    fn control_erased_typed_denial_is_detected() {
        let rel = Path::new("allowed");
        let name = OsStr::new("locked");
        let typed = classify_denial(
            &DenialContext {
                op: CursorOp::OpenDir,
                parent_rel: rel,
                component: Some(name),
                kind: ErrorKind::PermissionDenied,
            },
            || true,
            &allow_under_allowed,
        );
        assert!(typed.is_some());

        let erased = classify_denial(
            &DenialContext {
                op: CursorOp::OpenDir,
                parent_rel: rel,
                component: Some(name),
                kind: ErrorKind::Other,
            },
            || true,
            &allow_under_allowed,
        );
        assert!(erased.is_none());

        let unsearchable_parent = classify_denial(
            &DenialContext {
                op: CursorOp::EntryMetadata,
                parent_rel: rel,
                component: Some(name),
                kind: ErrorKind::PermissionDenied,
            },
            || false,
            &allow_under_allowed,
        );
        assert!(unsearchable_parent.is_none());
    }

    #[test]
    fn control_no_descent_below_0400_mark_is_detected() {
        let dir = scratch("ctl-0400-descent").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let nested = locked.join("nested");
        let deeper = nested.join("deeper");
        fs::create_dir_all(&deeper).unwrap();
        let locked_id = dir_dev_ino(&locked);
        let nested_id = dir_dev_ino(&nested);
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        verify_fixture_denial(&locked, &nested, 0o400).unwrap();

        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        let before = watched_identities(&engine);
        assert!(before.contains(&locked_id));
        assert!(!before.contains(&nested_id));

        guard.restore();
        let required = vec![locked, nested, deeper];
        let stale_fault_err = assert_all_marked(&before, &required).unwrap_err();
        assert!(stale_fault_err.contains("nested"), "{stale_fault_err}");

        drain_engine(&mut engine);
        let after = watched_identities(&engine);
        assert!(assert_all_marked(&after, &required).is_ok());
    }

    #[test]
    fn control_omitted_d300_mark_is_detected() {
        let dir = scratch("ctl-omit-d300").unwrap();
        let root = dir.canonicalize().unwrap();
        let burst = root.join("ordinary/burst");
        fs::create_dir_all(&burst).unwrap();
        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();

        let mut dirs = Vec::with_capacity(300);
        for i in 1..=300 {
            let sub = burst.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            dirs.push(sub);
        }
        drain_engine(&mut engine);

        let full = watched_identities(&engine);
        assert!(assert_all_marked(&full, &dirs).is_ok());

        let mut omitted = full;
        omitted.remove(&dir_dev_ino(&burst.join("d300")));
        let err = assert_all_marked(&omitted, &dirs).unwrap_err();
        assert!(err.contains("d300"), "{err}");
    }

    #[test]
    fn control_late_unrelated_event_cannot_satisfy_causal_oracle() {
        let dir = scratch("ctl-late-unrelated").unwrap();
        let root = dir.canonicalize().unwrap();
        let locked = root.join("allowed/locked");
        let deeper = locked.join("nested/deeper");
        let sibling = root.join("allowed/sibling");
        fs::create_dir_all(&deeper).unwrap();
        fs::create_dir_all(&sibling).unwrap();

        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);
        verify_fixture_denial(&locked, &deeper, 0o300).unwrap();

        let (mut engine, _rx, _sticky) = real_engine(&root);
        engine.initialize().unwrap();
        guard.restore();

        let before_reconcile = watched_identities(&engine);
        let sibling_id = dir_dev_ino(&sibling);
        let deeper_id = dir_dev_ino(&deeper);
        assert!(before_reconcile.contains(&sibling_id));
        assert!(!before_reconcile.contains(&deeper_id));
        assert!(assert_all_marked(&before_reconcile, slice::from_ref(&deeper)).is_err());

        drain_engine(&mut engine);
        let after_reconcile = watched_identities(&engine);
        assert!(assert_all_marked(&after_reconcile, slice::from_ref(&deeper)).is_ok());
    }

    #[test]
    fn control_missing_fixture_and_ineffective_denial_are_detected() {
        let dir = scratch("ctl-missing-fixture").unwrap();
        let missing = dir.join("does-not-exist");
        let nested = missing.join("nested");
        assert!(verify_fixture_denial(&missing, &nested, 0o300).is_err());

        let open = dir.join("open");
        let open_nested = open.join("nested");
        fs::create_dir_all(&open_nested).unwrap();
        assert!(verify_fixture_denial(&open, &open_nested, 0o300).is_err());
        assert!(verify_fixture_denial(&open, &open_nested, 0o400).is_err());

        let mut guard = ModeGuard::new();
        guard.lock(&open, 0o300);
        assert!(verify_fixture_denial(&open, &open_nested, 0o300).is_ok());
        guard.restore();
        guard.lock(&open, 0o400);
        assert!(verify_fixture_denial(&open, &open_nested, 0o400).is_ok());
    }
}
