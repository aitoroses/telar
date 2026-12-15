#![cfg(unix)]

#[cfg(test)]
mod tests {
    use crate::disk_denied_cli::tests::{
        Env, ModeGuard, REASON, WatchChild, answer_manual_case, assert_alpha_exact_state,
        assert_denial_mode, assert_partial_with_healthy_beta, assert_tmp_root_denial_fails,
        json_u64, seed_seat_temp, setup_watch_pair, wait_watcher_idle,
    };
    #[cfg(target_os = "linux")]
    use crate::disk_denied_cli::tests::{classify_thread_idle, dir_sdev_ino, watched_dev_inodes};
    use core::slice;
    use serde_json::Value;
    #[cfg(target_os = "linux")]
    use std::collections::BTreeMap;
    use std::fs::{self, File, OpenOptions};
    use std::path::{Path, PathBuf};
    #[cfg(target_os = "linux")]
    use std::thread;
    #[cfg(target_os = "linux")]
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    #[cfg(target_os = "linux")]
    use telar_powers::process::{CommandRequest, ProcessPower};

    #[cfg(target_os = "linux")]
    struct ChildStopGuard {
        pid: u32,
        active: bool,
    }

    #[cfg(target_os = "linux")]
    impl ChildStopGuard {
        fn stop(pid: u32) -> Self {
            send_signal("-STOP", pid);
            wait_child_stopped(pid);
            Self { pid, active: true }
        }

