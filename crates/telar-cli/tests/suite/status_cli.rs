#[cfg(test)]
mod tests {
    use crate::support::Home;
    use crate::support::parse_refusal;
    use assert_cmd::Command;
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::fs::{self, OpenOptions};
    use std::path::{Path, PathBuf};

    fn refusal_code(cmd: &mut Command) -> String {
        let output = cmd.assert().failure().get_output().clone();
        let refusal = parse_refusal(&output.stdout);
        refusal["code"].as_str().unwrap().to_owned()
    }

    #[test]
    fn show_and_read_need_a_seat_and_point_to_status() {
        let home = Home::checkable("status-no-seat");
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(refusal_code(home.telar().arg("show")), "NO_SEAT");
        assert_eq!(
            refusal_code(home.telar().args(["read", "f-000001"])),
            "NO_SEAT"
        );
    }

    #[test]
    fn status_is_the_host_view_and_a_seat_cannot_read_it() {
        let home = Home::checkable("status-host-view");
        home.telar()
            .args(["host", "--once"])
            .assert()
            .success()
            .stdout("");
        let out = home.telar().arg("status").assert().success();
        let text = String::from_utf8(out.get_output().stdout.clone()).unwrap();
        let first = text.lines().next().unwrap();
        assert!(first.contains(" · host stopped · "), "{text}");
        for heading in ["your turn", "stuck", "running", "waiting"] {
            assert!(
                text.lines().any(|line| line.starts_with(heading)),
                "missing {heading}:\n{text}"
            );
        }
        assert_eq!(status_json(&home)["format"], "telar.status/2");
        assert_eq!(
            refusal_code(home.seat("s-000001").arg("status")),
            "STATUS_NEEDS_HOST"
        );
    }

    const STATUS_KEYS: [&str; 8] = [
        "format",
        "instances",
        "multiInstance",
        "next",
        "running",
        "stuck",
        "waiting",
        "yourTurn",
    ];

    #[test]
    fn status_json_and_status_all_json_keep_their_keys() {
        let home = Home::checkable("status-json-keys");
        home.telar().args(["host", "--once"]).assert().success();
        let single = status_json(&home);
        assert_eq!(keys(&single), STATUS_KEYS);
        assert_eq!(single["format"], "telar.status/2");
        assert_eq!(single["multiInstance"], false);
        let out = home.telar().args(["status", "--all", "--json"]).assert();
        let all: Value = serde_json::from_slice(&out.success().get_output().stdout).unwrap();
        assert_eq!(keys(&all), STATUS_KEYS);
        assert_eq!(all["multiInstance"], true);
        assert_eq!(all["instances"][0]["name"], "fixture");
    }

