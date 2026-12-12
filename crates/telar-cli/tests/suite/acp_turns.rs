#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, assert_pid_gone, install_acp_reviewer, install_owner_and_acp_reviewer, prompt_count,
        read_seat_state_json, read_turn_json, run_session_pass, telar_bin_str, world_watch_env,
        world_xdg_env_json, write_fake_acp,
    };
    use crate::host_runners::tests::World;
    use serde_json::json;
    use std::fs;
    use std::os::unix::net::UnixListener;
    use telar_cli::cli::HostSession;
    use telar_core::world::{ManualClock, TimestampMs};

    #[test]
    fn acp_turn_runs_off_the_pass_and_a_later_pass_collects_it() {
        let w = World::new("acp-turn-off-pass");
        let (log_path, hold) = (w.dir.join("acp.jsonl"), w.dir.join("hold.sock"));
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
        let (log_path, hold) = (w.dir.join("acp.jsonl"), w.dir.join("hold.sock"));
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
}
