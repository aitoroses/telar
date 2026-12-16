#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use telar_core::world::{Clock, GrantIssuer, PowerKind};
    use telar_powers::clock::ClockPower;
    use telar_powers::files::{DirSize, EntryKind, FilesError, FilesPower, GrantedSqlite};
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
        let home = files_power_for(&dir)
            .entry_identity("home", EntryKind::Directory)
            .unwrap();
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
            power
                .entry_identity("link", EntryKind::Directory)
                .unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(matches!(
            power
                .entry_identity("file.txt", EntryKind::Directory)
                .unwrap_err(),
            FilesError::Io { .. }
        ));
        assert!(matches!(
            power
                .entry_identity("missing", EntryKind::Directory)
                .unwrap_err(),
            FilesError::NotFound { .. }
        ));
        let file = power.entry_identity("file.txt", EntryKind::RegularFile);
        assert_eq!(file, power.file_identity("file.txt"));
        assert!(matches!(
            power
                .entry_identity("link", EntryKind::RegularFile)
                .unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        fs::create_dir(dir.join("sub")).unwrap();
        assert!(matches!(
            power
                .entry_identity("sub", EntryKind::RegularFile)
                .unwrap_err(),
            FilesError::Io { .. }
        ));
        assert!(matches!(
            files_power_for(&dir.join("absent-root"))
                .entry_identity("a", EntryKind::Directory)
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
    fn open_existing_sqlite_creates_no_wal_or_shm_sidecars_on_closed_db() {
        let dir = scratch("files-ro-no-wal").unwrap();
        let files = files_power_for(&dir);
        let rw = files.open_sqlite("trail.sqlite").unwrap();
        rw.execute_batch("CREATE TABLE items (n INTEGER); INSERT INTO items VALUES (42);")
            .unwrap();
        drop(rw);
        assert!(!dir.join("trail.sqlite-wal").exists());
        assert!(!dir.join("trail.sqlite-shm").exists());

        let ro = files.open_existing_sqlite_snapshot("trail.sqlite").unwrap();
        let rows: Vec<i64> = ro
            .query_rows("SELECT n FROM items", &[], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, vec![42]);
        drop(ro);
        assert!(!dir.join("trail.sqlite-wal").exists());
        assert!(!dir.join("trail.sqlite-shm").exists());
    }

    #[test]
    fn open_existing_sqlite_snapshot_reads_empty_orphaned_wal_without_creating_shm() {
        let dir = scratch("files-ro-orphan-empty-wal").unwrap();
        let files = files_power_for(&dir);
        let rw = files.open_sqlite("trail.sqlite").unwrap();
        rw.execute_batch("CREATE TABLE items (n INTEGER); INSERT INTO items VALUES (42);")
            .unwrap();
        drop(rw);

        fs::write(dir.join("trail.sqlite-wal"), b"").unwrap();
        assert!(!dir.join("trail.sqlite-shm").exists());
        let ro = files.open_existing_sqlite_snapshot("trail.sqlite").unwrap();
        let rows: Vec<i64> = ro
            .query_rows("SELECT n FROM items ORDER BY n", &[], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, vec![42]);
        drop(ro);
        assert!(!dir.join("trail.sqlite-shm").exists());
        assert_eq!(fs::read(dir.join("trail.sqlite-wal")).unwrap(), b"");
    }

    #[test]
    fn open_existing_sqlite_snapshot_reads_committed_orphaned_wal_without_creating_shm() {
        let live = scratch("files-ro-orphan-committed-live").unwrap();
        let live_files = files_power_for(&live);
        let rw = live_files.open_sqlite("trail.sqlite").unwrap();
        rw.execute_batch(
            "CREATE TABLE items (n INTEGER);
             INSERT INTO items VALUES (42);
             PRAGMA wal_checkpoint(TRUNCATE);
             PRAGMA wal_autocheckpoint = 0;
             INSERT INTO items VALUES (99);",
        )
        .unwrap();
        let wal_bytes = fs::read(live.join("trail.sqlite-wal")).unwrap();
        let db_bytes = fs::read(live.join("trail.sqlite")).unwrap();
        assert_ne!(wal_bytes.len(), 0);
        drop(rw);

        let orphan = scratch("files-ro-orphan-committed").unwrap();
        fs::write(orphan.join("trail.sqlite"), &db_bytes).unwrap();
        fs::write(orphan.join("trail.sqlite-wal"), &wal_bytes).unwrap();
        assert!(!orphan.join("trail.sqlite-shm").exists());

        let orphan_files = files_power_for(&orphan);
        let ro = orphan_files
            .open_existing_sqlite_snapshot("trail.sqlite")
            .unwrap();
        let rows: Vec<i64> = ro
            .query_rows("SELECT n FROM items ORDER BY n", &[], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, vec![42, 99]);
        drop(ro);
        assert!(!orphan.join("trail.sqlite-shm").exists());
        assert_eq!(fs::read(orphan.join("trail.sqlite")).unwrap(), db_bytes);
        assert_eq!(
            fs::read(orphan.join("trail.sqlite-wal")).unwrap(),
            wal_bytes
        );

        let mut with_tail = wal_bytes;
        with_tail.extend_from_slice(&[0xde; 64]);
        fs::write(orphan.join("trail.sqlite-wal"), &with_tail).unwrap();
        let ro_tail = orphan_files
            .open_existing_sqlite_snapshot("trail.sqlite")
            .unwrap();
        let rows_tail: Vec<i64> = ro_tail
            .query_rows("SELECT n FROM items ORDER BY n", &[], |row| row.get(0))
            .unwrap();
        assert_eq!(rows_tail, vec![42, 99]);
        drop(ro_tail);
        assert!(!orphan.join("trail.sqlite-shm").exists());
    }

    #[test]
    fn open_existing_sqlite_snapshot_reads_live_wal_directly_without_in_memory_copy() {
        let dir = scratch("files-ro-live-wal-direct").unwrap();
        let files = files_power_for(&dir);
        let rw = files.open_sqlite("trail.sqlite").unwrap();
        rw.execute_batch(
            "CREATE TABLE items (n INTEGER);
             INSERT INTO items VALUES (42);
             PRAGMA wal_checkpoint(TRUNCATE);
             PRAGMA wal_autocheckpoint = 0;
             INSERT INTO items VALUES (99);",
        )
        .unwrap();
        assert!(dir.join("trail.sqlite-shm").exists());
        assert!(fs::metadata(dir.join("trail.sqlite-wal")).unwrap().len() > 0);

        let ro = files.open_existing_sqlite_snapshot("trail.sqlite").unwrap();
        let db_paths: Vec<String> = ro
            .query_rows("PRAGMA database_list", &[], |row| row.get(2))
            .unwrap();
        let expected = dir.join("trail.sqlite").canonicalize().unwrap();
        assert_eq!(
            db_paths,
            vec![expected.to_string_lossy().into_owned()],
            "live WAL read should stay on-disk, not copy into an in-memory database"
        );
        let rows: Vec<i64> = ro
            .query_rows("SELECT n FROM items ORDER BY n", &[], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, vec![42, 99]);
        drop(ro);
        drop(rw);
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
    fn dir_size_bytes_sums_nested_files_and_ignores_symlinks_and_missing_paths() {
        let dir = scratch("files-dir-size").unwrap();
        let outside = scratch("files-dir-size-outside").unwrap();
        fs::create_dir_all(dir.join("a/b")).unwrap();
        fs::write(dir.join("top.bin"), vec![0_u8; 11]).unwrap();
        fs::write(dir.join("a/mid.bin"), vec![1_u8; 29]).unwrap();
        fs::write(dir.join("a/b/deep.bin"), vec![2_u8; 43]).unwrap();
        fs::write(outside.join("huge.bin"), vec![3_u8; 10_000]).unwrap();
        symlink(&outside, dir.join("escape-dir")).unwrap();
        symlink(outside.join("huge.bin"), dir.join("a/escape-file")).unwrap();
        symlink(Path::new("/"), dir.join("loop")).unwrap();
        symlink(outside.join("missing.bin"), dir.join("dangling")).unwrap();

        let files = files_power_for(&dir);
        assert_eq!(files.dir_size_bytes("").unwrap(), 83);
        fs::hard_link(dir.join("top.bin"), dir.join("linked.bin")).unwrap();
        assert_eq!(files.dir_size_bytes(".").unwrap(), 94);
        assert_eq!(files.dir_size_bytes("a").unwrap(), 72);
        assert_eq!(files.dir_size_bytes("a/b/deep.bin").unwrap(), 43);
        assert_eq!(files.dir_size_bytes("missing/dir").unwrap(), 0);
        assert!(matches!(
            files.dir_size_bytes("../outside").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
        assert!(matches!(
            files.dir_size_bytes("escape-dir").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));

        let absent = files_power_for(&dir.join("absent-root"));
        assert_eq!(absent.dir_size_bytes(".").unwrap(), 0);
        assert_eq!(absent.dir_size_bytes("").unwrap(), 0);
        assert!(matches!(
            absent.dir_size_bytes("../escape").unwrap_err(),
            FilesError::PathEscape { .. }
        ));
    }

    #[test]
    fn remove_dir_all_removes_nested_tree_with_readonly_subdir() {
        let dir = scratch("files-rmdir-ro").unwrap();
        let power = files_power_for(&dir);
        fs::create_dir_all(dir.join("seat/sub/ro")).unwrap();
        fs::create_dir_all(dir.join("seat/ro-top")).unwrap();
        fs::write(dir.join("seat/sub/ro/deep.txt"), "deep").unwrap();
        fs::write(dir.join("seat/ro-top/top.txt"), "top").unwrap();
        fs::set_permissions(
            dir.join("seat/sub/ro/deep.txt"),
            Permissions::from_mode(0o444),
        )
        .unwrap();
        fs::set_permissions(dir.join("seat/sub/ro"), Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(dir.join("seat/ro-top"), Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(dir.join("seat"), Permissions::from_mode(0o555)).unwrap();

        assert!(power.remove_dir_all("seat").unwrap());
        assert!(!dir.join("seat").exists());
        assert!(dir.exists());
        assert!(!power.remove_dir_all("seat").unwrap());
    }

    #[test]
    fn remove_dir_all_unlinks_inner_symlinks_without_touching_outside_target() {
        let dir = scratch("files-rmdir-inner-sym").unwrap();
        let outside = scratch("files-rmdir-inner-sym-out").unwrap();
        fs::create_dir_all(outside.join("nested")).unwrap();
        fs::write(outside.join("secret.txt"), "keep-root").unwrap();
        fs::write(outside.join("nested/keep.txt"), "keep-nested").unwrap();
        fs::create_dir_all(dir.join("seat/sub")).unwrap();
        symlink(&outside, dir.join("seat/dir-link")).unwrap();
        symlink(outside.join("secret.txt"), dir.join("seat/sub/file-link")).unwrap();
        symlink(outside.join("missing.txt"), dir.join("seat/dangling")).unwrap();

        let power = files_power_for(&dir);
        assert!(power.remove_dir_all("seat").unwrap());
        assert!(!dir.join("seat").exists());
        assert_eq!(
            fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "keep-root"
        );
        assert_eq!(
            fs::read_to_string(outside.join("nested/keep.txt")).unwrap(),
            "keep-nested"
        );
    }

    #[test]
    fn remove_dir_all_refuses_symlinked_leaf_ancestor_and_root() {
        let dir = scratch("files-rmdir-sym-refuse").unwrap();
        let outside = scratch("files-rmdir-sym-refuse-out").unwrap();
        fs::create_dir_all(outside.join("child")).unwrap();
        fs::write(outside.join("keep.txt"), "intact").unwrap();
        fs::write(outside.join("child/inner.txt"), "intact-child").unwrap();
        symlink(&outside, dir.join("sym-leaf")).unwrap();
        symlink(&outside, dir.join("sym-parent")).unwrap();

        let power = files_power_for(&dir);
        assert!(matches!(
            power.remove_dir_all("sym-leaf").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(matches!(
            power.remove_dir_all("sym-parent/child").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        let sym_root = dir.join("sym-root");
        symlink(&outside, &sym_root).unwrap();
        assert!(matches!(
            files_power_for(&sym_root)
                .remove_dir_all("child")
                .unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(fs::symlink_metadata(dir.join("sym-leaf")).is_ok());
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "intact"
        );
        assert_eq!(
            fs::read_to_string(outside.join("child/inner.txt")).unwrap(),
            "intact-child"
        );
    }

    #[test]
    fn remove_dir_all_refuses_empty_dot_dotdot_absolute_and_root_itself() {
        let dir = scratch("files-rmdir-root-refuse").unwrap();
        let outside = scratch("files-rmdir-root-refuse-out").unwrap();
        fs::write(dir.join("sentinel.txt"), "stay").unwrap();
        let power = files_power_for(&dir);
        for bad in [
            "",
            ".",
            "./.",
            "..",
            "a/../b",
            "a\nb",
            outside.to_str().unwrap(),
            dir.to_str().unwrap(),
        ] {
            assert!(
                matches!(
                    power.remove_dir_all(bad),
                    Err(FilesError::PathEscape { .. })
                ),
                "expected PathEscape for {bad:?}"
            );
        }
        assert!(dir.exists());
        assert_eq!(
            fs::read_to_string(dir.join("sentinel.txt")).unwrap(),
            "stay"
        );
    }

    #[test]
    fn check_contained_prefix_refuses_symlink_component_leaving_outside_unchanged() {
        let dir = scratch("files-prefix-sym").unwrap();
        let outside = scratch("files-prefix-sym-out").unwrap();
        let keep = outside.join("keep.txt");
        fs::write(&keep, "unchanged").unwrap();
        let dir_mtime_before = fs::metadata(&outside).unwrap().modified().unwrap();
        let file_mtime_before = fs::metadata(&keep).unwrap().modified().unwrap();
        let listing_before: Vec<_> = fs::read_dir(&outside)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();

        fs::create_dir_all(dir.join("nested")).unwrap();
        symlink(&outside, dir.join("nested/ws")).unwrap();
        let power = files_power_for(&dir);
        for prefix in ["nested/ws", "nested/ws/s-000001"] {
            assert!(matches!(
                power.check_contained_prefix(prefix).unwrap_err(),
                FilesError::SymlinkRejected { .. }
            ));
        }

        let listing_after: Vec<_> = fs::read_dir(&outside)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(listing_after, listing_before);
        assert_eq!(
            fs::metadata(&outside).unwrap().modified().unwrap(),
            dir_mtime_before
        );
        assert_eq!(
            fs::metadata(&keep).unwrap().modified().unwrap(),
            file_mtime_before
        );
    }

    #[test]
    fn check_contained_prefix_allows_absent_and_clean_prefixes_without_writing() {
        let dir = scratch("files-prefix-ok").unwrap();
        fs::create_dir_all(dir.join("existing")).unwrap();
        fs::write(dir.join("existing/file.txt"), "ok").unwrap();
        let power = files_power_for(&dir);
        for ok in ["", ".", "existing", "absent/sub/seat"] {
            power.check_contained_prefix(ok).unwrap();
        }
        assert!(!dir.join("absent").exists());
        assert!(dir.join("existing/file.txt").exists());
        assert!(matches!(
            power
                .check_contained_prefix("existing/file.txt")
                .unwrap_err(),
            FilesError::Io { .. }
        ));

        let uncreated = dir.join("missing-root");
        files_power_for(&uncreated)
            .check_contained_prefix("nested/seat")
            .unwrap();
        assert!(!uncreated.exists());
    }

    #[test]
    fn check_contained_prefix_refuses_escapes_control_chars_and_symlinked_root() {
        let dir = scratch("files-prefix-bad").unwrap();
        let outside = scratch("files-prefix-bad-out").unwrap();
        let power = files_power_for(&dir);
        for bad in ["..", "a/../b", "/tmp/escape", "a\nb", "a\0b"] {
            assert!(
                matches!(
                    power.check_contained_prefix(bad),
                    Err(FilesError::PathEscape { .. })
                ),
                "expected PathEscape for {bad:?}"
            );
        }
        let absent = dir.join("missing-root");
        assert!(matches!(
            files_power_for(&absent)
                .check_contained_prefix("../escape")
                .unwrap_err(),
            FilesError::PathEscape { .. }
        ));

        let sym_root = dir.join("sym-root");
        symlink(&outside, &sym_root).unwrap();
        for prefix in ["", "child"] {
            assert!(matches!(
                files_power_for(&sym_root)
                    .check_contained_prefix(prefix)
                    .unwrap_err(),
                FilesError::SymlinkRejected { .. }
            ));
        }
    }

    #[test]
    fn remove_dir_all_and_check_prefix_reject_symlinked_root_ancestor_and_subroot() {
        let dir = scratch("files-rmdir-ancestor").unwrap();
        let outside = scratch("files-rmdir-ancestor-out").unwrap();
        fs::create_dir_all(outside.join("inner/target")).unwrap();
        fs::write(outside.join("inner/target/keep.txt"), "safe").unwrap();
        let sym_ancestor = dir.join("sym-ancestor");
        symlink(&outside, &sym_ancestor).unwrap();
        let anchored = files_power_for(&sym_ancestor.join("inner"));
        assert!(matches!(
            anchored.check_contained_prefix("target").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(matches!(
            anchored.remove_dir_all("target").unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert_eq!(
            fs::read_to_string(outside.join("inner/target/keep.txt")).unwrap(),
            "safe"
        );

        let base = files_power_for(&dir);
        fs::create_dir_all(dir.join("real-sub/seat/nested")).unwrap();
        fs::write(dir.join("real-sub/seat/nested/a.txt"), "gone").unwrap();
        symlink(&outside, dir.join("linked-sub")).unwrap();
        assert!(matches!(
            base.check_contained_subroot_prefix("linked-sub", Some("inner"))
                .unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        assert!(matches!(
            base.remove_dir_all_in_subroot("linked-sub", "inner")
                .unwrap_err(),
            FilesError::SymlinkRejected { .. }
        ));
        for root_target in ["", "."] {
            assert!(matches!(
                base.remove_dir_all_in_subroot("real-sub", root_target)
                    .unwrap_err(),
                FilesError::PathEscape { .. }
            ));
        }
        assert!(base.remove_dir_all_in_subroot("real-sub", "seat").unwrap());
        assert!(!dir.join("real-sub/seat").exists());
        assert!(dir.join("real-sub").exists());
        assert_eq!(
            fs::read_to_string(outside.join("inner/target/keep.txt")).unwrap(),
            "safe"
        );
    }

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

    fn is_under_allowed(rel: &Path) -> bool {
        let mut comps = rel.components();
        comps.next().is_some_and(|c| c.as_os_str() == "allowed") && comps.next().is_some()
    }

    #[test]
    fn denied_scope_keeps_known_bytes_siblings_and_restores_exact_total() {
        let dir = scratch("files-denied-scope").unwrap();
        let outside = scratch("files-denied-outside").unwrap();
        fs::create_dir_all(dir.join("allowed/locked-dir")).unwrap();
        fs::create_dir_all(dir.join("allowed/no-exec")).unwrap();
        fs::create_dir_all(outside.join("secret")).unwrap();
        fs::write(dir.join("top.bin"), vec![0_u8; 10]).unwrap();
        fs::write(dir.join("allowed/a-before.bin"), vec![1_u8; 15]).unwrap();
        fs::write(dir.join("allowed/locked-dir/hidden.bin"), vec![2_u8; 40]).unwrap();
        fs::write(dir.join("allowed/no-exec/child.bin"), vec![3_u8; 25]).unwrap();
        fs::write(dir.join("allowed/z-after.bin"), vec![4_u8; 20]).unwrap();
        fs::write(outside.join("secret/huge.bin"), vec![5_u8; 5000]).unwrap();
        symlink(outside.join("secret"), dir.join("allowed/link-out")).unwrap();

        let files = files_power_for(&dir);
        let mut guard = ModeGuard(Vec::new());
        guard.lock(&dir.join("allowed/locked-dir"), 0o300);
        guard.lock(&dir.join("allowed/no-exec"), 0o400);
        guard.lock(&outside.join("secret"), 0o000);
        assert!(fs::read_dir(dir.join("allowed/locked-dir")).is_err());

        let partial = files
            .dir_size_with_denied_policy(".", is_under_allowed)
            .unwrap();
        assert_eq!(
            partial,
            DirSize {
                bytes: 45,
                incomplete: true,
            }
        );
        assert!(matches!(
            files.dir_size_bytes("."),
            Err(FilesError::Io { .. })
        ));
        guard.restore();
        let exact = files
            .dir_size_with_denied_policy(".", is_under_allowed)
            .unwrap();
        assert_eq!(
            exact,
            DirSize {
                bytes: 110,
                incomplete: false,
            }
        );
    }

    #[test]
    fn denied_scope_rejects_out_of_scope_root_symlinks_and_preserves_not_found() {
        let dir = scratch("files-denied-out-of-scope").unwrap();
        let outside = scratch("files-denied-out-escape").unwrap();
        fs::create_dir_all(dir.join("allowed/locked")).unwrap();
        fs::create_dir_all(dir.join("forbidden/locked")).unwrap();
        fs::write(dir.join("allowed/locked/a.bin"), vec![0_u8; 12]).unwrap();
        fs::write(dir.join("forbidden/locked/b.bin"), vec![1_u8; 14]).unwrap();
        symlink(&outside, dir.join("escape")).unwrap();

        let files = files_power_for(&dir);
        let mut guard = ModeGuard(Vec::new());
        guard.lock(&dir.join("allowed"), 0o300);
        assert!(matches!(
            files.dir_size_with_denied_policy(".", is_under_allowed),
            Err(FilesError::Io { .. })
        ));
        guard.restore();

        guard.lock(&dir.join("allowed"), 0o400);
        assert!(matches!(
            files.dir_size_with_denied_policy(".", is_under_allowed),
            Err(FilesError::Io { .. })
        ));
        guard.restore();

        guard.lock(&dir.join("allowed/locked"), 0o300);
        guard.lock(&dir.join("forbidden/locked"), 0o300);
        assert!(matches!(
            files.dir_size_with_denied_policy(".", is_under_allowed),
            Err(FilesError::Io { .. })
        ));
        guard.restore();

        assert_eq!(
            files
                .dir_size_with_denied_policy("missing/path", is_under_allowed)
                .unwrap(),
            DirSize::ZERO
        );
        assert!(matches!(
            files.dir_size_with_denied_policy("../outside", is_under_allowed),
            Err(FilesError::PathEscape { .. })
        ));
        assert!(matches!(
            files.dir_size_with_denied_policy("escape", is_under_allowed),
            Err(FilesError::SymlinkRejected { .. })
        ));
    }

    #[test]
    fn denied_scope_wide_tree_counts_accessible_siblings_once_across_workers() {
        let dir = scratch("files-denied-wide").unwrap();
        let mut guard = ModeGuard(Vec::new());
        for i in 0..24 {
            let sub = dir.join(format!("allowed/sub-{i:02}"));
            fs::create_dir_all(&sub).unwrap();
            fs::write(sub.join("data.bin"), vec![0_u8; 10]).unwrap();
            if i == 5 || i == 17 {
                guard.lock(&sub, 0o300);
            }
        }
        let files = files_power_for(&dir);
        let partial = files
            .dir_size_with_denied_policy(".", is_under_allowed)
            .unwrap();
        assert_eq!(
            partial,
            DirSize {
                bytes: 220,
                incomplete: true,
            }
        );
        guard.restore();
        assert_eq!(
            files
                .dir_size_with_denied_policy(".", is_under_allowed)
                .unwrap(),
            DirSize {
                bytes: 240,
                incomplete: false,
            }
        );
    }

    #[test]
    fn contained_entry_and_witnesses_report_hard_links_aliases_and_open_objects() {
        use telar_powers::files::{
            LeafLinkState, WitnessOrigin, check_contained_entry, inspect_absolute_witness,
            inspect_open_file_witness, inspect_path_witness,
        };
        let dir = scratch("files-contained-disjoint").unwrap();
        let out = dir.join("root");
        let outside = dir.join("outside");
        let disjoint = dir.join("disjoint");
        fs::create_dir_all(out.join("sub")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&disjoint).unwrap();
        let files = files_power_for(&out);

        let ext_file = outside.join("ext.bin");
        fs::write(&ext_file, b"ext").unwrap();
        fs::hard_link(&ext_file, out.join("sub/hard.bin")).unwrap();
        assert!(matches!(
            check_contained_entry(&files, "sub/hard.bin"),
            Err(FilesError::Io { .. })
        ));
        fs::write(out.join("sub/single.bin"), b"one").unwrap();
        check_contained_entry(&files, "sub/single.bin").unwrap();
        check_contained_entry(&files, "sub/future.bin").unwrap();

        let alias = outside.join("alias-sub");
        symlink(out.join("sub"), &alias).unwrap();
        let sub_w = inspect_path_witness(&files, "sub").unwrap();
        let alias_w = inspect_absolute_witness(&alias).unwrap();
        let alias_child_w = inspect_absolute_witness(&alias.join("child")).unwrap();
        let ext_w = inspect_absolute_witness(&ext_file).unwrap();
        let disjoint_w = inspect_absolute_witness(&disjoint).unwrap();
        assert_eq!(sub_w.origin, WitnessOrigin::ProspectivePath);
        assert_eq!(alias_w.leaf, sub_w.leaf);
        assert!(alias_child_w.ancestors.contains(&sub_w.leaf.unwrap()));
        assert_eq!(ext_w.link_state, LeafLinkState::MultiLinkFile);
        assert!(!disjoint_w.ancestors.contains(&sub_w.leaf.unwrap()));

        let open_single = fs::File::open(out.join("sub/single.bin")).unwrap();
        let open_w =
            inspect_open_file_witness(&open_single, Some(&out.join("sub/single.bin"))).unwrap();
        assert_eq!(open_w.origin, WitnessOrigin::OpenObject);
        assert!(open_w.complete_ancestry);
        assert!(open_w.ancestors.contains(&sub_w.leaf.unwrap()));
    }
}
