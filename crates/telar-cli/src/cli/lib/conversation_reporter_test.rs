#[cfg(test)]
mod reporter {
    use super::super::tests::*;
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::conversation_auth::{Binding, generation};
    use crate::cli::lib::conversation_requests::{
        ConversationRequests, Reason, Receipt, blocked, fault,
    };
    use crate::cli::lib::draft::{TrailMode, open_home_trail};
    use crate::cli::lib::home::{CliEnv, InstallationHome, Terminal};
    use crate::cli::lib::host::{HostMode, HostSession, ensure_trail_initialized, load_host_state};
    use crate::cli::lib::turn_pool::NewTurns;
    use serde_json::{Value, json};
    use std::fs::{self, Permissions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_core::case::CasePhase;
    use telar_core::seat::SeatId;
    use telar_core::trail::TrailStore;
    use telar_core::world::{AllowedCommand, GrantIssuer, ManualClock, PowerKind, TimestampMs};
    use telar_powers::process::{ExitCode, ProcessPower};
    use telar_scratch::scratch;
    use telar_std::host::{TurnPhase, TurnRecord};

    enum SinkMode {
        Accept,
        RejectAtNewline,
        RejectFragmented { partial_sent: bool },
    }

    struct CaptureSink {
        attempted: Vec<u8>,
        accepted: Vec<u8>,
        calls: usize,
        rejections: usize,
        mode: SinkMode,
    }

    impl CaptureSink {
        const fn accepting() -> Self {
            Self {
                attempted: Vec::new(),
                accepted: Vec::new(),
                calls: 0,
                rejections: 0,
                mode: SinkMode::Accept,
            }
        }

        const fn fragmented_reject() -> Self {
            Self {
                attempted: Vec::new(),
                accepted: Vec::new(),
                calls: 0,
                rejections: 0,
                mode: SinkMode::RejectAtNewline,
            }
        }

        const fn partial_first_reject() -> Self {
            Self {
                attempted: Vec::new(),
                accepted: Vec::new(),
                calls: 0,
                rejections: 0,
                mode: SinkMode::RejectFragmented {
                    partial_sent: false,
                },
            }
        }

        fn attempted_text(&self) -> String {
            String::from_utf8_lossy(&self.attempted).into_owned()
        }

        fn accepted_text(&self) -> String {
            String::from_utf8_lossy(&self.accepted).into_owned()
        }
        fn accept_slice(&mut self, buf: &[u8]) -> usize {
            self.accepted.extend_from_slice(buf);
            buf.len()
        }

        fn accept_first(&mut self, buf: &[u8]) -> usize {
            let Some(&first) = buf.first() else {
                return 0;
            };
            self.accepted.push(first);
            1
        }
    }

    impl Write for CaptureSink {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.calls = self.calls.saturating_add(1);
            self.attempted.extend_from_slice(buf);
            match &mut self.mode {
                SinkMode::Accept => Ok(self.accept_slice(buf)),
                SinkMode::RejectAtNewline if !buf.contains(&b'\n') => Ok(self.accept_slice(buf)),
                SinkMode::RejectFragmented { partial_sent }
                    if !*partial_sent && !buf.is_empty() =>
                {
                    *partial_sent = true;
                    Ok(self.accept_first(buf))
                }
                SinkMode::RejectAtNewline | SinkMode::RejectFragmented { .. } => {
                    self.rejections = self.rejections.saturating_add(1);
                    Err(io::Error::other("injected diagnostic sink failure"))
                }
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    const CUSTOM_END_PROFILE_B: &str = "acme/runtime/endfail/1@acct-b";

    const CUSTOM_END_INSTALLATION: &str = r#"import { answer, contract, defineClass, defineInstallation, defineRuntime, defineSurface, fields, installation, protocol, role, RuntimeError, step, t } from "telar/spec";
import { acpRuntime, terminalSurface } from "telar/std";
const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [reviewer] });
const empty = contract("empty", {});
const review = protocol("review", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "done"], start: "open", final: ["done"], steps: [step("finish", { from: "open", to: "done", needs: [answer(reviewer, empty)] })] });
const chat = defineSurface({ id: "acme/surface/chat/1", mode: "conversation", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: "conversation" }) });
const endfail = defineRuntime({
  id: "acme/runtime/endfail/1",
  modes: ["turn"],
  cfg: acpRuntime.cfg,
  start(input, powers) {
    return acpRuntime.start({ ...input, profile: { runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg } }, powers);
  },
  outcome(input) {
    return acpRuntime.outcome({ ...input, profile: { runtime: acpRuntime.id, account: input.profile.account, cfg: input.profile.cfg } });
  },
  end(input, powers) {
    const mode = powers.files.read("logs", `end-${input.seat.seat}.txt`);
    if (mode === "conflict") throw new RuntimeError("COMPLETION_CONFLICT", `end conflict for ${input.seat.seat}`);
    if (mode === "fatal") throw new RuntimeError("END_BROKEN", `end broken for ${input.seat.seat}`);
  },
});
export const acme = defineInstallation({
  name: "acme",
  capabilities: ["files"],
  runtimes: [endfail],
  surfaces: [chat],
  spec: () => installation({
    name: "acme",
    roles: [reviewer],
    classes: [ops],
    protocols: [review],
    root: review,
    roster: {
      seating: {},
      caps: {},
      bindings: { reviewer: { by: "case" } },
      grants: { acme: { roots: [{ root: "logs" }], files: [{ root: "logs", mode: "read-write" }] } },
    },
  }),
});
export const { declare, call } = acme;
"#;

    const LEASE_INSTALLATION: &str = r#"import { answer, contract, defineClass, defineInstallation, defineSurface, fields, installation, protocol, role, step, t } from "telar/spec";
