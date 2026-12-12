use super::host_runner::{ActiveSeatInfo, can_skip_idle_poll};
use telar_core::protocol::ExactJson;
use telar_core::seat::SeatKey;
use telar_core::world::TimestampMs;
use telar_std::host::{RunnerState, SeatRunnerState, SeatWork, StuckReason, TurnPhase, TurnRecord};

#[cfg(test)]
pub(super) mod crash_seam {
    use super::super::acp_client::{AcpRunOut, AcpTurnHooks, run_acp_turn};
    use core::mem;
    use core::time::Duration;
    use serde_json::Value;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::sync::mpsc::{Receiver, Sender};
    use std::sync::{Mutex, PoisonError};
    use telar_powers::process::StdioRequest;

    pub(super) struct CrashPlan {
        pub(super) adapter: Option<PathBuf>,
        pub(super) seat_file: PathBuf,
        pub(super) snapshot: Option<Value>,
    }

    static CRASH_PLAN: Mutex<Option<CrashPlan>> = Mutex::new(None);

    pub(super) fn set_plan(plan: Option<CrashPlan>) -> Option<CrashPlan> {
        let mut slot = CRASH_PLAN.lock().unwrap_or_else(PoisonError::into_inner);
        mem::replace(&mut *slot, plan)
    }

    pub(in super::super) struct GroupGoneGate {
        pub(in super::super) reached: Sender<()>,
        pub(in super::super) release: Receiver<()>,
    }

    static GATE: Mutex<Option<GroupGoneGate>> = Mutex::new(None);

    pub(in super::super) fn set_gate(gate: GroupGoneGate) {
        *GATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(gate);
    }

