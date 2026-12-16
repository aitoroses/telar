#[cfg(test)]
mod tests {
    use core::time::Duration;
    use rusqlite::{Connection, OpenFlags};
    use std::env;
    use std::io::{self, BufRead, Write};
    use std::path::Path;
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::files::{FilesPower, OpenExclusion};
    use telar_powers::process::ProcessPower;
    use telar_scratch::scratch;

    const CHILD: &str = "files_sqlite_lock::tests::sqlite_exclusive_probe_child";

    struct TestExclusion;
    impl OpenExclusion for TestExclusion {}

    fn files_power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn probe_exclusive_in_child_process(db_path: &Path) -> String {
        let exe = env::current_exe().unwrap().to_str().unwrap().to_owned();
        let args: Vec<String> = [CHILD, "--exact", "--ignored", "--nocapture"]
            .map(str::to_owned)
            .to_vec();
        let allowed = AllowedCommand::new(exe.clone(), args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let mut proc = ProcessPower::from_grant(grant)
            .unwrap()
            .spawn_stdio(&exe, &args)
            .unwrap();
        proc.write_line(db_path.to_str().unwrap()).unwrap();
        let report = loop {
            let line = proc.read_line().unwrap().unwrap();
            if let Some(body) = line.strip_prefix("sqlite-lock-probe: ") {
                break body.to_owned();
            }
        };
        assert_eq!(proc.close_stdin_and_wait().unwrap().exit_code(), 0);
        report
    }

    #[test]
    #[ignore = "an independent process spawned by sqlite POSIX lock tests"]
    fn sqlite_exclusive_probe_child() {
        let stdin = io::stdin();
        let mut line = String::new();
        stdin.lock().read_line(&mut line).unwrap();
        let db_path = Path::new(line.trim());
        let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        conn.busy_timeout(Duration::from_millis(0)).unwrap();
        let status = match conn.execute_batch("BEGIN EXCLUSIVE; ROLLBACK;") {
            Ok(()) => "acquired",
            Err(_) => "busy",
        };
        let mut out = io::stdout().lock();
        writeln!(out, "sqlite-lock-probe: {status}").unwrap();
        out.flush().unwrap();
    }

    #[test]
    fn second_sqlite_open_preserves_existing_connection_posix_lock_across_processes() {
        let dir = scratch("sqlite-posix-lock-preserve").unwrap();
        let db_path = dir.join("trail.sqlite");
        let setup = Connection::open(&db_path).unwrap();
        setup
            .execute_batch(
                "PRAGMA journal_mode = DELETE;
                 CREATE TABLE t(x INTEGER);
                 INSERT INTO t VALUES (1);",
            )
            .unwrap();
        drop(setup);

        let conn1 = Connection::open(&db_path).unwrap();
        conn1.execute_batch("BEGIN;").unwrap();
        let val: i64 = conn1
            .query_row("SELECT x FROM t", [], |r| r.get(0))
            .unwrap();
        assert_eq!(val, 1);
        assert_eq!(probe_exclusive_in_child_process(&db_path), "busy");

        let power = files_power(&dir);
        let ro = power.open_existing_sqlite("trail.sqlite").unwrap();
        assert!(!ro.is_provenance_protected());
        assert_eq!(probe_exclusive_in_child_process(&db_path), "busy");

        let ro_prot = power
            .open_existing_sqlite_under_exclusion("trail.sqlite", &TestExclusion)
            .unwrap();
        assert!(ro_prot.is_provenance_protected());
        assert_eq!(probe_exclusive_in_child_process(&db_path), "busy");

        drop(ro_prot);
        drop(ro);
        conn1.execute_batch("COMMIT;").unwrap();
        drop(conn1);
        assert_eq!(probe_exclusive_in_child_process(&db_path), "acquired");
    }
}
