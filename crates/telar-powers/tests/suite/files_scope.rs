#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use telar_core::world::{Clock, GrantIssuer, PowerKind};
    use telar_powers::clock::ClockPower;
    use telar_powers::files::{FilesError, FilesPower, GrantedSqlite};
    use telar_scratch::scratch;

    fn files_power_for(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    #[test]
    fn files_power_reads_inside_root_and_rejects_escapes_and_symlinks() {
        let dir = scratch("files-scope").unwrap();
        let outside = scratch("files-outside").unwrap();
        fs::write(dir.join("hello.txt"), "ok").unwrap();
        fs::write(outside.join("secret.txt"), "nope").unwrap();
        symlink(outside.join("secret.txt"), dir.join("link.txt")).unwrap();

        let power = files_power_for(&dir);
        assert_eq!(power.read_to_string("hello.txt").unwrap(), "ok");
        assert_eq!(power.read_bytes("hello.txt").unwrap(), b"ok");
        assert!(matches!(
            power.read_bytes("missing.txt").unwrap_err(),
            FilesError::NotFound { .. }
        ));
        assert!(matches!(
            power.read_to_string("../secret.txt").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(matches!(
            power
                .read_to_string(outside.join("secret.txt").to_str().unwrap())
                .unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(matches!(
            power.read_to_string("link.txt").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
    }

    #[test]
    fn remove_file_jailed_to_root_and_rejects_symlinks_and_escapes() {
        let dir = scratch("files-remove").unwrap();
        let outside = scratch("files-remove-outside").unwrap();
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("sub/a.txt"), "hi").unwrap();
        fs::write(outside.join("secret.txt"), "keep").unwrap();
        symlink(outside.join("secret.txt"), dir.join("link.txt")).unwrap();
        symlink(outside.join("missing.txt"), dir.join("dangling.txt")).unwrap();
        symlink(&outside, dir.join("dirlink")).unwrap();

        let power = files_power_for(&dir);
        assert!(power.remove_file("sub/a.txt").unwrap());
        assert!(!power.remove_file("sub/a.txt").unwrap());
        assert!(!power.remove_file("no-such-dir/a.txt").unwrap());
        for bad in [
            "../secret.txt",
            outside.join("secret.txt").to_str().unwrap(),
        ] {
            assert!(matches!(
                power.remove_file(bad).unwrap_err(),
                FilesError::PathEscape { .. }
            ));
        }
        for sym in ["link.txt", "dangling.txt", "dirlink/secret.txt"] {
            assert!(matches!(
                power.remove_file(sym).unwrap_err(),
                FilesError::SymlinkRejected { .. }
            ));
        }
        assert!(outside.join("secret.txt").exists());
        assert!(fs::symlink_metadata(dir.join("link.txt")).is_ok());

        let uncreated = dir.join("fresh-root");
        let fresh = files_power_for(&uncreated);
        assert!(matches!(
            fresh.read_to_string("x.txt").unwrap_err(),
            FilesError::NotFound { .. }
        ));
        assert!(matches!(
            fresh.read_to_string("../x.txt").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(!fresh.remove_file("x.txt").unwrap());
        assert!(matches!(
            fresh.remove_file("../x.txt").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
    }

    #[test]
    fn rename_dir_moves_inside_root_and_refuses_escapes_symlinks_and_existing_targets() {
        let dir = scratch("files-rename-dir").unwrap();
        let outside = scratch("files-rename-dir-outside").unwrap();
        fs::create_dir_all(dir.join("a")).unwrap();
        fs::write(dir.join("a/host.json"), "{}").unwrap();
        fs::create_dir_all(dir.join("taken")).unwrap();
        fs::write(dir.join("file.txt"), "x").unwrap();
        symlink(&outside, dir.join("dirlink")).unwrap();

        let power = files_power_for(&dir);
        power.rename_dir("a", "_archive/a-1").unwrap();
        assert!(!dir.join("a").exists());
        assert_eq!(
            fs::read_to_string(dir.join("_archive/a-1/host.json")).unwrap(),
            "{}"
        );
        assert!(matches!(
            power.rename_dir("a", "_archive/a-2").unwrap_err(),
            FilesError::NotFound { .. }
        ));
        let taken = power.rename_dir("_archive/a-1", "taken").unwrap_err();
        assert!(matches!(&taken, FilesError::Io { message } if message.contains("already exists")));
        assert!(dir.join("_archive/a-1/host.json").exists());
        for (from, to) in [("_archive/a-1", "../moved"), ("../x", "y")] {
            assert!(matches!(
                power.rename_dir(from, to).unwrap_err(),
                FilesError::PathEscape { .. }
            ));
        }
        for (from, to) in [("dirlink", "moved"), ("_archive/a-1", "dirlink/moved")] {
            assert!(matches!(
                power.rename_dir(from, to).unwrap_err(),
                FilesError::SymlinkRejected { .. }
            ));
        }
        assert!(matches!(
            power.rename_dir("file.txt", "moved").unwrap_err(),
            FilesError::Io { .. }
        ));
        assert!(dir.join("_archive/a-1/host.json").exists());
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
    }

    #[test]
    fn path_identities_hold_every_directory_the_walk_passes_through() {
        let dir = scratch("files-identities").unwrap();
        let outside = scratch("files-identities-outside").unwrap();
        fs::create_dir_all(dir.join("home/inner")).unwrap();
        fs::create_dir_all(outside.join("elsewhere")).unwrap();
        fs::create_dir_all(outside.join("sibling")).unwrap();
        symlink(dir.join("home/inner"), outside.join("into-home")).unwrap();
        symlink(outside.join("into-home"), outside.join("chain")).unwrap();
        let home = files_power_for(&dir).entry_identity("home").unwrap();
        let through = |path: &Path, rel: &str| {
            files_power_for(path)
                .path_identities(rel)
                .unwrap()
                .contains(&home)
        };
        assert!(through(&dir, "home/inner"));
        assert!(through(&dir.join("home"), ""));
        assert!(through(&dir, "home/inner/missing/tail"));
        assert!(through(&outside.join("into-home/deeper"), ""));
        assert!(through(&outside.join("chain/deeper"), ""));
        assert!(through(&dir.join("home/../outside-of-home"), ""));
        assert!(!through(&outside.join("elsewhere"), ""));
        assert!(!through(&outside.join("elsewhere/../sibling"), ""));
        assert!(!through(&dir, "missing/home"));
    }

    #[test]
    fn entry_identity_refuses_a_symlink_a_file_and_a_missing_entry() {
        let dir = scratch("files-entry-identity").unwrap();
        let outside = scratch("files-entry-identity-outside").unwrap();
        fs::write(dir.join("file.txt"), "x").unwrap();
        symlink(&outside, dir.join("link")).unwrap();
        let power = files_power_for(&dir);
        assert!(matches!(
            power.entry_identity("link").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(matches!(
            power.entry_identity("file.txt").unwrap_err(),
            FilesError::Io { .. }
        ));
        assert!(matches!(
            power.entry_identity("missing").unwrap_err(),
            FilesError::NotFound { .. }
        ));
        assert!(matches!(
            files_power_for(&dir.join("absent-root"))
                .entry_identity("a")
                .unwrap_err(),
            FilesError::NotFound { .. }
        ));
    }

    #[test]
    fn symlinked_root_leaf_and_subroot_ancestors_are_rejected_on_read_write_and_remove() {
        let dir = scratch("files-sym-root").unwrap();
        let outside = scratch("files-sym-root-out").unwrap();
        fs::write(outside.join("secret.txt"), "keep").unwrap();

        let sym_root = dir.join("sym-root");
        symlink(&outside, &sym_root).unwrap();
        let sym_power = files_power_for(&sym_root);
        for err in [
            sym_power.read_to_string("secret.txt").unwrap_err(),
            sym_power.ensure_root().unwrap_err(),
            sym_power.replace_string("new.txt", "no").unwrap_err(),
            sym_power.remove_file("secret.txt").unwrap_err(),
            sym_power.resolve_subroot("child").unwrap_err(),
            sym_power.ensure_subroot("child").unwrap_err(),
        ] {
            assert!(matches!(err, FilesError::SymlinkRejected { .. }), "{err:?}");
        }
        assert!(outside.join("secret.txt").exists());
        assert!(!outside.join("new.txt").exists());

        let base = dir.join("roots");
        fs::create_dir_all(&base).unwrap();
        symlink(&outside, base.join("a")).unwrap();
        let base_power = files_power_for(&base);
        for err in [
            base_power.resolve_subroot("a/b").unwrap_err(),
            base_power.ensure_subroot("a/b").unwrap_err(),
        ] {
            assert!(matches!(err, FilesError::SymlinkRejected { .. }), "{err:?}");
        }
        assert!(!outside.join("b").exists());
    }

    #[test]
    fn open_sqlite_creates_wal_inside_root_blocks_symlinks_and_blocks_attach() {
        let dir = scratch("sqlite-scope").unwrap();
        let outside = scratch("sqlite-outside").unwrap();
        let power = files_power_for(&dir);

        let db = power.open_sqlite("nested/trail.sqlite").unwrap();
        db.execute_batch("CREATE TABLE t (x INTEGER) STRICT; INSERT INTO t VALUES (1);")
            .unwrap();
        assert!(dir.join("nested/trail.sqlite").exists());

        let attach_sql = format!(
            "ATTACH DATABASE '{}' AS ext;",
            outside.join("ext.sqlite").display()
        );
        assert!(db.execute_batch(&attach_sql).is_err());

        assert!(matches!(
            power.open_sqlite("../escape.sqlite").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(matches!(
            power
                .open_sqlite(outside.join("abs.sqlite").to_str().unwrap())
                .unwrap_err(),
            FilesError::PathEscape { .. }
        ));

        symlink(outside.join("target.sqlite"), dir.join("sym.sqlite")).unwrap();
        assert!(matches!(
            power.open_sqlite("sym.sqlite").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));

        symlink(outside.join("target.wal"), dir.join("wal-sym.sqlite-wal")).unwrap();
        assert!(matches!(
            power.open_sqlite("wal-sym.sqlite").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
    }

    #[test]
    fn f2_open_existing_sqlite_rejects_missing_file_without_creating_it() {
        let dir = scratch("files-existing").unwrap();
        let files = files_power_for(&dir);
        let err = files.open_existing_sqlite("missing.sqlite").unwrap_err();
        assert!(matches!(err, FilesError::NotFound { .. }));
        assert!(!dir.join("missing.sqlite").exists());

        let mem = GrantedSqlite::open_in_memory().unwrap();
        let attach_err = mem
            .execute_batch("ATTACH DATABASE ':memory:' AS other;")
            .unwrap_err();
        assert!(matches!(attach_err, FilesError::Sqlite { .. }));
    }

    #[test]
    fn clock_power_reads_utc_epoch_ms_through_grant() {
        let grant = GrantIssuer::new(vec![PowerKind::Clock])
            .issue(PowerKind::Clock)
            .unwrap();
        let power = ClockPower::from_grant(grant).unwrap();
        assert!(power.now_utc_ms().as_i64() > 1_700_000_000_000);
    }

    #[test]
    fn list_subdirs_returns_sorted_real_directories_and_skips_files_and_symlinks() {
        let dir = scratch("files-list-subdirs").unwrap();
        let outside = scratch("files-list-subdirs-outside").unwrap();
        fs::create_dir_all(dir.join("beta")).unwrap();
        fs::create_dir_all(dir.join("alpha")).unwrap();
        fs::write(dir.join("context.json"), "{}\n").unwrap();
        #[cfg(unix)]
        symlink(outside.as_ref(), dir.join("linked")).unwrap();

        let files = files_power_for(&dir);
        assert_eq!(
            files.list_subdirs(".").unwrap(),
            vec![String::from("alpha"), String::from("beta")]
        );
        let missing_root = dir.join("absent");
        assert_eq!(
            files_power_for(&missing_root).list_subdirs(".").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn append_string_creates_and_appends_under_root() {
        let dir = scratch("files-append").unwrap();
        let files = files_power_for(&dir);
        files.append_string("host.log", "line1\n").unwrap();
        files.append_string("host.log", "line2\n").unwrap();
        assert_eq!(files.read_to_string("host.log").unwrap(), "line1\nline2\n");
    }

    #[test]
    fn remove_dir_all_removes_nested_trees_and_handles_missing_and_files() {
        let dir = scratch("files-remove-dir-nested").unwrap();
        fs::create_dir_all(dir.join("seat-1/a/b")).unwrap();
        fs::write(dir.join("seat-1/a/b/file.txt"), "data").unwrap();
        fs::write(dir.join("seat-1/top.txt"), "top").unwrap();
        fs::create_dir_all(dir.join("seat-2")).unwrap();
        fs::write(dir.join("seat-2/keep.txt"), "keep").unwrap();
        fs::write(dir.join("plain.txt"), "not a dir").unwrap();

        let power = files_power_for(&dir);
        assert!(power.remove_dir_all("seat-1").unwrap());
        assert!(!dir.join("seat-1").exists());
        assert!(!power.remove_dir_all("seat-1").unwrap());
        assert!(!power.remove_dir_all("no-such-dir/child").unwrap());
        assert!(dir.join("seat-2/keep.txt").exists());
        assert!(matches!(
            power.remove_dir_all("plain.txt").unwrap_err(),
            FilesError::Io { .. }
        ));
        assert!(dir.join("plain.txt").exists());

        let uncreated = dir.join("absent-root");
        let fresh = files_power_for(&uncreated);
        assert!(!fresh.remove_dir_all("seat-1").unwrap());
    }

    #[test]
    fn remove_dir_all_refuses_root_deletion_and_path_escapes() {
        let dir = scratch("files-remove-dir-root").unwrap();
        let outside = scratch("files-remove-dir-root-out").unwrap();
        fs::create_dir_all(dir.join("keep")).unwrap();
        fs::write(dir.join("keep/a.txt"), "stay").unwrap();
        fs::write(outside.join("secret.txt"), "keep").unwrap();

        let power = files_power_for(&dir);
        for bad in [
            "",
            ".",
            "./",
            "./.",
            "..",
            "../outside",
            "keep/../../outside",
            outside.to_str().unwrap(),
        ] {
            assert!(
                matches!(
                    power.remove_dir_all(bad).unwrap_err(),
                    FilesError::PathEscape { .. }
                ),
                "{bad}"
            );
        }
        assert!(dir.join("keep/a.txt").exists());
        assert!(outside.join("secret.txt").exists());

        let sym_root = dir.join("sym-root");
        symlink(&outside, &sym_root).unwrap();
        let sym_power = files_power_for(&sym_root);
        assert!(matches!(
            sym_power.remove_dir_all("sub").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(outside.join("secret.txt").exists());
    }

    #[test]
    fn remove_dir_all_unlinks_inner_symlinks_without_traversing_outside_targets() {
        let dir = scratch("files-remove-dir-sym").unwrap();
        let outside = scratch("files-remove-dir-sym-out").unwrap();
        fs::create_dir_all(outside.join("nested")).unwrap();
        fs::write(outside.join("secret.txt"), "keep").unwrap();
        fs::write(outside.join("nested/deep.txt"), "deep").unwrap();

        fs::create_dir_all(dir.join("seat/sub")).unwrap();
        fs::write(dir.join("seat/sub/local.txt"), "bye").unwrap();
        symlink(&outside, dir.join("seat/out-dir-link")).unwrap();
        symlink(
            outside.join("secret.txt"),
            dir.join("seat/sub/out-file-link"),
        )
        .unwrap();
        symlink(outside.join("missing"), dir.join("seat/dangling-link")).unwrap();
        symlink(&outside, dir.join("top-link")).unwrap();

        let power = files_power_for(&dir);
        assert!(matches!(
            power.remove_dir_all("top-link").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(matches!(
            power.remove_dir_all("top-link/nested").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(power.remove_dir_all("seat").unwrap());
        assert!(!dir.join("seat").exists());
        assert!(outside.join("secret.txt").exists());
        assert!(outside.join("nested/deep.txt").exists());
        assert!(fs::symlink_metadata(dir.join("top-link")).is_ok());
    }
}