    struct HoldAfterGroupGone<'a> {
        real: &'a mut dyn AcpTurnHooks,
        gate: GroupGoneGate,
    }

    impl AcpTurnHooks for HoldAfterGroupGone<'_> {
        fn on_before_spawn(&mut self) -> Result<(), String> {
            self.real.on_before_spawn()
        }

        fn on_spawn_failed(&mut self) -> Result<(), String> {
            self.real.on_spawn_failed()
        }

        fn on_spawn(&mut self, pgid: u32) -> Result<(), String> {
            self.real.on_spawn(pgid)
        }

        fn on_group_gone(&mut self) -> Result<(), String> {
            self.real.on_group_gone()?;
            self.gate.reached.send(()).map_err(|e| e.to_string())?;
            self.gate.release.recv().map_err(|e| e.to_string())
        }

        fn on_session(&mut self, sid: &str) -> Result<(), String> {
            self.real.on_session(sid)
        }

        fn cancel_requested(&mut self) -> bool {
            self.real.cancel_requested()
        }
    }

    struct CrashBeforePgid<'a> {
        real: &'a mut dyn AcpTurnHooks,
        plan: CrashPlan,
        crashed: bool,
    }

    impl CrashBeforePgid<'_> {
        fn snapshot_seat_file(&mut self) -> Result<(), String> {
            let raw = fs::read_to_string(&self.plan.seat_file).map_err(|e| e.to_string())?;
            self.plan.snapshot = Some(serde_json::from_str(&raw).map_err(|e| e.to_string())?);
            Ok(())
        }
    }

    impl AcpTurnHooks for CrashBeforePgid<'_> {
        fn on_before_spawn(&mut self) -> Result<(), String> {
            self.real.on_before_spawn()?;
            let Some(adapter) = &self.plan.adapter else {
                return Ok(());
            };
            let mode = fs::Permissions::from_mode(0o755);
            fs::write(adapter, CRASH_ACP_PY)
                .and_then(|()| fs::set_permissions(adapter, mode))
                .map_err(|e| e.to_string())
        }

        fn on_spawn_failed(&mut self) -> Result<(), String> {
            self.snapshot_seat_file()?;
            self.real.on_spawn_failed()
        }

        fn on_spawn(&mut self, _pgid: u32) -> Result<(), String> {
            self.snapshot_seat_file()?;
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

        fn cancel_requested(&mut self) -> bool {
            self.real.cancel_requested()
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
        let gate = GATE.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(gate) = gate {
            return run_acp_turn(call, prompt, &mut HoldAfterGroupGone { real, gate });
        }
        let Some(plan) = set_plan(None) else {
            return run_acp_turn(call, prompt, real);
        };
        let mut hooks = CrashBeforePgid {
            real,
            plan,
            crashed: false,
        };
        let out = run_acp_turn(call, prompt, &mut hooks);
        let crashed = hooks.crashed;
        set_plan(Some(hooks.plan));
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
    use super::super::turn_pool::NewTurns;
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
    fn a_limited_turn_collected_while_turns_are_held_starts_no_failover() {
        let root = scratch("host-limited-held").unwrap();
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let clock_file = root.join("clock.ms");
        fs::write(&clock_file, "1797069600000").unwrap();
        let (cnt_a, cnt_b) = write_controlled_failover_team(&team, &clock_file);
        let env = test_cli_env(&root);
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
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
        let clock = FileClock { path: clock_file };
        let mut session = HostSession::from_loaded(team, loaded, home.clone(), None);
        session
            .run_loaded_pass_with_clock(&clock, &mut Vec::new())
            .unwrap();
        session.hold_turns(NewTurns::Hold);
        let mut session = session.join_turns();
        session
            .run_loaded_pass_with_clock(&clock, &mut Vec::new())
            .unwrap();

        assert_eq!(fs::read_to_string(&cnt_a).unwrap().trim(), "1");
        assert!(!cnt_b.exists(), "a held host started the failover profile");
        let errs: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS).unwrap();
        assert!(errs.contains_key("s-000001"));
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
        let mut session = HostSession::from_loaded(team, loaded, home.clone(), None).join_turns();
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
pub(super) mod unresolved_launch_crash {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::draft::{
        SeatAnswerArgs, SeatAnswerMode, TrailMode, cmd_answer, open_home_trail,
    };
    use super::super::home::{CliEnv, InstallationHome, Terminal};
    use super::super::host::{
        HostMode, HostSession, cmd_host, ensure_trail_initialized, load_host_state,
    };
    use super::super::host_lease::{self, Admission, Request};
    use super::crash_seam::{CrashPlan, GroupGoneGate, set_gate, set_plan};
    use core::panic::AssertUnwindSafe;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::panic;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc;
    use telar_core::seat::SeatId;
    use telar_core::trail::{Fact, TrailStore};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_scratch::scratch;
    use telar_std::host::{StuckReason, TurnPhase};

    pub(in super::super) fn test_cli_env(root: &Path) -> CliEnv {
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
pending = None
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
    elif m == "session/prompt" and cfg.get("blockUntilCancel"):
        pending = mid
    elif m == "session/cancel":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": pending, "result": {"stopReason": "cancelled"}}) + "\n")
    elif m == "session/prompt":
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {"stopReason": "end_turn"}}) + "\n")
    sys.stdout.flush()
"#;

    pub(in super::super) fn write_two_step_custom_end_team(team: &Path) -> PathBuf {
        write_named_team(team, "acme")
    }

    pub(in super::super) fn write_named_team(team: &Path, name: &str) -> PathBuf {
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
        fs::write(team.join("installation.ts"), inst.replace("acme", name)).unwrap();
        fs::write(team.join("telar.config.ts"), cfg.replace("acme", name)).unwrap();
        cnt
    }

    fn run_pass(team: &Path, home: &InstallationHome, now_ms: i64) {
        let loaded = load_host_state(team).unwrap();
        let clock = ManualClock::new(TimestampMs::new(now_ms));
        let mut session =
            HostSession::from_loaded(team.to_path_buf(), loaded, home.clone(), None).join_turns();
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

    fn run_pass_under_crash_plan(
        team: &Path,
        now_ms: i64,
        home: &InstallationHome,
        (adapter, seat_file): (Option<&Path>, &Path),
    ) -> (bool, Option<Value>) {
        let plan = CrashPlan {
            adapter: adapter.map(Path::to_path_buf),
            seat_file: seat_file.to_path_buf(),
            snapshot: None,
        };
        set_plan(Some(plan));
        let crashed = panic::catch_unwind(AssertUnwindSafe(|| {
            run_pass(team, home, now_ms);
        }))
        .is_err();
        let snapshot = set_plan(None).and_then(|p| p.snapshot);
        (crashed, snapshot)
    }

    fn add_machine(root: &Path, env: &CliEnv, team: &Path) -> (InstallationHome, i64) {
        let dir = root.join("machine");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("installation.ts"),r#"import {machine as std} from "telar/std"
export const machine=std.withReaders({sample:(_,at)=>({kind:"observed",observedAt:at,windows:[{id:"sample",usedFraction:0.1}]})})
export const {declare,call}=machine"#).unwrap();
        fs::write(dir.join("telar.config.ts"),r#"import { machine } from "./installation.ts"
export default machine.config({
  name:"machine",capacity:{ turns: 1 },accounts:{"acct-u":{provider:"sample",cap:1}},
  installations:{acme:{accounts:["acct-u"]}},policy:{spend:[],quota:{refreshMs:5000,staleAfterMs:60000},leases:{heartbeatMs:1000,expiresAfterMs:2000}}
})"#).unwrap();
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&dir, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let machine = InstallationHome::resolve("machine", env).unwrap();
        machine.ensure_created(&dir).unwrap();
        let loaded = load_host_state(&dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &machine).unwrap();
        run_pass(&dir, &machine, 1_797_069_600_000);
        let config = team.join("telar.config.ts");
        let text = fs::read_to_string(&config)
            .unwrap()
            .replace("worker: { mode:", r#"worker: { machine:"machine", mode:"#);
        fs::write(config, text).unwrap();
        assert_eq!(
            cmd_update(team, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let machine_pass = open_home_trail(&machine, TrailMode::ReadOnly)
            .unwrap()
            .engine
            .store()
            .read_all()
            .unwrap()
            .into_iter()
            .next_back()
            .unwrap()
            .check()
            .unwrap()
            .at()
            .as_i64();
        (machine, machine_pass.saturating_add(5_000))
    }

    #[test]
    fn only_a_new_attempt_can_run_after_a_confirmed_return() {
        let root = scratch("host-lease-return").unwrap();
        let env = test_cli_env(&root);
        let (team, _, home) = setup_unresolved_team(&root, &env);
        let (machine, request_at) = add_machine(&root, &env, &team);
        let loaded = load_host_state(&team).unwrap();
        let req = Request {
            home: &home,
            machine: "machine",
            seat: "s-000001",
            now: request_at,
            profiles: loaded
                .config
                .seating
                .effective_profiles("worker")
                .iter()
                .enumerate()
                .collect(),
        };
        let mut state = home.read_seat_state(req.seat).unwrap();
        let mut retry = state.clone();
        assert!(matches!(
            host_lease::acquire(&req, &mut state),
            Ok(Admission::Granted(0))
        ));
        assert!(host_lease::acquire(&req, &mut retry).is_err());
        host_lease::heartbeat(
            &home,
            req.seat,
            state.lease.as_mut().unwrap(),
            request_at.saturating_add(1_000),
        )
        .unwrap();
        let mut after_crash = state.clone();
        host_lease::release(&home, req.seat, &mut state).unwrap();
        host_lease::release(&home, req.seat, &mut after_crash).unwrap();
        assert!(host_lease::acquire(&req, &mut retry).is_err());
        let opened = open_home_trail(&machine, TrailMode::ReadOnly).unwrap();
        let recorded=opened.engine.store().read_all().unwrap().into_iter()
           .map(|s|s.check().unwrap())
           .filter(|e|matches!(e.fact(),Fact::AnswerRecorded{shape,..} if shape.as_str()=="lease-action")).count();
        assert_eq!(recorded, 2);
        drop(opened);
        assert!(matches!(
            host_lease::acquire(&req, &mut state),
            Ok(Admission::Granted(0))
        ));
    }

    #[test]
    fn unresolved_runtime_keeps_shared_grant_after_restart_and_deadline() {
        let root = scratch("host-unresolved-shared-grant").unwrap();
        let env = test_cli_env(&root);
        let (team, cnt, home) = setup_unresolved_team(&root, &env);
        let (machine, request_at) = add_machine(&root, &env, &team);
        let exe = team.join("fake-acp");
        fs::remove_file(&exe).unwrap();
        let seat_file = root.join("state/telar/acme/seats/s-000001.json");
        let (crashed, snapshot) =
            run_pass_under_crash_plan(&team, request_at, &home, (Some(&exe), &seat_file));
        assert!(crashed);
        assert!(snapshot.unwrap()["lease"]["case"].is_string());
        make_executable(&exe, TURN_ONE_ACP_PY);
        run_pass(&team, &home, request_at.saturating_add(15_000));
        assert_eq!(fs::read_to_string(cnt).unwrap().trim(), "1");
        let opened = open_home_trail(&machine, TrailMode::ReadOnly).unwrap();
        let leases: Vec<_> = opened
            .engine
            .case_snapshots()
            .filter(|s| s.protocol().as_str() == "lease")
            .collect();
        assert_eq!(leases.len(), 1);
        assert_eq!(leases[0].state().as_str(), "granted");
        let state = home.read_seat_state("s-000001").unwrap();
        assert!(state.launch_unresolved);
        assert_eq!(state.lease.unwrap().case, leases[0].id().as_str());
    }

    pub(in super::super) fn work_recorded(home: &InstallationHome) -> usize {
        let opened = open_home_trail(home, TrailMode::ReadOnly).unwrap();
        let entries = opened.engine.store().read_all().unwrap();
        entries
            .into_iter()
            .filter_map(|raw| raw.check().ok())
            .filter(|e| matches!(e.fact(), Fact::WorkRecorded { .. }))
            .count()
    }

    pub(in super::super) fn session_pass(session: &mut HostSession, now_ms: i64) {
        let clock = ManualClock::new(TimestampMs::new(now_ms));
        session
            .run_loaded_pass_with_clock(&clock, &mut Vec::new())
            .unwrap();
    }

    struct GatedTurn {
        home: InstallationHome,
        session: HostSession,
        cnt: PathBuf,
        release: mpsc::Sender<()>,
    }

    pub(in super::super) fn gated_team(
        root: &Path,
        env: &CliEnv,
    ) -> (PathBuf, InstallationHome, PathBuf) {
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        let cnt = write_two_step_custom_end_team(&team);
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("acme", env).unwrap();
        home.ensure_created(&team).unwrap();
        (team, home, cnt)
    }

    pub(in super::super) fn hold_after_group_gone() -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (reached, gone) = mpsc::channel();
        let (release, held) = mpsc::channel();
        set_gate(GroupGoneGate {
            reached,
            release: held,
        });
        (gone, release)
    }

    fn start_gated_turn(root: &Path, env: &CliEnv) -> GatedTurn {
        let (team, home, cnt) = gated_team(root, env);
        let loaded = load_host_state(&team).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let (gone, release) = hold_after_group_gone();
        let mut session = HostSession::from_loaded(team, loaded, home.clone(), None);
        session_pass(&mut session, 1_797_069_600_000);
        gone.recv().unwrap();
        GatedTurn {
            home,
            session,
            cnt,
            release,
        }
    }

    #[test]
    fn a_failing_pass_cancels_a_blocked_turn_and_joins_it_before_the_host_exits() {
        let root = scratch("host-pass-error-blocked-turn").unwrap();
        let env = test_cli_env(&root);
        let (team, home, cnt) = gated_team(&root, &env);
        let acp = json!({ "counter": cnt.display().to_string(), "blockUntilCancel": true });
        fs::write(team.join("acp.json"), acp.to_string()).unwrap();
        fs::create_dir_all(root.join("state/telar/acme/last-pass.json/blocked")).unwrap();
        let mut out = Vec::new();
        let mut streams = Streams {
            out: &mut out,
            err: &mut Vec::new(),
            format: Format::Text,
        };
        let code = cmd_host(HostMode::Loop, &team, &env, &mut streams).unwrap();
        assert_eq!(code, ExitCode::from(1));
        assert!(String::from_utf8(out).unwrap().contains("STATE_ERROR"));
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
        let state = home.read_seat_state("s-000001").unwrap();
        assert!(state.active_pgid.is_none() && !state.launch_unresolved);
        assert_eq!(work_recorded(&home), 1);
    }

    fn assert_seat_state_kept(root: &Path) {
        let state = root.join("state/telar/acme");
        for kept in [
            "seats/s-000001.json",
            "turns/s-000001.json",
            "seat-roots/s-000001",
        ] {
            assert!(state.join(kept).exists(), "{kept} was swept mid-turn");
        }
    }

    #[test]
    fn a_seat_ended_mid_turn_keeps_its_state_until_its_turn_is_collected() {
        let root = scratch("host-end-mid-turn").unwrap();
        let env = test_cli_env(&root);
        let mut gated = start_gated_turn(&root, &env);
        submit_empty_answer(&root, &env);
        submit_empty_answer(&root, &env);

        session_pass(&mut gated.session, 1_797_069_605_000);
        assert_seat_state_kept(&root);
        assert_eq!(work_recorded(&gated.home), 0);

        gated.release.send(()).unwrap();
        let mut session = gated.session.join_turns();
        session_pass(&mut session, 1_797_069_610_000);
        assert_eq!(fs::read_to_string(&gated.cnt).unwrap().trim(), "1");
        assert_eq!(work_recorded(&gated.home), 1);
        assert_eq!(trail_counts(&gated.home), (0, true));
        assert!(!root.join("state/telar/acme/seats/s-000001.json").exists());
    }

    #[test]
    fn the_sweep_keeps_the_state_of_a_closed_seat_whose_turn_is_pooled() {
        let root = scratch("host-closed-mid-turn").unwrap();
        let env = test_cli_env(&root);
        let mut gated = start_gated_turn(&root, &env);
        let mut rw = open_home_trail(&gated.home, TrailMode::ReadWrite).unwrap();
        rw.engine
            .close_seat(&SeatId::new("s-000001").unwrap())
            .unwrap();
        rw.commit().unwrap();
        drop(rw);

        session_pass(&mut gated.session, 1_797_069_605_000);
        assert_seat_state_kept(&root);
        gated.release.send(()).unwrap();
        drop(gated.session.join_turns());
    }

    #[test]
    fn spawn_error_clears_marker_written_before_spawn() {
        let root = scratch("host-unresolved-launch-spawn-error").unwrap();
        let env = test_cli_env(&root);
        let (team, _cnt, home) = setup_unresolved_team(&root, &env);
        fs::remove_file(team.join("fake-acp")).unwrap();
        let seat_file = root.join("state/telar/acme/seats/s-000001.json");
        let (crashed, snapshot) =
            run_pass_under_crash_plan(&team, 1_797_069_605_000, &home, (None, &seat_file));
        assert!(!crashed);
        let at_fail = snapshot.expect("the spawn error did not reach the real hooks");
        assert_eq!(at_fail["launchUnresolved"], json!(true));
        assert!(at_fail.get("activePgid").is_none());
        let state = home.read_seat_state("s-000001").unwrap();
        assert!(!state.launch_unresolved);
        assert!(state.active_pgid.is_none());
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
        let (crashed, snapshot) =
            run_pass_under_crash_plan(&team, 1_797_069_605_000, &home, (Some(&exe), &seat_file));
        assert!(crashed, "the pass did not reach the crash point");
        let at_crash = snapshot.expect("the host spawned before the real hooks ran");
        assert_eq!(at_crash["launchUnresolved"], json!(true));
        assert!(at_crash.get("activePgid").is_none());
        make_executable(&exe, TURN_ONE_ACP_PY);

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
        assert_eq!(fs::read_to_string(&cnt).unwrap().trim(), "1");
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
