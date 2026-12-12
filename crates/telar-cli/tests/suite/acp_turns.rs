#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, assert_pid_gone, install_acp_reviewer, install_owner_and_acp_reviewer,
        install_persistent_lead, make_persistent_profile, prompt_count, read_acp_log,
        read_case_cost, read_seat_state_json, read_turn_json, run_session_pass, send_worker_note,
        simulate_crashed_idle_relaunch, stuck_notice_count, telar_bin_str, world_watch_env,
        world_xdg_env_json, write_fake_acp,
    };
    use crate::acp_stalls::tests::spawn_host;
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use telar_cli::cli::HostSession;
    use telar_core::world::{GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::files::{FileWatcher, FilesPower};
    use telar_scratch::{Scratch, socket_dir};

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

    fn files_at(root: &Path) -> FilesPower {
        fs::create_dir_all(root).unwrap();
        let kind = PowerKind::Files {
            root: root.display().to_string(),
        };
        FilesPower::from_grant(GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap()).unwrap()
    }

    fn home_events(w: &World) -> FileWatcher {
        let mut watcher = files_at(&w.dir).watch("telar.config.ts").unwrap();
        for root in [&w.xdg[1], &w.xdg[2]] {
            watcher.add_tree(&files_at(root), ".").unwrap();
        }
        watcher
    }

    fn next_home_change_until(events: &FileWatcher, done: impl Fn() -> bool) {
        while !done() {
            events.recv().unwrap();
        }
    }

    fn passes_completed(w: &World) -> i64 {
        let path = w.xdg[2].join("telar/acme/host-passes.sqlite");
        let Ok(db) = rusqlite::Connection::open(path) else {
            return 0;
        };
        db.query_row("SELECT COALESCE(MAX(seq), 0) FROM host_passes", [], |row| {
            row.get(0)
        })
        .unwrap_or(0)
    }

    fn case_works(w: &World, case: &str) -> Vec<Value> {
        w.payloads("work-recorded")
            .into_iter()
            .filter(|work| work["cases"] == json!([case]))
            .collect()
    }

    const BUILD_THEN_REVIEW: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime } from \"telar/std\";\n",
        "const builder = role(\"builder\", { view: \"all\" });\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [builder, reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const titled = fields({ title: t.string({ nonEmpty: true }) });\n",
        "const build = protocol(\"build\", { data: titled, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(builder, empty)] })] });\n",
        "const review = protocol(\"review\", { data: titled, states: [\"r0\", \"r1\", \"r2\", \"r3\", \"done\"], start: \"r0\", final: [\"done\"], steps: [step(\"s1\", { from: \"r0\", to: \"r1\", needs: [answer(reviewer, empty)] }), step(\"s2\", { from: \"r1\", to: \"r2\", needs: [answer(reviewer, empty)] }), step(\"s3\", { from: \"r2\", to: \"r3\", needs: [answer(reviewer, empty)] }), step(\"s4\", { from: \"r3\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [builder, reviewer], classes: [ops], protocols: [build, review], root: build, roster: { seating: {}, caps: {}, bindings: { builder: { by: \"case\" }, reviewer: { by: \"case\" } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn build_then_review_config(build: &Value, review: &Value, review_account: &str) -> String {
        format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 50, initialCases: [{{ kind: \"open\", protocol: \"build\", data: {{ title: \"Long build\" }} }}, {{ kind: \"open\", protocol: \"review\", data: {{ title: \"Many reviews\" }} }}], seating: {{ roles: {{ builder: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-build\", cfg: {build} }} }}, reviewer: {{ mode: \"turn\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"{review_account}\", cfg: {review} }} }} }} }} }} as never);\n"
        )
    }

    struct BuildThenReview {
        w: World,
        _sockets: Scratch,
        build_hold: UnixListener,
        review_hold: UnixListener,
        build: Value,
        review: Value,
    }

    fn agent_cfg(w: &World, name: &str, turns: &Value) -> Value {
        let (exe, written) = write_fake_acp(
            w,
            &json!({
                "log": w.dir.join(format!("{name}.jsonl")).display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join(format!("{name}-answer.json")).display().to_string(),
                "counterFile": w.dir.join(format!("{name}-turns")).display().to_string(),
                "turns": turns,
            }),
        );
        let cfg_path = w.dir.join(format!("{name}.json"));
        fs::rename(written, &cfg_path).unwrap();
        json!({ "executable": exe, "args": [cfg_path.display().to_string()], "env": world_xdg_env_json(w), "timeoutMs": 20_000 })
    }

    fn install_build_then_review(tag: &str) -> BuildThenReview {
        let w = World::new(tag);
        let sockets = socket_dir("hold").unwrap();
        let (build_sock, review_sock) = (sockets.join("build.sock"), sockets.join("review.sock"));
        let hold = |sock: &Path, case: &str| json!({ "sessionId": format!("sess-{case}"), "holdSocket": sock.display().to_string(), "answerCase": case });
        let answer = json!({ "sessionId": "sess-c-000002", "answerCase": "c-000002" });
        let build = agent_cfg(&w, "build", &json!([hold(&build_sock, "c-000001")]));
        let review_turns = json!([answer, hold(&review_sock, "c-000002"), answer, answer]);
        let review = agent_cfg(&w, "review", &review_turns);
        fs::write(w.dir.join("installation.ts"), BUILD_THEN_REVIEW).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = build_then_review_config(&build, &review, "acct-review");
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        BuildThenReview {
            build_hold: UnixListener::bind(&build_sock).unwrap(),
            review_hold: UnixListener::bind(&review_sock).unwrap(),
            w,
            _sockets: sockets,
            build,
            review,
        }
    }

    fn release(held: UnixStream) {
        drop(held);
    }

    #[test]
    fn a_long_turn_never_stalls_the_passes_that_wake_another_seat() {
        let t = install_build_then_review("acp-long-turn-wakes");
        let w = &t.w;
        let events = home_events(w);
        let _host = spawn_host(w, &["host"]);
        let (build, _) = t.build_hold.accept().unwrap();
        let passes_at_build_start = passes_completed(w);
        let (review, _) = t.review_hold.accept().unwrap();
        release(review);

        next_home_change_until(&events, || case_works(w, "c-000002").len() == 4);
        assert!(passes_completed(w) >= passes_at_build_start + 3);
        assert_eq!(case_works(w, "c-000001"), Vec::<Value>::new());

        release(build);
        next_home_change_until(&events, || case_works(w, "c-000001").len() == 1);
        let works = case_works(w, "c-000001");
        assert_eq!(works[0]["outcome"], json!("done"));
        assert_eq!(prompt_count(&w.dir.join("build.jsonl")), 1);
    }

    fn answered_turn_ended(w: &World, case: &str) -> bool {
        w.payloads("answer-recorded")
            .iter()
            .filter(|answer| answer["case_id"] == json!(case))
            .any(|answer| {
                let seat = answer["seat_id"].as_str().unwrap();
                read_seat_state_json(w, seat).get("activePgid").is_none()
            })
    }

    #[test]
    fn the_first_pass_after_a_config_save_starts_an_idle_seat_with_the_new_profile() {
        let t = install_build_then_review("acp-long-turn-reload");
        let w = &t.w;
        let events = home_events(w);
        let mut session = HostSession::open(world_watch_env(w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_000);
        let (build, _) = t.build_hold.accept().unwrap();
        let mut at = 1_000;
        while case_works(w, "c-000002").is_empty() {
            next_home_change_until(&events, || answered_turn_ended(w, "c-000002"));
            at += 1_000;
            run_session_pass(&mut session, &mut clock, at);
        }

        let config = build_then_review_config(&t.build, &t.review, "acct-review-2");
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        let (saved, _) = run_session_pass(&mut session, &mut clock, at + 1_000);
        assert_eq!(saved.runner_spawns, 1);
        assert_eq!(case_works(w, "c-000001"), Vec::<Value>::new());
        release(t.review_hold.accept().unwrap().0);

        release(build);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, at + 2_000);
        let profiles: Vec<Value> = case_works(w, "c-000002")
            .iter()
            .map(|work| work["profile"].clone())
            .collect();
        let (old, new) = (
            "telar.std/runtime/acp/1@acct-review",
            "telar.std/runtime/acp/1@acct-review-2",
        );
        assert_eq!(profiles, vec![json!(old), json!(new)]);
        let works = case_works(w, "c-000001");
        let got = (works[0]["outcome"].clone(), works[0]["profile"].clone());
        assert_eq!(
            got,
            (json!("done"), json!("telar.std/runtime/acp/1@acct-build"))
        );
        session.close(&mut Vec::new()).unwrap();
    }

    #[test]
    fn a_turn_whose_runtime_a_reload_removed_is_recorded_failed() {
        let w = World::new("acp-turn-runtime-removed");
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("hold.sock");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": w.dir.join("acp.jsonl").display().to_string(),
                "turns": [{ "sessionId": "sess-gone", "holdSocket": hold.display().to_string() }]
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "env": world_xdg_env_json(&w) });
        install_acp_reviewer(&w, Steps::One, &cfg.to_string());
        let listener = UnixListener::bind(&hold).unwrap();
        let mut session = HostSession::open(world_watch_env(&w)).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut session, &mut clock, 1_000);
        let (prompted, _) = listener.accept().unwrap();
        let inst_path = w.dir.join("installation.ts");
        let inst = fs::read_to_string(&inst_path).unwrap();
        fs::write(
            &inst_path,
            inst.replace("runtimes: [acpRuntime]", "runtimes: []"),
        )
        .unwrap();
        let manual = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", initialCases: [{ kind: \"open\", protocol: \"review\", data: { title: \"Review PR\" } }], seating: { roles: { reviewer: { manual: true } } } } as never);\n";
        fs::write(w.dir.join("telar.config.ts"), manual).unwrap();
        w.telar().arg("update").assert().code(0);
        run_session_pass(&mut session, &mut clock, 2_000);

        release(prompted);
        let mut session = session.join_turns();
        run_session_pass(&mut session, &mut clock, 3_000);
        let works = w.payloads("work-recorded");
        assert_eq!(works.len(), 1, "works: {works:?}");
        assert_eq!(works[0]["outcome"], json!("failed"));
        assert!(
            read_turn_json(&w, "s-000001")
                .to_string()
                .contains("RUNTIME_UNDECLARED")
        );
        session.close(&mut Vec::new()).unwrap();
    }

    fn usage() -> Value {
        json!({ "inputTokens": 500, "outputTokens": 100 })
    }

    fn builder_world(tag: &str, turns: &Value) -> (World, PathBuf) {
        let w = World::new(tag);
        let (log_path, _, prof) = make_persistent_profile(&w, "acct-build", turns);
        let cases =
            r#"[{ kind: "open", protocol: "work", data: { title: "Case 1", area: "core" } }]"#;
        install_persistent_lead(&w, r#"{ by: "case" }"#, &prof, cases);
        (w, log_path)
    }

    fn host_passes(w: &World, clock: &mut ManualClock, at_ms: &[i64]) -> u64 {
        let mut session = HostSession::open(world_watch_env(w)).unwrap().join_turns();
        let spawns = at_ms
            .iter()
            .map(|at| run_session_pass(&mut session, clock, *at).0.runner_spawns)
            .sum();
        session.close(&mut Vec::new()).unwrap();
        spawns
    }

    fn delivered_notices(w: &World) -> usize {
        let db = rusqlite::Connection::open(w.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
        let sql = "SELECT count(*) FROM facts d JOIN facts r ON json_extract(d.payload, '$.message') = r.id WHERE d.kind = 'message-delivered' AND r.kind = 'message-recorded' AND json_extract(r.payload, '$.message_kind') = 'stuck-notice'";
        usize::try_from(db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap()).unwrap()
    }

    fn assert_idle_stop(w: &World, clock: &mut ManualClock, at_ms: [i64; 4], counts: [usize; 2]) {
        let [prompts, notices] = counts;
        assert_eq!(host_passes(w, clock, &at_ms[..2]), 0);
        simulate_crashed_idle_relaunch(w, "s-000001");
        assert_eq!(host_passes(w, clock, &at_ms[2..]), 0);
        assert_eq!(prompt_count(&w.dir.join("acp.jsonl")), prompts);
        assert_eq!(w.payloads("work-recorded").len(), prompts);
        let cost = read_case_cost(w, "c-000001");
        assert_eq!(
            (&cost["known"], &cost["turns"]),
            (&json!(true), &json!(prompts))
        );
        let usd = cost["usd"].as_f64().unwrap();
        let priced = f64::from(u32::try_from(prompts).unwrap());
        assert!(priced.mul_add(-0.002, usd).abs() < 1e-9, "{usd}");
        assert_eq!(read_turn_json(w, "s-000001")["phase"], json!("stuck"));
        let out = w.telar().args(["status", "--json"]).output().unwrap();
        let stuck = serde_json::from_slice::<Value>(&out.stdout).unwrap()["stuck"].to_string();
        assert!(stuck.contains("c-000001") && stuck.contains("ended idle without acting"));
        assert_eq!([stuck_notice_count(w), delivered_notices(w)], [notices; 2]);
    }

    #[test]
    fn idle_completion_stops_after_one_priced_prompt_across_passes_and_restarts() {
        let turn = json!({ "sessionId": "sess-build", "currentModelId": "model-a", "promptChunks": ["looked, did nothing"], "usage": usage() });
        let (w, log) = builder_world("acp-idle-completion", &json!([turn]));
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000]), 1);
        assert_idle_stop(&w, &mut clock, [2_000, 3_000, 4_000, 5_000], [1, 1]);
        let work = &w.payloads("work-recorded")[0];
        assert_eq!(work["session"], json!("sess-build"));
        assert_eq!(work["work_id"], json!("sess-build:turn-1"));
        assert_eq!(prompt_count(&log), 1);
        w.telar().arg("replay").assert().code(0);
    }

    fn held_turn_with_arrival(w: &World, clock: &mut ManualClock, hold: &UnixListener) {
        let mut session = HostSession::open(world_watch_env(w)).unwrap();
        let spawned = run_session_pass(&mut session, clock, 10_000)
            .0
            .runner_spawns;
        assert_eq!(spawned, 1);
        let (prompted, _) = hold.accept().unwrap();
        send_worker_note(w, "c-000001", "arrived mid-turn");
        release(prompted);
        let mut session = session.join_turns();
        assert_eq!(
            run_session_pass(&mut session, clock, 10_500)
                .0
                .runner_spawns,
            0
        );
        session.close(&mut Vec::new()).unwrap();
    }

    fn set_account(w: &World, from: &str, to: &str) {
        let path = w.dir.join("telar.config.ts");
        let cfg = fs::read_to_string(&path).unwrap();
        fs::write(&path, cfg.replace(from, to)).unwrap();
        w.telar().arg("check").assert().code(0);
    }

    #[test]
    fn idle_wake_once_on_new_evidence_including_a_message_during_the_turn() {
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("read.sock");
        let turns = json!([
            { "sessionId": "sess-build", "currentModelId": "model-a", "promptChunks": ["looked"], "usage": usage() },
            { "currentModelId": "model-a", "readUnreadFirst": true, "holdSocket": hold.display().to_string(), "usage": usage() },
            { "currentModelId": "model-a", "readUnread": true, "promptChunks": ["read again"], "usage": usage() },
            { "currentModelId": "model-a", "readUnread": true, "answerCase": "c-000001", "usage": usage() }
        ]);
        let (w, log) = builder_world("acp-idle-wake-once", &turns);
        let listener = UnixListener::bind(&hold).unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_worker_note(&w, "c-000001", "fresh evidence");
        held_turn_with_arrival(&w, &mut clock, &listener);
        assert_eq!(prompt_count(&log), 2);
        assert_eq!(host_passes(&w, &mut clock, &[11_000, 12_000]), 1);
        assert_idle_stop(&w, &mut clock, [13_000, 14_000, 15_000, 16_000], [3, 2]);

        set_account(&w, "acct-build", "acct-other");
        assert_eq!(host_passes(&w, &mut clock, &[3_600_000, 7_200_000]), 0);
        set_account(&w, "acct-other", "acct-build");
        assert_eq!(host_passes(&w, &mut clock, &[7_300_000]), 0);
        assert_eq!(prompt_count(&log), 3);

        send_worker_note(&w, "c-000001", "go build it");
        assert_eq!(host_passes(&w, &mut clock, &[7_400_000, 7_500_000]), 1);
        assert_eq!(prompt_count(&log), 4);
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
        let rpc = read_acp_log(&log);
        let loads: Vec<&Value> = rpc
            .iter()
            .filter(|e| e["method"] == "session/load")
            .collect();
        assert_eq!(loads.len(), 3);
        assert!(
            loads
                .iter()
                .all(|e| e["params"]["sessionId"] == json!("sess-build"))
        );
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn idle_preserved_behaviors_failed_and_limited_read_turns_retry_instead_of_stopping() {
        for read_stop in ["max_tokens", "rate_limited"] {
            let turns = json!([
                { "sessionId": "sess-build", "currentModelId": "model-a", "usage": usage() },
                { "currentModelId": "model-a", "readUnread": true, "stopReason": read_stop, "usage": usage() },
                { "currentModelId": "model-a", "readUnread": true, "answerCase": "c-000001", "usage": usage() }
            ]);
            let (w, log) = builder_world(&format!("acp-read-retry-{read_stop}"), &turns);
            let mut clock = ManualClock::new(TimestampMs::new(1_000));
            assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
            send_worker_note(&w, "c-000001", "fresh evidence");
            assert_eq!(host_passes(&w, &mut clock, &[10_000]), 1);
            let turn = read_turn_json(&w, "s-000001");
            assert_eq!(turn["phase"], json!("wake-failed"), "{read_stop}: {turn}");
            let later = [3_600_000, 7_200_000, 10_800_000];
            assert_eq!(host_passes(&w, &mut clock, &later), 1, "{read_stop}");
            assert_eq!(prompt_count(&log), 3);
            assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
            w.telar().arg("replay").assert().code(0);
        }
    }

    fn next_retry(w: &World) -> Value {
        let path = w.xdg[2].join("telar/acme/runner-errors.json");
        let errs: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        errs["s-000001"]["nextRetryAtMs"].clone()
    }

    #[test]
    fn idle_preserved_behaviors_a_read_before_a_retry_keeps_its_deadline() {
        for (stop, until) in [("rate_limited", 600_000), ("max_tokens", 15_000)] {
            let mut read = json!({ "currentModelId": "model-a", "readUnread": true, "stopReason": stop, "usage": usage() });
            if stop == "rate_limited" {
                read["retryAfter"] = json!("1970-01-01T00:10:00Z");
            }
            let turns = json!([
                { "sessionId": "sess-build", "currentModelId": "model-a", "usage": usage() },
                read,
                { "currentModelId": "model-a", "readUnread": true, "answerCase": "c-000001", "usage": usage() }
            ]);
            let (w, log) = builder_world(&format!("acp-read-deadline-{stop}"), &turns);
            let mut clock = ManualClock::new(TimestampMs::new(1_000));
            assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
            send_worker_note(&w, "c-000001", "fresh evidence");
            assert_eq!(host_passes(&w, &mut clock, &[10_000]), 1);
            assert_eq!(next_retry(&w), json!(until), "{stop}");
            assert_eq!(
                host_passes(&w, &mut clock, &[10_001, until - 1]),
                0,
                "{stop}"
            );
            assert_eq!(next_retry(&w), json!(until), "{stop}");
            assert_eq!(prompt_count(&log), 2);
            assert_eq!(host_passes(&w, &mut clock, &[until]), 1, "{stop}");
            assert_eq!(prompt_count(&log), 3);
            assert_eq!(host_passes(&w, &mut clock, &[until + 10_000]), 0);
            assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
            w.telar().arg("replay").assert().code(0);
        }
    }

    fn fake_profile(w: &World, name: &str, turns: &Value) -> Value {
        let log = w.dir.join(format!("acp-{name}.jsonl"));
        let (exe, cfg) = write_fake_acp(
            w,
            &json!({
                "log": log.display().to_string(),
                "counterFile": w.dir.join(format!("counter-{name}.txt")).display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("lead-ans.json").display().to_string(),
                "turns": turns,
            }),
        );
        let own = w.dir.join(format!("acp-{name}.json"));
        fs::rename(cfg, &own).unwrap();
        json!({
            "runtime": "telar.std/runtime/acp/1",
            "account": format!("acct-{name}"),
            "cfg": { "executable": exe, "args": [own], "env": world_xdg_env_json(w), "pricing": { "model-a": { "input": 2, "output": 10 } } }
        })
    }

    #[test]
    fn idle_preserved_behaviors_a_limited_read_turn_fails_over_to_the_next_profile() {
        let w = World::new("acp-limited-failover");
        let a = fake_profile(
            &w,
            "a",
            &json!([
                { "sessionId": "sess-a", "currentModelId": "model-a", "usage": usage() },
                { "currentModelId": "model-a", "readUnread": true, "stopReason": "rate_limited", "retryAfter": "2030-01-01T00:00:00Z", "usage": usage() }
            ]),
        );
        let b = fake_profile(
            &w,
            "b",
            &json!([{ "sessionId": "sess-b", "currentModelId": "model-a", "answerCase": "c-000001", "usage": usage() }]),
        );
        let cases =
            r#"[{ kind: "open", protocol: "work", data: { title: "Case 1", area: "core" } }]"#;
        install_persistent_lead(&w, r#"{ by: "case" }"#, &format!("{a}, {b}"), cases);
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        assert_eq!(host_passes(&w, &mut clock, &[1_000, 2_000]), 1);
        send_worker_note(&w, "c-000001", "fresh evidence");
        assert_eq!(host_passes(&w, &mut clock, &[11_000, 11_500]), 2);
        let prompts = ["a", "b"].map(|p| prompt_count(&w.dir.join(format!("acp-{p}.jsonl"))));
        assert_eq!(prompts, [2, 1]);
        assert_eq!(read_turn_json(&w, "s-000001")["phase"], json!("clear"));
        let ids: Vec<Value> = w
            .payloads("work-recorded")
            .iter()
            .map(|p| p["work_id"].clone())
            .collect();
        assert_eq!(
            ids,
            [
                json!("sess-a:turn-1"),
                json!("sess-a:turn-2"),
                json!("sess-b:turn-3")
            ]
        );
        w.telar().arg("replay").assert().code(0);
    }
}
