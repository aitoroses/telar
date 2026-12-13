#[cfg(test)]
mod tests {
    use crate::acp_live::tests::{
        Live, MANUAL_OTHERS, Zombie, acp_profile, joined, live_world, stop, write_chief,
    };
    use crate::acp_runtime::tests::{
        read_acp_log, read_seat_state_json, read_turn_json, run_session_pass, world_watch_env,
    };
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::thread;
    use telar_cli::cli::HostSession;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::is_pgid_gone;
    use telar_scratch::socket_dir;

    const OLD: &str = "telar.std/runtime/acp/1@acct-cos";
    const NEW: &str = "telar.std/runtime/acp/1@acct-two";
    const RELOADED_BUDGET: u64 = 123_456_789;

    fn answers() -> Value {
        json!({ "prompts": [{ "answer": "c-000001" }] })
    }

    fn switch_account(l: &Live, script: &Value) {
        let (chief, _, _) = acp_profile(&l.w, "chief", script);
        write_chief(&l.w, (&["brief"], "acct-two"), &chief, MANUAL_OTHERS);
    }

    fn works_of(w: &World) -> Vec<Value> {
        w.payloads("work-recorded")
    }

    fn field(works: &[Value], key: &str) -> Vec<Value> {
        works.iter().map(|work| work[key].clone()).collect()
    }

    fn logged_by(log: &[Value], pid: u32) -> Vec<String> {
        log.iter()
            .filter(|e| e["pid"] == json!(pid))
            .filter_map(|e| e["method"].as_str().map(ToOwned::to_owned))
            .collect()
    }

    fn spawn_priors(l: &Live) -> Vec<Value> {
        read_acp_log(&l.log)
            .iter()
            .filter(|e| e.get("spawn").is_some())
            .map(|e| e["prior"].clone())
            .collect()
    }

    #[test]
    fn live_mode_an_account_change_runs_the_next_wake_once_on_a_new_adapter() {
        let script = answers();
        let l = live_world("live-switch-account", &["brief"], &script, &json!({}));
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let first = l.adapter();
        switch_account(&l, &script);

        let (_, said) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(said, "");
        let second = l.adapter();
        assert!(second != first && is_pgid_gone(first) && !is_pgid_gone(second));
        assert_eq!(spawn_priors(&l), [Value::Null, json!("gone")]);
        let log = read_acp_log(&l.log);
        let fresh = ["initialize", "session/new", "session/prompt"];
        assert_eq!(logged_by(&log, second), fresh);
        let works = works_of(&l.w);
        assert_eq!(field(&works, "outcome"), [json!("done"), json!("done")]);
        assert_eq!(field(&works, "profile"), [json!(OLD), json!(NEW)]);
        let ids = [json!("sess-live:turn-1"), json!("sess-live:turn-2")];
        assert_eq!(field(&works, "work_id"), ids);
        let state = read_seat_state_json(&l.w, "s-000001");
        assert_eq!(works[1]["session"], state["profileSessions"][NEW]);
        assert_eq!(state["activePgid"], json!(second));

        run_session_pass(&mut session, &mut clock, 3_000);
        assert_eq!(l.w.payloads("work-recorded").len(), 2);
        assert_eq!(l.spawns(), 2);
        stop(session, &clock);
    }

    #[test]
    fn live_mode_a_cfg_change_under_the_same_account_replaces_the_adapter_and_loads_the_session() {
        let script = answers();
        let l = live_world("live-switch-cfg", &["brief"], &script, &json!({}));
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let first = l.adapter();
        let (chief, log, _) = acp_profile(&l.w, "chief-b", &script);
        write_chief(&l.w, (&["brief"], "acct-cos"), &chief, MANUAL_OTHERS);

        let (_, said) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(said, "");
        assert!(is_pgid_gone(first));
        assert_eq!(l.methods(), ["initialize", "session/new", "session/prompt"]);
        let methods: Vec<Value> = read_acp_log(&log)
            .iter()
            .map(|e| e["method"].clone())
            .collect();
        let loaded = [
            Value::Null,
            json!("initialize"),
            json!("session/load"),
            json!("session/prompt"),
        ];
        assert_eq!(methods, loaded);
        let loads: Vec<Value> = read_acp_log(&log)
            .iter()
            .filter(|e| e["method"] == "session/load")
            .map(|e| e["params"]["sessionId"].clone())
            .collect();
        assert_eq!(loads, [json!("sess-live")]);
        let works = works_of(&l.w);
        assert_eq!(field(&works, "outcome"), [json!("done"), json!("done")]);
        assert_eq!(field(&works, "profile"), [json!(OLD), json!(OLD)]);
        stop(session, &clock);
    }

