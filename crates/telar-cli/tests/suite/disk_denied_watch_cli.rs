#![cfg(unix)]

#[cfg(test)]
mod tests {
    use crate::disk_denied_cli::tests::{
        Env, ModeGuard, REASON, WatchChild, answer_manual_case, assert_alpha_exact_state,
        assert_denial_mode, assert_partial_with_healthy_beta, assert_tmp_root_denial_fails,
        json_u64, seed_seat_temp, setup_watch_pair, wait_watcher_idle,
    };
    #[cfg(target_os = "linux")]
    use crate::disk_denied_cli::tests::{dir_ino, watched_inodes};
    use serde_json::Value;
    use std::fs;
    use std::path::{Path, PathBuf};
    #[cfg(target_os = "linux")]
    use std::thread;

    fn grow_inner_and_assert_over_budget(
        watcher: &mut WatchChild,
        inner: &Path,
        expected_exact: u64,
    ) {
        fs::File::create(inner.join("growth.bin"))
            .unwrap()
            .set_len(1_000_000)
            .unwrap();
        let crossed = watcher
            .read_frame_until(|d| d["instances"][0]["disk"]["overBudget"] == Value::Bool(true));
        assert_alpha_exact_state(
            &crossed,
            expected_exact.saturating_add(1_000_000),
            &Value::Bool(true),
        );
    }

    fn assert_restarted_watch_sees_pre_restart_and_growth(
        env: &Env,
        args: &[&str],
        locked: &Path,
        inner: &Path,
        expected_exact: u64,
    ) {
        let mut restarted = env.spawn_status_watch(args);
        let initial = restarted.read_frame();
        assert_alpha_exact_state(
            &initial,
            expected_exact.saturating_add(1_000_000),
            &Value::Bool(true),
        );
        #[cfg(target_os = "linux")]
        {
            let after = watched_inodes(restarted.pid());
            assert!(after.contains(&dir_ino(locked)));
            assert!(after.contains(&dir_ino(inner)));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = locked;
        wait_watcher_idle(restarted.pid());
        fs::remove_file(inner.join("pre-restart.bin")).unwrap();
        let recovered = restarted
            .read_frame_until(|d| d["instances"][0]["disk"]["overBudget"] == Value::Bool(false));
        assert_alpha_exact_state(&recovered, expected_exact, &Value::Bool(false));
        wait_watcher_idle(restarted.pid());
        grow_inner_and_assert_over_budget(&mut restarted, inner, expected_exact);
        restarted.stop();
    }

    fn assert_restarted_watch_covers_inner(
        env: &Env,
        args: &[&str],
        locked: &Path,
        inner: &Path,
        exact_now: u64,
    ) {
        let mut restarted = env.spawn_status_watch(args);
        let initial = restarted.read_frame();
        assert_alpha_exact_state(&initial, exact_now, &Value::Bool(false));
        #[cfg(target_os = "linux")]
        {
            let after = watched_inodes(restarted.pid());
            assert!(after.contains(&dir_ino(locked)));
            assert!(after.contains(&dir_ino(inner)));
        }
        #[cfg(not(target_os = "linux"))]
        let _ = locked;
        grow_inner_and_assert_over_budget(&mut restarted, inner, exact_now);
        restarted.stop();
    }

    fn write_quiet_pre_restart_and_stop(
        watcher: WatchChild,
        inner: &Path,
        #[cfg(target_os = "linux")] inner_ino: u64,
    ) {
        wait_watcher_idle(watcher.pid());
        fs::File::create(inner.join("pre-restart.bin"))
            .unwrap()
            .set_len(1_000_000)
            .unwrap();
        wait_watcher_idle(watcher.pid());
        #[cfg(target_os = "linux")]
        {
            assert!(!watched_inodes(watcher.pid()).contains(&inner_ino));
            let extra = watcher.stop_and_drain();
            assert!(
                extra.is_empty(),
                "old watcher should stay quiet on restored inner write: {extra:?}"
            );
        }
        #[cfg(not(target_os = "linux"))]
        watcher.stop();
    }

    fn run_real_watch_order_a(tag: &str, mode: u32) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let inner = locked.join("nested-dir");
        fs::create_dir_all(&inner).unwrap();
        #[cfg(target_os = "linux")]
        let inodes = (dir_ino(&locked), dir_ino(&inner));
        let mut guard = ModeGuard::new();
        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &inner, mode);

