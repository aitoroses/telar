use super::super::home::InstallationHome;
use core::cell::RefCell;

type RestoreHook = Box<dyn FnOnce(&InstallationHome, &str)>;

thread_local! {
    static ON_ABSENT: RefCell<Option<RestoreHook>> = const { RefCell::new(None) };
}

pub(super) fn on_absent(home: &InstallationHome, seat: &str) {
    if let Some(hook) = ON_ABSENT.with_borrow_mut(Option::take) {
        hook(home, seat);
    }
}

#[cfg(test)]
mod tests {
    use super::ON_ABSENT;
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::attach::{AttachArgs, cmd_attach};
    use crate::cli::lib::config_update::cmd_update;
    use crate::cli::lib::conversation_auth::{Binding, generation};
    use crate::cli::lib::conversation_requests::{
        ConversationRequests, Reason, Receipt, blocked, fault,
    };
    use crate::cli::lib::draft::{SeatAnswerArgs, SeatAnswerMode, cmd_answer};
    use crate::cli::lib::home::{CliEnv, InstallationHome, Terminal};
    use crate::cli::lib::host::{HostSession, ensure_trail_initialized, load_host_state};
    use crate::cli::lib::seat_state::{is_seat_local, report_seat_failure};
    use core::sync::atomic::{AtomicBool, Ordering};
    use serde_json::{Value, json};
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use telar_core::protocol::sha256_hex;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_scratch::{Scratch, scratch};
    use telar_std::host::format_utc_iso;

    struct AbsentGuard;

    impl AbsentGuard {
        fn arm(hook: impl FnOnce(&InstallationHome, &str) + 'static) -> Self {
            ON_ABSENT.with_borrow_mut(|slot| *slot = Some(Box::new(hook)));
            Self
        }
    }

    impl Drop for AbsentGuard {
        fn drop(&mut self) {
            ON_ABSENT.with_borrow_mut(|slot| *slot = None);
        }
    }

    #[derive(Clone, Copy)]
    enum AttachMode {
        Wait,
        Now,
    }

    const SEAT: &str = "s-000001";
    const CHAT: &str = "acme/surface/chat/1";
    const TERMINAL: &str = "telar.std/surface/terminal/1";
    const PROFILE_B: &str = "telar.std/runtime/acp/1@acct-b";
    const TEXT: &str = "check the restored multi-profile seat";
    const T0: i64 = 1_797_069_600_000;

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
        with open(cfg["log"], "a", encoding="utf-8") as out:
            out.write(json.dumps({"session": sid, "method": m}) + "\n")
        res = {"stopReason": turn.get("stopReason", "end_turn"), "usage": turn["usage"]}
        if "retryAfter" in turn:
            res["retryAfter"] = turn["retryAfter"]
    else:
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
"#;

    const INSTALLATION: &str = "import { answer, contract, defineClass, defineInstallation, defineSurface, fields, installation, protocol, role, step, t } from \"telar/spec\";\nimport { acpRuntime, terminalSurface } from \"telar/std\";\nconst reviewer = role(\"reviewer\", { view: \"all\" });\nconst ops = defineClass(\"ops\", { authorized: [reviewer] });\nconst empty = contract(\"empty\", {});\nconst review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\nconst chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\nexport const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], surfaces: [chat], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\nexport const { declare, call } = acme;\n";

    struct MultiRig {
        _root: Scratch,
        dir: PathBuf,
        env: CliEnv,
        home: InstallationHome,
        creds: PathBuf,
        host: HostSession,
        at: i64,
    }

