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

#[cfg(test)]
mod unresolved_launch_crash {
    use super::super::Streams;
    use super::super::acp_client::{AcpTurnHooks, run_acp_turn};
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::draft::{
        SeatAnswerArgs, SeatAnswerMode, TrailMode, cmd_answer, open_home_trail,
    };
    use super::super::home::{CliEnv, InstallationHome, Terminal};
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_core::trail::{Fact, TrailStore};
    use telar_core::world::{AllowedCommand, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::process::{ExitCode, ProcessPower, StdioRequest};
    use telar_scratch::scratch;
    use telar_std::host::{RunnerState, SeatRunnerState, StuckReason, TurnPhase};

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

    fn mkfifo_via_power(path: &Path) {
        let args = vec![path.display().to_string()];
        let kind = PowerKind::Process {
            allowed_execs: vec![AllowedCommand::new("mkfifo", args.clone()).unwrap()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let proc_handle = power.spawn_stdio("mkfifo", &args).unwrap();
        let out = proc_handle
            .close_stdin_and_wait_timeout(Duration::from_secs(5))
            .unwrap();
        assert_eq!(out.exit_code(), 0);
    }

    fn make_executable(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn write_seat_state_file(home: &InstallationHome, seat: &str, st: &SeatRunnerState) {
        let text = format!("{}\n", serde_json::to_string_pretty(st).unwrap());
        home.state_files()
            .unwrap()
            .replace_string(&format!("seats/{seat}.json"), &text)
            .unwrap();
    }

    fn read_seat_state_json(home: &InstallationHome, seat: &str) -> Value {
        let raw = home
            .state_files()
            .unwrap()
            .read_to_string(&format!("seats/{seat}.json"))
            .unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    enum LaunchMode {
        SpawnError,
        CrashBeforePgid(PathBuf),
    }

    struct PreSpawnBoundaryHooks {
        home: InstallationHome,
        seat: String,
        state: SeatRunnerState,
        mode: LaunchMode,
        before_spawn_called: bool,
        disk_at_spawn_failed: Option<Value>,
    }

    impl AcpTurnHooks for PreSpawnBoundaryHooks {
        fn on_before_spawn(&mut self) -> Result<(), String> {
            self.before_spawn_called = true;
            self.state.last_state = RunnerState::Working;
            self.state.launch_unresolved = true;
            write_seat_state_file(&self.home, &self.seat, &self.state);
            Ok(())
        }

        fn on_spawn_failed(&mut self) -> Result<(), String> {
            self.disk_at_spawn_failed = Some(read_seat_state_json(&self.home, &self.seat));
            self.state.launch_unresolved = false;
            write_seat_state_file(&self.home, &self.seat, &self.state);
            Ok(())
        }

        fn on_spawn(&mut self, _pgid: u32) -> Result<(), String> {
            if let LaunchMode::CrashBeforePgid(fifo) = &self.mode {
                drop(fs::read(fifo));
                return Err(String::from("SIMULATED_CRASH_BEFORE_PGID"));
            }
            Ok(())
        }

        fn on_group_gone(&mut self) -> Result<(), String> {
            if matches!(self.mode, LaunchMode::CrashBeforePgid(_)) {
                return Err(String::from("SIMULATED_CRASH_BEFORE_SHUTDOWN"));
            }
            self.state.active_pgid = None;
            self.state.launch_unresolved = false;
            write_seat_state_file(&self.home, &self.seat, &self.state);
            Ok(())
        }

        fn on_session(&mut self, _sid: &str) -> Result<(), String> {
            Ok(())
        }

        fn poll_ask(&mut self) -> Result<Option<String>, String> {
            Ok(None)
        }
    }

    const TURN_ONE_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, os, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
cnt_path = cfg["counter"]
idx = int(open(cnt_path).read().strip()) if os.path.exists(cnt_path) else 0
open(cnt_path, "w").write(str(idx + 1))
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    mid, m = msg.get("id"), msg.get("method")
    if m == "initialize":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"protocolVersion": 1}}) + "\n")
    elif m == "session/new":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": "sess-u1"}}) + "\n")
    elif m == "session/load":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"sessionId": msg["params"]["sessionId"]}}) + "\n")
    elif m == "session/prompt":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}}) + "\n")
    sys.stdout.flush()
