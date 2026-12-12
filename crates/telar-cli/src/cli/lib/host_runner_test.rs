use super::host_runner::{ActiveSeatInfo, can_skip_idle_poll};
use telar_core::protocol::ExactJson;
use telar_core::seat::SeatKey;
use telar_core::world::TimestampMs;
use telar_std::host::{RunnerState, SeatRunnerState, SeatWork, StuckReason, TurnPhase, TurnRecord};

fn seat_info(debts: Vec<ExactJson>) -> ActiveSeatInfo {
    ActiveSeatInfo {
        id: String::from("s-000001"),
        role: String::from("worker"),
        binding: SeatKey::All,
        work: SeatWork {
            seat: String::from("s-000001"),
            debts,
            unread: Vec::new(),
            standing_only: false,
            standing_debts: Vec::new(),
        },
        cases: Vec::new(),
        work_cases: Vec::new(),
        debt_lines: Vec::new(),
        unread_lines: Vec::new(),
        wake_debts: Vec::new(),
    }
}

fn turn_record(seat: &ActiveSeatInfo, phase: TurnPhase, reason: Option<StuckReason>) -> TurnRecord {
    TurnRecord {
        seat: seat.id.clone(),
        thread: String::from("thread-1"),
        digest: seat.work.digest().unwrap(),
        told_turn: String::from("turn:1:w-1"),
        phase,
        cases: Vec::new(),
        debt_digests: seat.work.debt_digests().unwrap(),
        standing_only: false,
        standing_digests: Vec::new(),
        reason,
        notified_episode: None,
        started_at_ms: None,
    }
}

#[test]
fn can_skip_idle_poll_matches_turn_and_runner_state_contract() {
    let empty = seat_info(Vec::new());
    let busy = seat_info(vec![ExactJson::String(String::from("debt-1"))]);
    let ctx = ("thread-1", "acme", TimestampMs::new(10_000));
    let idle = SeatRunnerState {
        last_state: RunnerState::Idle,
        completed_turns: 1,
        ..SeatRunnerState::default()
    };
    let clear = turn_record(&empty, TurnPhase::Clear, None);
    let woken = turn_record(&empty, TurnPhase::Woken, None);
    let wake_fail = Some(StuckReason::WakeFailed(String::from("boom")));
    let wake_failed = turn_record(&busy, TurnPhase::WakeFailed, wake_fail.clone());
    let stuck_wf = turn_record(&busy, TurnPhase::Stuck, wake_fail);
    let stuck_idle = turn_record(
        &busy,
        TurnPhase::Stuck,
        Some(StuckReason::EndedIdleWithoutActing),
    );
    assert!(can_skip_idle_poll(&idle, Some(&clear), &empty, ctx).unwrap());
    for (turn, seat) in [
        (None, &empty),
        (Some(&clear), &busy),
        (Some(&woken), &empty),
        (Some(&wake_failed), &busy),
        (Some(&stuck_wf), &busy),
        (Some(&stuck_idle), &busy),
        (Some(&stuck_idle), &empty),
    ] {
        assert!(!can_skip_idle_poll(&idle, turn, seat, ctx).unwrap());
    }
    for state in [RunnerState::Working, RunnerState::Ended] {
        let runner = SeatRunnerState {
            last_state: state,
            ..idle.clone()
        };
        assert!(!can_skip_idle_poll(&runner, Some(&clear), &empty, ctx).unwrap());
    }
}

#[cfg(test)]
mod controlled_clock {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::home::{
        CliEnv, InstallationHome, RUNNER_ERRORS, RunnerErrorRecord, Terminal,
    };
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_core::world::{Clock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;

    struct FileClock {
        path: PathBuf,
    }

    impl Clock for FileClock {
        fn now_utc_ms(&self) -> TimestampMs {
            let raw = fs::read_to_string(&self.path).unwrap();
            TimestampMs::new(raw.trim().parse().unwrap())
        }
    }

    fn test_cli_env(root: &Path) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: None,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        }
    }

    const CONTROLLED_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