        let args = ["status", "--all", "--watch", "--json"];
        let mut watcher = env.spawn_status_watch(&args);
        let first = watcher.read_frame();
        assert_partial_with_healthy_beta(&first, expected_partial, 2);
        #[cfg(target_os = "linux")]
        {
            let before = watched_inodes(watcher.pid());
            assert_eq!(before.contains(&inodes.0), mode == 0o400);
            assert!(!before.contains(&inodes.1));
        }
        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);

        guard.restore_all();
        assert!(fs::read_dir(&inner).is_ok());
        let (_, fresh) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        assert_alpha_exact_state(&fresh, expected_exact, &Value::Bool(false));
        fs::write(locked.parent().unwrap().join("wake.bin"), b"").unwrap();
        let restored = watcher.read_frame_until(|d| d["instances"][0].get("disk").is_some());
        assert_alpha_exact_state(&restored, expected_exact, &Value::Bool(false));
        write_quiet_pre_restart_and_stop(
            watcher,
            &inner,
            #[cfg(target_os = "linux")]
            inodes.1,
        );

        assert_restarted_watch_sees_pre_restart_and_growth(
            &env,
            &args,
            &locked,
            &inner,
            expected_exact,
        );
        assert_tmp_root_denial_fails(&env, &mut guard, mode);
    }

    fn assert_sibling_write_transition_while_denied(
        watcher: &mut WatchChild,
        tmp_root: &Path,
        expected_partial: u64,
    ) {
        let sibling_file = tmp_root.join("ok-sibling.bin");
        fs::File::create(&sibling_file)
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

    fn run_real_watch_order_b(tag: &str, mode: u32) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let inner = locked.join("nested-dir");
        fs::create_dir_all(&inner).unwrap();
        let mut guard = ModeGuard::new();

        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_alpha_exact_state(&first, expected_exact, &Value::Bool(false));
        assert!(first["instances"][1].get("disk").is_some());
        assert_eq!(first["yourTurn"].as_array().unwrap().len(), 2);
        #[cfg(target_os = "linux")]
        {
            let initial = watched_inodes(watcher.pid());
            assert!(initial.contains(&dir_ino(&locked)));
            assert!(initial.contains(&dir_ino(&inner)));
        }

        guard.lock(&locked, mode);
        assert_denial_mode(&locked, &inner, mode);
        let partial =
            watcher.read_frame_until(|d| d["instances"][0].get("diskLowerBound").is_some());
        assert_partial_with_healthy_beta(&partial, expected_partial, 2);

        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);
        wait_watcher_idle(watcher.pid());
        assert_sibling_write_transition_while_denied(
            &mut watcher,
            locked.parent().unwrap(),
            expected_partial,
        );

        guard.restore_all();
        assert!(fs::read_dir(&inner).is_ok());
        let restored = watcher.read_frame_until(|d| d["instances"][0].get("disk").is_some());
        assert_alpha_exact_state(&restored, expected_exact, &Value::Bool(false));
        wait_watcher_idle(watcher.pid());
        grow_inner_and_assert_over_budget(&mut watcher, &inner, expected_exact);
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
    fn status_denied_single_instance_watch_both_orders() {
        let env = Env::new("single-watch-orders");
        let open_case = r#"{ kind: "open", protocol: "manual", data: {} }"#;
        env.add_instance("alpha", 500_000, open_case);
        let (_, base) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        let base_state = json_u64(&base["instances"][0]["disk"]["stateBytes"]);
        let (locked, open_bytes, hidden_bytes) = seed_seat_temp(&env, "alpha", "s-000001");
        let inner = locked.join("nested");
        fs::create_dir_all(&inner).unwrap();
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
        wait_watcher_idle(order_b.pid());
        grow_inner_and_assert_over_budget(&mut order_b, &inner, expected_exact);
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

    #[cfg(target_os = "linux")]
    fn wait_pid_watches_all(pid: u32, dirs: &[PathBuf]) {
        let want: Vec<u64> = dirs.iter().map(|d| dir_ino(d)).collect();
        for _ in 0..2_000_000 {
            let watched = watched_inodes(pid);
            if want.iter().all(|ino| watched.contains(ino)) {
                return;
            }
            thread::yield_now();
        }
        panic!("watcher pid {pid} missed inotify marks in burst");
    }

    #[cfg(not(target_os = "linux"))]
    fn wait_pid_watches_all(_pid: u32, _dirs: &[PathBuf]) {}

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum BurstCase {
        HealthyOnly,
        BesideDenial,
    }

    fn run_cli_burst_case(tag: &str, mode: BurstCase) {
        let (env, locked, expected_partial, expected_exact) = setup_watch_pair(tag, 500_000);
        let burst_root = locked.parent().unwrap().join("burst");
        fs::create_dir_all(&burst_root).unwrap();
        let mut guard = ModeGuard::new();
        if mode == BurstCase::BesideDenial {
            guard.lock(&locked, 0o300);
        }
        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_ne!(
            first["instances"][0]["disk"]["overBudget"],
            Value::Bool(true)
        );

        let mut dirs = Vec::with_capacity(301);
        for i in 1..=300 {
            let sub = burst_root.join(format!("d{i:03}"));
            fs::create_dir(&sub).unwrap();
            dirs.push(sub);
        }
        let moved_src = env.outside_dir().join("moved-in");
        fs::create_dir_all(&moved_src).unwrap();
        let moved_dst = burst_root.join("moved-in");
        fs::rename(&moved_src, &moved_dst).unwrap();
        dirs.push(moved_dst);

        wait_pid_watches_all(watcher.pid(), &dirs);
        wait_watcher_idle(watcher.pid());
        fs::File::create(burst_root.join("d300/cross.bin"))
            .unwrap()
            .set_len(1_000_000)
            .unwrap();
        let crossed = watcher.read_frame_until(|d| {
            let alpha = &d["instances"][0];
            alpha["disk"]["overBudget"] == Value::Bool(true)
                || alpha["diskLowerBound"]["overBudget"] == Value::Bool(true)
        });
        if mode == BurstCase::BesideDenial {
            assert_eq!(
                json_u64(&crossed["instances"][0]["diskLowerBound"]["stateBytesAtLeast"]),
                expected_partial.saturating_add(1_000_000)
            );
        } else {
            assert_alpha_exact_state(
                &crossed,
                expected_exact.saturating_add(1_000_000),
                &Value::Bool(true),
            );
        }
        assert!(crossed["instances"][1].get("disk").is_some());
        watcher.stop();
    }

    #[test]
    fn status_denied_watch_burst_over_256_healthy_dirs_keeps_coverage() {
        run_cli_burst_case("cli-watch-burst-healthy", BurstCase::HealthyOnly);
        run_cli_burst_case("cli-watch-burst-beside-denial", BurstCase::BesideDenial);
    }

    #[test]
    fn status_denied_watch_queued_arrival_then_chmod_keeps_beta_and_explicit_restart() {
        let (env, locked, expected_partial, expected_exact) =
            setup_watch_pair("cli-watch-queued-chmod", 500_000);
        let inner = locked.join("new");
        let mut watcher = env.spawn_status_watch(&["status", "--all", "--watch", "--json"]);
        let first = watcher.read_frame();
        assert_alpha_exact_state(&first, expected_exact, &Value::Bool(false));

        fs::create_dir(&inner).unwrap();
        let mut guard = ModeGuard::new();
        guard.lock(&locked, 0o400);
        let partial =
            watcher.read_frame_until(|d| d["instances"][0].get("diskLowerBound").is_some());
        assert_partial_with_healthy_beta(&partial, expected_partial, 2);

        answer_manual_case(&env, "beta", "c-000001");
        let after_beta = watcher
            .read_frame_until(|d| d["yourTurn"].as_array().is_some_and(|rows| rows.len() == 1));
        assert_partial_with_healthy_beta(&after_beta, expected_partial, 1);

        guard.restore_all();
        let (_, fresh) = env.status_json(&["-i", "alpha", "status", "--json"], 0);
        assert_alpha_exact_state(&fresh, expected_exact, &Value::Bool(false));
        watcher.stop();

        assert_restarted_watch_covers_inner(
            &env,
            &["status", "--all", "--watch", "--json"],
            &locked,
            &inner,
            expected_exact,
        );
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

        fs::File::create(later.join("cross.bin"))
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
}
