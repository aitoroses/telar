#[cfg(test)]
mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::draft::{TrailMode, open_home_trail};
    use super::super::home::{CliEnv, InstallationHome, Terminal};
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use super::super::host_runner::SEAT_WORK_READS;
    use super::super::seat_hold::with_trail;
    use core::sync::atomic::Ordering;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::NonEmptyString;
    use telar_core::seat::SeatId;
    use telar_core::trail::{Fact, TrailStore as _, Work, WorkOutcome};
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::{ExitCode, GrantedStdioProcess, ProcessPower, is_pgid_gone};
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::{RunnerState, TurnPhase, format_utc_iso};

    const T0: i64 = 1_797_069_600_000;
    const TA: i64 = T0 + 300_000;
    const TB: i64 = T0 + 600_000;
    const SEAT: &str = "s-000001";
    const PROFILE_A: &str = "telar.std/runtime/acp/1@acct-a";

    const FAKE_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
cnt_path = cfg["counter"]
idx = int(open(cnt_path).read().strip()) if os.path.exists(cnt_path) else 0
turn = cfg["turns"][min(idx, len(cfg["turns"]) - 1)]
sid = cfg["session"]
models = {"currentModelId": "model-a"}
def log(method):
    with open(cfg["log"], "a", encoding="utf-8") as out:
        out.write(json.dumps({"session": sid, "method": method, "seat": os.environ.get("TELAR_SEAT")}) + "\n")
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        res = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif m == "session/new":
        res = {"models": models} if cfg.get("noSession") else {"sessionId": sid, "models": models}
    elif m == "session/load":
        sid = msg["params"]["sessionId"]
        res = {"sessionId": sid, "models": models}
    elif m == "session/prompt":
        open(cnt_path, "w").write(str(idx + 1))
        res = {"stopReason": turn.get("stopReason", "end_turn"), "usage": turn["usage"]}
        if "retryAfter" in turn:
            res["retryAfter"] = turn["retryAfter"]
    else:
        continue
    log(m)
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

    const INSTALLATION: &str = "import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\nimport { acpRuntime } from \"telar/std\";\nconst reviewer = role(\"reviewer\", { view: \"all\" });\nconst ops = defineClass(\"ops\", { authorized: [reviewer] });\nconst empty = contract(\"empty\", {});\nconst review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\nexport const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\nexport const { declare, call } = acme;\n";

    type AcpFact<'a> = (&'a str, &'a str, WorkOutcome);

    struct Team {
        _root: Scratch,
        dir: PathBuf,
        env: CliEnv,
        home: InstallationHome,
    }

    fn limited(until_ms: i64, input: u64) -> Value {
        json!({ "stopReason": "rate_limited", "retryAfter": format_utc_iso(until_ms), "usage": { "inputTokens": input, "outputTokens": input / 10 } })
    }

    fn ended(stop: &str, input: u64) -> Value {
        json!({ "stopReason": stop, "usage": { "inputTokens": input, "outputTokens": input / 10 } })
    }

    fn profile_json(team: &Path, name: &str, turns: &[Value]) -> String {
        let cfg = team.join(format!("{name}.json"));
        let script = json!({
            "counter": team.join(format!("cnt-{name}.txt")),
            "log": team.join(format!("acp-{name}.jsonl")),
            "session": format!("sess-{name}"),
            "turns": turns,
        });
        fs::write(&cfg, script.to_string()).unwrap();
        let exe = team.join("fake-acp");
        let (input, output) = if name == "a" { (2, 10) } else { (3, 20) };
        format!(
            "{{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-{name}\", cfg: {{ executable: {:?}, args: [{:?}], pricing: {{ \"model-a\": {{ input: {input}, output: {output} }} }} }} }}",
            exe.display().to_string(),
            cfg.display().to_string()
        )
    }

    fn write_config(t: &Team, profiles: &[&str], cases: usize) {
        let names = profiles.join(", ");
        let opened = (1..=cases)
            .map(|i| format!("{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Recovery {i}\" }} }}"))
            .collect::<Vec<_>>()
            .join(", ");
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{opened}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: [{names}] }} }} }} }} as never);\n"
        );
        fs::write(t.dir.join("telar.config.ts"), cfg).unwrap();
        update(&t.dir, &t.env);
    }

    fn edit_config(t: &Team, from: &str, to: &str) {
        let path = t.dir.join("telar.config.ts");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from));
        fs::write(&path, text.replace(from, to)).unwrap();
        update(&t.dir, &t.env);
    }

    fn update(dir: &Path, env: &CliEnv) {
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(dir, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
    }

    fn team(tag: &str, a: &[Value], b: Option<&[Value]>, cases: usize) -> Team {
        let root = scratch(tag).unwrap();
        let dir = root.join("team");
        fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("fake-acp");
        fs::write(&exe, FAKE_ACP_PY).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(dir.join("installation.ts"), INSTALLATION).unwrap();
        let env = CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        };
        let mut profiles = vec![profile_json(&dir, "a", a)];
        profiles.extend(b.map(|b| profile_json(&dir, "b", b)));
        let home = InstallationHome::resolve("acme", &env).unwrap();
        let t = Team {
            _root: root,
            dir,
            env,
            home,
        };
        let listed: Vec<&str> = profiles.iter().map(String::as_str).collect();
        write_config(&t, &listed, cases);
        t.home.ensure_created(&t.dir).unwrap();
        t
    }

    fn passes(t: &Team, at_ms: &[i64]) -> String {
        let loaded = load_host_state(&t.dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &t.home).unwrap();
        let mut session =
            HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None).join_turns();
        let mut err = Vec::new();
        for at in at_ms {
            let clock = ManualClock::new(TimestampMs::new(*at));
            drop(session.run_loaded_pass_with_clock(&clock, &mut err));
        }
        drop(session.close(&mut err));
        String::from_utf8(err).unwrap()
    }

    fn calls(t: &Team, name: &str, method: &str) -> Vec<Value> {
        let log = t.dir.join(format!("acp-{name}.jsonl"));
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .filter(|v| v["method"] == method)
            .collect()
    }

    fn prompts(t: &Team, name: &str) -> Vec<String> {
        let sessions = calls(t, name, "session/prompt").into_iter();
        sessions
            .map(|v| v["session"].as_str().unwrap().to_owned())
            .collect()
    }

    fn works(t: &Team) -> Vec<(String, Work)> {
        let opened = open_home_trail(&t.home, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        entries
            .into_iter()
            .filter_map(|raw| raw.check().ok())
            .filter_map(|e| {
                let Fact::WorkRecorded { seat_id, work } = e.fact() else {
                    return None;
                };
                Some((seat_id.as_str().to_owned(), work.clone()))
            })
            .collect()
    }

    fn ids(t: &Team) -> Vec<String> {
        let all = works(t).into_iter();
        all.map(|(_, w)| w.id.as_str().to_owned()).collect()
    }

    fn usd(work: &Work) -> String {
        let ev = work.evidence.as_ref().unwrap();
        let found = ev
            .readings
            .iter()
            .find(|(k, _)| k.as_str() == "usd")
            .unwrap();
        found.1.as_str().to_owned()
    }

    fn ne(s: &str) -> NonEmptyString {
        NonEmptyString::new(s).unwrap()
    }

    fn record(t: &Team, seat: &str, id: &str, acp: Option<AcpFact<'_>>) {
        let at = ne(&format_utc_iso(T0));
        let work = Work {
            id: ne(id),
            started_at: at.clone(),
            ended_at: at,
            evidence: None,
            cases: Vec::new(),
            outcome: acp.map(|a| a.2),
            profile: acp.map(|a| ne(a.0)),
            session: acp.map(|a| ne(a.1)),
        };
        let loaded = load_host_state(&t.dir).unwrap();
        let mut opened = open_home_trail(&t.home, TrailMode::ReadWriteLazy).unwrap();
        let sid = SeatId::new(seat).unwrap();
        with_trail(&mut opened, loaded.config.spec.cases(), |tr| {
            let recorded = tr.engine.record_work(&sid, work);
            recorded
                .map(|e| assert_eq!(e.len(), 1))
                .map_err(|e| e.to_string())
        })
        .unwrap();
    }

    fn state_file(t: &Team, dir: &str) -> PathBuf {
        t.home.state_dir.join(format!("{dir}/{SEAT}.json"))
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
    }

    fn edit_json(path: &Path, change: impl FnOnce(&mut Value)) {
        let mut doc = read_json(path);
        change(&mut doc);
        fs::write(path, doc.to_string()).unwrap();
    }

    fn seed_working(t: &Team, count: u64, launch: &Value, profile_index: u64) {
        edit_json(&state_file(t, "seats"), |s| {
            s["lastState"] = json!("working");
            s["completedTurns"] = json!(count);
            let obj = s.as_object_mut().unwrap();
            obj.remove("activeProfileIndex");
            if profile_index > 0 {
                obj.insert(String::from("activeProfileIndex"), json!(profile_index));
            }
        });
        fs::write(state_file(t, "turns"), launch.to_string()).unwrap();
    }

    fn launch_record(t: &Team, told: u64) -> Value {
        let mut rec = read_json(&state_file(t, "turns"));
        let obj = rec.as_object_mut().unwrap();
        obj.remove("reason");
        obj.remove("notifiedEpisode");
        obj.insert(String::from("phase"), json!("woken"));
        obj.insert(String::from("toldTurn"), json!(format!("turn:{told}")));
        obj.insert(String::from("startedAtMs"), json!(T0 + 60_000));
        rec
    }

    fn files(t: &Team) -> [Value; 2] {
        [
            read_json(&state_file(t, "seats")),
            read_json(&state_file(t, "turns")),
        ]
    }

    fn a_then_b() -> Team {
        let a = [
            limited(T0 + 60_000, 100),
            limited(TA, 200),
            ended("end_turn", 300),
        ];
        let b = [limited(TB, 400), ended("end_turn", 500)];
        team("legacy-a-then-b", &a, Some(&b), 1)
    }

    fn stale_counter_team(tag: &str) -> Team {
        let a = [limited(T0 + 60_000, 100), ended("end_turn", 200)];
        let t = team(tag, &a, None, 1);
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        edit_json(&state_file(&t, "seats"), |s| {
            s.as_object_mut().unwrap().remove("completedTurns").unwrap();
        });
        t
    }

    fn assert_nothing_launched(t: &Team, err: &str, turns: u64) {
        assert!(err.contains("seat s-000001: COMPLETION_CONFLICT"), "{err}");
        let state = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(state.completed_turns, turns);
        assert!(state.lease.is_none());
    }

    #[test]
    fn f7_a_counter_behind_committed_work_after_limited_a1_launches_nothing() {
        let t = stale_counter_team("f7-stale-counter");
        let err = passes(&t, &[T0 + 60_000, T0 + 70_000]);
        assert_nothing_launched(&t, &err, 0);
        assert_eq!(prompts(&t, "a"), ["sess-a"]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
    }

    #[test]
    fn f7b_a_renamed_account_with_no_known_session_is_refused_before_session_new() {
        let t = stale_counter_team("f7b-unknown-session");
        edit_config(&t, "acct-a", "acct-z");
        let err = passes(&t, &[T0 + 60_000, T0 + 70_000]);
        assert_nothing_launched(&t, &err, 0);
        assert_eq!(calls(&t, "a", "session/new").len(), 1);
        assert_eq!(prompts(&t, "a"), ["sess-a"]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
    }

    #[test]
    fn f7b_a_used_work_id_learned_at_session_new_is_refused_before_the_prompt() {
        let a = [ended("max_tokens", 100), ended("end_turn", 200)];
        let t = team("f7b-used-id", &a, None, 1);
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        edit_config(&t, "acct-a", "acct-z");
        edit_json(&t.dir.join("a.json"), |c| c["session"] = json!("sess-new"));
        record(&t, SEAT, "sess-new:turn-2", None);
        let err = passes(&t, &[T0 + 5_000]);
        assert_nothing_launched(&t, &err, 1);
        assert_eq!(calls(&t, "a", "session/new").len(), 2);
        let state = t.home.read_seat_state(SEAT).unwrap();
        let renamed = state.profile_sessions["telar.std/runtime/acp/1@acct-z"].as_str();
        assert_eq!(renamed, "sess-new");
        let err = passes(&t, &[T0 + 10_000, T0 + 20_000]);
        assert_nothing_launched(&t, &err, 1);
        assert_eq!(calls(&t, "a", "session/new").len(), 2);
        assert_eq!(prompts(&t, "a"), ["sess-a"]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-new:turn-2"]);
    }

    #[test]
    fn ambiguous_ordinal_blocks_only_its_seat_while_another_seat_progresses() {
        let t = team("ambiguous-ordinal", &[ended("max_tokens", 100)], None, 2);
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-a:turn-1"]);
        let other = (
            "telar.std/runtime/acp/1@acct-b",
            "sess-b",
            WorkOutcome::Done,
        );
        record(&t, SEAT, "sess-b:turn-1", Some(other));
        let err = passes(&t, &[T0 + 5_000]);
        assert!(err.contains("both claim turn 1"), "{err}");
        let seats: Vec<String> = calls(&t, "a", "session/prompt")
            .iter()
            .map(|v| v["seat"].as_str().unwrap().to_owned())
            .collect();
        let count = |seat: &str| seats.iter().filter(|s| s.ends_with(seat)).count();
        assert_eq!((count(SEAT), count("s-000002")), (1, 2));
        let blocked = works(&t).into_iter().filter(|(s, _)| s == SEAT).count();
        assert_eq!(blocked, 2);
    }

    #[test]
    fn f9_unrelated_turn_n_leaves_an_interrupted_launch_retryable_once() {
        let t = a_then_b();
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2"]);
        record(&t, SEAT, "other:turn-3", None);
        let launch = launch_record(&t, 2);
        seed_working(&t, 2, &launch, 1);
        for at in [T0 + 30_000, T0 + 40_000] {
            passes(&t, &[at]);
            let state = t.home.read_seat_state(SEAT).unwrap();
            assert_eq!(
                (state.last_state, state.completed_turns),
                (RunnerState::Working, 2)
            );
            assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
        }
        passes(&t, &[T0 + 60_000, T0 + 70_000]);
        passes(&t, &[T0 + 80_000]);
        let expected = [
            "sess-a:turn-1",
            "sess-b:turn-2",
            "other:turn-3",
            "sess-a:turn-3",
        ];
        assert_eq!(ids(&t), expected);
        assert_eq!(prompts(&t, "a"), ["sess-a", "sess-a"]);
        assert_eq!(t.home.read_seat_state(SEAT).unwrap().completed_turns, 3);
    }

    fn committed_a3() -> (Team, Value, Value) {
        let t = a_then_b();
        passes(&t, &[T0, T0 + 60_000]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2", "sess-a:turn-3"]);
        let [state, _] = files(&t);
        let launch = launch_record(&t, 2);
        (t, state, launch)
    }

    fn told(t: &Team) -> (TurnPhase, String) {
        let turn = t.home.read_turn(SEAT).unwrap().unwrap();
        (turn.phase, turn.told_turn)
    }

    fn assert_repaired_a3(t: &Team, state: &Value) {
        let repaired = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(repaired.last_state, RunnerState::Idle);
        assert_eq!(repaired.completed_turns, 3);
        assert_eq!(repaired.profile_sessions[PROFILE_A], "sess-a");
        assert_eq!(repaired.profile_sessions.len(), 2);
        let cooling: Vec<i64> = repaired.profile_retry_after_ms.values().copied().collect();
        assert_eq!(cooling, [TA, TB]);
        assert_eq!(
            read_json(&state_file(t, "seats"))["profileRetryAfterMs"],
            state["profileRetryAfterMs"]
        );
        assert_eq!(told(t), (TurnPhase::WakeFailed, String::from("turn:2")));
        assert_eq!(t.home.read_turn(SEAT).unwrap().unwrap().thread, "sess-a");
        assert_eq!(ids(t).len(), 3);
        assert_eq!([prompts(t, "a").len(), prompts(t, "b").len()], [2, 1]);
    }

    fn assert_retried_once_on_a(t: &Team) {
        passes(t, &[TA, TA + 10_000]);
        let rows: Vec<(String, String, String)> = works(t)
            .iter()
            .map(|(_, w)| {
                (
                    w.id.as_str().to_owned(),
                    w.outcome.unwrap().as_str().to_owned(),
                    usd(w),
                )
            })
            .collect();
        let row = |id: &str, outcome: &str, usd: &str| {
            (id.to_owned(), outcome.to_owned(), usd.to_owned())
        };
        let expected = [
            row("sess-a:turn-1", "limited", "0.0003"),
            row("sess-b:turn-2", "limited", "0.002"),
            row("sess-a:turn-3", "limited", "0.0006"),
            row("sess-a:turn-4", "done", "0.0009"),
        ];
        assert_eq!(rows, expected);
        assert_eq!(prompts(t, "a"), ["sess-a", "sess-a", "sess-a"]);
    }

    #[test]
    fn legacy_working_after_a_commit_repairs_without_appending_across_two_restarts() {
        let (t, state, launch) = committed_a3();
        seed_working(&t, 2, &launch, 1);
        let err = passes(&t, &[T0 + 100_000]);
        assert!(!err.contains("COMPLETION_CONFLICT"), "{err}");
        assert_repaired_a3(&t, &state);
        let repaired = files(&t);
        let projected = repaired[1].clone();
        passes(&t, &[T0 + 110_000]);
        assert_eq!(files(&t), repaired);

        seed_working(&t, 2, &projected, 1);
        passes(&t, &[T0 + 120_000]);
        assert_repaired_a3(&t, &state);
        passes(&t, &[T0 + 130_000]);
        assert_eq!(files(&t), repaired);
        assert_retried_once_on_a(&t);
    }

    #[test]
    fn legacy_idle_at_n_before_its_outcome_save_finishes_only_the_missing_turn() {
        let (t, state, launch) = committed_a3();
        fs::write(state_file(&t, "turns"), launch.to_string()).unwrap();
        passes(&t, &[T0 + 100_000]);
        assert_repaired_a3(&t, &state);
        let repaired = files(&t);
        passes(&t, &[T0 + 110_000]);
        assert_eq!(files(&t), repaired);
        assert_retried_once_on_a(&t);
    }

    #[test]
    fn legacy_working_with_a_committed_ask_stays_asked() {
        let t = a_then_b();
        passes(&t, &[T0]);
        let asked = (PROFILE_A, "sess-a", WorkOutcome::Asked);
        record(&t, SEAT, "sess-a:turn-3", Some(asked));
        let launch = launch_record(&t, 2);
        seed_working(&t, 2, &launch, 0);
        passes(&t, &[T0 + 70_000, TB + 10_000]);
        assert_eq!(told(&t), (TurnPhase::Asked, String::from("turn:3")));
        assert_eq!(t.home.read_seat_state(SEAT).unwrap().completed_turns, 3);
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
        assert_eq!(ids(&t).len(), 3);
    }

    #[test]
    fn legacy_working_controls_keep_idle_stops_unresolved_launches_and_conflicts() {
        let t = a_then_b();
        passes(&t, &[T0]);
        let mut stuck = launch_record(&t, 2);
        stuck["phase"] = json!("stuck");
        stuck["reason"] = json!({ "kind": "ended-idle-without-acting" });
        seed_working(&t, 2, &stuck, 0);
        let err = passes(&t, &[T0 + 70_000]);
        assert!(!err.contains("ERROR"), "{err}");
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
        assert_eq!(
            t.home.read_turn(SEAT).unwrap().unwrap().phase,
            TurnPhase::Stuck
        );

        let launch = launch_record(&t, 2);
        seed_working(&t, 2, &launch, 0);
        edit_json(&state_file(&t, "seats"), |s| {
            s["launchUnresolved"] = json!(true);
        });
        let err = passes(&t, &[T0 + 80_000]);
        assert!(!err.contains("ERROR"), "{err}");
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
        let turn = t.home.read_turn(SEAT).unwrap().unwrap();
        assert_eq!(turn.phase, TurnPhase::Stuck);

        seed_working(&t, 2, &launch, 0);
        edit_json(&state_file(&t, "seats"), |s| {
            s["launchUnresolved"] = json!(false);
        });
        let later = (PROFILE_A, "sess-a", WorkOutcome::Done);
        record(&t, SEAT, "sess-a:turn-4", Some(later));
        let err = passes(&t, &[T0 + 90_000]);
        assert!(
            err.contains("turn 4 is committed as sess-a:turn-4"),
            "{err}"
        );
        let state = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(
            (state.last_state, state.completed_turns),
            (RunnerState::Working, 2)
        );
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
    }

    #[test]
    fn legacy_warm_idle_passes_read_no_seat_work() {
        let t = team("legacy-warm-idle", &[ended("end_turn", 100)], None, 1);
        passes(&t, &[T0, T0 + 1_000]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        let loaded = load_host_state(&t.dir).unwrap();
        let mut session =
            HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None).join_turns();
        let pass = |session: &mut HostSession, at: i64| {
            let clock = ManualClock::new(TimestampMs::new(at));
            session
                .run_loaded_pass_with_clock(&clock, &mut Vec::new())
                .unwrap();
        };
        pass(&mut session, T0 + 2_000);
        let cold = SEAT_WORK_READS.load(Ordering::SeqCst);
        for step in 1..=5 {
            pass(&mut session, T0 + 2_000 + step * 10_000);
        }
        drop(session.close(&mut Vec::new()));
        assert_eq!(SEAT_WORK_READS.load(Ordering::SeqCst), cold);
        assert_eq!(prompts(&t, "a").len(), 1);
    }

    const SHIFTED: &str = "const shifted: typeof acpRuntime = { ...acpRuntime, dispatch: (pt, a, w) => { const r = acpRuntime.dispatch(pt, a, w); return pt === \"runtime:outcome\" ? { ...(r as object), session: \"sess-shift\" } : r; } };\n";

    fn edit_installation(t: &Team, from: &str, to: &str) {
        let path = t.dir.join("installation.ts");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(from));
        fs::write(&path, text.replace(from, to)).unwrap();
        update(&t.dir, &t.env);
    }

    fn assert_blocked(t: &Team, before: &[Value; 2], err: &str, detail: &str) {
        let line = format!("seat s-000001: COMPLETION_CONFLICT: seat s-000001: {detail}");
        assert!(err.contains(&line), "{err}");
        let [mut state, turn] = files(t);
        let marked = state.as_object_mut().unwrap().remove("completionConflict");
        assert!(marked.unwrap().as_str().unwrap().contains(detail));
        assert_eq!([state, turn], *before);
    }

    fn idle_a3_on(session: &str) -> Team {
        let (t, _, launch) = committed_a3();
        fs::write(state_file(&t, "turns"), launch.to_string()).unwrap();
        edit_json(&state_file(&t, "seats"), |s| {
            s["profileSessions"][PROFILE_A] = json!(session);
        });
        t
    }

    #[test]
    fn a_cold_session_conflict_blocks_its_idle_seat_until_the_evidence_agrees() {
        let t = idle_a3_on("sess-other");
        let before = files(&t);
        let err = passes(&t, &[TA, TA + 10_000]);
        let detail = "sess-a:turn-3 ran on another session than sess-other";
        assert_blocked(&t, &before, &err, detail);
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [2, 1]);
        assert_eq!(ids(&t).len(), 3);
        edit_json(&state_file(&t, "seats"), |s| {
            s["profileSessions"][PROFILE_A] = json!("sess-a");
        });
        assert_retried_once_on_a(&t);
        let state = t.home.read_seat_state(SEAT).unwrap();
        assert!(state.completion_conflict.is_none());
    }

    #[test]
    fn a_blocked_seat_keeps_its_files_and_grant_through_displacement() {
        let t = idle_a3_on("sess-other");
        passes(&t, &[TA]);
        let before = files(&t);
        edit_installation(&t, "by: \"case\"", "by: \"all\"");
        let err = passes(&t, &[TA + 10_000, TA + 20_000]);
        assert!(
            err.contains("ran on another session than sess-other"),
            "{err}"
        );
        assert_eq!(files(&t), before);
        let own = calls(&t, "a", "session/prompt");
        assert_eq!(
            own.iter()
                .filter(|c| c["seat"].as_str().unwrap().ends_with(SEAT))
                .count(),
            2
        );
    }

    #[test]
    fn a_turn_record_naming_another_seat_blocks_without_writing_either_seat() {
        let (t, _, mut launch) = committed_a3();
        launch["seat"] = json!("s-000002");
        seed_working(&t, 2, &launch, 1);
        let before = files(&t);
        let err = passes(&t, &[T0 + 100_000, TA + 10_000]);
        assert_blocked(&t, &before, &err, "its turn record names seat s-000002");
        assert!(!t.home.state_dir.join("turns/s-000002.json").exists());
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [2, 1]);
    }

    #[test]
    fn an_idle_count_with_no_committed_turn_blocks_instead_of_launching() {
        let t = a_then_b();
        passes(&t, &[T0]);
        record(&t, SEAT, "other:turn-3", None);
        let mut launch = launch_record(&t, 2);
        launch["digest"] = json!("stale");
        fs::write(state_file(&t, "turns"), launch.to_string()).unwrap();
        edit_json(&state_file(&t, "seats"), |s| {
            (s["lastState"], s["completedTurns"]) = (json!("idle"), json!(3));
        });
        let before = files(&t);
        let err = passes(&t, &[TA, TA + 10_000]);
        assert_blocked(
            &t,
            &before,
            &err,
            "turn 3 is counted but no work commits it",
        );
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2", "other:turn-3"]);
    }

    #[test]
    fn a_done_turn_cannot_settle_an_asked_record() {
        let t = a_then_b();
        passes(&t, &[T0]);
        let done = (PROFILE_A, "sess-a", WorkOutcome::Done);
        record(&t, SEAT, "sess-a:turn-3", Some(done));
        let mut asked = launch_record(&t, 3);
        (asked["phase"], asked["thread"]) = (json!("asked"), json!("sess-a"));
        seed_working(&t, 2, &asked, 0);
        let before = files(&t);
        let err = passes(&t, &[T0 + 70_000, TB + 10_000]);
        let detail = "sess-a:turn-3 is committed without its launch record";
        assert_blocked(&t, &before, &err, detail);
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
    }

    #[test]
    fn a_limited_turn_whose_cooldown_was_not_saved_blocks_without_a_machine() {
        let (t, _, launch) = committed_a3();
        fs::write(state_file(&t, "turns"), launch.to_string()).unwrap();
        edit_json(&state_file(&t, "seats"), |s| {
            s["profileRetryAfterMs"][PROFILE_A] = json!(T0 + 60_000);
        });
        let before = files(&t);
        let err = passes(&t, &[TA, TA + 10_000]);
        let detail = "sess-a:turn-3 was limited and its cooldown was not saved";
        assert_blocked(&t, &before, &err, detail);
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [2, 1]);
    }

    #[test]
    fn a_stale_working_flag_after_a_completed_turn_launches_nothing() {
        let t = team("stale-working", &[ended("end_turn", 100)], None, 1);
        passes(&t, &[T0]);
        edit_json(&state_file(&t, "seats"), |s| {
            s["lastState"] = json!("working");
        });
        let err = passes(&t, &[T0 + 5_000, T0 + 10_000]);
        assert!(!err.contains("ERROR"), "{err}");
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        assert_eq!(prompts(&t, "a").len(), 1);
    }

    #[test]
    fn a_turn_is_recorded_under_the_session_it_prompted_whatever_its_outcome_names() {
        let a = [ended("max_tokens", 100), ended("end_turn", 200)];
        let t = team("shifted-outcome", &a, None, 1);
        passes(&t, &[T0]);
        let shifted = format!("{SHIFTED}export const acme");
        edit_installation(&t, "export const acme", &shifted);
        edit_installation(&t, "runtimes: [acpRuntime]", "runtimes: [shifted]");
        record(&t, SEAT, "sess-shift:turn-2", None);
        let err = passes(&t, &[T0 + 5_000]);
        assert!(!err.contains("ERROR"), "{err}");
        let expected = ["sess-a:turn-1", "sess-shift:turn-2", "sess-a:turn-2"];
        assert_eq!(ids(&t), expected);
        let state = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(state.completed_turns, 2);
        assert_eq!(state.profile_sessions[PROFILE_A], "sess-a");
    }

    fn session_pass(session: &mut HostSession, at: i64, err: &mut Vec<u8>) {
        let clock = ManualClock::new(TimestampMs::new(at));
        drop(session.run_loaded_pass_with_clock(&clock, err));
    }

    fn stale_idle_a3(session: &str) -> Team {
        let t = idle_a3_on(session);
        edit_json(&state_file(&t, "turns"), |r| {
            (r["digest"], r["debtDigests"]) = (json!("stale"), json!(["earlier"]));
        });
        t
    }

    fn live_limited_a3(pgid: u32) -> (Team, [Value; 2]) {
        let t = stale_idle_a3("sess-a");
        edit_config(&t, "mode: \"turn\"", "mode: \"live\"");
        edit_json(&state_file(&t, "seats"), |s| {
            s["activePgid"] = json!(pgid);
            s["profileRetryAfterMs"][PROFILE_A] = json!(T0 + 60_000);
        });
        let before = files(&t);
        (t, before)
    }

    #[test]
    fn a_live_seat_whose_crashed_adapter_is_gone_is_recovered_before_it_launches() {
        let (t, mut before) = live_limited_a3(2_000_000_000);
        before[0].as_object_mut().unwrap().remove("activePgid");
        let err = passes(&t, &[TA, TA + 10_000, TA + 20_000]);
        let detail = "sess-a:turn-3 was limited and its cooldown was not saved";
        assert_blocked(&t, &before, &err, detail);
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [2, 1]);
    }

    #[test]
    fn a_busy_seat_lock_keeps_recovery_pending_into_the_next_pass() {
        let t = stale_idle_a3("sess-other");
        let before = files(&t);
        let loaded = load_host_state(&t.dir).unwrap();
        let mut session =
            HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None).join_turns();
        let mut err = Vec::new();
        let files_power = t.home.state_files().unwrap();
        let held = files_power.try_lock(&format!("seats/{SEAT}.lock")).unwrap();
        assert!(held.is_some());
        session_pass(&mut session, TA, &mut err);
        drop(held);
        session_pass(&mut session, TA + 10_000, &mut err);
        drop(session.close(&mut err));
        let err = String::from_utf8(err).unwrap();
        assert!(err.contains("SEAT_BUSY"), "{err}");
        let detail = "sess-a:turn-3 ran on another session than sess-other";
        assert_blocked(&t, &before, &err, detail);
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [2, 1]);
    }

    #[test]
    fn a_turn_with_no_adapter_session_is_recorded_under_the_seat() {
        let a = [ended("max_tokens", 100), ended("end_turn", 200)];
        let t = team("sessionless-turn", &a, None, 1);
        passes(&t, &[T0]);
        edit_config(&t, "acct-a", "acct-z");
        let shifted = format!("{SHIFTED}export const acme");
        edit_installation(&t, "export const acme", &shifted);
        edit_installation(&t, "runtimes: [acpRuntime]", "runtimes: [shifted]");
        edit_json(&t.dir.join("a.json"), |c| c["noSession"] = json!(true));
        record(&t, SEAT, "sess-shift:turn-2", None);
        passes(&t, &[T0 + 5_000]);
        let expected = ["sess-a:turn-1", "sess-shift:turn-2", "s-000001:turn-2"];
        assert_eq!(ids(&t), expected);
        let state = t.home.read_seat_state(SEAT).unwrap();
        assert_eq!(state.completed_turns, 2);
        assert!(!state.profile_sessions.values().any(|s| s == "sess-shift"));
    }

    #[test]
    fn a_done_turn_found_at_restart_clears_the_failure_it_ended() {
        let a = [limited(T0 + 60_000, 100), ended("end_turn", 200)];
        let t = team("idle-done-cleanup", &a, None, 1);
        passes(&t, &[T0]);
        let errors = t.home.state_dir.join("runner-errors.json");
        let failed = fs::read_to_string(&errors).unwrap();
        assert!(read_json(&errors).get(SEAT).is_some());
        passes(&t, &[T0 + 60_000]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-a:turn-2"]);
        assert!(read_json(&errors).get(SEAT).is_none());
        fs::write(&errors, failed).unwrap();
        passes(&t, &[T0 + 70_000]);
        assert!(read_json(&errors).get(SEAT).is_none());
        assert_eq!(ids(&t).len(), 2);
    }

    fn spawn_live_group() -> (GrantedStdioProcess, u32) {
        let args = vec![String::from("-c"), String::from("echo ready; sleep 60")];
        let allowed = AllowedCommand::new("/bin/sh", args.clone()).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![allowed],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let mut group = power.spawn_stdio("/bin/sh", &args).unwrap();
        assert_eq!(group.read_line().unwrap().as_deref(), Some("ready"));
        let pgid = group.pgid().unwrap();
        assert!(!is_pgid_gone(pgid));
        (group, pgid)
    }

    fn end_group(mut group: GrantedStdioProcess, pgid: u32) {
        assert!(group.terminate_group());
        assert!(is_pgid_gone(pgid));
    }

    fn own_prompts(t: &Team) -> usize {
        let all = calls(t, "a", "session/prompt");
        all.iter()
            .filter(|c| c["seat"].as_str().unwrap().ends_with(SEAT))
            .count()
    }

    fn assert_stuck_over(t: &Team, launch: &Value) {
        let turn = read_json(&state_file(t, "turns"));
        assert_eq!(turn["reason"]["kind"], "turn-exit-unproven", "{turn}");
        assert_eq!(&turn["prior"], launch);
    }

    #[test]
    fn a_crashed_live_adapter_keeps_a_committed_ask_through_its_exit() {
        let t = a_then_b();
        passes(&t, &[T0]);
        let asked = (PROFILE_A, "sess-a", WorkOutcome::Asked);
        record(&t, SEAT, "sess-a:turn-3", Some(asked));
        seed_working(&t, 2, &launch_record(&t, 2), 0);
        edit_config(&t, "mode: \"turn\"", "mode: \"live\"");
        let (group, pgid) = spawn_live_group();
        edit_json(&state_file(&t, "seats"), |s| s["activePgid"] = json!(pgid));
        let before = files(&t);
        passes(&t, &[T0 + 70_000]);
        assert_eq!(files(&t)[0], before[0]);
        assert_stuck_over(&t, &before[1]);
        end_group(group, pgid);
        passes(&t, &[TB + 10_000, TB + 20_000]);
        assert_eq!(told(&t), (TurnPhase::Asked, String::from("turn:3")));
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [1, 1]);
        assert_eq!(ids(&t).len(), 3);
    }

    #[test]
    fn a_crashed_live_adapter_after_a_done_turn_prompts_nothing_on_unchanged_work() {
        let t = team("live-done", &[ended("end_turn", 100)], None, 1);
        edit_config(&t, "mode: \"turn\"", "mode: \"live\"");
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        let (group, pgid) = spawn_live_group();
        edit_json(&state_file(&t, "seats"), |s| s["activePgid"] = json!(pgid));
        let turn = read_json(&state_file(&t, "turns"));
        passes(&t, &[T0 + 10_000, T0 + 15_000]);
        assert_stuck_over(&t, &turn);
        end_group(group, pgid);
        passes(&t, &[T0 + 20_000, T0 + 30_000]);
        assert_eq!(prompts(&t, "a").len(), 1);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
    }

    const UNSAVED: &str = "sess-a:turn-3 was limited and its cooldown was not saved";

    fn kept_through_exit(t: &Team, (group, pgid): (GrantedStdioProcess, u32)) -> [String; 2] {
        let mut before = files(t);
        let live = passes(t, &[TA]);
        let [state, turn] = files(t);
        assert_eq!(state, before[0]);
        assert_eq!(turn.get("prior").unwrap_or(&turn), &before[1]);
        end_group(group, pgid);
        before[0].as_object_mut().unwrap().remove("activePgid");
        let gone = passes(t, &[TA + 10_000, TA + 20_000]);
        let [mut state, turn] = files(t);
        let marked = state.as_object_mut().unwrap().remove("completionConflict");
        assert!(marked.unwrap().as_str().unwrap().contains(UNSAVED));
        assert_eq!([state, turn], before);
        assert_eq!(own_prompts(t), 2);
        [live, gone]
    }

    #[test]
    fn displacement_keeps_a_crashed_live_launch_until_its_missing_cooldown_blocks() {
        let (group, pgid) = spawn_live_group();
        let (t, _) = live_limited_a3(pgid);
        edit_installation(&t, "by: \"case\"", "by: \"all\"");
        let [live, gone] = kept_through_exit(&t, (group, pgid));
        assert!(!live.contains(UNSAVED), "{live}");
        assert!(gone.contains(UNSAVED), "{gone}");
    }

    #[test]
    fn ended_seat_cleanup_keeps_a_crashed_live_launch_until_its_missing_cooldown_blocks() {
        let (group, pgid) = spawn_live_group();
        let (t, _) = live_limited_a3(pgid);
        let loaded = load_host_state(&t.dir).unwrap();
        let mut opened = open_home_trail(&t.home, TrailMode::ReadWriteLazy).unwrap();
        let sid = SeatId::new(SEAT).unwrap();
        with_trail(&mut opened, loaded.config.spec.cases(), |tr| {
            tr.engine
                .close_seat(&sid)
                .map(drop)
                .map_err(|e| e.to_string())
        })
        .unwrap();
        drop(opened);
        let [_, gone] = kept_through_exit(&t, (group, pgid));
        assert!(!gone.contains("ERROR"), "{gone}");
    }

    #[test]
    fn a_repaired_done_turn_keeps_a_later_end_failure_and_its_backoff() {
        let t = team("end-backoff", &[ended("end_turn", 100)], None, 1);
        passes(&t, &[T0]);
        let failing = "const ending: typeof acpRuntime = { ...acpRuntime, dispatch: (pt, a, w) => { if (pt === \"runtime:end\") throw new Error(\"end failed\"); return acpRuntime.dispatch(pt, a, w); } };\nexport const acme";
        edit_installation(&t, "export const acme", failing);
        edit_installation(&t, "runtimes: [acpRuntime]", "runtimes: [ending]");
        edit_installation(&t, "by: \"case\"", "by: \"all\"");
        let loaded = load_host_state(&t.dir).unwrap();
        let mut session =
            HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None).join_turns();
        let mut err = Vec::new();
        let errors = t.home.state_dir.join("runner-errors.json");
        session_pass(&mut session, T0 + 10_000, &mut err);
        let failed = read_json(&errors)[SEAT].clone();
        assert_eq!(failed["operation"], "end", "{failed}");
        session_pass(&mut session, T0 + 10_001, &mut err);
        assert_eq!(read_json(&errors)[SEAT], failed);
        let due: i64 = serde_json::from_value(failed["nextRetryAtMs"].clone()).unwrap();
        session_pass(&mut session, due, &mut err);
        drop(session.close(&mut err));
        let again = &read_json(&errors)[SEAT];
        assert_eq!(again["consecutiveFailures"], 2, "{again}");
        assert_eq!(again["firstFailedAtMs"], failed["firstFailedAtMs"]);
    }
}
