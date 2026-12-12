use super::host_runner::{ActiveSeatInfo, can_skip_idle_poll};
use telar_core::protocol::ExactJson;
use telar_core::seat::SeatKey;
use telar_core::world::TimestampMs;
use telar_std::host::{RunnerState, SeatRunnerState, SeatWork, StuckReason, TurnPhase, TurnRecord};

#[cfg(test)]
pub(super) mod crash_seam {
    use super::super::acp_client::{AcpRunOut, AcpTurnHooks, run_acp_turn};
    use core::cell::RefCell;
    use core::time::Duration;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use telar_powers::process::StdioRequest;

    pub(super) struct CrashPlan {
        pub exe: PathBuf,
        pub seat_file: PathBuf,
        pub snapshot: Option<Value>,
    }

    thread_local! {
        pub(super) static CRASH_PLAN: RefCell<Option<CrashPlan>> = const { RefCell::new(None) };
    }

    struct CrashBeforePgid<'a> {
        real: &'a mut dyn AcpTurnHooks,
        plan: CrashPlan,
        crashed: bool,
    }

    impl AcpTurnHooks for CrashBeforePgid<'_> {
        fn on_before_spawn(&mut self) -> Result<(), String> {
            self.real.on_before_spawn()?;
            let mode = fs::Permissions::from_mode(0o755);
            fs::write(&self.plan.exe, CRASH_ACP_PY)
                .and_then(|()| fs::set_permissions(&self.plan.exe, mode))
                .map_err(|e| e.to_string())
        }

        fn on_spawn_failed(&mut self) -> Result<(), String> {
            self.real.on_spawn_failed()
        }

        fn on_spawn(&mut self, _pgid: u32) -> Result<(), String> {
            let raw = fs::read_to_string(&self.plan.seat_file).map_err(|e| e.to_string())?;
            self.plan.snapshot = Some(serde_json::from_str(&raw).map_err(|e| e.to_string())?);
            self.crashed = true;
            Err(String::from("SIMULATED_HOST_CRASH"))
        }

        fn on_group_gone(&mut self) -> Result<(), String> {
            if self.crashed {
                return Err(String::from("SIMULATED_HOST_CRASH"));
            }
            self.real.on_group_gone()
        }

        fn on_session(&mut self, sid: &str) -> Result<(), String> {
            self.real.on_session(sid)
        }

        fn poll_ask(&mut self) -> Result<Option<String>, String> {
            self.real.poll_ask()
        }

        fn poll_cancel(&mut self) -> Result<bool, String> {
            self.real.poll_cancel()
        }
    }

    const CRASH_ACP_PY: &str = "#!/usr/bin/env python3\nimport sys\nsys.stdin.read()\n";

    #[expect(
        clippy::panic_in_result_fn,
        reason = "the panic stands in for the host process dying at the crash point"
    )]
    pub(in super::super) fn drive_with_crash_plan(
        call: (&Value, &StdioRequest, Duration),
        prompt: (Option<&str>, &str),
        real: &mut dyn AcpTurnHooks,
    ) -> Result<AcpRunOut, String> {
        let Some(plan) = CRASH_PLAN.with(|c| c.borrow_mut().take()) else {
            return run_acp_turn(call, prompt, real);
        };
        let mut hooks = CrashBeforePgid {
            real,
            plan,
            crashed: false,
        };
        let out = run_acp_turn(call, prompt, &mut hooks);
        let crashed = hooks.crashed;
        CRASH_PLAN.with(|c| *c.borrow_mut() = Some(hooks.plan));
        assert!(!crashed, "SIMULATED_HOST_CRASH");
        out
    }
}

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
    use super::super::args::Format;
    use super::super::attach::{
        TERMINAL_SURFACE_ID, claim_seat_hold, release_seat_hold, start_turn_unless_held,
    };
    use super::super::config_update::cmd_update;
    use super::super::draft::{OpenedTrail, open_trail_from};
    use super::super::draft::{
        SeatAnswerArgs, SeatAnswerMode, TrailMode, cmd_answer, open_home_trail,
    };
    use super::super::home::SeatHoldFile;
    use super::super::home::{CliEnv, InstallationHome, Terminal};
    use super::super::host::{HostSession, ensure_trail_initialized, load_host_state};
    use super::super::plugins::InstallationSource;
    use super::crash_seam::{CRASH_PLAN, CrashPlan};
    use core::panic::AssertUnwindSafe;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::panic;
    use std::path::{Path, PathBuf};
    use telar_core::protocol::CasesSpec;
    use telar_core::seat::SeatId;
    use telar_core::trail::{Fact, TrailStore};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_powers::process::current_pid;
    use telar_scratch::scratch;
    use telar_std::host::RunnerState;
    use telar_std::host::{StuckReason, TurnPhase};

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

    fn make_executable(path: &Path, content: &str) {
        fs::write(path, content).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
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
    fn host_crash_before_pgid_leaves_marker_and_restart_fails_closed() {
        let root = scratch("host-unresolved-launch-crash").unwrap();
        let env = test_cli_env(&root);
        let (team, cnt, home) = setup_unresolved_team(&root, &env);
        let keep = home
            .ensure_seat_root("s-000001")
            .unwrap()
            .work
            .join("keep.txt");
        fs::write(&keep, "keep").unwrap();
        let exe = team.join("fake-acp");
        fs::remove_file(&exe).unwrap();
        let seat_file = root.join("state/telar/acme/seats/s-000001.json");
        let snapshot = run_pass_crashing_before_pgid(&team, &home, (&exe, &seat_file));
        assert_eq!(snapshot["launchUnresolved"], json!(true));
        assert!(snapshot.get("activePgid").is_none());
        let after_crash = fs::read_to_string(&cnt).unwrap();

        run_pass(&team, &home, 1_797_069_610_000);
        run_pass(&team, &home, 1_797_069_620_000);
        assert_eq!(fs::read_to_string(&cnt).unwrap(), after_crash);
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

    fn run_pass_crashing_before_pgid(
        team: &Path,
        home: &InstallationHome,
        (exe, seat_file): (&Path, &Path),
    ) -> Value {
        let plan = CrashPlan {
            exe: exe.to_path_buf(),
            seat_file: seat_file.to_path_buf(),
            snapshot: None,
        };
        CRASH_PLAN.with(|c| *c.borrow_mut() = Some(plan));
        let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
            run_pass(team, home, 1_797_069_605_000);
        }));
        assert!(crashed.is_err(), "the pass did not reach the crash point");
        CRASH_PLAN
            .with(|c| c.borrow_mut().take())
            .and_then(|p| p.snapshot)
            .expect("the host spawned the adapter before persisting launchUnresolved")
    }

    fn hold_for(pid: u32) -> SeatHoldFile {
        SeatHoldFile {
            pid,
            force: false,
            requested_at_ms: 1,
            attached_at_ms: None,
            launch_at_ms: None,
            child_pid: None,
        }
    }

    fn try_start_turn(trail: &mut OpenedTrail, cs: &CasesSpec, home: &InstallationHome) -> bool {
        let sid = SeatId::new("s-000001").unwrap();
        start_turn_unless_held(trail, cs, home, &sid, |free| {
            let mut st = home.read_seat_state("s-000001")?;
            st.last_state = if free {
                RunnerState::Working
            } else {
                RunnerState::Idle
            };
            let text = format!("{}\n", serde_json::to_string_pretty(&st).unwrap());
            home.state_files()?
                .replace_string("seats/s-000001.json", &text)
                .map_err(|e| e.to_string())
        })
        .unwrap()
    }

    #[test]
    fn seat_hold_and_turn_start_exclude_each_other_in_both_orders() {
        let root = scratch("hold-turn-interleavings").unwrap();
        let env = test_cli_env(&root);
        let (team, _cnt, home) = setup_unresolved_team(&root, &env);
        let loaded = load_host_state(&team).unwrap();
        let cs = loaded.config.spec.cases();
        let sid = SeatId::new("s-000001").unwrap();
        let open = || open_trail_from(&home, TrailMode::ReadWriteLazy, InstallationSource::None);
        let (mut attach, mut other, mut host) = (open().unwrap(), open().unwrap(), open().unwrap());
        let me = current_pid();
        let claim = |t: &mut OpenedTrail| {
            claim_seat_hold(t, cs, &home, &sid, (&hold_for(me), TERMINAL_SURFACE_ID))
        };

        claim(&mut attach).unwrap();
        assert!(!try_start_turn(&mut host, cs, &home));
        assert_eq!(
            home.read_seat_state("s-000001").unwrap().last_state,
            RunnerState::Idle
        );
        assert!(claim(&mut other).unwrap_err().starts_with("SEAT_HELD"));
        release_seat_hold(&mut other, cs, &home, &sid, me.wrapping_add(1)).unwrap();
        assert!(!try_start_turn(&mut host, cs, &home));
        release_seat_hold(&mut attach, cs, &home, &sid, me).unwrap();

        assert!(try_start_turn(&mut host, cs, &home));
        claim(&mut attach).unwrap();
        assert_eq!(
            home.read_seat_state("s-000001").unwrap().last_state,
            RunnerState::Working
        );
        assert!(!try_start_turn(&mut host, cs, &home));
        release_seat_hold(&mut attach, cs, &home, &sid, me).unwrap();
        assert!(try_start_turn(&mut host, cs, &home));
    }
}
