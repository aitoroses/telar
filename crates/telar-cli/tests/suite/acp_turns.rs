#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, assert_pid_gone, install_acp_reviewer, install_owner_and_acp_reviewer, prompt_count,
        read_acp_log, read_seat_state_json, read_turn_json, run_session_pass, telar_bin_str,
        world_watch_env, world_xdg_env_json, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::UnixListener;
    use telar_cli::cli::HostSession;
    use telar_core::world::{GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::files::FilesPower;
    use telar_scratch::socket_dir;

    #[test]
    fn acp_turn_runs_off_the_pass_and_a_later_pass_collects_it() {
        let w = World::new("acp-turn-off-pass");
        let sockets = socket_dir("hold").unwrap();
        let (log_path, hold) = (w.dir.join("acp.jsonl"), sockets.join("hold.sock"));
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "pidFile": w.dir.join("agent.pid").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-long", "holdSocket": hold.display().to_string(), "answerCase": "c-000001" }]
            }),
        );
        let env = world_xdg_env_json(&w);
        let cfg = json!({ "executable": exe, "args": [cfg_path], "env": env, "timeoutMs": 20_000 });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(
            run_session_pass(&mut session, &mut clock, 1_000)
                .0
                .runner_spawns,
            1
        );
        let (prompted, _) = listener.accept().unwrap();
        let st = read_seat_state_json(&w, "s-000001");
        assert!(st["activePgid"].is_number() && st.get("launchUnresolved").is_none());

        let (p2, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(p2.runner_spawns, 0);
        assert_eq!(w.payloads("work-recorded").len(), 0);
        assert_eq!(read_seat_state_json(&w, "s-000001"), st);

        drop(prompted);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, 3_000);
        let closed = w.payloads("seat-closed");
        assert!(closed.iter().any(|c| c["seat_id"] == json!("s-000001")));
        let works = w.payloads("work-recorded");
        let got = (works[0]["outcome"].clone(), works[0]["session"].clone());
        assert_eq!(got, (json!("done"), json!("sess-long")));
        assert_eq!(prompt_count(&log_path), 1);
        assert_pid_gone(&w.dir.join("agent.pid"));
        session.close(&mut Vec::new()).unwrap();
    }

    #[test]
    fn a_reload_to_manual_mid_turn_still_collects_the_running_turn() {
        let w = World::new("acp-turn-reload-manual");
        let sockets = socket_dir("hold").unwrap();
        let (log_path, hold) = (w.dir.join("acp.jsonl"), sockets.join("hold.sock"));
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log_path.display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-reload", "holdSocket": hold.display().to_string(), "answerCase": "c-000001" }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "env": world_xdg_env_json(&w) });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_000);
        let (prompted, _) = listener.accept().unwrap();
        let manual = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"review\", data: { title: \"Review PR\" } }], seating: { roles: { reviewer: { manual: true } } } } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), manual).unwrap();

        let (p2, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(p2.runner_spawns, 0);
        assert_eq!(w.payloads("work-recorded").len(), 0);

        drop(prompted);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, 3_000);
        let works = w.payloads("work-recorded");
        let got = (works[0]["outcome"].clone(), works[0]["session"].clone());
        assert_eq!(got, (json!("done"), json!("sess-reload")));
        assert_eq!(prompt_count(&log_path), 1);
        session.close(&mut Vec::new()).unwrap();
    }

    #[test]
    fn acp_spawn_error_clears_unresolved_launch_marker() {
        let w = World::new("acp-spawn-error-clears-unresolved");
        let cfg = json!({ "executable": w.dir.join("missing-acp-bin").display().to_string(), "args": [] });
        install_owner_and_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();
        let st = read_seat_state_json(&w, "s-000001");
        assert!(st.get("launchUnresolved").is_none());
        assert!(st.get("activePgid").is_none());
        assert_ne!(
            read_turn_json(&w, "s-000001")["reason"]["kind"],
            json!("turn-exit-unproven")
        );
    }

    fn cancel_waiting_turn(w: &World, extra: &Value, timeout_ms: u64) -> Value {
        let mut turn = json!({
            "sessionId": "sess-end", "currentModelId": "model-a", "waitForCancel": true,
            "usage": { "inputTokens": 1000, "outputTokens": 200 }
        });
        turn.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (exe, cfg_path) = write_fake_acp(
            w,
            &json!({
                "log": w.dir.join("acp.jsonl").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [turn]
            }),
        );
        json!({
            "executable": exe, "args": [cfg_path], "env": world_xdg_env_json(w), "timeoutMs": timeout_ms,
            "pricing": { "model-a": { "input": 2, "output": 10 } }
        })
    }

    fn wait_for_answer(w: &World) {
        let dir = w.xdg[1].join("telar/acme").display().to_string();
        let kind = PowerKind::Files { root: dir };
        let files =
            FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap())
                .unwrap();
        let mut watcher = files.watch("trail.sqlite").unwrap();
        drop(watcher.add_dir_json(&files, ".", &[]));
        while w.payloads("answer-recorded").is_empty() {
            watcher.recv().unwrap();
        }
    }

    fn assert_priced_work(work: &Value, outcome: &str) {
        assert_eq!(work["outcome"], json!(outcome));
        assert_eq!(work["session"], json!("sess-end"));
        assert_eq!(work["profile"], json!("telar.std/runtime/acp/1@acct-rev"));
        let usd = work["evidence"]["readings"]["usd"].as_f64().unwrap();
        assert!((usd - 0.004).abs() < 1e-9, "usd={usd}");
    }

    #[test]
    fn a_turn_cancelled_because_its_seat_answered_and_ended_records_done() {
        let w = World::new("acp-seat-ended-done");
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("hold.sock");
        let extra = json!({ "holdSocket": hold.display().to_string(), "answerCase": "c-000001" });
        let cfg = cancel_waiting_turn(&w, &extra, 20_000);
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_000);
        drop(listener.accept().unwrap());
        wait_for_answer(&w);

        run_session_pass(&mut session, &mut clock, 2_000);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, 3_000);
        let log = read_acp_log(&w.dir.join("acp.jsonl"));
        assert!(log.iter().any(|e| e["method"] == "session/cancel"));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works: {works:?}");
        assert_priced_work(&works[0], "done");
        assert!(!w.xdg[2].join("telar/acme/runner-errors.json").exists());
        assert_eq!(w.payloads("message-recorded"), Vec::<Value>::new());
        session.close(&mut Vec::new()).unwrap();
    }

    #[test]
    fn a_turn_cancelled_by_its_deadline_keeps_its_failed_outcome() {
        let w = World::new("acp-deadline-failed");
        let cfg = cancel_waiting_turn(&w, &json!({}), 1_000);
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        w.host_once();
        let log = read_acp_log(&w.dir.join("acp.jsonl"));
        assert!(log.iter().any(|e| e["method"] == "session/cancel"));
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works: {works:?}");
        assert_priced_work(&works[0], "failed");
        assert!(w.xdg[2].join("telar/acme/runner-errors.json").exists());
    }
}