import { acpRuntime, terminalSurface } from "telar/std";
const owner = role("owner", { view: "all" });
const reviewer = role("reviewer", { view: "all" });
const ops = defineClass("ops", { authorized: [owner, reviewer] });
const empty = contract("empty", {});
const review = protocol("review", { data: fields({ title: t.string({ nonEmpty: true }) }), states: ["open", "mid", "next", "done"], start: "open", final: ["done"], steps: [step("step1", { from: "open", to: "mid", needs: [answer(reviewer, empty)] }), step("step2", { from: "mid", to: "next", needs: [answer(reviewer, empty)] }), step("step3", { from: "next", to: "done", needs: [answer(owner, empty)] })] });
const chat = defineSurface({ id: "acme/surface/chat/1", mode: "conversation", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: "conversation" }) });
export const acme = defineInstallation({ name: "acme", runtimes: [acpRuntime], surfaces: [chat], spec: () => installation({ name: "acme", roles: [owner, reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { owner: { by: "all" }, reviewer: { by: "case" } } } }) });
export const { declare, call } = acme;
"#;

    const BARRIER_ACP_PY: &str = r#"#!/usr/bin/env python3
import json, sys
cfg = json.load(open(sys.argv[1], encoding="utf-8"))
turn = cfg["turn"]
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
        live = json.load(open(sys.argv[1], encoding="utf-8"))
        ready, rel = live.get("readyFifo"), live.get("releaseFifo")
        if ready and rel:
            with open(ready, "w", encoding="utf-8") as w:
                w.write("go\n")
                w.flush()
                with open(rel, "rb") as r:
                    if r.read(3) != b"go\n": raise RuntimeError("incomplete release")
        with open(cfg["log"], "a", encoding="utf-8") as out:
            out.write(json.dumps({"session": sid, "method": m}) + "\n")
        res = {"stopReason": turn.get("stopReason", "end_turn"), "usage": turn["usage"]}
    else:
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

    fn run_pass_sink(rig: &mut MultiRig, at: i64, sink: &mut CaptureSink) -> Result<(), String> {
        rig.host
            .run_pass_with_clock(&ManualClock::new(TimestampMs::new(at)), sink)
            .map(drop)
    }

    fn prompt_count(dir: &Path) -> usize {
        fs::read_to_string(dir.join("acp-b.jsonl")).map_or(0, |s| s.lines().count())
    }

    fn assert_b_recovered_privately(rig: &MultiRig, active_b: &str, binding_b: &Binding) {
        let state = &rig.home.state_dir;
        let dir_mode = fs::metadata(state.join("host-refusals"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        let log_path = state.join(format!("host-refusals/{active_b}.0.log"));
        let file_mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        assert_eq!(
            fs::read_to_string(&log_path).unwrap(),
            format!(
                "seat {active_b}: its conversation request is refused: its surface authority was revoked\n"
            )
        );
        let req_b = fs::read_to_string(state.join(format!("requests/{active_b}.json"))).unwrap();
        assert!(
            req_b.contains("\"refused\"")
                && !req_b.contains("\"refusing\"")
                && !req_b.contains(TEXT),
            "{req_b}"
        );
        assert_eq!(
            ConversationRequests::open(state, "acme").status(binding_b, "r1"),
            Ok(Some(Receipt::Refused(Reason::Revoked)))
        );
        assert!(
            !state
                .join(format!("host-refusals/{active_b}.1.log"))
                .exists()
        );
    }

    fn assert_b_still_refusing(rig: &MultiRig, active_b: &str, before_b: &str) {
        let state = &rig.home.state_dir;
        assert_eq!(
            fs::read_to_string(state.join(format!("requests/{active_b}.json"))).unwrap(),
            before_b
        );
        assert!(
            !state
                .join(format!("host-refusals/{active_b}.0.log"))
                .exists()
        );
    }

    fn is_seat_active_in_trail(home: &InstallationHome, seat: &str) -> bool {
        let opened = open_home_trail(home, TrailMode::ReadOnly).unwrap();
        let sid = SeatId::new(seat).unwrap();
        opened
            .engine
            .seats()
            .get(&sid)
            .is_some_and(|rec| rec.as_active().is_some())
    }

    fn assert_fragmented_reject(sink: &CaptureSink, bad_a: &str, needle: &str) {
        assert!(sink.rejections >= 1);
        let attempted = sink.attempted_text();
        assert!(
            attempted.contains(&format!("seat {bad_a}: {needle}")),
            "{attempted}"
        );
    }

    fn assert_repeat_quiet_for_b(
        rig: &mut MultiRig,
        at: i64,
        active_b: &str,
        binding_b: &Binding,
    ) -> String {
        let mut healthy = CaptureSink::accepting();
        run_pass_sink(rig, at, &mut healthy).unwrap();
        let out = healthy.accepted_text();
        assert!(!out.contains("host-refusals/"), "{out}");
        assert_b_recovered_privately(rig, active_b, binding_b);
        out
    }

    fn check_staged_fragmented_sink_order(tag: &str, bad_a: &str, active_b: &str) {
        let mut rig = setup_two_seat_profile_b(tag);
        let _before_b = prepare_refusing_b(&mut rig, active_b);
        let bad_file = write_bad_completion(&rig.home.state_dir, bad_a);
        let mut sink = CaptureSink::partial_first_reject();
        run_pass_sink(&mut rig, T0 + 120_000, &mut sink).unwrap();
        assert_eq!(sink.accepted.len(), 1);
        assert!(sink.rejections >= 1);
        assert_b_recovered_privately(&rig, active_b, &binding_for(active_b));
        assert!(bad_file.exists());
        let repeat =
            assert_repeat_quiet_for_b(&mut rig, T0 + 180_000, active_b, &binding_for(active_b));
        assert!(
            repeat.contains(&format!("seat {bad_a}: COMPLETION_CONFLICT")),
            "{repeat}"
        );
    }

    fn assert_no_staged_completions(state: &Path) {
        let dir = state.join("completions");
        if dir.exists() {
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        }
    }

    fn write_turn_payload(state: &Path, seat: &str, body: &str) -> String {
        let turn_path = state.join(format!("turns/{seat}.json"));
        let saved = fs::read_to_string(&turn_path).unwrap();
        fs::write(&turn_path, body).unwrap();
        saved
    }

    fn check_active_turn_conflict_order(tag: &str, bad_a: &str, active_b: &str, payload: &str) {
        let mut rig = setup_two_seat_profile_b(tag);
        assert_no_staged_completions(&rig.home.state_dir);
        run_pass_sink(&mut rig, T0 + 5_000, &mut CaptureSink::accepting()).unwrap();
        let _before_b = prepare_refusing_b(&mut rig, active_b);
        let saved_turn = write_turn_payload(&rig.home.state_dir, bad_a, payload);
        let prompts_before = prompt_count(&rig.dir);
        let mut sink = CaptureSink::fragmented_reject();
        run_pass_sink(&mut rig, T0 + 310_000, &mut sink).unwrap();
        assert_fragmented_reject(&sink, bad_a, "COMPLETION_CONFLICT");
        assert!(
            rig.home
                .read_seat_state(bad_a)
                .unwrap()
                .completion_conflict
                .is_some_and(|c| c.starts_with("COMPLETION_CONFLICT")),
        );
        assert_eq!(prompt_count(&rig.dir), prompts_before);
        assert_b_recovered_privately(&rig, active_b, &binding_for(active_b));
        let repeat =
            assert_repeat_quiet_for_b(&mut rig, T0 + 320_000, active_b, &binding_for(active_b));
        assert!(
            repeat.contains(&format!("seat {bad_a}: COMPLETION_CONFLICT")),
            "{repeat}"
        );
        assert_eq!(prompt_count(&rig.dir), prompts_before.saturating_add(1));
        fs::write(
            rig.home.state_dir.join(format!("turns/{bad_a}.json")),
            saved_turn,
        )
        .unwrap();
        let mut repaired = CaptureSink::accepting();
        let prompts_before_repair = prompt_count(&rig.dir);
        run_pass_sink(&mut rig, T0 + 330_000, &mut repaired).unwrap();
        assert!(
            rig.home
                .read_seat_state(bad_a)
                .unwrap()
                .completion_conflict
                .is_none()
        );
        assert_eq!(
            prompt_count(&rig.dir),
            prompts_before_repair.saturating_add(1)
        );
    }

    fn check_closing_turn_conflict_order(tag: &str, bad_a: &str, case_a: &str, active_b: &str) {
        let mut rig = setup_two_seat_profile_b(tag);
        assert_no_staged_completions(&rig.home.state_dir);
        run_pass_sink(&mut rig, T0 + 5_000, &mut CaptureSink::accepting()).unwrap();
        let _before_b = prepare_refusing_b(&mut rig, active_b);
        answer_seat_case(&rig, bad_a, case_a);
        let saved_turn = write_turn_payload(&rig.home.state_dir, bad_a, "{");
        let prompts_before = prompt_count(&rig.dir);
        let mut sink = CaptureSink::fragmented_reject();
        run_pass_sink(&mut rig, T0 + 310_000, &mut sink).unwrap();
        assert_fragmented_reject(&sink, bad_a, "COMPLETION_CONFLICT");
        assert!(is_seat_active_in_trail(&rig.home, bad_a));
        assert!(
            rig.home
                .read_seat_state(bad_a)
                .unwrap()
                .completion_conflict
                .is_some_and(|c| c.starts_with("COMPLETION_CONFLICT")),
        );
        assert_eq!(prompt_count(&rig.dir), prompts_before);
        assert_b_recovered_privately(&rig, active_b, &binding_for(active_b));
        let repeat =
            assert_repeat_quiet_for_b(&mut rig, T0 + 320_000, active_b, &binding_for(active_b));
        assert!(
            repeat.contains(&format!("seat {bad_a}: COMPLETION_CONFLICT")),
            "{repeat}"
        );
        assert_eq!(prompt_count(&rig.dir), prompts_before.saturating_add(1));
        assert!(is_seat_active_in_trail(&rig.home, bad_a));
        fs::write(
            rig.home.state_dir.join(format!("turns/{bad_a}.json")),
            saved_turn,
        )
        .unwrap();
        let mut repaired = CaptureSink::accepting();
        run_pass_sink(&mut rig, T0 + 330_000, &mut repaired).unwrap();
        assert!(!is_seat_active_in_trail(&rig.home, bad_a));
        assert!(
            !rig.home
                .state_dir
                .join(format!("seats/{bad_a}.json"))
                .exists()
        );
    }

    fn cli_env(root: &Path, cwd: Option<PathBuf>) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd,
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        }
    }

    fn custom_binding_for(seat: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: generation(CUSTOM_END_PROFILE_B, "sess-b"),
        }
    }

    fn write_custom_end_team(root: &Path) -> (PathBuf, CliEnv) {
        let dir = root.join("team");
        fs::create_dir_all(&dir).unwrap();
        for (name, body) in [
            ("fake-acp", FAKE_ACP_PY),
            ("fake-resume", "#!/bin/sh\nexit 0\n"),
        ] {
            let p = dir.join(name);
            fs::write(&p, body).unwrap();
            fs::set_permissions(&p, Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(dir.join("installation.ts"), CUSTOM_END_INSTALLATION).unwrap();
        let cfg_json = dir.join("b.json");
        let doc = json!({
            "log": dir.join("acp-b.jsonl"),
            "session": "sess-b",
            "turn": { "stopReason": "end_turn", "usage": { "inputTokens": 3, "outputTokens": 1 } },
        });
        fs::write(&cfg_json, doc.to_string()).unwrap();
        let profile = format!(
            "{{ runtime: \"acme/runtime/endfail/1\", account: \"acct-b\", cfg: {{ executable: {:?}, args: [{:?}], pricing: {{ \"model-a\": {{ input: 2, output: 10 }} }} }} }}",
            dir.join("fake-acp").display().to_string(),
            cfg_json.display().to_string(),
        );
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"One\" }} }}, {{ kind: \"open\", protocol: \"review\", data: {{ title: \"Two\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profiles: [{profile}] }} }} }} }} as never);\n"
        );
        fs::write(dir.join("telar.config.ts"), cfg).unwrap();
        let env = cli_env(root, Some(dir.clone()));
        (dir, env)
    }

    fn setup_two_seat_custom_end(tag: &str) -> MultiRig {
        let root = scratch(tag).unwrap();
        let (dir, env) = write_custom_end_team(&root);
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&dir, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("acme", &env).unwrap();
        home.ensure_created(&dir).unwrap();
        fs::create_dir_all(home.state_dir.join("roots/logs")).unwrap();
        let loaded = load_host_state(&dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let mut host =
            HostSession::from_loaded(dir.clone(), loaded, home.clone(), None).join_turns();
        host.run_pass_with_clock(&ManualClock::new(TimestampMs::new(T0)), &mut Vec::new())
            .unwrap();
        let creds = write_creds(&root);
        MultiRig {
            _root: root,
            dir,
            env,
            home,
            creds,
            host,
            at: T0,
        }
    }

    fn prepare_refusing_custom_b(rig: &mut MultiRig, active_b: &str) -> String {
        assert_eq!(
            rig.host
                .submit_request(&rig.creds, (&custom_binding_for(active_b), "r1"), TEXT),
            Ok(Receipt::Pending)
        );
        let target_seat = active_b.to_owned();
        let arm = fault::FaultGuard::arm(move |step, _, seat, _| {
            if step == fault::Step::Report && seat == target_seat {
                return Err(blocked(seat, "injected report fault"));
            }
            Ok(())
        });
        let journal = ConversationRequests::open(&rig.home.state_dir, "acme");
        assert!(
            journal
                .refuse_pending(active_b, Reason::Revoked)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        drop(arm);
        let raw = fs::read_to_string(rig.home.state_dir.join(format!("requests/{active_b}.json")))
            .unwrap();
        assert!(raw.contains("\"refusing\"") && !raw.contains(TEXT), "{raw}");
        raw
    }

    fn check_end_failure_conflict_order(tag: &str, bad_a: &str, case_a: &str, active_b: &str) {
        let mut rig = setup_two_seat_custom_end(tag);
        assert_no_staged_completions(&rig.home.state_dir);
        let _before_b = prepare_refusing_custom_b(&mut rig, active_b);
        let flag = rig
            .home
            .state_dir
            .join(format!("roots/logs/end-{bad_a}.txt"));
        fs::write(&flag, "conflict").unwrap();
        answer_seat_case(&rig, bad_a, case_a);
        let mut sink = CaptureSink::fragmented_reject();
        run_pass_sink(&mut rig, T0 + 120_000, &mut sink).unwrap();
        assert_fragmented_reject(
            &sink,
            bad_a,
            &format!("COMPLETION_CONFLICT: end conflict for {bad_a}"),
        );
        assert!(is_seat_active_in_trail(&rig.home, bad_a));
        let errs = fs::read_to_string(rig.home.state_dir.join("runner-errors.json")).unwrap();
        assert!(
            errs.contains(bad_a) && errs.contains("COMPLETION_CONFLICT"),
            "{errs}"
        );
        assert!(rig.home.read_seat_runner(bad_a).unwrap().is_some());
        assert_b_recovered_privately(&rig, active_b, &custom_binding_for(active_b));
        let mut suppressed = CaptureSink::accepting();
        run_pass_sink(&mut rig, T0 + 121_000, &mut suppressed).unwrap();
        assert!(!suppressed.accepted_text().contains("COMPLETION_CONFLICT"));
        fs::remove_file(&flag).unwrap();
        let mut repaired = CaptureSink::accepting();
        run_pass_sink(&mut rig, T0 + 180_000, &mut repaired).unwrap();
        assert!(!is_seat_active_in_trail(&rig.home, bad_a));
        assert!(rig.home.read_seat_runner(bad_a).unwrap().is_none());
    }

    fn check_end_failure_nonlocal_order(tag: &str, bad_a: &str, case_a: &str, active_b: &str) {
        let mut failing = setup_two_seat_custom_end(&format!("{tag}-fail"));
        assert_no_staged_completions(&failing.home.state_dir);
        let before_b = prepare_refusing_custom_b(&mut failing, active_b);
        let flag_f = failing
            .home
            .state_dir
            .join(format!("roots/logs/end-{bad_a}.txt"));
        fs::write(&flag_f, "fatal").unwrap();
        answer_seat_case(&failing, bad_a, case_a);
        let mut reject = CaptureSink::fragmented_reject();
        let err = run_pass_sink(&mut failing, T0 + 120_000, &mut reject).unwrap_err();
        assert!(err.contains("injected diagnostic sink failure"), "{err}");
        assert_fragmented_reject(
            &reject,
            bad_a,
            &format!("END_BROKEN: end broken for {bad_a}"),
        );
        assert_b_still_refusing(&failing, active_b, &before_b);
        assert!(is_seat_active_in_trail(&failing.home, bad_a));

        let mut working = setup_two_seat_custom_end(&format!("{tag}-ok"));
        let _before_ok = prepare_refusing_custom_b(&mut working, active_b);
        let flag_w = working
            .home
            .state_dir
            .join(format!("roots/logs/end-{bad_a}.txt"));
        fs::write(&flag_w, "fatal").unwrap();
        answer_seat_case(&working, bad_a, case_a);
        let mut accept = CaptureSink::accepting();
        run_pass_sink(&mut working, T0 + 120_000, &mut accept).unwrap();
        assert!(
            accept
                .accepted_text()
                .contains(&format!("seat {bad_a}: END_BROKEN: end broken for {bad_a}")),
        );
        assert_b_recovered_privately(&working, active_b, &custom_binding_for(active_b));
        fs::remove_file(&flag_w).unwrap();
        run_pass_sink(&mut working, T0 + 180_000, &mut CaptureSink::accepting()).unwrap();
        assert!(!is_seat_active_in_trail(&working.home, bad_a));
    }

    fn mark_launch_unresolved(home: &InstallationHome, seat: &str) {
        let path = home.state_dir.join(format!("seats/{seat}.json"));
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        doc["launchUnresolved"] = json!(true);
        fs::write(&path, doc.to_string()).unwrap();
    }

    fn clear_launch_unresolved(home: &InstallationHome, seat: &str) {
        let path = home.state_dir.join(format!("seats/{seat}.json"));
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        doc["launchUnresolved"] = json!(false);
        fs::write(&path, doc.to_string()).unwrap();
    }

    fn check_unproven_exit_closing_order(tag: &str, bad_a: &str, case_a: &str, active_b: &str) {
        let mut failing = setup_two_seat_profile_b(&format!("{tag}-fail"));
        assert_no_staged_completions(&failing.home.state_dir);
        let before_b = prepare_refusing_b(&mut failing, active_b);
        answer_seat_case(&failing, bad_a, case_a);
        mark_launch_unresolved(&failing.home, bad_a);
        let mut reject = CaptureSink::fragmented_reject();
        let err = run_pass_sink(&mut failing, T0 + 120_000, &mut reject).unwrap_err();
        assert!(err.contains("injected diagnostic sink failure"), "{err}");
        assert_fragmented_reject(&reject, bad_a, "previous turn exit unproven");
        assert!(!failing.home.state_dir.join("stuck-notices.json").exists());
        assert_b_still_refusing(&failing, active_b, &before_b);
        let mut suppressed = CaptureSink::fragmented_reject();
        run_pass_sink(&mut failing, T0 + 130_000, &mut suppressed).unwrap();
        assert!(
            !suppressed
                .attempted_text()
                .contains("previous turn exit unproven")
        );
        assert_b_recovered_privately(&failing, active_b, &binding_for(active_b));

        let mut working = setup_two_seat_profile_b(&format!("{tag}-ok"));
        let _before_ok = prepare_refusing_b(&mut working, active_b);
        answer_seat_case(&working, bad_a, case_a);
        mark_launch_unresolved(&working.home, bad_a);
        let mut accept = CaptureSink::accepting();
        run_pass_sink(&mut working, T0 + 120_000, &mut accept).unwrap();
        assert!(
            accept
                .accepted_text()
                .contains(&format!("seat {bad_a}: previous turn exit unproven")),
        );
        let turn = working.home.read_turn(bad_a).unwrap().unwrap();
        assert_eq!(turn.phase, TurnPhase::Stuck);
        assert_eq!(
            turn.notified_episode.as_deref(),
            Some(format!("unproven-exit:{bad_a}:unresolved").as_str())
        );
        assert!(is_seat_active_in_trail(&working.home, bad_a));
        assert_b_recovered_privately(&working, active_b, &binding_for(active_b));
        clear_launch_unresolved(&working.home, bad_a);
        run_pass_sink(&mut working, T0 + 180_000, &mut CaptureSink::accepting()).unwrap();
        assert!(!is_seat_active_in_trail(&working.home, bad_a));
    }

    fn setup_machine(root: &Path, env: &CliEnv) -> (InstallationHome, i64) {
        let dir = root.join("machine");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
        dir.join("installation.ts"),
        "import {machine as std} from \"telar/std\"\nexport const machine=std.withReaders({sample:(_,at)=>({kind:\"observed\",observedAt:at,windows:[{id:\"sample\",usedFraction:0.1}]})})\nexport const {declare,call}=machine\n",
    )
    .unwrap();
        fs::write(
        dir.join("telar.config.ts"),
        "import { machine } from \"./installation.ts\"\nexport default machine.config({\n  name:\"machine\",capacity:{ turns: 2 },accounts:{\"acct-b\":{provider:\"sample\",cap:1}},\n  installations:{acme:{accounts:[\"acct-b\"]}},policy:{spend:[],quota:{refreshMs:5000,staleAfterMs:600000},leases:{heartbeatMs:1000,expiresAfterMs:2000}}\n})\n",
    )
    .unwrap();
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&dir, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("machine", env).unwrap();
        home.ensure_created(&dir).unwrap();
        let loaded = load_host_state(&dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let mut host = HostSession::from_loaded(dir, loaded, home.clone(), None).join_turns();
        host.run_pass_with_clock(&ManualClock::new(TimestampMs::new(T0)), &mut Vec::new())
            .unwrap();
        let base = open_home_trail(&home, TrailMode::ReadOnly)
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
        (home, base)
    }

    fn write_lease_team(root: &Path, env: &CliEnv) -> PathBuf {
        let dir = root.join("team");
        fs::create_dir_all(&dir).unwrap();
        for (name, body) in [
            ("fake-acp", BARRIER_ACP_PY),
            ("fake-resume", "#!/bin/sh\nexit 0\n"),
        ] {
            let p = dir.join(name);
            fs::write(&p, body).unwrap();
            fs::set_permissions(&p, Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(dir.join("installation.ts"), LEASE_INSTALLATION).unwrap();
        let profile = profile_b(&dir);
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"One\" }} }}, {{ kind: \"open\", protocol: \"review\", data: {{ title: \"Two\" }} }}], seating: {{ roles: {{ owner: {{ manual: true }}, reviewer: {{ machine: \"machine\", mode: \"turn\", surface: \"{CHAT}\", profiles: [{profile}] }} }} }} }} as never);\n"
        );
        fs::write(dir.join("telar.config.ts"), cfg).unwrap();
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&dir, env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        dir
    }

    fn setup_lease_rig(tag: &str) -> (MultiRig, InstallationHome) {
        let root = scratch(tag).unwrap();
        let env = cli_env(&root, None);
        let (machine, base) = setup_machine(&root, &env);
        let dir = write_lease_team(&root, &env);
        let team_env = cli_env(&root, Some(dir.clone()));
        let home = InstallationHome::resolve("acme", &team_env).unwrap();
        home.ensure_created(&dir).unwrap();
        let loaded = load_host_state(&dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let mut host =
            HostSession::from_loaded(dir.clone(), loaded, home.clone(), None).join_turns();
        host.run_pass_with_clock(
            &ManualClock::new(TimestampMs::new(base.saturating_add(5_000))),
            &mut Vec::new(),
        )
        .unwrap();
        let creds = write_creds(&root);
        let rig = MultiRig {
            _root: root,
            dir,
            env: team_env,
            home,
            creds,
            host,
            at: base,
        };
        (rig, machine)
    }

    fn snapshot_trail_bytes(home: &InstallationHome) -> Vec<u8> {
        fs::read(home.trail_path()).unwrap()
    }

    fn restore_trail_bytes(home: &InstallationHome, bytes: &[u8]) {
        let base = home.trail_path();
        for suffix in ["-wal", "-shm"] {
            let side = PathBuf::from(format!("{}{}", base.display(), suffix));
            if side.exists() {
                fs::remove_file(side).unwrap();
            }
        }
        fs::write(base, bytes).unwrap();
    }

    fn mkfifo_via_power(path: &Path) {
        let args = vec![path.display().to_string()];
        let kind = PowerKind::Process {
            allowed_execs: vec![AllowedCommand::new("mkfifo", args.clone()).unwrap()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        let out = power
            .spawn_stdio("mkfifo", &args)
            .unwrap()
            .close_stdin_and_wait()
            .unwrap();
        assert_eq!(out.exit_code(), 0);
    }

    fn arm_barrier(dir: &Path) -> (PathBuf, PathBuf) {
        let ready = dir.join("ready.fifo");
        let release = dir.join("release.fifo");
        mkfifo_via_power(&ready);
        mkfifo_via_power(&release);
        let cfg_path = dir.join("b.json");
        let mut doc: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        doc["readyFifo"] = json!(ready.display().to_string());
        doc["releaseFifo"] = json!(release.display().to_string());
        fs::write(&cfg_path, doc.to_string()).unwrap();
        (ready, release)
    }

    fn advance_lease_rig_to_turn_3(rig: &mut MultiRig, bad_a: &str, case_a: &str) {
        let base = rig.at;
        assert_eq!(rig.home.read_seat_state(bad_a).unwrap().completed_turns, 1);
        for at in [
            base.saturating_add(10_000),
            base.saturating_add(310_000),
            base.saturating_add(315_000),
        ] {
            run_pass_sink(rig, at, &mut CaptureSink::accepting()).unwrap();
        }
        assert_eq!(rig.home.read_seat_state(bad_a).unwrap().completed_turns, 2);
        answer_seat_case(rig, bad_a, case_a);
    }

    fn check_lease_heartbeat_order(tag: &str, bad_a: &str, case_a: &str, active_b: &str) {
        let (mut rig, machine) = setup_lease_rig(tag);
        let base = rig.at;
        assert_no_staged_completions(&rig.home.state_dir);
        advance_lease_rig_to_turn_3(&mut rig, bad_a, case_a);
        let clean_machine = snapshot_trail_bytes(&machine);
        let (ready, release) = arm_barrier(&rig.dir);
        rig.host.apply_policy((HostMode::Loop, NewTurns::Start));
        let mut launch = CaptureSink::accepting();
        run_pass_sink(&mut rig, base.saturating_add(320_000), &mut launch).unwrap();
        let st = rig.home.read_seat_state(bad_a).unwrap();
        assert!(
            st.lease.is_some(),
            "{}/{}",
            st.completed_turns,
            launch.accepted_text()
        );
        let mut signal = [0; 3];
        let mut reader = fs::File::open(ready).unwrap();
        reader.read_exact(&mut signal).unwrap();
        assert_eq!(&signal, b"go\n");
        let before_b = prepare_refusing_b(&mut rig, active_b);
        let leased_machine = snapshot_trail_bytes(&machine);
        restore_trail_bytes(&machine, &clean_machine);
        let mut reject = CaptureSink::fragmented_reject();
        let err = run_pass_sink(&mut rig, base.saturating_add(322_000), &mut reject).unwrap_err();
        assert!(err.contains("injected diagnostic sink failure"), "{err}");
        assert_fragmented_reject(&reject, bad_a, "CAPACITY_INVALID: lease identity changed");
        assert_b_still_refusing(&rig, active_b, &before_b);
        let mut accept = CaptureSink::accepting();
        run_pass_sink(&mut rig, base.saturating_add(323_000), &mut accept).unwrap();
        assert!(accept.accepted_text().contains(&format!(
            "seat {bad_a}: CAPACITY_INVALID: lease identity changed"
        )));
        assert_b_recovered_privately(&rig, active_b, &binding_for(active_b));
        restore_trail_bytes(&machine, &leased_machine);
        let mut release = fs::OpenOptions::new().write(true).open(release).unwrap();
        release.write_all(b"go\n").unwrap();
        finish_leased_turn_and_verify(&mut rig, &machine, bad_a, base.saturating_add(324_000));
    }

    fn finish_leased_turn_and_verify(
        rig: &mut MultiRig,
        machine: &InstallationHome,
        bad_a: &str,
        at: i64,
    ) {
        rig.host.apply_policy((HostMode::Once, NewTurns::Start));
        run_pass_sink(rig, at, &mut CaptureSink::accepting()).unwrap();
        let state_a = rig.home.read_seat_state(bad_a).unwrap();
        assert_eq!(
            (state_a.completed_turns, state_a.lease.is_none()),
            (3, true)
        );
        let opened = open_home_trail(machine, TrailMode::ReadOnly).unwrap();
        let closed = opened
            .engine
            .case_snapshots()
            .filter(|s| s.protocol().as_str() == "lease" && s.phase() == CasePhase::Closed)
            .count();
        assert!(closed >= 5, "expected lease returned, got {closed}");
    }

    #[test]
    fn conversation_requests_staged_completion_fragmented_sink_forward() {
        check_staged_fragmented_sink_order("req-staged-frag-fwd", "s-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_staged_completion_fragmented_sink_reverse() {
        check_staged_fragmented_sink_order("req-staged-frag-rev", "s-000002", "s-000001");
    }

    #[test]
    fn conversation_requests_active_turn_conflict_diagnostic_write_advances_sibling_forward() {
        check_active_turn_conflict_order("req-act-cc-fwd", "s-000001", "s-000002", "{");
    }

    #[test]
    fn conversation_requests_active_turn_conflict_diagnostic_write_advances_sibling_reverse() {
        check_active_turn_conflict_order("req-act-cc-rev", "s-000002", "s-000001", "{");
    }

    #[test]
    fn conversation_requests_active_foreign_turn_record_diagnostic_write_advances_sibling() {
        let foreign = serde_json::to_string(&TurnRecord {
            seat: String::from("s-000002"),
            thread: String::from("sess-b"),
            digest: String::from("d"),
            told_turn: String::from("turn:1"),
            phase: TurnPhase::Clear,
            cases: Vec::new(),
            debt_digests: Vec::new(),
            standing_only: false,
            standing_digests: Vec::new(),
            reason: None,
            notified_episode: None,
            started_at_ms: None,
            prior: None,
            idle_retry: None,
        })
        .unwrap();
        check_active_turn_conflict_order("req-act-foreign", "s-000001", "s-000002", &foreign);
    }

    #[test]
    fn conversation_requests_closing_turn_conflict_diagnostic_write_advances_sibling_forward() {
        check_closing_turn_conflict_order("req-cls-cc-fwd", "s-000001", "c-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_closing_turn_conflict_diagnostic_write_advances_sibling_reverse() {
        check_closing_turn_conflict_order("req-cls-cc-rev", "s-000002", "c-000002", "s-000001");
    }

    #[test]
    fn conversation_requests_end_failure_conflict_diagnostic_write_advances_sibling_forward() {
        check_end_failure_conflict_order("req-end-cc-fwd", "s-000001", "c-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_end_failure_conflict_diagnostic_write_advances_sibling_reverse() {
        check_end_failure_conflict_order("req-end-cc-rev", "s-000002", "c-000002", "s-000001");
    }

    #[test]
    fn conversation_requests_end_failure_nonlocal_stops_failing_sink_and_continues_working_forward()
    {
        check_end_failure_nonlocal_order("req-end-nl-fwd", "s-000001", "c-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_end_failure_nonlocal_stops_failing_sink_and_continues_working_reverse()
    {
        check_end_failure_nonlocal_order("req-end-nl-rev", "s-000002", "c-000002", "s-000001");
    }

    #[test]
    fn conversation_requests_unproven_exit_closing_diagnostic_write_forward() {
        check_unproven_exit_closing_order("req-unp-fwd", "s-000001", "c-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_unproven_exit_closing_diagnostic_write_reverse() {
        check_unproven_exit_closing_order("req-unp-rev", "s-000002", "c-000002", "s-000001");
    }

    #[test]
    fn conversation_requests_lease_heartbeat_diagnostic_write_forward() {
        check_lease_heartbeat_order("req-lease-hb-fwd", "s-000001", "c-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_lease_heartbeat_diagnostic_write_reverse() {
        check_lease_heartbeat_order("req-lease-hb-rev", "s-000002", "c-000002", "s-000001");
    }
}