    fn binding_b() -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from(SEAT),
            generation: generation(PROFILE_B, "sess-b"),
        }
    }

    fn write_creds(root: &Path) -> PathBuf {
        let creds = root.join("creds");
        fs::create_dir_all(&creds).unwrap();
        fs::set_permissions(&creds, Permissions::from_mode(0o700)).unwrap();
        let op = creds.join(sha256_hex("acme\0operator\0"));
        let surf = creds.join(sha256_hex(&format!("acme\0surface\0{CHAT}")));
        fs::write(&op, format!("{}\n", "07".repeat(32))).unwrap();
        fs::write(&surf, format!("{}\n", "09".repeat(32))).unwrap();
        fs::set_permissions(&op, Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&surf, Permissions::from_mode(0o600)).unwrap();
        creds
    }

    fn profile_entry(dir: &Path, name: &str, turns: &[Value]) -> String {
        let cfg = dir.join(format!("{name}.json"));
        let doc = json!({
            "counter": dir.join(format!("cnt-{name}.txt")),
            "log": dir.join(format!("acp-{name}.jsonl")),
            "session": format!("sess-{name}"),
            "turns": turns,
        });
        fs::write(&cfg, doc.to_string()).unwrap();
        let exe = dir.join("fake-acp");
        let resume = dir.join("fake-resume");
        format!(
            "{{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-{name}\", cfg: {{ executable: {:?}, args: [{:?}], resumeCmd: [{:?}, \"{{session}}\"], pricing: {{ \"model-a\": {{ input: 2, output: 10 }} }} }} }}",
            exe.display().to_string(),
            cfg.display().to_string(),
            resume.display().to_string(),
        )
    }

    fn write_team_files(root: &Path) -> (PathBuf, CliEnv) {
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
        fs::write(dir.join("installation.ts"), INSTALLATION).unwrap();
        let a = [
            json!({ "stopReason": "rate_limited", "retryAfter": format_utc_iso(T0 + 300_000), "usage": { "inputTokens": 3, "outputTokens": 1 } }),
        ];
        let b =
            [json!({ "stopReason": "end_turn", "usage": { "inputTokens": 3, "outputTokens": 1 } })];
        let profiles = format!(
            "{}, {}",
            profile_entry(&dir, "a", &a),
            profile_entry(&dir, "b", &b)
        );
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Restore\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profiles: [{profiles}] }} }} }} }} as never);\n"
        );
        fs::write(dir.join("telar.config.ts"), cfg).unwrap();
        let env = CliEnv {
            xdg_config_home: Some(root.join("config").to_str().unwrap().to_owned()),
            xdg_data_home: Some(root.join("data").to_str().unwrap().to_owned()),
            xdg_state_home: Some(root.join("state").to_str().unwrap().to_owned()),
            home: None,
            telar_seat: None,
            cwd: Some(dir.clone()),
            explicit_instance: None,
            terminal: Terminal::default(),
            argv: Vec::new(),
        };
        (dir, env)
    }

    fn setup_multi_profile(tag: &str) -> MultiRig {
        let root = scratch(tag).unwrap();
        let (dir, env) = write_team_files(&root);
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
        let loaded = load_host_state(&dir).unwrap();
        ensure_trail_initialized(&loaded.config, &loaded.plugins, &home).unwrap();
        let mut host =
            HostSession::from_loaded(dir.clone(), loaded, home.clone(), None).join_turns();
        host.run_pass_with_clock(&ManualClock::new(TimestampMs::new(T0)), &mut Vec::new())
            .unwrap();
        host.run_pass_with_clock(
            &ManualClock::new(TimestampMs::new(T0 + 60_000)),
            &mut Vec::new(),
        )
        .unwrap();
        let creds = write_creds(&root);
        MultiRig {
            _root: root,
            dir,
            env,
            home,
            creds,
            host,
            at: T0 + 60_000,
        }
    }

    impl MultiRig {
        fn prompts(&self) -> usize {
            ["a", "b"]
                .into_iter()
                .map(|n| {
                    fs::read_to_string(self.dir.join(format!("acp-{n}.jsonl")))
                        .map_or(0, |s| s.lines().count())
                })
                .sum()
        }

        fn pass(&mut self) -> String {
            self.at = self.at.checked_add(60_000).unwrap();
            let clock = ManualClock::new(TimestampMs::new(self.at));
            let mut err = Vec::new();
            self.host.run_pass_with_clock(&clock, &mut err).unwrap();
            String::from_utf8_lossy(&err).into_owned()
        }

        fn attach(&self, mode: AttachMode) -> (ExitCode, String) {
            let args = AttachArgs {
                seat: String::from(SEAT),
                now: matches!(mode, AttachMode::Now),
                surface: Some(String::from(TERMINAL)),
            };
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let mut streams = Streams {
                out: &mut out,
                err: &mut err,
                format: Format::Text,
            };
            let code = cmd_attach(&args, &self.env, &mut streams).unwrap();
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&out),
                String::from_utf8_lossy(&err)
            );
            (code, combined)
        }

        fn assert_writers_blocked(&mut self, prompts: usize) {
            for mode in [AttachMode::Wait, AttachMode::Now] {
                let (code, out) = self.attach(mode);
                assert_ne!(code, ExitCode::SUCCESS, "{out}");
                assert!(out.contains("ATTACH_BLOCKED"), "{out}");
                assert!(
                    !self
                        .home
                        .state_dir
                        .join(format!("holds/{SEAT}.json"))
                        .exists()
                );
            }
            let err = self.pass();
            assert!(!err.contains("conversation request is refused"), "{err}");
            assert_eq!(self.prompts(), prompts);
        }
    }

    fn verify_real_session_change_refuses_once(
        rig: &mut MultiRig,
        seat_path: &Path,
        raw_seat: &str,
        b: &Binding,
    ) {
        let mut next_err = Vec::new();
        let cand = rig
            .host
            .launch_request(&rig.creds, SEAT, &mut next_err)
            .unwrap()
            .map(|c| c.text);
        assert_eq!(cand, Some(String::from(TEXT)));
        assert_eq!(next_err, b"");
        fs::write(seat_path, raw_seat.replace("sess-b", "sess-moved")).unwrap();
        let mut moved_err = Vec::new();
        assert_eq!(
            rig.host.launch_request(&rig.creds, SEAT, &mut moved_err),
            Ok(None)
        );
        let locator = String::from_utf8(moved_err).unwrap();
        assert!(locator.contains("host-refusals/"), "{locator}");
        assert!(
            !locator.contains("conversation request is refused"),
            "{locator}"
        );
        assert!(
            !locator.contains(TEXT) && !locator.contains("r1"),
            "{locator}"
        );
        let report = fs::read_to_string(
            rig.home
                .state_dir
                .join(format!("host-refusals/{SEAT}.0.log")),
        )
        .unwrap();
        assert_eq!(
            report,
            "seat s-000001: its conversation request is refused: its session changed\n"
        );
        let journal = ConversationRequests::open(&rig.home.state_dir, "acme");
        assert_eq!(
            journal.status(b, "r1"),
            Ok(Some(Receipt::Refused(Reason::SessionChanged)))
        );
        let pass_after = rig.pass();
        assert!(!pass_after.contains("host-refusals/"), "{pass_after}");
    }

    #[test]
    fn conversation_requests_deterministic_restoration_seam_preserves_pending_and_blocks_writers() {
        let mut rig = setup_multi_profile("req-restore-seam");
        let seat_path = rig.home.state_dir.join(format!("seats/{SEAT}.json"));
        let saved = fs::read(&seat_path).unwrap();
        let raw_seat = String::from_utf8_lossy(&saved).into_owned();
        assert!(raw_seat.contains("sess-b"), "{raw_seat}");
        let b = binding_b();
        assert_eq!(
            rig.host.submit_request(&rig.creds, (&b, "r1"), TEXT),
            Ok(Receipt::Pending)
        );
        let prompts = rig.prompts();
        rig.assert_writers_blocked(prompts);
        fs::remove_file(&seat_path).unwrap();
        rig.assert_writers_blocked(prompts);
        let ran = Arc::new(AtomicBool::new(false));
        let (ran_hook, path_copy, bytes_copy) =
            (Arc::clone(&ran), seat_path.clone(), saved.clone());
        let _armed = AbsentGuard::arm(move |_home, seat| {
            assert_eq!(seat, SEAT);
            fs::write(&path_copy, &bytes_copy).unwrap();
            ran_hook.store(true, Ordering::SeqCst);
        });
        let mut err = Vec::new();
        let res = rig.host.launch_request(&rig.creds, SEAT, &mut err);
        assert!(ran.load(Ordering::SeqCst));
        assert_eq!(fs::read(&seat_path).unwrap(), saved);
        let journal = ConversationRequests::open(&rig.home.state_dir, "acme");
        assert!(
            res.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED")),
            "status={:?}, err={}",
            journal.status(&b, "r1"),
            String::from_utf8_lossy(&err),
        );
        assert_eq!(err, b"");
        assert_eq!(journal.status(&b, "r1"), Ok(Some(Receipt::Pending)));
        let req_raw =
            fs::read_to_string(rig.home.state_dir.join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(req_raw.contains(TEXT), "{req_raw}");
        assert!(!rig.home.state_dir.join("host-refusals").exists());
        rig.assert_writers_blocked(prompts);
        verify_real_session_change_refuses_once(&mut rig, &seat_path, &raw_seat, &b);
    }

    fn binding_for(seat: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: generation(PROFILE_B, "sess-b"),
        }
    }

    fn setup_two_seat_profile_b(tag: &str) -> MultiRig {
        let root = scratch(tag).unwrap();
        let (dir, env) = write_team_files(&root);
        let b =
            [json!({ "stopReason": "end_turn", "usage": { "inputTokens": 3, "outputTokens": 1 } })];
        let profile = profile_entry(&dir, "b", &b);
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"One\" }} }}, {{ kind: \"open\", protocol: \"review\", data: {{ title: \"Two\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profiles: [{profile}] }} }} }} }} as never);\n"
        );
        fs::write(dir.join("telar.config.ts"), cfg).unwrap();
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

    fn prepare_refusing_b(rig: &mut MultiRig, active_b: &str) -> String {
        assert_eq!(
            rig.host
                .submit_request(&rig.creds, (&binding_for(active_b), "r1"), TEXT),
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
        assert!(
            !rig.home
                .state_dir
                .join(format!("host-refusals/{active_b}.0.log"))
                .exists()
        );
        raw
    }

    fn write_bad_completion(state: &Path, seat: &str) -> PathBuf {
        let dir = state.join("completions");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
        let path = dir.join(format!("{seat}.json"));
        fs::write(&path, "{").unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        path
    }

    fn answer_seat_case(rig: &MultiRig, seat: &str, case_id: &str) {
        let ans = rig.dir.join(format!("ans-{seat}.json"));
        fs::write(&ans, "{}").unwrap();
        let mut seat_env = rig.env.clone();
        seat_env.telar_seat = Some(format!("acme/{seat}"));
        let mut streams = Streams {
            out: &mut Vec::new(),
            err: &mut Vec::new(),
            format: Format::Text,
        };
        let args = SeatAnswerArgs {
            target: case_id.to_owned(),
            payload_file: Some(ans.display().to_string()),
            seat: Some(format!("acme/{seat}")),
            mode: SeatAnswerMode::Submit,
        };
        assert_eq!(
            cmd_answer(&args, &seat_env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
    }

    fn assert_conflict_kept_and_b_recovered(
        rig: &mut MultiRig,
        bad_a: &str,
        active_b: &str,
        bad_file: &Path,
    ) {
        let state = &rig.home.state_dir;
        let seat_a = fs::read_to_string(state.join(format!("seats/{bad_a}.json"))).unwrap();
        assert!(seat_a.contains("COMPLETION_CONFLICT"), "{seat_a}");
        assert!(bad_file.exists());
        let report_b =
            fs::read_to_string(state.join(format!("host-refusals/{active_b}.0.log"))).unwrap();
        assert_eq!(
            report_b,
            format!(
                "seat {active_b}: its conversation request is refused: its surface authority was revoked\n"
            )
        );
        let req_b = fs::read_to_string(state.join(format!("requests/{active_b}.json"))).unwrap();
        assert!(
            req_b.contains("\"refused\"") && !req_b.contains("\"refusing\""),
            "{req_b}"
        );
        let mut healthy = Vec::new();
        rig.host
            .run_pass_with_clock(
                &ManualClock::new(TimestampMs::new(T0 + 180_000)),
                &mut healthy,
            )
            .unwrap();
        let diag = String::from_utf8(healthy).unwrap();
        assert!(
            diag.contains(bad_a) && diag.contains("COMPLETION_CONFLICT"),
            "{diag}"
        );
        assert!(!diag.contains("host-refusals/"), "{diag}");
        let journal = ConversationRequests::open(state, "acme");
        assert_eq!(
            journal.status(&binding_for(active_b), "r1"),
            Ok(Some(Receipt::Refused(Reason::Revoked)))
        );
    }

    fn check_completion_conflict_order(tag: &str, bad_a: &str, active_b: &str) {
        let mut rig = setup_two_seat_profile_b(tag);
        let before_b = prepare_refusing_b(&mut rig, active_b);
        let bad_file = write_bad_completion(&rig.home.state_dir, bad_a);
        let pass = rig.host.run_pass_with_clock(
            &ManualClock::new(TimestampMs::new(T0 + 120_000)),
            &mut [0_u8; 0].as_mut_slice(),
        );
        let b_changed =
            fs::read_to_string(rig.home.state_dir.join(format!("requests/{active_b}.json")))
                .unwrap()
                != before_b;
        let b_report = rig
            .home
            .state_dir
            .join(format!("host-refusals/{active_b}.0.log"))
            .exists();
        assert!(
            pass.is_ok(),
            "completion conflict pass failed ({bad_a} bad, {active_b} changed={b_changed} report={b_report}): {pass:?}"
        );
        assert_conflict_kept_and_b_recovered(&mut rig, bad_a, active_b, &bad_file);
    }

    fn check_ended_completion_conflict_order(tag: &str, bad_a: &str, case_a: &str, active_b: &str) {
        let mut rig = setup_two_seat_profile_b(tag);
        let _before_b = prepare_refusing_b(&mut rig, active_b);
        answer_seat_case(&rig, bad_a, case_a);
        let bad_file = write_bad_completion(&rig.home.state_dir, bad_a);
        let pass = rig.host.run_pass_with_clock(
            &ManualClock::new(TimestampMs::new(T0 + 120_000)),
            &mut [0_u8; 0].as_mut_slice(),
        );
        assert!(
            pass.is_ok(),
            "ended completion conflict pass failed ({bad_a} bad): {pass:?}"
        );
        assert_conflict_kept_and_b_recovered(&mut rig, bad_a, active_b, &bad_file);
    }

    fn check_genuine_host_error_stops_pass_order(tag: &str, active_b: &str) {
        let mut rig = setup_two_seat_profile_b(tag);
        let before_b = prepare_refusing_b(&mut rig, active_b);
        let bad_dir = rig.home.state_dir.join("completions");
        if bad_dir.is_dir() {
            fs::remove_dir_all(&bad_dir).unwrap();
        }
        fs::write(&bad_dir, "not-a-directory").unwrap();
        let err = rig
            .host
            .run_pass_with_clock(
                &ManualClock::new(TimestampMs::new(T0 + 120_000)),
                &mut [0_u8; 0].as_mut_slice(),
            )
            .unwrap_err();
        assert!(!is_seat_local(&err), "expected fatal host error, got {err}");
        assert_eq!(
            fs::read_to_string(rig.home.state_dir.join(format!("requests/{active_b}.json")))
                .unwrap(),
            before_b
        );
        assert!(
            !rig.home
                .state_dir
                .join(format!("host-refusals/{active_b}.0.log"))
                .exists()
        );
        fs::remove_file(&bad_dir).unwrap();
        rig.host
            .run_pass_with_clock(
                &ManualClock::new(TimestampMs::new(T0 + 180_000)),
                &mut [0_u8; 0].as_mut_slice(),
            )
            .unwrap();
        assert!(
            rig.home
                .state_dir
                .join(format!("host-refusals/{active_b}.0.log"))
                .exists()
        );
    }

    #[test]
    fn conversation_requests_shared_reporter_classifies_all_seat_local_errors_consistently() {
        let seat_local = [
            "SEAT_BUSY: seat s-000001 is locked",
            "STATE_ERROR: invalid seat state for s-000001",
            "STATE_ERROR: unreadable seat state for s-000001",
            "COMPLETION_CONFLICT: seat s-000001 staged completion is malformed",
            "REQUESTS_BLOCKED: seat s-000001: its refusal report does not match",
        ];
        for msg in seat_local {
            assert!(is_seat_local(msg), "{msg}");
            assert_eq!(
                report_seat_failure(&mut [0_u8; 0].as_mut_slice(), SEAT, msg),
                Ok(())
            );
            let mut buf = Vec::new();
            assert_eq!(report_seat_failure(&mut buf, SEAT, msg), Ok(()));
            assert_eq!(
                String::from_utf8(buf).unwrap(),
                format!("seat {SEAT}: {msg}\n")
            );
        }
        for fatal in [
            "HOST_ERROR: trail store unavailable",
            "RUNNER_ERROR: overloaded",
        ] {
            assert!(!is_seat_local(fatal), "{fatal}");
            assert!(report_seat_failure(&mut [0_u8; 0].as_mut_slice(), SEAT, fatal).is_err());
        }
    }

    #[test]
    fn conversation_requests_completion_conflict_diagnostic_write_advances_sibling_forward() {
        check_completion_conflict_order("req-cc-fwd", "s-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_completion_conflict_diagnostic_write_advances_sibling_reverse() {
        check_completion_conflict_order("req-cc-rev", "s-000002", "s-000001");
    }

    #[test]
    fn conversation_requests_ended_completion_conflict_diagnostic_write_advances_sibling_forward() {
        check_ended_completion_conflict_order("req-ecc-fwd", "s-000001", "c-000001", "s-000002");
    }

    #[test]
    fn conversation_requests_ended_completion_conflict_diagnostic_write_advances_sibling_reverse() {
        check_ended_completion_conflict_order("req-ecc-rev", "s-000002", "c-000002", "s-000001");
    }

    #[test]
    fn conversation_requests_genuine_host_error_still_stops_pass_forward() {
        check_genuine_host_error_stops_pass_order("req-host-err-fwd", "s-000002");
    }

    #[test]
    fn conversation_requests_genuine_host_error_still_stops_pass_reverse() {
        check_genuine_host_error_stops_pass_order("req-host-err-rev", "s-000001");
    }
}