        fn resume(mut self) {
            self.active = false;
            send_signal("-CONT", self.pid);
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for ChildStopGuard {
        fn drop(&mut self) {
            if self.active {
                self.active = false;
                send_signal("-CONT", self.pid);
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn send_signal(sig: &str, pid: u32) {
        let args = vec![sig.to_owned(), pid.to_string()];
        let cmd = AllowedCommand::new("/bin/kill", args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![cmd],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let out = power
            .run_command(&CommandRequest::new("/bin/kill", args))
            .unwrap();
        assert_eq!(out.exit_code(), 0, "kill {sig} {pid} failed");
    }

    #[cfg(target_os = "linux")]
    fn wait_child_stopped(pid: u32) {
        let status_path = format!("/proc/{pid}/status");
        for _ in 0..2_000_000 {
            if let Ok(raw) = fs::read_to_string(&status_path)
                && raw
                    .lines()
                    .any(|line| line.starts_with("State:") && line.contains('T'))
            {
                return;
            }
            thread::yield_now();
        }
        panic!("child pid {pid} did not reach stopped State: T");
    }

    #[cfg(target_os = "linux")]
    fn wait_pid_watches_all(pid: u32, dirs: &[PathBuf]) {
        let want: Vec<(u64, u64)> = dirs.iter().map(|d| dir_sdev_ino(d)).collect();
        for _ in 0..2_000_000 {
            let watched = watched_dev_inodes(pid);
            if want.iter().all(|id| watched.contains(id)) {
                return;
            }
            thread::yield_now();
        }
        panic!("watcher pid {pid} missed expected inotify marks");
    }

    #[cfg(not(target_os = "linux"))]
    fn wait_pid_watches_all(_pid: u32, _dirs: &[PathBuf]) {}

    #[cfg(target_os = "linux")]
    fn parse_ctxt_switches(status: &str) -> Option<(u64, u64)> {
        let mut voluntary = None;
        let mut nonvoluntary = None;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                voluntary = rest.trim().parse().ok();
            } else if let Some(rest) = line.strip_prefix("nonvoluntary_ctxt_switches:") {
                nonvoluntary = rest.trim().parse().ok();
            }
        }
        voluntary.zip(nonvoluntary)
    }

    #[cfg(target_os = "linux")]
    type IdleSnapshot = BTreeMap<String, (u64, u64)>;

    #[cfg(target_os = "linux")]
    fn linux_idle_snapshot(pid: u32) -> Option<IdleSnapshot> {
        let entries = fs::read_dir(format!("/proc/{pid}/task")).ok()?;
        let pid_str = pid.to_string();
        let (mut saw_main, mut saw_linux_worker) = (false, false);
        let mut snapshot = BTreeMap::new();
        for entry in entries.flatten() {
            let tid = entry.file_name().to_string_lossy().into_owned();
            let wchan = fs::read_to_string(entry.path().join("wchan")).ok()?;
            let comm = fs::read_to_string(entry.path().join("comm")).ok()?;
            let status = fs::read_to_string(entry.path().join("status")).ok()?;
            let (main_ok, _, linux_ok) =
                classify_thread_idle(&tid, &pid_str, comm.trim(), wchan.trim())?;
            let switches = parse_ctxt_switches(&status)?;
            saw_main |= main_ok;
            saw_linux_worker |= linux_ok;
            snapshot.insert(tid, switches);
        }
        (saw_main && saw_linux_worker).then_some(snapshot)
    }

    #[cfg(target_os = "linux")]
    fn wait_linux_watcher_drained(watcher: &WatchChild) {
        let pid = watcher.pid();
        for _ in 0..2_000_000 {
            let Some(first) = linux_idle_snapshot(pid) else {
                thread::yield_now();
                continue;
            };
            let drained_mid = watcher.stdout_is_drained();
            let Some(second) = linux_idle_snapshot(pid) else {
                thread::yield_now();
                continue;
            };
            if first == second {
                assert!(
                    drained_mid && watcher.stdout_is_drained(),
                    "unexpected unread output in watcher stdout buffer or kernel pipe before causal write"
                );
                return;
            }
            thread::yield_now();
        }
        panic!("watcher pid {pid} did not reach stable drained futex+poll barrier");
    }

    fn wait_ready(watcher: &WatchChild, required_dirs: &[PathBuf]) {
        wait_pid_watches_all(watcher.pid(), required_dirs);
        #[cfg(target_os = "linux")]
        wait_linux_watcher_drained(watcher);
        #[cfg(not(target_os = "linux"))]
        wait_watcher_idle(watcher.pid());
    }

    fn seed_nested_depths(locked: &Path) -> [PathBuf; 3] {
        let nested = locked.join("nested");
        let deeper = nested.join("deeper");
        fs::create_dir_all(&deeper).unwrap();
        let depths = [locked.to_path_buf(), nested, deeper];
        for dir in &depths {
            File::create(dir.join("probe.bin")).unwrap();
        }
        depths
    }

    fn open_probe(dir: &Path) -> File {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join("probe.bin"))
            .unwrap()
    }

    fn assert_instance_exact_disk(
        frame: &Value,
        name: &str,
        expected_state: u64,
        expected_over: &Value,
    ) {
        let inst = frame["instances"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == name)
            .expect("named instance missing from status frame");
        assert!(inst.get("diskLowerBound").is_none(), "{inst}");
        let disk = &inst["disk"];
        let share = json_u64(&disk["shareBytes"]);
        let state = json_u64(&disk["stateBytes"]);
        let total = json_u64(&disk["totalBytes"]);
        assert_eq!(state, expected_state, "{inst}");
        assert_eq!(total, share.saturating_add(state), "{inst}");
        assert_eq!(&disk["overBudget"], expected_over, "{inst}");
    }

    fn assert_isolated_depth_crossing(
        watcher: &mut WatchChild,
        instance_name: &str,
        depth: &Path,
        all_depths: &[PathBuf],
        expected_exact: u64,
    ) {
        let pid_before = watcher.pid();
        let probe = open_probe(depth);
        wait_ready(watcher, all_depths);

        probe.set_len(1_000_000).unwrap();
        let crossed = watcher.read_frame();
        assert_eq!(watcher.pid(), pid_before);
        assert_instance_exact_disk(
            &crossed,
            instance_name,
            expected_exact.saturating_add(1_000_000),
            &Value::Bool(true),
        );

        wait_ready(watcher, all_depths);
        probe.set_len(0).unwrap();
        let back = watcher.read_frame();
        assert_eq!(watcher.pid(), pid_before);
        assert_instance_exact_disk(&back, instance_name, expected_exact, &Value::Bool(false));
        drop(probe);
    }

    fn assert_below_budget_write_suppressed(
        watcher: &WatchChild,
        depth: &Path,
        all_depths: &[PathBuf],
    ) {
        let probe = open_probe(depth);
        wait_ready(watcher, all_depths);
        probe.set_len(128).unwrap();
        wait_ready(watcher, all_depths);
        probe.set_len(0).unwrap();
        wait_ready(watcher, all_depths);
        drop(probe);
    }

    fn assert_sibling_write_transition_while_denied(
        watcher: &mut WatchChild,
        tmp_root: &Path,
        expected_partial: u64,
    ) {
        let sibling_file = tmp_root.join("ok-sibling.bin");
        File::create(&sibling_file)
            .unwrap()
            .set_len(1_000_000)
            .unwrap();
        let over = watcher.read_frame_until(|d| {
            d["instances"][0]["diskLowerBound"]["overBudget"] == Value::Bool(true)
        });
        assert_eq!(
            json_u64(&over["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
            expected_partial.saturating_add(1_000_000)
        );
        assert!(over["instances"][1].get("disk").is_some());
        wait_watcher_idle(watcher.pid());
        fs::remove_file(&sibling_file).unwrap();
        let back = watcher
            .read_frame_until(|d| d["instances"][0]["diskLowerBound"]["overBudget"].is_null());
        assert_eq!(
            json_u64(&back["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
            expected_partial
        );
        wait_watcher_idle(watcher.pid());
    }

    #[cfg(target_os = "linux")]
    fn assert_order_a_marks_before_restore(pid: u32, depth_ids: &[(u64, u64)], mode: u32) {
        let before = watched_dev_inodes(pid);
        assert_eq!(before.contains(&depth_ids[0]), mode == 0o400);
        assert!(!before.contains(&depth_ids[1]));
        assert!(!before.contains(&depth_ids[2]));
    }

    #[cfg(target_os = "linux")]
    fn assert_order_a_recovered_on_same_pid(
        watcher: &mut WatchChild,
        pid: u32,
        depths: &[PathBuf],
        expected_exact: u64,
    ) {
        let restored = watcher.read_frame_until(|d| d["instances"][0].get("disk").is_some());
        assert_eq!(watcher.pid(), pid);
        assert_instance_exact_disk(&restored, "alpha", expected_exact, &Value::Bool(false));
        assert!(restored["instances"][1].get("disk").is_some());
        wait_ready(watcher, depths);
        for depth in depths {
            assert_isolated_depth_crossing(watcher, "alpha", depth, depths, expected_exact);
        }
    }

    fn run_real_watch_order_a(tag: &str, mode: u32) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let depths = seed_nested_depths(&locked);
        #[cfg(target_os = "linux")]
        let depth_ids: Vec<(u64, u64)> = depths.iter().map(|d| dir_sdev_ino(d)).collect();

        let mut guard = ModeGuard::new();
        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &depths[1], mode);

        let args = ["status", "--all", "--watch", "--json"];
        let mut watcher = env.spawn_status_watch(&args);
        let pid = watcher.pid();
        let first = watcher.read_frame();
        assert_partial_with_healthy_beta(&first, expected_partial, 2);
        #[cfg(target_os = "linux")]
        assert_order_a_marks_before_restore(pid, &depth_ids, mode);

        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);
        wait_watcher_idle(pid);
        assert_sibling_write_transition_while_denied(
            &mut watcher,
            locked.parent().unwrap(),
            expected_partial,
        );

        guard.restore_all();
        assert!(fs::read_dir(&depths[2]).is_ok());

        #[cfg(target_os = "linux")]
        assert_order_a_recovered_on_same_pid(&mut watcher, pid, &depths, expected_exact);
        #[cfg(not(target_os = "linux"))]
        let _ = (pid, expected_exact);
        watcher.stop();
        assert_tmp_root_denial_fails(&env, &mut guard, mode);
    }

    fn run_real_watch_order_b(tag: &str, mode: u32) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let depths = seed_nested_depths(&locked);
        let mut guard = ModeGuard::new();

        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let pid = watcher.pid();
        let first = watcher.read_frame();
        assert_instance_exact_disk(&first, "alpha", expected_exact, &Value::Bool(false));
        assert!(first["instances"][1].get("disk").is_some());
        assert_eq!(first["yourTurn"].as_array().unwrap().len(), 2);
        wait_ready(&watcher, &depths);

        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &depths[1], mode);
        let partial =
            watcher.read_frame_until(|d| d["instances"][0].get("diskLowerBound").is_some());
        assert_partial_with_healthy_beta(&partial, expected_partial, 2);

        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);
        wait_watcher_idle(pid);
        assert_sibling_write_transition_while_denied(
            &mut watcher,
            locked.parent().unwrap(),
            expected_partial,
        );

        guard.restore_all();
        assert!(fs::read_dir(&depths[2]).is_ok());
        let restored = watcher.read_frame_until(|d| d["instances"][0].get("disk").is_some());
        assert_eq!(watcher.pid(), pid);
        assert_instance_exact_disk(&restored, "alpha", expected_exact, &Value::Bool(false));
        for depth in &depths {
            assert_isolated_depth_crossing(&mut watcher, "alpha", depth, &depths, expected_exact);
        }
        assert_below_budget_write_suppressed(&watcher, &depths[2], &depths);
        watcher.stop();
    }

