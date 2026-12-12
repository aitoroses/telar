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
    use super::super::config::HostConfig;
    use super::super::config_update::cmd_update;
    use super::super::draft::{OpenedTrail, TrailMode, open_trail_with};
    use super::super::home::{
        CliEnv, InstallationHome, RUNNER_ERRORS, RunnerErrorRecord, Terminal,
    };
    use super::super::host::{
        HostSession, LoadedHost, bind_configured_seat, ensure_trail_initialized, load_host_state,
    };
    use super::super::host_runner::{
        BackoffPolicy, CleanupCtx, RoutePolicy, end_and_settle_one_seat_with, write_seat_state,
    };
    use super::super::runner_impl::RunnerRegistry;
    use serde_json::json;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use telar_core::case::Engine;
    use telar_core::protocol::RoleName;
    use telar_core::seat::{SeatId, SeatKey, SeatLabels};
    use telar_core::world::{Clock, ManualClock, TimestampMs};
    use telar_powers::process::{ExitCode, ProcessError, ProcessGroupHandle};
    use telar_scenario::plugin::PluginHost;
    use telar_scratch::scratch;
    use telar_std::host::{ActiveProcessGroup, RunnerOp};
    use telar_store::sqlite::SqliteTrailStore;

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

    fn setup_single_worker_team(root: &Path) -> (InstallationHome, LoadedHost) {
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let inst = "import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\nimport { acpRuntime } from \"telar/std\";\nconst worker = role(\"worker\", { view: \"all\" });\nconst ops = defineClass(\"ops\", { authorized: [worker] });\nconst empty = contract(\"empty\", {});\nconst task = protocol(\"task\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(worker, empty)] })] });\nexport const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], spec: () => installation({ name: \"acme\", roles: [worker], classes: [ops], protocols: [task], root: task, roster: { seating: {}, caps: {}, bindings: { worker: { by: \"all\" } } } }) });\nexport const { declare, call } = acme;\n";
        let cfg = "import { acme } from \"./installation.ts\";\nexport default acme.config({ name: \"acme\", pollIntervalMs: 5000, initialCases: [{ kind: \"open\", protocol: \"task\", data: { title: \"Settle test\" } }], seating: { roles: { worker: { mode: \"turn\", profile: { runtime: \"telar.std/runtime/acp/1\", account: \"acct-1\", cfg: { executable: \"/bin/true\" } } } } } } as never);\n";
        fs::write(team.join("installation.ts"), inst).unwrap();
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        let env = test_cli_env(root);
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
        (home, loaded)
    }

    fn prepare_pgid_seat(
        home: &InstallationHome,
        loaded: &LoadedHost,
        trail: &mut OpenedTrail,
        pgid: u32,
    ) -> (SeatId, PathBuf) {
        trail.begin_write().unwrap();
        let req = (
            RoleName::new("worker").unwrap(),
            SeatKey::All,
            SeatLabels::new(),
        );
        let sid = bind_configured_seat(&mut trail.engine, &loaded.config, req).unwrap();
        trail.commit().unwrap();
        let seat_root = home.ensure_seat_root(sid.as_str()).unwrap().root;
        let mut state = home.read_seat_state(sid.as_str()).unwrap();
        state.active_process_group = Some(ActiveProcessGroup {
            pgid,
            token: String::from("telar-pg-retry-test"),
        });
        write_seat_state(home, sid.as_str(), &state).unwrap();
        (sid, seat_root)
    }

    fn unconfirmed_pgid(handle: &ProcessGroupHandle) -> Result<(), ProcessError> {
        Err(ProcessError::ProcessGroupNotExited {
            pgid: handle.pgid(),
            message: String::from("still alive"),
        })
    }

    fn confirmed_pgid(handle: &ProcessGroupHandle) -> Result<(), ProcessError> {
        if handle.pgid() == 42_424 && handle.token() == "telar-pg-retry-test" {
            Ok(())
        } else {
            Err(ProcessError::ProcessGroupNotExited {
                pgid: handle.pgid(),
                message: String::from("unexpected process group"),
            })
        }
    }

    fn end_and_settle_seat_with_confirm<P>(
        (config, home, clock): (&HostConfig, &InstallationHome, &dyn Clock),
        (trail, err): (&mut OpenedTrail, &mut impl Write),
        sid: &SeatId,
        confirm_pgid: P,
    ) -> Result<(), String>
    where
        P: FnOnce(&ProcessGroupHandle) -> Result<(), ProcessError>,
    {
        let registry = RunnerRegistry::new(config, home);
        let mut ctx = CleanupCtx {
            config,
            home,
            clock,
            backoff: BackoffPolicy::Honor,
            registry: &registry,
            pending_notices: Vec::new(),
        };
        let closable = |_: &Engine<SqliteTrailStore, ManualClock>| vec![sid.clone()];
        end_and_settle_one_seat_with(
            &mut ctx,
            (trail, err),
            (sid, RoutePolicy::AllowCurrentSeating),
            &closable,
            confirm_pgid,
        )
    }

    fn runner_errors(home: &InstallationHome) -> BTreeMap<String, RunnerErrorRecord> {
        home.read_state_map(RUNNER_ERRORS).unwrap()
    }

    #[test]
    fn seat_end_fails_and_retries_when_process_group_exit_unconfirmed() {
        let root = scratch("host-seat-end-pgid-retry").unwrap();
        let (home, loaded) = setup_single_worker_team(&root);
        let plugins = Rc::new(RefCell::new(PluginHost::new(Some(&loaded.plugins))));
        let mut trail = open_trail_with(
            &home,
            TrailMode::ReadWriteLazy,
            plugins,
            Some(&loaded.config.spec),
        )
        .unwrap();
        let (sid, seat_root) = prepare_pgid_seat(&home, &loaded, &mut trail, 42_424);
        let mut clock = ManualClock::new(TimestampMs::new(1_797_069_600_000));
        let mut err = Vec::new();
        let clk: &dyn Clock = &clock;
        end_and_settle_seat_with_confirm(
            (&loaded.config, &home, clk),
            (&mut trail, &mut err),
            &sid,
            unconfirmed_pgid,
        )
        .unwrap();
        assert!(trail.engine.seats()[&sid].as_active().is_some());
        assert!(seat_root.is_dir());
        assert_eq!(
            home.read_seat_state("s-000001")
                .unwrap()
                .active_process_group,
            Some(ActiveProcessGroup {
                pgid: 42_424,
                token: String::from("telar-pg-retry-test"),
            })
        );
        let errs = runner_errors(&home);
        assert_eq!(errs["s-000001"].operation, RunnerOp::End);

        clock.set(TimestampMs::new(errs["s-000001"].next_retry_at_ms));
        let clk: &dyn Clock = &clock;
        end_and_settle_seat_with_confirm(
            (&loaded.config, &home, clk),
            (&mut trail, &mut err),
            &sid,
            confirmed_pgid,
        )
        .unwrap();
        assert!(trail.engine.seats()[&sid].as_active().is_none());
        assert!(!seat_root.exists());
        assert!(!runner_errors(&home).contains_key("s-000001"));
    }
}
