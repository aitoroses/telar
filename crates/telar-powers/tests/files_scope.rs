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
}