    #[test]
    fn status_denied_real_watch_order_a_denial_before_start() {
        run_real_watch_order_a("real-watch-order-a", 0o300);
    }

    #[test]
    fn status_denied_real_watch_order_b_denial_after_start() {
        run_real_watch_order_b("real-watch-order-b", 0o300);
    }

    #[test]
    fn status_denied_real_watch_order_a_search_denial_0400_before_start() {
        run_real_watch_order_a("real-watch-order-a-0400", 0o400);
    }

    #[test]
    fn status_denied_real_watch_order_b_search_denial_0400_after_start() {
        run_real_watch_order_b("real-watch-order-b-0400", 0o400);
    }

    #[test]
    fn status_denied_real_watch_order_b_reversed_instance_order() {
        let env = Env::new("real-watch-order-b-rev");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("aaahealthy", 1_000_000_000, open_case);
        env.add_instance("zzzdenied", 500_000, open_case);
        let (_, base) = env.status_json(&["-i", "zzzdenied", "status", "--json"], 0);
        let base_state = json_u64(&base["instances"][0]["disk"]["stateBytes"]);
        let (locked, open_bytes, hidden_bytes) = seed_seat_temp(&env, "zzzdenied", "s-000001");
        let depths = seed_nested_depths(&locked);
        let expected_partial = base_state.saturating_add(open_bytes);
        let expected_exact = expected_partial.saturating_add(hidden_bytes);

        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_eq!(first["instances"][0]["name"], "aaahealthy");
        assert_eq!(first["instances"][1]["name"], "zzzdenied");
        assert_instance_exact_disk(&first, "zzzdenied", expected_exact, &Value::Bool(false));
        wait_ready(&watcher, &depths);

        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        assert_denial_mode(&locked, &depths[1], 0o400);
        let partial = watcher.read_frame_until(|d| {
            d["instances"][1].get("diskLowerBound").is_some()
                && d["instances"][0].get("disk").is_some()
        });
        assert_eq!(
            json_u64(&partial["instances"][1]["diskLowerBound"]["stateBytesAtLeast"]),
            expected_partial
        );

        answer_manual_case(&env, "aaahealthy", "c-000001");
        let after_healthy = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert!(after_healthy["instances"][0].get("disk").is_some());
        assert!(
            after_healthy["instances"][1]
                .get("diskLowerBound")
                .is_some()
        );

        guard.restore_all();
        let restored = watcher.read_frame_until(|d| d["instances"][1].get("disk").is_some());
        assert_instance_exact_disk(&restored, "zzzdenied", expected_exact, &Value::Bool(false));
        assert_isolated_depth_crossing(
            &mut watcher,
            "zzzdenied",
            &depths[2],
            &depths,
            expected_exact,
        );
        watcher.stop();
    }

