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
        assert!(first.contains("  host stopped  telar "), "{text}");
        assert!(text.contains("\nwaiting on you\n") && text.contains("\nworking now\n"));
        assert_eq!(status_json(&home)["view"], "host");
        assert_eq!(
            refusal_code(home.seat("s-000001").arg("status")),
            "STATUS_NEEDS_HOST"
        );
    }

    const HOST_KEYS: [&str; 12] = [
        "awaitedChecks",
        "endedSeats",
        "format",
        "hostRunning",
        "lastPassAt",
        "nextDeadline",
        "openReceipts",
        "seats",
        "stuckSeats",
        "unreadSeats",
        "unseatedDebts",
        "view",
    ];

    const INSTANCE_KEYS: [&str; 10] = [
        "actionableDebts",
        "configDir",
        "hostStatus",
        "instance",
        "lastPassAt",
        "lastPassVersion",
        "seats",
        "standingDebts",
        "stuckSeats",
        "waitingDebts",
    ];

    #[test]
    fn status_json_and_status_all_json_keep_their_keys() {
        let home = Home::checkable("status-json-keys");
        home.telar().args(["host", "--once"]).assert().success();
        assert_eq!(keys(&status_json(&home)), HOST_KEYS);
        let out = home.telar().args(["status", "--all", "--json"]).assert();
        let all: Value = serde_json::from_slice(&out.success().get_output().stdout).unwrap();
        assert_eq!(keys(&all["instances"][0]), INSTANCE_KEYS);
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
            assert!(text.starts_with("fixture  host "), "{args:?}: {text}");
            assert!(!text.contains("\nerror "), "{args:?}: {text}");
            assert!(text.contains("\nwaiting on you\n"), "{args:?}: {text}");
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
        let idle = status_json(&home);
        assert_eq!(idle["hostRunning"], serde_json::json!(false), "{idle}");
        assert!(idle["lastPassAt"].is_number(), "{idle}");
        assert!(idle.get("hint").is_none(), "{idle}");

        let cfg = fs::read_to_string(home.config.join("telar.config.ts")).unwrap();
        let with_case = cfg.replace(
            "name: \"fixture\",",
            "name: \"fixture\", initialCases: [{ kind: \"open\", protocol: \"job\", data: {} }],",
        );
        fs::write(home.config.join("telar.config.ts"), with_case).unwrap();
        home.telar().args(["host", "--once"]).assert().success();

        let stopped = status_json(&home);
        assert_eq!(
            stopped["hostRunning"],
            serde_json::json!(false),
            "{stopped}"
        );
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
        let running = status_json(&home);
        assert_eq!(running["hostRunning"], serde_json::json!(true), "{running}");
        assert!(running["lastPassAt"].is_number(), "{running}");
        assert!(running.get("hint").is_none(), "{running}");
        held.unlock().unwrap();
    }
}