"#;

    fn write_two_step_custom_end_team(team: &Path) -> PathBuf {
        let exe = team.join("fake-acp");
        make_executable(&exe, TURN_ONE_ACP_PY);
        let cnt = team.join("cnt.txt");
        let cfg_file = team.join("acp.json");
        fs::write(
            &cfg_file,
            json!({ "counter": cnt.display().to_string() }).to_string(),
        )
        .unwrap();
        let inst = r#"import { answer, contract, defineClass, defineInstallation, defineRuntime, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { acpRuntime, type AcpRuntimeCfg } from "telar/std";
const owner = role("owner", { view: "all" });
const worker = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [owner, worker] });
const empty = contract("empty", {});
const review = protocol("review", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "mid", "done"], start: "open", final: ["done"], steps: [step("step1", { from: "open", to: "mid", needs: [answer(worker, empty)] }), step("step2", { from: "mid", to: "done", needs: [answer(worker, empty)] })] });
const cfgSchema: StandardSchema<AcpRuntimeCfg> = { "~standard": { version: 1, vendor: "acme", validate: (value: unknown) => ({ value: value as AcpRuntimeCfg }) } };
const customRuntime = defineRuntime({ id: "acme/runtime/custom/1", modes: ["turn"], cfg: cfgSchema, start(input) { return { transport: "acp", executable: input.profile.cfg.executable, args: input.profile.cfg.args }; }, outcome(input) { return acpRuntime.outcome({ ...input, profile: { runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg } }); }, end(input, powers) { const prev = powers.files.read("logs", "runtime-end.jsonl") ?? ""; powers.files.write("logs", "runtime-end.jsonl", prev + JSON.stringify({ seat: input.seat.seat, account: input.profile.account }) + "\n"); } });
export const acme = defineInstallation({ name: "acme", capabilities: ["files"], runtimes: [customRuntime], spec: () => installation({ name: "acme", roles: [owner, worker], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { owner: { by: "all" }, worker: { by: "case" } }, grants: { acme: { roots: [{ root: "logs" }], files: [{ root: "logs", mode: "read-write" }] } } } }) });
export const { declare, call } = acme;
"#;
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Unresolved crash\" }} }}], seating: {{ roles: {{ owner: {{ manual: true }}, worker: {{ mode: \"turn\", profile: {{ runtime: \"acme/runtime/custom/1\", account: \"acct-u\", cfg: {{ executable: {exe:?}, args: [{cfg_file:?}] }} }} }} }} }} }} as never);\n",
            exe = exe.display().to_string(),
            cfg_file = cfg_file.display().to_string(),
        );
        fs::write(team.join("installation.ts"), inst).unwrap();
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        cnt
    }

    fn run_pass(team: &Path, home: &InstallationHome, now_ms: i64) {
        let loaded = load_host_state(team).unwrap();
        let clock = ManualClock::new(TimestampMs::new(now_ms));
        let mut session = HostSession::from_loaded(team.to_path_buf(), loaded, home.clone(), None);
        let mut err = Vec::new();
        session
            .run_loaded_pass_with_clock(&clock, &mut err)
            .unwrap();
    }

    fn trail_counts(home: &InstallationHome) -> (usize, bool) {
        let opened = open_home_trail(home, TrailMode::ReadOnly).unwrap();
        let mut notices = 0_usize;
        let mut closed = false;
        for raw in opened.engine.store().read_all().unwrap() {
            let Ok(entry) = raw.check() else {
                continue;
            };
            if let Fact::MessageRecorded { message_kind, .. } = entry.fact()
                && message_kind.as_str() == "stuck-notice"
            {
                notices = notices.saturating_add(1);
            }
            if let Fact::SeatClosed { seat_id, .. } = entry.fact()
                && seat_id.as_str() == "s-000001"
            {
                closed = true;
            }
        }
        (notices, closed)
    }

    fn submit_empty_answer(root: &Path, env: &CliEnv) {
        let ans_path = root.join("ans.json");
        fs::write(&ans_path, "{}").unwrap();
        let args = SeatAnswerArgs {
            target: String::from("c-000001"),
            payload_file: Some(ans_path.display().to_string()),
            seat: Some(String::from("acme/s-000001")),
            mode: SeatAnswerMode::Submit,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_answer(&args, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
    }

    fn prove_spawn_error_pre_spawn_boundary(root: &Path, home: &InstallationHome) {
        let pv = json!({ "runtime": "acme/runtime/custom/1", "account": "acct-u" });
        let missing = StdioRequest {
            executable: root.join("missing-acp").display().to_string(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
        };
        let mut err_hooks = PreSpawnBoundaryHooks {
            home: home.clone(),
            seat: String::from("s-000001"),
            state: home.read_seat_state("s-000001").unwrap(),
            mode: LaunchMode::SpawnError,
            before_spawn_called: false,
            disk_at_spawn_failed: None,
        };
        drop(run_acp_turn(
            (&pv, &missing, Duration::from_secs(5)),
            (None, "probe"),
            &mut err_hooks,
        ));
        assert!(err_hooks.before_spawn_called);
        let at_fail = err_hooks
            .disk_at_spawn_failed
            .expect("spawn_failed snapshot");
        assert_eq!(at_fail["launchUnresolved"], json!(true));
        assert!(at_fail.get("activePgid").is_none());
        assert!(!home.read_seat_state("s-000001").unwrap().launch_unresolved);
    }

    fn prove_crash_before_pgid_boundary(root: &Path, home: &InstallationHome) {
        let pv = json!({ "runtime": "acme/runtime/custom/1", "account": "acct-u" });
        let fifo = root.join("child-observed.fifo");
        mkfifo_via_power(&fifo);
        let observed_path = root.join("child-observed.json");
        let seat_json = root.join("state/telar/acme/seats/s-000001.json");
        let probe_exe = root.join("probe-child");
        make_executable(
            &probe_exe,
            &format!(
                "#!/usr/bin/env python3\nimport shutil\nshutil.copyfile({src:?}, {dst:?})\nopen({fifo:?}, 'w').write('done')\n",
                src = seat_json.display().to_string(),
                dst = observed_path.display().to_string(),
                fifo = fifo.display().to_string(),
            ),
        );
        let req = StdioRequest {
            executable: probe_exe.display().to_string(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
        };
        let mut crash_hooks = PreSpawnBoundaryHooks {
            home: home.clone(),
            seat: String::from("s-000001"),
            state: home.read_seat_state("s-000001").unwrap(),
            mode: LaunchMode::CrashBeforePgid(fifo),
            before_spawn_called: false,
            disk_at_spawn_failed: None,
        };
        drop(run_acp_turn(
            (&pv, &req, Duration::from_secs(5)),
            (None, "probe"),
            &mut crash_hooks,
        ));
        let observed: Value =
            serde_json::from_str(&fs::read_to_string(&observed_path).unwrap()).unwrap();
        assert_eq!(observed["launchUnresolved"], json!(true));
        assert!(observed.get("activePgid").is_none());
    }

    fn setup_unresolved_team(root: &Path, env: &CliEnv) -> (PathBuf, PathBuf, InstallationHome) {
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let cnt = write_two_step_custom_end_team(&team);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("acme", env).unwrap();
        home.ensure_created(&team).unwrap();
        let loaded = load_host_state(&team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        run_pass(&team, &home, 1_797_069_600_000);
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
        submit_empty_answer(root, env);
        (team, cnt, home)
    }

    #[test]
    fn post_restart_unresolved_launch_marker_fails_closed_for_relaunch_and_cleanup() {
        let root = scratch("host-unresolved-launch-crash").unwrap();
        let env = test_cli_env(&root);
        let (team, cnt, home) = setup_unresolved_team(&root, &env);
        let keep = home
            .ensure_seat_root("s-000001")
            .unwrap()
            .work
            .join("keep.txt");
        fs::write(&keep, "keep").unwrap();

        prove_spawn_error_pre_spawn_boundary(&root, &home);
        prove_crash_before_pgid_boundary(&root, &home);
        assert!(home.read_seat_state("s-000001").unwrap().launch_unresolved);
        assert!(
            home.read_seat_state("s-000001")
                .unwrap()
                .active_pgid
                .is_none()
        );

        run_pass(&team, &home, 1_797_069_610_000);
        run_pass(&team, &home, 1_797_069_620_000);
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
        assert!(home.read_seat_state("s-000001").unwrap().launch_unresolved);
        let turn = home.read_turn("s-000001").unwrap().unwrap();
        assert_eq!(turn.phase, TurnPhase::Stuck);
        assert_eq!(
            turn.reason,
            Some(StuckReason::TurnExitUnproven { pgid: None })
        );
        assert_eq!(trail_counts(&home), (1, false));
        assert!(keep.exists());

        submit_empty_answer(&root, &env);
        run_pass(&team, &home, 1_797_069_630_000);
        run_pass(&team, &home, 1_797_069_640_000);
        assert!(keep.exists());
        assert!(
            !root
                .join("state/telar/acme/roots/logs/runtime-end.jsonl")
                .exists()
        );
        assert_eq!(trail_counts(&home), (1, false));
        assert!(home.read_seat_state("s-000001").unwrap().launch_unresolved);
    }
}
