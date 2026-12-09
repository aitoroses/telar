#[cfg(test)]
mod tests {
    use crate::support::Home;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");
    const READER_1: &str = "s-000002";

    fn trail(home: &Home, scenario: &str) -> PathBuf {
        home.place(
            Path::new(&format!("{FIXTURES}/{scenario}.scenario.json")),
            &[],
        )
    }

    fn run_show(home: &Home, seat: &str, extra: &[&str]) -> String {
        let mut args = vec!["show"];
        args.extend_from_slice(extra);
        let out = home.seat(seat).args(&args).assert().code(0);
        String::from_utf8(out.get_output().stdout.clone()).unwrap()
    }

    fn show_json_no_cache(home: &Home, seat: &str, extra: &[&str]) -> Value {
        let cache = home.state_dir().join("replay-cache.sqlite");
        drop(fs::remove_file(&cache));
        serde_json::from_str(&run_show(home, seat, extra)).unwrap()
    }

    fn strip_volatile(mut value: Value) -> Value {
        let Some(debts) = value.get_mut("debts").and_then(Value::as_array_mut) else {
            return value;
        };
        for obj in debts.iter_mut().filter_map(Value::as_object_mut) {
            obj.remove("stateSince");
        }
        value
    }

    #[test]
    fn show_cache_parity_across_cold_warm_delta_and_full() {
        let home = Home::fixture("show-cache-parity");
        trail(&home, "checked");
        trail(&home, "seated");
        let cache_path = home.state_dir().join("replay-cache.sqlite");
        assert!(!cache_path.exists());

        let cold_compact: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json"])).unwrap();
        assert!(cache_path.exists());
        let warm_compact: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json"])).unwrap();
        assert_eq!(cold_compact, warm_compact);

        let cold_full: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json", "--full"])).unwrap();
        let warm_full: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json", "--full"])).unwrap();
        assert_eq!(cold_full, warm_full);

        home.seat(READER_1)
            .args(["read", "f-000004"])
            .assert()
            .code(0);
        let delta_compact: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json"])).unwrap();
        let delta_full: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json", "--full"])).unwrap();

        let fresh_compact = show_json_no_cache(&home, READER_1, &["--json"]);
        let fresh_full = show_json_no_cache(&home, READER_1, &["--json", "--full"]);
        assert_eq!(strip_volatile(delta_compact), strip_volatile(fresh_compact));
        assert_eq!(strip_volatile(delta_full), strip_volatile(fresh_full));
    }

    #[test]
    fn show_recovers_from_corrupt_mismatched_and_readonly_cache() {
        let home = Home::fixture("show-cache-recovery");
        trail(&home, "checked");
        trail(&home, "seated");
        let expected: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json"])).unwrap();
        let cache_path = home.state_dir().join("replay-cache.sqlite");
        assert!(cache_path.exists());

        fs::write(&cache_path, b"not a sqlite database").unwrap();
        let after_corrupt: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json"])).unwrap();
        assert_eq!(expected, after_corrupt);

        let conn = Connection::open(&cache_path).unwrap();
        let raw_meta: String = conn
            .query_row(
                "SELECT meta_json FROM checkpoint_meta WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let mut meta: Value = serde_json::from_str(&raw_meta).unwrap();
        meta["cache_version"] = json!(999);
        conn.execute(
            "UPDATE checkpoint_meta SET meta_json = ?1 WHERE id = 1",
            [meta.to_string()],
        )
        .unwrap();
        drop(conn);
        let after_version_mismatch: Value =
            serde_json::from_str(&run_show(&home, READER_1, &["--json"])).unwrap();
        assert_eq!(expected, after_version_mismatch);

        drop(fs::remove_file(&cache_path));
        fs::set_permissions(home.state_dir(), fs::Permissions::from_mode(0o555)).unwrap();
        let ro_out = run_show(&home, READER_1, &["--json"]);
        fs::set_permissions(home.state_dir(), fs::Permissions::from_mode(0o755)).unwrap();
        let after_readonly: Value = serde_json::from_str(&ro_out).unwrap();
        assert_eq!(expected, after_readonly);
    }

    #[test]
    fn replay_ignores_checkpoint_and_still_catches_trail_tamper() {
        let home = Home::fixture("show-cache-replay-uncached");
        trail(&home, "checked");
        trail(&home, "seated");
        drop(run_show(&home, READER_1, &["--json"]));
        assert!(home.state_dir().join("replay-cache.sqlite").exists());
        home.telar().args(["replay"]).assert().code(0);

        let trail_path = home.share_dir().join("trail.sqlite");
        let conn = Connection::open(&trail_path).unwrap();
        conn.execute_batch(
            "DROP TRIGGER facts_no_update; UPDATE facts SET payload = '{\"corrupt\":true}' WHERE seq = 1;",
        )
        .unwrap();
        drop(conn);
        home.telar().args(["replay"]).assert().failure();
    }
}