cnt_path = cfg["counter"]
idx = int(open(cnt_path).read().strip()) if os.path.exists(cnt_path) else 0
open(cnt_path, "w").write(str(idx + 1))
turn = cfg["turns"][min(idx, len(cfg["turns"]) - 1)]
sid = turn.get("sessionId", "sess-x")
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}}) + "\n")
    elif m == "session/new":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": sid}}) + "\n")
    elif m == "session/load":
        sid = msg["params"]["sessionId"]
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": sid}}) + "\n")
    elif m == "session/prompt":
        if "setClockMs" in turn:
            open(cfg["clockFile"], "w").write(str(turn["setClockMs"]))
        res = {"stopReason": turn.get("stopReason", "end_turn")}
        if "retryAfter" in turn:
            res["retryAfter"] = turn["retryAfter"]
        if "usage" in turn:
            res["usage"] = turn["usage"]
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

    fn write_controlled_failover_team(team: &Path, clock_file: &Path) -> (PathBuf, PathBuf) {
        let exe = team.join("fake-acp");
        fs::write(&exe, CONTROLLED_ACP_PY).unwrap();
        let mut perms = fs::metadata(&exe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exe, perms).unwrap();
        let (cnt_a, cnt_b) = (team.join("cnt-a.txt"), team.join("cnt-b.txt"));
        let (cfg_a, cfg_b) = (team.join("a.json"), team.join("b.json"));
        let a_json = json!({
            "counter": cnt_a.display().to_string(),
            "clockFile": clock_file.display().to_string(),
            "turns": [
                { "sessionId": "sess-a", "stopReason": "rate_limited", "retryAfter": "2026-12-12T10:01:00Z" },
                { "stopReason": "end_turn", "usage": { "inputTokens": 100, "outputTokens": 50 } }
            ]
        });
        let b_json = json!({
            "counter": cnt_b.display().to_string(),
            "clockFile": clock_file.display().to_string(),
            "turns": [
                { "sessionId": "sess-b", "stopReason": "rate_limited", "retryAfter": "2026-12-12T12:00:00Z", "setClockMs": 1_797_069_720_000_i64 }
            ]
        });
        fs::write(&cfg_a, a_json.to_string()).unwrap();
        fs::write(&cfg_b, b_json.to_string()).unwrap();
        let inst = "import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\nimport { acpRuntime } from \"telar/std\";\nconst reviewer = role(\"reviewer\", { view: \"all\" });\nconst ops = defineClass(\"ops\", { authorized: [reviewer] });\nconst empty = contract(\"empty\", {});\nconst review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\nexport const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\nexport const { declare, call } = acme;\n";
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Clock test\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", profiles: [{{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-a\", cfg: {{ executable: {exe:?}, args: [{cfg_a:?}] }} }}, {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-b\", cfg: {{ executable: {exe:?}, args: [{cfg_b:?}] }} }}] }} }} }} }} as never);\n",
            exe = exe.display().to_string(),
            cfg_a = cfg_a.display().to_string(),
            cfg_b = cfg_b.display().to_string(),
        );
        fs::write(team.join("installation.ts"), inst).unwrap();
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        (cnt_a, cnt_b)
    }

    #[test]
    fn acp_exhaustion_uses_normal_backoff_when_earlier_profile_expires_during_pass() {
        let root = scratch("host-expiry-during-pass").unwrap();
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let clock_file = root.join("clock.ms");
        fs::write(&clock_file, "1797069600000").unwrap();
        let (cnt_a, cnt_b) = write_controlled_failover_team(&team, &clock_file);
        let env = test_cli_env(&root);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("acme", &env).unwrap();
        home.ensure_created(&team).unwrap();
        let loaded = load_host_state(&team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let clock = FileClock {
            path: clock_file.clone(),
        };
        let mut session = HostSession::from_loaded(team, loaded, home.clone(), None);
        session
            .run_loaded_pass_with_clock(&clock, &mut err)
            .unwrap();

        assert_eq!(fs::read_to_string(&cnt_a).unwrap().trim(), "1");
        assert_eq!(fs::read_to_string(&cnt_b).unwrap().trim(), "1");
        assert_eq!(
            home.read_seat_state("s-000001")
                .unwrap()
                .active_profile_index,
            0
        );
        let errs: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS).unwrap();
        assert_eq!(errs["s-000001"].next_retry_at_ms, 1_797_069_725_000);

        fs::write(&clock_file, "1797069725000").unwrap();
        session
            .run_loaded_pass_with_clock(&clock, &mut err)
            .unwrap();
        assert_eq!(fs::read_to_string(&cnt_a).unwrap().trim(), "2");
        assert_eq!(fs::read_to_string(&cnt_b).unwrap().trim(), "1");
    }
}