    #[test]
    fn live_mode_a_reload_with_an_unchanged_profile_keeps_the_adapter() {
        let script = answers();
        let l = live_world("live-switch-same", &["brief"], &script, &json!({}));
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let first = l.adapter();
        let budget = || {
            let meta = fs::read_to_string(l.w.xdg[0].join("telar/acme/host.json")).unwrap();
            serde_json::from_str::<Value>(&meta).unwrap()["diskBudgetBytes"].clone()
        };
        assert_ne!(budget(), json!(RELOADED_BUDGET));
        let path = l.w.dir.join("telar.config.ts");
        let saved = fs::read_to_string(&path).unwrap();
        let budgeted = format!("name: \"acme\", diskBudgetBytes: {RELOADED_BUDGET},");
        fs::write(&path, saved.replacen("name: \"acme\",", &budgeted, 1)).unwrap();

        run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(budget(), json!(RELOADED_BUDGET));
        assert_eq!(l.spawns(), 1);
        assert_eq!(l.adapter(), first);
        assert!(!is_pgid_gone(first));
        let prompts = [
            "initialize",
            "session/new",
            "session/prompt",
            "session/prompt",
        ];
        assert_eq!(l.methods(), prompts);
        assert_eq!(field(&works_of(&l.w), "profile"), [json!(OLD), json!(OLD)]);
        stop(session, &clock);
    }

    #[test]
    fn live_mode_a_reload_during_a_prompt_finishes_it_on_the_old_profile_then_switches() {
        let sockets = socket_dir("live").unwrap();
        let hold = sockets.join("hold.sock");
        let step = json!({ "holdSocket": hold.display().to_string(), "answer": "c-000001" });
        let script = json!({ "prompts": [step] });
        let l = live_world("live-switch-held", &["brief"], &script, &json!({}));
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&l.w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_000);
        let (prompted, _) = listener.accept().unwrap();
        let first = l.adapter();
        switch_account(&l, &script);

        let (stats, _) = run_session_pass(&mut session, &mut clock, 2_000);
        assert_eq!(stats.runner_spawns, 0);
        assert!(!is_pgid_gone(first));
        drop(prompted);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, 3_000);
        let release = thread::spawn(move || drop(listener.accept().unwrap()));
        run_session_pass(&mut session, &mut clock, 4_000);
        drop(UnixStream::connect(&hold));
        release.join().unwrap();

        assert_eq!(spawn_priors(&l), [Value::Null, json!("gone")]);
        let log = read_acp_log(&l.log);
        assert_eq!(logged_by(&log, first).last().unwrap(), "session/prompt");
        let second = ["initialize", "session/new", "session/prompt"];
        assert_eq!(logged_by(&log, l.adapter()), second);
        let works = works_of(&l.w);
        assert_eq!(field(&works, "outcome"), [json!("done"), json!("done")]);
        assert_eq!(field(&works, "profile"), [json!(OLD), json!(NEW)]);
        stop(session, &clock);
    }

    #[test]
    fn live_mode_an_unproven_retirement_launches_nothing_until_the_group_is_gone() {
        let probe = World::new("live-switch-zombie-fifo");
        let zombie = Zombie::new(&probe);
        let script = json!({ "prompts": [{ "answer": "c-000001" }], "zombieKeeper": zombie.cfg });
        let l = live_world("live-switch-unproven", &["brief"], &script, &json!({}));
        let (mut session, mut clock) = joined(&l.w);
        run_session_pass(&mut session, &mut clock, 1_000);
        let first = l.adapter();
        switch_account(&l, &script);

        for at in [2_000, 3_000] {
            let (stats, said) = run_session_pass(&mut session, &mut clock, at);
            assert_eq!(stats.runner_spawns, 0, "{said}");
        }
        assert_eq!(l.spawns(), 1);
        let turn = read_turn_json(&l.w, "s-000001");
        assert_eq!(turn["reason"]["kind"], json!("turn-exit-unproven"));
        assert_eq!(
            read_seat_state_json(&l.w, "s-000001")["activePgid"],
            json!(first)
        );
        assert_eq!(field(&works_of(&l.w), "outcome"), [json!("done")]);

        zombie.reap();
        run_session_pass(&mut session, &mut clock, 4_000);
        run_session_pass(&mut session, &mut clock, 5_000);
        assert_eq!(spawn_priors(&l), [Value::Null, json!("gone")]);
        let works = works_of(&l.w);
        assert_eq!(field(&works, "outcome"), [json!("done"), json!("done")]);
        assert_eq!(field(&works, "profile"), [json!(OLD), json!(NEW)]);
        stop(session, &clock);
    }
}
