#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{
        Steps, assert_pid_gone, install_acp_reviewer, install_owner_and_acp_reviewer, prompt_count,
        read_acp_log, read_seat_state_json, read_turn_json, run_session_pass, telar_bin_str,
        world_watch_env, world_xdg_env_json, write_fake_acp,
    };
    use crate::acp_stalls::tests::spawn_host;
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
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

    fn removed_runtime_turn(tag: &str, ask: Option<&str>) -> World {
        let w = World::new(tag);
        let sockets = socket_dir("hold").unwrap();
        let hold = sockets.join("hold.sock");
        let mut turn =
            json!({ "sessionId": "sess-gone", "holdSocket": hold.display().to_string() });
        if let Some(question) = ask {
            turn["askQuestion"] = json!(question);
        }
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": w.dir.join("acp.jsonl").display().to_string(),
                "telarBin": telar_bin_str(),
                "turns": [turn]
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
        w
    }

    #[test]
    fn a_turn_whose_runtime_a_reload_removed_is_recorded_failed() {
        removed_runtime_turn("acp-turn-runtime-removed", None);
    }

    #[test]
    fn an_asked_turn_whose_runtime_a_reload_removed_is_recorded_failed() {
        let w = removed_runtime_turn("acp-turn-runtime-removed-asked", Some("Which branch?"));
        let log = read_acp_log(&w.dir.join("acp.jsonl"));
        let asked = log.iter().filter_map(|e| e["askStdout"].as_str());
        assert!(
            asked
                .into_iter()
                .any(|s| s.starts_with("ASK_RECORDED s-000001 "))
        );
    }

    const DEBTS_INSTALLATION: &str = concat!(
        "import { ack, answer, contract, defineClass, defineInstallation, defineRuntime, fields, guide, installation, message, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime } from \"telar/std\";\n",
        "const builder = role(\"builder\", { view: \"all\" });\n",
        "const lead = role(\"lead\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [builder, lead] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const titled = fields({ title: t.string({ nonEmpty: true }) });\n",
        "const note = message(\"note\", { payload: contract(\"note-p\", { text: t.string({ nonEmpty: true }) }), template: (p) => guide`Note: ${p.text}`, ack: ack.none() });\n",
        "const task = protocol(\"task\", { data: titled, states: [\"open\", \"built\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"build\", { from: \"open\", to: \"built\", needs: [answer(builder, empty)] }), step(\"close\", { from: \"built\", to: \"done\", needs: [answer(lead, empty)] })] });\n",
        "const echo = defineRuntime({ ...acpRuntime, id: \"acme/runtime/echo-debts/1\", start: (i, p) => ({ ...acpRuntime.start(i, p), promptPrefix: `debts=${JSON.stringify(i.debts)}` }) });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [echo], spec: () => installation({ name: \"acme\", roles: [builder, lead], classes: [ops], protocols: [task], messages: [note], root: task, roster: { seating: {}, caps: {}, bindings: { builder: { by: \"case\" } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn start_debts(log: &Path) -> Vec<String> {
        let rpc = read_acp_log(log);
        let prompts = rpc.iter().filter(|e| e["method"] == "session/prompt");
        let mut seen: Vec<String> = prompts
            .filter_map(|e| e["params"]["prompt"][0]["text"].as_str())
            .filter_map(|text| text.lines().next())
            .map(str::to_owned)
            .collect();
        seen.sort();
        seen
    }

    #[test]
    fn runtime_start_receives_the_seat_debts_and_an_empty_set_without_one() {
        let w = World::new("acp-start-debts");
        let log = w.dir.join("acp.jsonl");
        let (exe, cfg_path) = write_fake_acp(
            &w,
            &json!({
                "log": log.display().to_string(),
                "counterFile": w.dir.join("turns").display().to_string(),
                "telarBin": telar_bin_str(),
                "answerFile": w.dir.join("ans.json").display().to_string(),
                "turns": [{ "sessionId": "sess-a", "answerCase": "c-000001" }, { "sessionId": "sess-b" }],
            }),
        );
        let cfg = json!({ "executable": exe, "args": [cfg_path], "env": world_xdg_env_json(&w) });
        fs::write(w.dir.join("installation.ts"), DEBTS_INSTALLATION).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", initialCases: [{{ kind: \"open\", protocol: \"task\", data: {{ title: \"Owed\" }} }}], seating: {{ roles: {{ lead: {{ manual: true }}, builder: {{ mode: \"turn\", profile: {{ runtime: \"acme/runtime/echo-debts/1\", account: \"acct\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
        w.telar().arg("check").assert().code(0);
        w.host_once_stderr();
        let msg = w.dir.join("note.json");
        let body = json!({ "to": "builder", "kind": "note", "payload": { "text": "fyi" } });
        fs::write(&msg, body.to_string()).unwrap();
        w.telar()
            .args(["send", "c-000001", msg.to_str().unwrap(), "--as", "lead"])
            .assert()
            .code(0);
        w.host_once_stderr();
        let owed = r#"debts=[{"case":"c-000001","role":"builder","shape":"empty"}]"#;
        assert_eq!(start_debts(&log), ["debts=[]", owed]);
    }
}