    #[test]
    fn status_denied_watch_explicit_restart_control() {
        let (env, locked, expected_partial, expected_exact) =
            setup_watch_pair("watch-restart-control", 500_000);
        let depths = seed_nested_depths(&locked);
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);

        let args = ["status", "--all", "--watch", "--json"];
        let mut first_watch = env.spawn_status_watch(&args);
        let initial = first_watch.read_frame();
        assert_partial_with_healthy_beta(&initial, expected_partial, 2);
        first_watch.stop();

        guard.restore_all();
        let mut restarted = env.spawn_status_watch(&args);
        let after = restarted.read_frame();
        assert_instance_exact_disk(&after, "alpha", expected_exact, &Value::Bool(false));
        assert_isolated_depth_crossing(
            &mut restarted,
            "alpha",
            &depths[2],
            &depths,
            expected_exact,
        );
        restarted.stop();
    }

    #[test]
    fn status_denied_single_instance_watch_both_orders() {
        let env = Env::new("single-watch-orders");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 500_000, open_case);
        let (_, base) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        let base_state = json_u64(&base["instances"][0]["disk"]["stateBytes"]);
        let (locked, open_bytes, hidden_bytes) = seed_seat_temp(&env, "alpha", "s-000001");
        let depths = seed_nested_depths(&locked);
        let expected_partial = base_state.saturating_add(open_bytes);
        let expected_exact = expected_partial.saturating_add(hidden_bytes);
        let args = ["-i", "alpha", "status", "--watch", "--json"];

        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);
        let mut order_a = env.spawn_status_watch(&args);
        let first_a = order_a.read_frame();
        assert_eq!(
            json_u64(&first_a["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
            expected_partial
        );
        guard.restore_all();
        #[cfg(target_os = "linux")]
        {
            let exact_a = order_a.read_frame_until(|d| d["instances"][0].get("disk").is_some());
            assert_instance_exact_disk(&exact_a, "alpha", expected_exact, &Value::Bool(false));
            assert_isolated_depth_crossing(
                &mut order_a,
                "alpha",
                &depths[2],
                &depths,
                expected_exact,
            );
        }
        order_a.stop();

        let mut order_b = env.spawn_status_watch(&args);
        let first_b = order_b.read_frame();
        assert_alpha_exact_state(&first_b, expected_exact, &Value::Bool(false));
        guard.lock(&locked, 0o300);
        let partial_b =
            order_b.read_frame_until(|d| d["instances"][0].get("diskLowerBound").is_some());
        assert_eq!(
            partial_b["instances"][0]["diskLowerBound"]["reason"],
            REASON
        );
        guard.restore_all();
        let exact_b = order_b.read_frame_until(|d| d["instances"][0].get("disk").is_some());
        assert_alpha_exact_state(&exact_b, expected_exact, &Value::Bool(false));
        assert_isolated_depth_crossing(&mut order_b, "alpha", &depths[2], &depths, expected_exact);
        order_b.stop();
    }

    #[test]
    fn status_denied_all_watch_reversed_instance_order_keeps_healthy_first_observable() {
        let env = Env::new("watch-reversed-order");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("aaahealthy", 1_000_000_000, open_case);
        env.add_instance("zzzdenied", 500_000, open_case);
        let (locked, _, _) = seed_seat_temp(&env, "zzzdenied", "s-000001");
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);

        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_eq!(first["instances"][0]["name"], "aaahealthy");
        assert!(first["instances"][0].get("disk").is_some());
        assert_eq!(first["instances"][1]["name"], "zzzdenied");
        assert!(first["instances"][1].get("diskLowerBound").is_some());
        assert_eq!(first["yourTurn"].as_array().unwrap().len(), 2);

        answer_manual_case(&env, "aaahealthy", "c-000001");
        let updated = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert!(updated["instances"][0].get("disk").is_some());
        assert!(updated["instances"][1].get("diskLowerBound").is_some());
        watcher.stop();
    }

    #[test]
    fn status_denied_surface_watch_serves_inbox_without_error() {
        let env = Env::new("watch-surface-denied");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 500_000, open_case);
        let (locked, _, _) = seed_seat_temp(&env, "alpha", "s-000001");
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o300);

        let mut watcher = env.spawn_status_watch(&[
            "-i",
            "alpha",
            "status",
            "--surface",
            "telar.std/surface/terminal/1",
            "--watch",
        ]);
        let header = watcher.read_line();
        assert!(header.contains("alpha inbox"), "{header}");
        let row = watcher.read_line();
        assert!(row.contains("c-000001"), "{row}");
        answer_manual_case(&env, "alpha", "c-000001");
        let empty = (0..8)
            .map(|_| watcher.read_line())
            .find(|line| line.contains("Inbox empty"))
            .expect("surface watch should emit Inbox empty after closing case");
        assert!(empty.contains("Inbox empty"), "{empty}");
        watcher.stop();
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BurstPlacement {
        TempHealthy,
        TempBesideDenial,
        OrdinaryHealthy,
        OrdinaryBesideDenial,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BurstDenial {
        Healthy,
        BesideDenial,
    }

    fn assert_burst_probe_crossing(
        watcher: &mut WatchChild,
        probe_dir: &Path,
        dirs: &[PathBuf],
        denial: BurstDenial,
        expected_base: u64,
    ) {
        let probe = open_probe(probe_dir);
        wait_ready(watcher, dirs);
        probe.set_len(1_000_000).unwrap();
        let crossed = watcher.read_frame();
        if denial == BurstDenial::BesideDenial {
            assert_eq!(
                crossed["instances"][0]["diskLowerBound"]["overBudget"],
                Value::Bool(true)
            );
            assert_eq!(
                json_u64(&crossed["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
                expected_base.saturating_add(1_000_000)
            );
        } else {
            assert_instance_exact_disk(
                &crossed,
                "alpha",
                expected_base.saturating_add(1_000_000),
                &Value::Bool(true),
            );
        }
        assert!(crossed["instances"][1].get("disk").is_some());

        wait_ready(watcher, dirs);
        probe.set_len(0).unwrap();
        let back = watcher.read_frame();
        if denial == BurstDenial::BesideDenial {
            assert!(back["instances"][0]["diskLowerBound"]["overBudget"].is_null());
            assert_eq!(
                json_u64(&back["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
                expected_base
            );
        } else {
            assert_instance_exact_disk(&back, "alpha", expected_base, &Value::Bool(false));
        }
        drop(probe);
    }

    fn seed_burst_300_and_moved_subtree(env: &Env, burst_root: &Path) -> (Vec<PathBuf>, PathBuf) {
        let mut dirs = Vec::with_capacity(303);
        for i in 1..=300 {
            let sub = burst_root.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            if i == 300 {
                File::create(sub.join("probe.bin")).unwrap();
            }
            dirs.push(sub);
        }
        let moved_src = env.outside_dir().join("moved-in");
        let moved_leaf_src = moved_src.join("deep/leaf");
        fs::create_dir_all(&moved_leaf_src).unwrap();
        File::create(moved_leaf_src.join("probe.bin")).unwrap();
        let moved_dst = burst_root.join("moved-in");
        fs::rename(&moved_src, &moved_dst).unwrap();
        let moved_deep = moved_dst.join("deep");
        let moved_leaf = moved_deep.join("leaf");
        dirs.push(moved_dst);
        dirs.push(moved_deep);
        dirs.push(moved_leaf.clone());
        (dirs, moved_leaf)
    }

    fn burst_placement_config(
        env: &Env,
        locked: &Path,
        placement: BurstPlacement,
    ) -> (PathBuf, BurstDenial) {
        let denial = match placement {
            BurstPlacement::TempBesideDenial | BurstPlacement::OrdinaryBesideDenial => {
                BurstDenial::BesideDenial
            }
            BurstPlacement::TempHealthy | BurstPlacement::OrdinaryHealthy => BurstDenial::Healthy,
        };
        let burst_root = match placement {
            BurstPlacement::TempHealthy | BurstPlacement::TempBesideDenial => {
                locked.parent().unwrap().join("burst")
            }
            BurstPlacement::OrdinaryHealthy | BurstPlacement::OrdinaryBesideDenial => {
                env.state_dir("alpha").join("ordinary-burst")
            }
        };
        (burst_root, denial)
    }

    fn run_cli_burst_case(tag: &str, placement: BurstPlacement) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let (burst_root, denial) = burst_placement_config(&env, &locked, placement);
        fs::create_dir_all(&burst_root).unwrap();
        let mut guard = ModeGuard::new();
        if denial == BurstDenial::BesideDenial {
            guard.lock(&locked, 0o300);
        }
        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let pid = watcher.pid();
        let first = watcher.read_frame();
        assert_ne!(
            first["instances"][0]["disk"]["overBudget"],
            Value::Bool(true)
        );
        wait_ready(&watcher, slice::from_ref(&burst_root));
        #[cfg(target_os = "linux")]
        let stop_guard = ChildStopGuard::stop(pid);
        let (dirs, moved_leaf) = seed_burst_300_and_moved_subtree(&env, &burst_root);
        assert_eq!(dirs.len(), 303);
        #[cfg(target_os = "linux")]
        stop_guard.resume();
        let expected_base = if denial == BurstDenial::BesideDenial {
            expected_partial
        } else {
            expected_exact
        };
        assert_burst_probe_crossing(
            &mut watcher,
            &burst_root.join("d300"),
            &dirs,
            denial,
            expected_base,
        );
        assert_burst_probe_crossing(&mut watcher, &moved_leaf, &dirs, denial, expected_base);
        assert_eq!(watcher.pid(), pid);
        if denial == BurstDenial::BesideDenial {
            guard.restore_all();
            #[cfg(target_os = "linux")]
            {
                let exact = watcher.read_frame_until(|d| d["instances"][0].get("disk").is_some());
                assert_instance_exact_disk(&exact, "alpha", expected_exact, &Value::Bool(false));
            }
        }
        watcher.stop();
    }

    #[test]
    fn status_denied_watch_burst_300_and_moved_in_subtree_temp_healthy() {
        run_cli_burst_case("cli-burst-temp-ok", BurstPlacement::TempHealthy);
    }

    #[test]
    fn status_denied_watch_burst_300_and_moved_in_subtree_temp_beside_denial() {
        run_cli_burst_case("cli-burst-temp-denied", BurstPlacement::TempBesideDenial);
    }

    #[test]
    fn status_denied_watch_burst_300_and_moved_in_subtree_ordinary_healthy() {
        run_cli_burst_case("cli-burst-ord-ok", BurstPlacement::OrdinaryHealthy);
    }

    #[test]
    fn status_denied_watch_burst_300_and_moved_in_subtree_ordinary_beside_denial() {
        run_cli_burst_case("cli-burst-ord-denied", BurstPlacement::OrdinaryBesideDenial);
    }

    #[cfg(target_os = "linux")]
    fn assert_restored_single_depth(
        watcher: &mut WatchChild,
        pid: u32,
        probe_dir: &Path,
        required: &[PathBuf],
        expected_exact: u64,
    ) {
        let restored = watcher.read_frame_until(|d| d["instances"][0].get("disk").is_some());
        assert_eq!(watcher.pid(), pid);
        assert_instance_exact_disk(&restored, "alpha", expected_exact, &Value::Bool(false));
        assert_isolated_depth_crossing(watcher, "alpha", probe_dir, required, expected_exact);
    }

    #[test]
    fn status_denied_watch_queued_arrival_then_search_removal_recovers_on_same_pid() {
        let (env, locked, expected_partial, expected_exact) =
            setup_watch_pair("cli-watch-queued-chmod", 500_000);
        let nested = locked.join("nested");
        fs::create_dir(&nested).unwrap();
        let inner = nested.join("new");
        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let pid = watcher.pid();
        let first = watcher.read_frame();
        assert_instance_exact_disk(&first, "alpha", expected_exact, &Value::Bool(false));
        wait_ready(&watcher, &[locked.clone(), nested.clone()]);

        let mut guard = ModeGuard::new();
        #[cfg(target_os = "linux")]
        let stop_guard = ChildStopGuard::stop(pid);
        fs::create_dir(&inner).unwrap();
        File::create(inner.join("probe.bin")).unwrap();
        guard.lock(&locked, 0o400);
        assert_denial_mode(&locked, &nested, 0o400);
        #[cfg(target_os = "linux")]
        stop_guard.resume();

        let partial =
            watcher.read_frame_until(|d| d["instances"][0].get("diskLowerBound").is_some());
        assert_partial_with_healthy_beta(&partial, expected_partial, 2);
        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);

        guard.restore_all();
        #[cfg(target_os = "linux")]
        assert_restored_single_depth(
            &mut watcher,
            pid,
            &inner,
            &[locked, nested, inner.clone()],
            expected_exact,
        );
        #[cfg(not(target_os = "linux"))]
        let _ = (pid, &inner);
        watcher.stop();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn status_denied_watch_fatal_root_removal_exits_with_trail_error_refusal() {
        let env = Env::new("watch-fatal-root-rm");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 500_000, open_case);
        let state_dir = env.state_dir("alpha");
        let mut watcher = env.spawn_status_watch(&["-i", "alpha", "status", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_eq!(first["instances"][0]["name"], "alpha");
        wait_ready(&watcher, slice::from_ref(&state_dir));

        fs::remove_dir_all(&state_dir).unwrap();
        let (status, rest) = watcher.read_all_and_wait();
        assert!(
            !status.success(),
            "expected non-zero exit on fatal watch error"
        );
        let last_line = rest
            .lines()
            .last()
            .expect("expected TRAIL_ERROR JSON refusal");
        let refusal: Value = serde_json::from_str(last_line).unwrap();
        assert_eq!(refusal["error"]["code"], "TRAIL_ERROR", "{rest}");
    }

    #[test]
    fn status_denied_watch_delayed_state_root_attachment_tolerates_scoped_denial() {
        let env = Env::new("watch-delayed-state-root");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 500_000, open_case);
        let state_dir = env.state_dir("alpha");
        fs::remove_dir_all(&state_dir).unwrap();
        assert!(!state_dir.exists());

        let mut watcher = env.spawn_status_watch(&["-i", "alpha", "status", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_eq!(json_u64(&first["instances"][0]["disk"]["stateBytes"]), 0);
        wait_watcher_idle(watcher.pid());

        let staged = env.outside_dir().join("staged-state");
        let staged_tmp = staged.join("seat-roots/s-000001/tmp");
        let staged_locked = staged_tmp.join("locked");
        fs::create_dir_all(&staged_locked).unwrap();
        fs::write(staged_tmp.join("open.bin"), vec![1_u8; 25]).unwrap();
        fs::write(staged_locked.join("hidden.bin"), vec![2_u8; 40]).unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&staged_locked, 0o300);
        fs::rename(&staged, &state_dir).unwrap();
        let live_locked = state_dir.join("seat-roots/s-000001/tmp/locked");
        guard.restore_all();
        guard.lock(&live_locked, 0o300);

        let partial =
            watcher.read_frame_until(|d| d["instances"][0].get("diskLowerBound").is_some());
        assert_eq!(
            json_u64(&partial["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
            25
        );
        watcher.stop();
    }

    #[test]
    fn status_denied_watch_refuses_nested_failure_then_fresh_watch_wakes_on_later_dir() {
        let (env, locked, expected_partial, _) =
            setup_watch_pair("cli-watch-nested-refusal", 500_000);
        let branch = env.state_dir("alpha").join("healthy-branch");
        let broken = branch.join("a-broken");
        let later = branch.join("z-later");
        fs::create_dir_all(&broken).unwrap();
        fs::create_dir_all(&later).unwrap();

        let mut locked_guard = ModeGuard::new();
        locked_guard.lock(&locked, 0o300);
        let mut broken_guard = ModeGuard::new();
        broken_guard.lock(&broken, 0o300);

        let (_, check_doc) = env.status_json(&["-i", "alpha", "status", "--check", "--json"], 1);
        assert_eq!(check_doc["instances"][0]["error"]["code"], "STATE_ERROR");
        assert!(check_doc["instances"][0].get("diskLowerBound").is_none());
        #[cfg(target_os = "linux")]
        {
            let failed = env
                .telar(env.outside_dir())
                .args(["-i", "alpha", "status", "--watch", "--json"])
                .output()
                .unwrap();
            assert!(!failed.status.success());
            let refusal: Value = serde_json::from_slice(&failed.stdout).unwrap();
            assert_eq!(refusal["error"]["code"], "TRAIL_ERROR");
        }

        broken_guard.restore_all();
        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_partial_with_healthy_beta(&first, expected_partial, 2);
        wait_watcher_idle(watcher.pid());

        File::create(later.join("cross.bin"))
            .unwrap()
            .set_len(1_000_000)
            .unwrap();
        let crossed = watcher.read_frame_until(|d| {
            d["instances"][0]["diskLowerBound"]["overBudget"] == Value::Bool(true)
        });
        assert_eq!(
            json_u64(&crossed["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
            expected_partial.saturating_add(1_000_000)
        );
        assert!(crossed["instances"][1].get("disk").is_some());
        watcher.stop();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn status_denied_watch_drain_barrier_detects_unread_pipe_frame() {
        let (env, locked, _, expected_exact) = setup_watch_pair("watch-drain-barrier", 500_000);
        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let pid = watcher.pid();
        let mut saw_unread_pipe = false;
        for _ in 0..2_000_000 {
            if let Some(first) = linux_idle_snapshot(pid)
                && linux_idle_snapshot(pid).as_ref() == Some(&first)
            {
                saw_unread_pipe = !watcher.stdout_is_drained();
                break;
            }
            thread::yield_now();
        }
        assert!(
            saw_unread_pipe,
            "expected kernel pipe readiness check to detect unread initial frame"
        );
        let first = watcher.read_frame();
        assert_instance_exact_disk(&first, "alpha", expected_exact, &Value::Bool(false));
        wait_ready(&watcher, slice::from_ref(&locked));
        assert!(watcher.stdout_is_drained());
        watcher.stop();
    }
}
