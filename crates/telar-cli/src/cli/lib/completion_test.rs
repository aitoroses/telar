#[cfg(test)]
mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::crash_seam_test::crash_seam::{CompletionStop, stop_completion};
    use super::super::draft::{TrailMode, open_home_trail};
    use super::super::home::{
        CliEnv, InstallationHome, RUNNER_ERRORS, RunnerErrorRecord, Terminal,
    };
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_core::trail::{Fact, TrailStore as _, Work};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::format_utc_iso;

    const T0: i64 = 1_797_069_600_000;
    const SEAT: &str = "s-000001";
    const STOPS: [CompletionStop; 4] = [
        CompletionStop::BeforeCommit,
        CompletionStop::AfterCommit,
        CompletionStop::AfterState,
        CompletionStop::BeforeRemove,
    ];

    const FAKE_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
cnt_path = cfg["counter"]
idx = int(open(cnt_path).read().strip()) if os.path.exists(cnt_path) else 0
turn = cfg["turns"][min(idx, len(cfg["turns"]) - 1)]
sid = cfg["session"]
models = {"currentModelId": "model-a"}
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        res = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
    elif m == "session/new":
        res = {"sessionId": sid, "models": models}
    elif m == "session/load":
        sid = msg["params"]["sessionId"]
        res = {"sessionId": sid, "models": models}
    elif m == "session/prompt":
        open(cnt_path, "w").write(str(idx + 1))
        if "corrupt" in turn:
            open(turn["corrupt"], "w").write("{ not json")
        with open(cfg["log"], "a", encoding="utf-8") as log:
            log.write(json.dumps({"session": sid, "method": m}) + "\n")
        res = {"stopReason": turn.get("stopReason", "end_turn"), "usage": turn["usage"]}
        if "retryAfter" in turn:
            res["retryAfter"] = turn["retryAfter"]
    else:
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

    const INSTALLATION: &str = "import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\nimport { acpRuntime } from \"telar/std\";\nconst reviewer = role(\"reviewer\", { view: \"all\" });\nconst ops = defineClass(\"ops\", { authorized: [reviewer] });\nconst empty = contract(\"empty\", {});\nconst review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\nexport const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\nexport const { declare, call } = acme;\n";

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

    fn write_config(t: &Team, profiles: &[&str]) {
        let names = profiles.join(", ");
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Recovery\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: [{names}] }} }} }} }} as never);\n"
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

    fn two_profile_team(tag: &str, a: &[Value], b: &[Value]) -> (Team, [String; 2]) {
        let root = scratch(tag).unwrap();
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let exe = team.join("fake-acp");
        fs::write(&exe, FAKE_ACP_PY).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(team.join("installation.ts"), INSTALLATION).unwrap();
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
        let profiles = [profile_json(&team, "a", a), profile_json(&team, "b", b)];
        let home = InstallationHome::resolve("acme", &env).unwrap();
        let t = Team {
            _root: root,
            dir: team,
            env,
            home,
        };
        write_config(&t, &[&profiles[0], &profiles[1]]);
        t.home.ensure_created(&t.dir).unwrap();
        (t, profiles)
    }

    fn passes(t: &Team, at_ms: &[i64]) {
        let loaded = load_host_state(&t.dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &t.home).unwrap();
        let mut session =
            HostSession::from_loaded(t.dir.clone(), loaded, t.home.clone(), None).join_turns();
        for at in at_ms {
            let clock = ManualClock::new(TimestampMs::new(*at));
            drop(session.run_loaded_pass_with_clock(&clock, &mut Vec::new()));
        }
        drop(session.close(&mut Vec::new()));
    }

    fn prompts(t: &Team, name: &str) -> Vec<String> {
        let log = t.dir.join(format!("acp-{name}.jsonl"));
        fs::read_to_string(log)
            .unwrap_or_default()
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["session"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    fn works(t: &Team) -> Vec<Work> {
        let opened = open_home_trail(&t.home, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        entries
            .into_iter()
            .filter_map(|raw| raw.check().ok())
            .filter_map(|e| {
                if let Fact::WorkRecorded { work, .. } = e.fact() {
                    return Some(work.clone());
                }
                None
            })
            .collect()
    }

    fn reading(work: &Work, key: &str) -> String {
        let ev = work.evidence.as_ref().unwrap();
        let found = ev.readings.iter().find(|(k, _)| k.as_str() == key).unwrap();
        found.1.as_str().to_owned()
    }

    fn work_rows(t: &Team) -> Vec<[String; 7]> {
        works(t)
            .iter()
            .map(|w| {
                [
                    w.id.as_str().to_owned(),
                    w.session.as_ref().unwrap().as_str().to_owned(),
                    w.profile.as_ref().unwrap().as_str().to_owned(),
                    w.outcome.unwrap().as_str().to_owned(),
                    reading(w, "tokens.input"),
                    reading(w, "tokens.output"),
                    reading(w, "usd"),
                ]
            })
            .collect()
    }

    fn row(id: &str, outcome: &str, input: u64, usd: &str) -> [String; 7] {
        let session = id.split(':').next().unwrap();
        let account = session.replace("sess-", "acct-");
        [
            id.to_owned(),
            session.to_owned(),
            format!("telar.std/runtime/acp/1@{account}"),
            outcome.to_owned(),
            input.to_string(),
            (input / 10).to_string(),
            usd.to_owned(),
        ]
    }

    fn total_micro_usd(rows: &[[String; 7]]) -> u64 {
        rows.iter()
            .map(|r| {
                let frac = r[6].strip_prefix("0.").unwrap();
                format!("{frac:0<6}").parse::<u64>().unwrap()
            })
            .sum()
    }

    fn pending_file(t: &Team) -> PathBuf {
        t.home.state_dir.join(format!("completions/{SEAT}.json"))
    }

    fn stopped_at(t: &Team, stop: CompletionStop, at_ms: i64) {
        stop_completion(&t.home, stop);
        passes(t, &[at_ms]);
        assert!(pending_file(t).exists(), "{stop:?}");
    }

    fn assert_held(t: &Team, stop: CompletionStop, prompts_ab: [usize; 2], facts: usize) {
        let expected = facts.saturating_sub(usize::from(stop == CompletionStop::BeforeCommit));
        assert_eq!(works(t).len(), expected, "{stop:?}");
        assert_eq!(
            [prompts(t, "a").len(), prompts(t, "b").len()],
            prompts_ab,
            "{stop:?}"
        );
    }

    fn limited_a_after_b(tag: &str, stop: CompletionStop) -> Team {
        let ta = T0 + 300_000;
        let a = [
            limited(T0 + 60_000, 100),
            limited(ta, 200),
            ended("end_turn", 300),
        ];
        let b = [limited(T0 + 600_000, 400), ended("end_turn", 500)];
        let (t, _) = two_profile_team(tag, &a, &b);
        passes(&t, &[T0]);
        assert_eq!(works(&t).len(), 2);
        stopped_at(&t, stop, T0 + 60_000);
        assert_held(&t, stop, [2, 1], 3);
        stopped_at(&t, stop, T0 + 70_000);
        assert_held(&t, stop, [2, 1], 3);
        t
    }

    #[test]
    fn completion_recovery_limited_cooldowns_hold_at_every_stop() {
        for stop in STOPS {
            let t = limited_a_after_b(&format!("completion-limited-{stop:?}"), stop);
            passes(&t, &[T0 + 299_000]);
            assert!(!pending_file(&t).exists());
            assert_eq!(works(&t).len(), 3, "{stop:?}");
            assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [2, 1]);
            let state = t.home.read_seat_state(SEAT).unwrap();
            assert_eq!(state.completed_turns, 3);
            let cooling: Vec<i64> = state.profile_retry_after_ms.values().copied().collect();
            assert_eq!(cooling, [T0 + 300_000, T0 + 600_000], "{stop:?}");

            passes(&t, &[T0 + 300_000]);
            assert_eq!(prompts(&t, "a"), ["sess-a", "sess-a", "sess-a"], "{stop:?}");
            assert_eq!(prompts(&t, "b"), ["sess-b"]);
            let rows = work_rows(&t);
            let expected = [
                row("sess-a:turn-1", "limited", 100, "0.0003"),
                row("sess-b:turn-2", "limited", 400, "0.002"),
                row("sess-a:turn-3", "limited", 200, "0.0006"),
                row("sess-a:turn-4", "done", 300, "0.0009"),
            ];
            assert_eq!(rows, expected, "{stop:?}");
            assert_eq!(total_micro_usd(&rows), 3_800);
        }
    }

    fn limited_a_with_b_ready(tag: &str, stop: CompletionStop, order: [usize; 2]) -> Team {
        let a = [limited(T0 + 60_000, 100), limited(T0 + 600_000, 200)];
        let b = [limited(T0 + 120_000, 400), ended("end_turn", 500)];
        let (t, profiles) = two_profile_team(tag, &a, &b);
        passes(&t, &[T0]);
        stopped_at(&t, stop, T0 + 60_000);
        write_config(&t, &order.map(|i| profiles[i].as_str()));
        stopped_at(&t, stop, T0 + 70_000);
        assert_held(&t, stop, [2, 1], 3);
        t
    }

    #[test]
    fn completion_recovery_failover_once_on_the_eligible_profile() {
        for order in [[0, 1], [1, 0]] {
            for stop in STOPS {
                let tag = format!("completion-failover-{stop:?}-{}", order[0]);
                let t = limited_a_with_b_ready(&tag, stop, order);
                passes(&t, &[T0 + 130_000, T0 + 140_000]);
                passes(&t, &[T0 + 150_000]);
                assert_eq!(prompts(&t, "a"), ["sess-a", "sess-a"], "{stop:?} {order:?}");
                assert_eq!(prompts(&t, "b"), ["sess-b", "sess-b"], "{stop:?} {order:?}");
                let rows = work_rows(&t);
                let expected = [
                    row("sess-a:turn-1", "limited", 100, "0.0003"),
                    row("sess-b:turn-2", "limited", 400, "0.002"),
                    row("sess-a:turn-3", "limited", 200, "0.0006"),
                    row("sess-b:turn-4", "done", 500, "0.0025"),
                ];
                assert_eq!(rows, expected, "{stop:?} {order:?}");
                assert_eq!(total_micro_usd(&rows), 5_400);
            }
        }
    }

    #[test]
    fn completion_recovery_failover_once_counts_a_failed_turn_once() {
        for stop in STOPS {
            let tag = format!("completion-failed-{stop:?}");
            let (t, _) = two_profile_team(&tag, &[ended("max_tokens", 100)], &[]);
            stopped_at(&t, stop, T0);
            stopped_at(&t, stop, T0 + 1_000);
            edit_config(&t, "pollIntervalMs: 5000", "pollIntervalMs: 15000");
            passes(&t, &[T0 + 2_000, T0 + 3_000]);
            assert!(!pending_file(&t).exists());
            assert_eq!(prompts(&t, "a").len(), 1, "{stop:?}");
            assert_eq!(works(&t).len(), 1, "{stop:?}");
            let errs: BTreeMap<String, RunnerErrorRecord> =
                t.home.read_state_map(RUNNER_ERRORS).unwrap();
            let rec = &errs[SEAT];
            assert_eq!(
                (rec.consecutive_failures, rec.next_retry_at_ms),
                (1, T0 + 5_000),
                "{stop:?}"
            );
            passes(&t, &[T0 + 5_000]);
            assert_eq!(prompts(&t, "a").len(), 2, "{stop:?}");
            assert_eq!(works(&t)[1].id.as_str(), "sess-a:turn-2");
        }
    }

    fn ids(t: &Team) -> Vec<String> {
        works(t).iter().map(|w| w.id.as_str().to_owned()).collect()
    }

    #[test]
    fn completion_recovery_failover_once_reconciles_state_saved_without_a_pending_result() {
        for stopped in [false, true] {
            let tag = format!("completion-legacy-{stopped}");
            let t = limited_a_after_b(&tag, CompletionStop::AfterCommit);
            fs::remove_file(pending_file(&t)).unwrap();
            if stopped {
                stop_completion(&t.home, CompletionStop::Orphan);
                passes(&t, &[T0 + 75_000]);
                assert_eq!(works(&t).len(), 3);
            }
            passes(&t, &[T0 + 80_000, T0 + 90_000]);
            let state = t.home.read_seat_state(SEAT).unwrap();
            assert_eq!(state.completed_turns, 4, "{stopped}");
            let expected = [
                "sess-a:turn-1",
                "sess-b:turn-2",
                "sess-a:turn-3",
                "sess-a:turn-4",
            ];
            assert_eq!(ids(&t), expected, "{stopped}");
            assert_eq!(prompts(&t, "a"), ["sess-a", "sess-a", "sess-a"]);
        }
    }

    #[test]
    fn completion_recovery_failover_once_relaunches_a_launch_stopped_before_admission() {
        let t = limited_a_after_b("completion-relaunch", CompletionStop::BeforeCommit);
        fs::remove_file(pending_file(&t)).unwrap();
        stop_completion(&t.home, CompletionStop::Orphan);
        passes(&t, &[T0 + 80_000]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2"]);
        passes(&t, &[T0 + 90_000, T0 + 100_000]);
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2", "sess-a:turn-3"]);
        assert_eq!(prompts(&t, "a"), ["sess-a", "sess-a", "sess-a"]);
        assert_eq!(works(&t)[2].outcome.unwrap().as_str(), "done");
    }

    fn assert_seat_kept(t: &Team, at_ms: i64) {
        passes(t, &[at_ms, at_ms.saturating_add(10_000)]);
        assert!(pending_file(t).exists());
        assert_eq!(works(t).len(), 2);
        assert_eq!([prompts(t, "a").len(), prompts(t, "b").len()], [2, 1]);
        assert!(t.home.state_dir.join(format!("seats/{SEAT}.json")).exists());
    }

    #[test]
    fn completion_pending_integrity_keeps_a_conflicting_seat_from_starting() {
        let t = limited_a_after_b("completion-integrity", CompletionStop::BeforeCommit);
        let path = pending_file(&t);
        let staged = fs::read_to_string(&path).unwrap();
        let observed = serde_json::from_str::<Value>(&staged).unwrap()["observedAtMs"].clone();
        let tampered = [
            ("/turnsBefore", json!(0)),
            ("/turnsBefore", json!(3)),
            ("/work/session", json!("sess-b")),
            ("/launch/toldTurn", json!("turn:3")),
            ("/profile", json!("wrong-profile")),
            ("/holder/account", json!("acct-b")),
            ("/outcome/retry_after_ms", Value::Null),
            ("/outcome/retry_after_ms", observed),
        ];
        for (field, value) in tampered {
            let mut doc: Value = serde_json::from_str(&staged).unwrap();
            *doc.pointer_mut(field).unwrap() = value;
            fs::write(&path, doc.to_string()).unwrap();
            assert_seat_kept(&t, T0 + 400_000);
        }
        fs::write(&path, &staged).unwrap();
        let seat_file = t.home.state_dir.join(format!("seats/{SEAT}.json"));
        let seat_state = fs::read_to_string(&seat_file).unwrap();
        let mut advanced: Value = serde_json::from_str(&seat_state).unwrap();
        advanced["completedTurns"] = json!(3);
        fs::write(&seat_file, advanced.to_string()).unwrap();
        assert_seat_kept(&t, T0 + 450_000);
        fs::write(&seat_file, &seat_state).unwrap();
        fs::write(&path, "{ not json").unwrap();
        assert_seat_kept(&t, T0 + 500_000);
        fs::write(&path, &staged).unwrap();
        passes(&t, &[T0 + 590_000]);
        assert!(!path.exists());
        assert_eq!(works(&t).len(), 4);
        assert_eq!(works(&t)[3].id.as_str(), "sess-a:turn-4");
    }

    const MACHINE_TS: &str = "import { machine as std } from \"telar/std\";\nexport const machine = std.withReaders({ sample: (_, at) => ({ kind: \"observed\", observedAt: at, windows: [{ id: \"sample\", usedFraction: 0.1 }] }) });\nexport const { declare, call } = machine;\n";

    const MACHINE_CONFIG: &str = "import { machine } from \"./installation.ts\";\nexport default machine.config({ name: \"machine\", capacity: { turns: 1 }, accounts: { \"acct-a\": { provider: \"sample\", cap: 1 } }, installations: { acme: { accounts: [\"acct-a\"] } }, policy: { spend: [], quota: { refreshMs: 5000, staleAfterMs: 60000 }, leases: { heartbeatMs: 1000, expiresAfterMs: 2000 } } });\n";

    fn leased_team(tag: &str, before: impl FnOnce(&Team)) -> (Team, InstallationHome, i64) {
        let (t, profiles) = two_profile_team(tag, &[limited(T0 + 86_400_000_000, 100)], &[]);
        write_config(&t, &[&profiles[0]]);
        let dir = t.dir.join("../machine");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("installation.ts"), MACHINE_TS).unwrap();
        fs::write(dir.join("telar.config.ts"), MACHINE_CONFIG).unwrap();
        update(&dir, &t.env);
        let machine = InstallationHome::resolve("machine", &t.env).unwrap();
        machine.ensure_created(&dir).unwrap();
        let loaded = load_host_state(&dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &machine).unwrap();
        let mut session = HostSession::from_loaded(dir, loaded, machine.clone(), None);
        let clock = ManualClock::new(TimestampMs::new(T0));
        session
            .run_loaded_pass_with_clock(&clock, &mut Vec::new())
            .unwrap();
        drop(session.close(&mut Vec::new()));
        let opened = open_home_trail(&machine, TrailMode::ReadOnly).unwrap();
        let last = opened
            .engine
            .store()
            .read_all()
            .unwrap()
            .into_iter()
            .next_back();
        let at = last
            .unwrap()
            .check()
            .unwrap()
            .at()
            .as_i64()
            .saturating_add(5_000);
        drop(opened);
        edit_config(
            &t,
            "reviewer: { mode:",
            "reviewer: { machine: \"machine\", mode:",
        );
        before(&t);
        passes(&t, &[at]);
        assert_eq!(prompts(&t, "a").len(), 1);
        (t, machine, at)
    }

    fn lease_states(machine: &InstallationHome) -> Vec<String> {
        let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
        let leases = opened.engine.case_snapshots();
        let leases = leases.filter(|s| s.protocol().as_str() == "lease");
        leases.map(|s| s.state().as_str().to_owned()).collect()
    }

    fn assert_grant_kept(t: &Team, machine: &InstallationHome) {
        assert!(t.home.read_seat_state(SEAT).unwrap().lease.is_some());
        assert_eq!(lease_states(machine), ["granted"]);
        assert_eq!(ids(t), Vec::<String>::new());
    }

    #[test]
    fn completion_pending_integrity_keeps_the_grant_until_the_result_settles() {
        let stop = |stop| move |t: &Team| stop_completion(&t.home, stop);
        let (t, machine, at) = leased_team("completion-grant-stage", stop(CompletionStop::Stage));
        assert!(!pending_file(&t).exists());
        assert_grant_kept(&t, &machine);
        passes(&t, &[at.saturating_add(1), at.saturating_add(60_000)]);
        assert!(!pending_file(&t).exists());
        assert_grant_kept(&t, &machine);
        assert_eq!(prompts(&t, "a").len(), 1);
        let state = t.home.read_seat_state(SEAT).unwrap();
        let cooling: Vec<i64> = state.profile_retry_after_ms.values().copied().collect();
        assert_eq!(cooling, [T0 + 86_400_000_000]);

        let budget = stop(CompletionStop::BeforeCommit);
        let (t, machine, at) = leased_team("completion-grant-budget", budget);
        let path = pending_file(&t);
        let staged = fs::read_to_string(&path).unwrap();
        let mut doc: Value = serde_json::from_str(&staged).unwrap();
        doc["runnerRef"] = json!("r".repeat(2_000));
        doc["work"]["session"] = json!("r".repeat(2_000));
        fs::write(&path, doc.to_string()).unwrap();
        passes(&t, &[at.saturating_add(1_000)]);
        assert!(path.exists());
        assert_grant_kept(&t, &machine);
        fs::write(&path, &staged).unwrap();
        passes(&t, &[at.saturating_add(2_000)]);
        assert!(!path.exists());
        assert!(t.home.read_seat_state(SEAT).unwrap().lease.is_none());
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        assert_ne!(lease_states(&machine), ["granted"]);
        assert_eq!(prompts(&t, "a").len(), 1);
    }

    #[test]
    fn completion_recovery_failover_once_clears_an_exhaustion_when_b_joins_before_recovery() {
        for stop in STOPS {
            let a = [limited(T0 + 300_000, 100)];
            let tag = format!("completion-joined-{stop:?}");
            let (t, profiles) = two_profile_team(&tag, &a, &[ended("end_turn", 500)]);
            write_config(&t, &[&profiles[0]]);
            stopped_at(&t, stop, T0);
            write_config(&t, &[&profiles[0], &profiles[1]]);
            passes(&t, &[T0 + 10_000, T0 + 20_000]);
            assert!(!pending_file(&t).exists(), "{stop:?}");
            assert_eq!(prompts(&t, "a"), ["sess-a"], "{stop:?}");
            assert_eq!(prompts(&t, "b"), ["sess-b"], "{stop:?}");
            let rows = work_rows(&t);
            let expected = [
                row("sess-a:turn-1", "limited", 100, "0.0003"),
                row("sess-b:turn-2", "done", 500, "0.0025"),
            ];
            assert_eq!(rows, expected, "{stop:?}");
            let state = t.home.read_seat_state(SEAT).unwrap();
            let cooling: Vec<i64> = state.profile_retry_after_ms.values().copied().collect();
            assert_eq!(cooling, [T0 + 300_000], "{stop:?}");
        }
    }

    #[test]
    fn completion_pending_integrity_keeps_the_grant_when_staging_cannot_read_failures() {
        let (t, machine, at) = leased_team("completion-grant-errors", |t| {
            let cfg = t.dir.join("a.json");
            let mut doc: Value = serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
            doc["turns"][0]["corrupt"] = json!(t.home.state_dir.join(RUNNER_ERRORS));
            fs::write(&cfg, doc.to_string()).unwrap();
        });
        assert!(!pending_file(&t).exists());
        assert_grant_kept(&t, &machine);
        fs::write(t.home.state_dir.join(RUNNER_ERRORS), "{}").unwrap();
        passes(&t, &[at.saturating_add(1_000), at.saturating_add(60_000)]);
        assert_grant_kept(&t, &machine);
        assert_eq!(prompts(&t, "a").len(), 1);
    }

    #[test]
    fn completion_pending_integrity_refuses_a_second_commit_under_another_session() {
        let t = limited_a_after_b("completion-other-session", CompletionStop::AfterCommit);
        let path = pending_file(&t);
        let staged = fs::read_to_string(&path).unwrap();
        let mut doc: Value = serde_json::from_str(&staged).unwrap();
        doc["runnerRef"] = json!("sess-other");
        doc["work"]["session"] = json!("sess-other");
        fs::write(&path, doc.to_string()).unwrap();
        passes(&t, &[T0 + 80_000, T0 + 90_000]);
        assert!(path.exists());
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2", "sess-a:turn-3"]);
        assert_eq!([prompts(&t, "a").len(), prompts(&t, "b").len()], [2, 1]);
        fs::write(&path, &staged).unwrap();
        passes(&t, &[T0 + 100_000]);
        assert!(!path.exists());
        assert_eq!(ids(&t), ["sess-a:turn-1", "sess-b:turn-2", "sess-a:turn-3"]);
    }

    #[test]
    fn completion_pending_integrity_refuses_a_launch_whose_work_id_is_on_the_trail() {
        let a = [limited(T0 + 60_000, 100), ended("end_turn", 200)];
        let (t, profiles) = two_profile_team("completion-used-id", &a, &[]);
        write_config(&t, &[&profiles[0]]);
        passes(&t, &[T0]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
        let seat_file = t.home.state_dir.join(format!("seats/{SEAT}.json"));
        let mut seat: Value =
            serde_json::from_str(&fs::read_to_string(&seat_file).unwrap()).unwrap();
        seat.as_object_mut()
            .unwrap()
            .remove("completedTurns")
            .unwrap();
        fs::write(&seat_file, seat.to_string()).unwrap();
        passes(&t, &[T0 + 60_000, T0 + 70_000]);
        assert_eq!(prompts(&t, "a"), ["sess-a"]);
        assert_eq!(ids(&t), ["sess-a:turn-1"]);
    }
}