    fn collect_files(dir: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.to_string_lossy().into_owned();
            if path.is_dir() {
                collect_files(&path, found);
            } else if !name.ends_with("-wal") && !name.ends_with("-shm") {
                found.insert(path.clone(), fs::read(&path).unwrap());
            }
        }
    }

    fn files_under(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        collect_files(root, &mut found);
        found
    }

    #[test]
    fn text_status_loads_no_installation_and_writes_no_file() {
        let home = Home::checkable("status-no-load");
        home.telar().args(["host", "--once"]).assert().success();
        let module = home.config.join("installation.mjs");
        fs::rename(&module, home.root.join("installation.mjs.away")).unwrap();
        let lock_path = home.config.join("telar.lock");
        let mut lock: Value =
            serde_json::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
        let cold =
            serde_json::json!({"source": "github:acme/kit@v1.0.0", "sha256": "0".repeat(64)});
        lock["imports"].as_array_mut().unwrap().push(cold);
        fs::write(&lock_path, lock.to_string()).unwrap();
        let cache = home.root.join("xdg-cache");
        let before = files_under(&home.root);
        for args in [&["-i", "fixture", "status"][..], &["status", "--all"][..]] {
            let mut cmd = home.telar();
            cmd.current_dir(&home.root);
            let out = cmd.env("XDG_CACHE_HOME", &cache).args(args).assert();
            let text = String::from_utf8(out.success().get_output().stdout.clone()).unwrap();
            assert!(text.starts_with("fixture · host "), "{args:?}: {text}");
            assert!(!text.contains("\n  error "), "{args:?}: {text}");
            assert!(text.contains("\nyour turn"), "{args:?}: {text}");
            assert!(text.contains("acme/kit@v1.0.0"), "{args:?}: {text}");
        }
        assert!(!cache.exists());
        assert_eq!(files_under(&home.root), before);
    }

    #[test]
    fn show_no_longer_runs_a_query() {
        let home = Home::checkable("status-show-query");
        let out = home.telar().args(["show", "cases"]).assert().code(2);
        let stdout = String::from_utf8_lossy(&out.get_output().stdout).into_owned();
        assert!(stdout.contains("Usage: telar show"), "{stdout}");
    }

    #[test]
    fn a_second_host_is_refused_while_another_holds_the_lock() {
        let home = Home::checkable("status-host-lock");
        home.telar().args(["host", "--once"]).assert().success();
        let held = OpenOptions::new()
            .write(true)
            .open(home.state_dir().join("host.lock"))
            .unwrap();
        held.try_lock().unwrap();
        assert_eq!(
            refusal_code(home.telar().args(["host", "--once"])),
            "HOST_RUNNING"
        );
        home.telar().arg("status").assert().success();
        held.unlock().unwrap();
        home.telar().args(["host", "--once"]).assert().success();
        assert!(fs::metadata(home.state_dir().join("host.lock")).is_ok());
    }

    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    fn status_json(home: &Home) -> Value {
        let out = home
            .telar()
            .args(["status", "--json"])
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    }

    #[test]
    fn status_reports_host_running_last_pass_at_and_stopped_hint() {
        let home = Home::checkable("status-liveness");
        home.telar().args(["host", "--once"]).assert().success();
        let idle = &status_json(&home)["instances"][0];
        assert_eq!(idle["host"], serde_json::json!("stopped"), "{idle}");
        assert!(idle["lastPassAt"].is_number() && idle.get("hint").is_none());

        let cfg = fs::read_to_string(home.config.join("telar.config.ts")).unwrap();
        let with_case = cfg.replace(
            "name: \"fixture\",",
            "name: \"fixture\", initialCases: [{ kind: \"open\", protocol: \"job\", data: {} }],",
        );
        fs::write(home.config.join("telar.config.ts"), with_case).unwrap();
        home.telar().args(["host", "--once"]).assert().success();

        let stopped = &status_json(&home)["instances"][0];
        assert_eq!(stopped["host"], serde_json::json!("stopped"), "{stopped}");
        assert!(stopped["lastPassAt"].is_number(), "{stopped}");
        let hint = stopped["hint"].as_str().unwrap_or_default();
        assert!(
            hint.contains("telar host")
                && hint.contains("launchd")
                && hint.contains("systemd")
                && hint.contains("cron"),
            "{stopped}"
        );

        let held = OpenOptions::new()
            .write(true)
            .open(home.state_dir().join("host.lock"))
            .unwrap();
        held.try_lock().unwrap();
        let running = &status_json(&home)["instances"][0];
        assert_eq!(running["host"], serde_json::json!("ok"), "{running}");
        assert!(running["lastPassAt"].is_number() && running.get("hint").is_none());
        held.unlock().unwrap();
    }

    #[test]
    fn status_check_and_since_validate_arguments_and_exit_codes() {
        let home = Home::checkable("status-check-since");
        home.telar().args(["host", "--once"]).assert().success();

        let check_ok = home
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(0);
        let check_doc: Value = serde_json::from_slice(&check_ok.get_output().stdout).unwrap();
        assert!(
            check_doc["instances"][0]["checks"].is_array(),
            "{check_doc}"
        );

        let since_out = home
            .telar()
            .args(["status", "--since", "1d", "--json"])
            .assert()
            .code(0);
        let since_doc: Value = serde_json::from_slice(&since_out.get_output().stdout).unwrap();
        assert_eq!(since_doc["since"]["raw"], serde_json::json!("1d"));
        assert!(since_doc["since"]["cutoff"].is_string(), "{since_doc}");

        let bad_since = home
            .telar()
            .args(["status", "--since", "bogus"])
            .assert()
            .code(1);
        let bad_text = String::from_utf8(bad_since.get_output().stdout.clone()).unwrap();
        assert!(bad_text.contains("INVALID_SINCE"), "{bad_text}");

        fs::write(
            home.state_dir().join("last-error.json"),
            r#"{"at":1,"code":"BROKEN","message":"boom"}"#,
        )
        .unwrap();
        let check_fail = home
            .telar()
            .args(["status", "--check", "--json"])
            .assert()
            .code(1);
        let fail_doc: Value = serde_json::from_slice(&check_fail.get_output().stdout).unwrap();
        assert_eq!(fail_doc["instances"][0]["host"], serde_json::json!("error"));
    }
}
