#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::run_session_pass;
    use crate::attach::tests::{combined_out, files_at, hold_file_path};
    use crate::attach_conversation::tests::{CHAT, TERMINAL, methods};
    use crate::conversation_kit::{Keys, key_path, write_key};
    use crate::conversation_requests_host::tests::{
        Rig, SEAT, SESSION, TEXT, binding, machine_case_count, prefer_profile_b, rig,
        setup_machine_policy_world, setup_two_seat_host,
    };
    use crate::support::{TemporaryMode, telar_process};
    use std::fs::{self, File, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::Path;
    use std::process::{Child, Stdio};
    use telar_cli::cli::{ConversationRequests, Reason, Receipt};

    const REVOKED_NOTE: &str =
        "seat s-000001: its conversation request is refused: its surface authority was revoked";
    const SESSION_NOTE: &str =
        "seat s-000001: its conversation request is refused: its session changed";
    const SECOND_NOTE: &str =
        "seat s-000001: its conversation request is refused: another request is live";

    fn report_names(state: &Path) -> Vec<String> {
        let dir = state.join("host-refusals");
        if !dir.exists() {
            return Vec::new();
        }
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn read_report(state: &Path, slot: usize) -> String {
        let path = state.join(format!("host-refusals/{SEAT}.{slot}.log"));
        let meta = fs::symlink_metadata(&path).unwrap();
        assert!(meta.is_file() && meta.nlink() == 1);
        assert_eq!(meta.mode() & 0o777, 0o600);
        fs::read_to_string(path).unwrap()
    }

    fn run_once_cli(rig: &Rig, args: &[&str], creds: Option<&Path>) -> (String, String) {
        let mut cmd = telar_process();
        cmd.args(args)
            .current_dir(&rig.w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", rig.w.bin.display()))
            .env("XDG_CONFIG_HOME", &rig.w.xdg[0])
            .env("XDG_DATA_HOME", &rig.w.xdg[1])
            .env("XDG_STATE_HOME", &rig.w.xdg[2]);
        match creds {
            Some(dir) => {
                cmd.env("TELAR_CONVERSATION_CREDENTIALS", dir);
            }
            None => {
                cmd.env_remove("TELAR_CONVERSATION_CREDENTIALS");
            }
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        let log = fs::read_to_string(rig.state().join("host.log")).unwrap_or_default();
        (stderr, log)
    }

    fn end_seat(rig: &Rig) {
        let ans = rig.w.dir.join("ans.json");
        fs::write(&ans, "{}").unwrap();
        let out = rig
            .w
            .telar()
            .env("TELAR_SEAT", format!("acme/{SEAT}"))
            .args(["answer", "c-000001"])
            .arg(&ans)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
    }

    #[derive(Clone, Copy)]
    enum LoopMode {
        Single,
        All,
    }

    fn assert_locator_and_report(state: &Path, diag: &str, expected: &str) {
        assert!(diag.contains("host-refusals/"), "{diag}");
        assert!(!diag.contains("conversation request is refused"), "{diag}");
        assert!(!diag.contains(TEXT) && !diag.contains("r1"), "{diag}");
        assert_eq!(report_names(state), vec![format!("{SEAT}.0.log")]);
        assert_eq!(read_report(state, 0), format!("{expected}\n"));
    }

    fn check_one_shot_mode(tag: &str, args: &[&str]) {
        let all_mode = args.contains(&"--all");
        let mut rig = rig(tag);
        if all_mode {
            rig.w.telar().args(["resume", "acme"]).assert().code(0);
        }
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        rig.host = None;
        let sock = rig.state().join("conversation/host.sock");
        drop(run_once_cli(&rig, args, Some(&rig.keys.host)));
        assert!(!sock.exists() && rig.status("r1") == Some(Receipt::Pending));
        assert_eq!(rig.prompts(), 1);
        let guard = TemporaryMode::set(&key_path(&rig.keys.host, "surface", CHAT), 0o000);
        let (stderr, log) = run_once_cli(&rig, args, Some(&rig.keys.host));
        let diag = if all_mode { &log } else { &stderr };
        assert!(
            diag.contains("REQUESTS_BLOCKED"),
            "stderr={stderr:?} log={log:?}"
        );
        assert!(!diag.contains("conversation request is refused"), "{diag}");
        assert!(!diag.contains(TEXT) && !diag.contains("r1"), "{diag}");
        assert!(!sock.exists() && rig.status("r1") == Some(Receipt::Pending));
        drop(guard);
        rig.open();
        rig.pass();
        assert_eq!(rig.launch(), Ok(Some(String::from(TEXT))));
        rig.host = None;
        let (stderr1, log1) = run_once_cli(&rig, args, None);
        let diag1 = if all_mode { log1 } else { stderr1 };
        assert!(!sock.exists() && rig.status("r1") == Some(Receipt::Refused(Reason::Revoked)));
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(!raw.contains(TEXT), "{raw}");
        assert_locator_and_report(&rig.state(), &diag1, REVOKED_NOTE);
        let (stderr2, log2) = run_once_cli(&rig, args, None);
        let diag2 = if all_mode { log2 } else { stderr2 };
        assert!(
            !diag2.contains("conversation request is refused"),
            "{diag2}"
        );
        assert_eq!(report_names(&rig.state()), vec![format!("{SEAT}.0.log")]);
        assert!(!sock.exists() && rig.prompts() == 2);
    }

    fn spawn_loop_host(rig: &Rig, mode: LoopMode, err_path: &Path) -> Child {
        let mut cmd = telar_process();
        cmd.arg("host");
        if matches!(mode, LoopMode::All) {
            cmd.arg("--all");
        }
        cmd.current_dir(&rig.w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", rig.w.bin.display()))
            .env("XDG_CONFIG_HOME", &rig.w.xdg[0])
            .env("XDG_DATA_HOME", &rig.w.xdg[1])
            .env("XDG_STATE_HOME", &rig.w.xdg[2])
            .env_remove("TELAR_CONVERSATION_CREDENTIALS")
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(err_path).unwrap()))
            .spawn()
            .unwrap()
    }

    fn run_loop_refusal(tag: &str, mode: LoopMode) {
        let mut rig = rig(tag);
        if matches!(mode, LoopMode::All) {
            rig.w.telar().args(["resume", "acme"]).assert().code(0);
        }
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        for id in ["r2", "r3"] {
            assert_eq!(
                rig.submit(&binding(SESSION), id),
                Ok(Receipt::Refused(Reason::SecondPending))
            );
        }
        rig.host = None;
        let err_path = rig.w.dir.join("loop.stderr");
        let req_path = rig.state().join(format!("requests/{SEAT}.json"));
        let mut updates = files_at(&rig.state())
            .watch(&format!("requests/{SEAT}.json"))
            .unwrap();
        updates.add(&files_at(&rig.w.dir), "acp.jsonl").unwrap();
        let mut host = spawn_loop_host(&rig, mode, &err_path);
        for _ in 0..200 {
            let done = fs::read_to_string(&req_path).is_ok_and(|raw| raw.contains("\"revoked\""));
            if done && rig.prompts() >= 2 {
                break;
            }
            updates.recv().unwrap();
        }
        host.kill().unwrap();
        host.wait().unwrap();
        assert_eq!(rig.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
        assert_eq!(
            report_names(&rig.state()),
            vec![
                format!("{SEAT}.0.log"),
                format!("{SEAT}.1.log"),
                format!("{SEAT}.2.log"),
            ]
        );
        assert_eq!(read_report(&rig.state(), 0), format!("{REVOKED_NOTE}\n"));
        assert_eq!(read_report(&rig.state(), 1), format!("{SECOND_NOTE}\n"));
        assert_eq!(read_report(&rig.state(), 2), format!("{SECOND_NOTE}\n"));
        let diag = match mode {
            LoopMode::All => fs::read_to_string(rig.state().join("host.log")).unwrap_or_default(),
            LoopMode::Single => fs::read_to_string(&err_path).unwrap(),
        };
        assert!(diag.contains("host-refusals/"), "{diag}");
        assert!(!diag.contains("conversation request is refused"), "{diag}");
        assert!(!diag.contains(TEXT) && !diag.contains("r1"), "{diag}");
    }

    fn check_restart_preserves_root(tag: &str, expected: Receipt) {
        let mut rig = rig(tag);
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        let journal = ConversationRequests::open(&rig.state(), "acme");
        let cand = journal.candidate(SEAT).unwrap().unwrap();
        assert_eq!(journal.begin(&cand, "turn-1"), Ok(Receipt::Executing));
        if expected == Receipt::Indeterminate {
            let res = journal.resolve(&binding(SESSION), "r1", "turn-1", None);
            assert_eq!(res, Ok(Receipt::Indeterminate));
        }
        let root = rig.state().join(format!("seat-roots/{SEAT}"));
        let req = rig.state().join(format!("requests/{SEAT}.json"));
        let seat_state = rig.state().join(format!("seats/{SEAT}.json"));
        assert!(root.is_dir(), "expected seat root before restart");
        end_seat(&rig);
        let first = rig.pass();
        assert!(first.contains("REQUESTS_BLOCKED"), "{first}");
        assert!(root.is_dir(), "seat root must exist before restart");
        rig.open();
        let swept = rig.pass();
        assert!(swept.contains("REQUESTS_BLOCKED"), "{swept}");
        assert!(root.is_dir(), "seat root must survive restart");
        assert!(req.exists(), "journal must survive restart");
        assert!(seat_state.exists(), "seat state must survive restart");
        assert_eq!(rig.status("r1"), Some(expected));
        assert_eq!(
            journal.resolve(&binding(SESSION), "r1", "turn-1", Some("work-1")),
            Ok(Receipt::Settled {
                work: "work-1".into()
            })
        );
        rig.open();
        rig.pass();
        assert!(!root.exists(), "seat root must be removed after settlement");
        assert!(!req.exists(), "journal must be removed after settlement");
        assert!(
            !seat_state.exists(),
            "seat state must be removed after settlement"
        );
    }

    #[test]
    fn conversation_requests_missing_seat_state_preserves_pending_and_blocks_writers() {
        let (w, machine_dir, mut machine_host, mut host, mut clock) =
            setup_machine_policy_world("req-host-missing-state");
        let (keys, b) = prefer_profile_b(&w, &machine_dir, &mut machine_host, &mut clock);
        assert_eq!(
            host.submit_request(&keys.host, (&b, "r1"), TEXT),
            Ok(Receipt::Pending)
        );
        let state_dir = w.xdg[2].join("telar/acme");
        let seat_path = state_dir.join(format!("seats/{SEAT}.json"));
        let saved = fs::read(&seat_path).unwrap();
        let grants_before = machine_case_count(&w, &machine_dir);
        fs::remove_file(&seat_path).unwrap();
        let mut launch_err = Vec::new();
        let missing = host.launch_request(&keys.host, SEAT, &mut launch_err);
        assert!(missing.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED")));
        assert_eq!(launch_err, b"");
        let (_, pass_err) = run_session_pass(&mut host, &mut clock, 1_800_000_070_000);
        assert!(pass_err.contains("REQUESTS_BLOCKED"), "{pass_err}");
        assert!(
            !pass_err.contains("conversation request is refused"),
            "{pass_err}"
        );
        assert_eq!(methods(&w, "session/prompt"), 1);
        assert_eq!(machine_case_count(&w, &machine_dir), grants_before);
        assert!(!seat_path.exists());
        let attach = w
            .telar()
            .args(["attach", SEAT, "--surface", TERMINAL])
            .output()
            .unwrap();
        assert!(!attach.status.success());
        assert!(!hold_file_path(&w).exists());
        let journal = ConversationRequests::open(&state_dir, "acme");
        assert_eq!(journal.status(&b, "r1"), Ok(Some(Receipt::Pending)));
        fs::write(&seat_path, &saved).unwrap();
        let mut recover_err = Vec::new();
        let recovered = host
            .launch_request(&keys.host, SEAT, &mut recover_err)
            .unwrap()
            .map(|c| c.text);
        assert_eq!(recovered, Some(String::from(TEXT)));
        assert_eq!(recover_err, b"");
    }

    #[test]
    fn conversation_requests_unreadable_seat_state_defers_only_affected_seat_and_recovers() {
        let (w, mut host, mut clock) = setup_two_seat_host("req-host-seat-io");
        assert_eq!(methods(&w, "session/prompt"), 2);
        let keys = Keys::new("req-host-seat-io-keys");
        assert_eq!(
            host.submit_request(&keys.host, (&binding(SESSION), "r1"), TEXT),
            Ok(Receipt::Pending)
        );
        let state_dir = w.xdg[2].join("telar/acme");
        let seat_path = state_dir.join(format!("seats/{SEAT}.json"));
        let guard = TemporaryMode::set(&seat_path, 0o000);
        let (_, err) = run_session_pass(&mut host, &mut clock, 121_000);
        assert!(err.contains("STATE_ERROR: unreadable seat state"), "{err}");
        assert!(!err.contains("Permission denied"), "{err}");
        assert!(!err.contains("os error"), "{err}");
        assert!(!err.contains("conversation request is refused"), "{err}");
        assert!(!err.contains(TEXT) && !err.contains("r1"), "{err}");
        assert_eq!(methods(&w, "session/prompt"), 3);
        let journal = ConversationRequests::open(&state_dir, "acme");
        assert_eq!(
            journal.status(&binding(SESSION), "r1"),
            Ok(Some(Receipt::Pending))
        );
        let raw = fs::read_to_string(state_dir.join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(raw.contains(TEXT), "{raw}");
        drop(guard);
        let mut launch_err = Vec::new();
        let recovered = host
            .launch_request(&keys.host, SEAT, &mut launch_err)
            .unwrap()
            .map(|c| c.text);
        assert_eq!(recovered, Some(String::from(TEXT)));
        assert_eq!(launch_err, b"");
    }

    #[test]
    fn conversation_requests_launch_first_and_pass_first_publish_refusal_report_once() {
        let mut launch_first = rig("req-host-launch-first");
        assert_eq!(
            launch_first.submit(&binding(SESSION), "r1"),
            Ok(Receipt::Pending)
        );
        write_key(&launch_first.keys.host, "surface", CHAT, [0x99; 32]);
        let (found, err) = launch_first.launch_logged().unwrap();
        assert_eq!(found, None);
        assert_locator_and_report(&launch_first.state(), &err, REVOKED_NOTE);
        assert_eq!(
            launch_first.status("r1"),
            Some(Receipt::Refused(Reason::Revoked))
        );
        assert!(!launch_first.pass().contains("host-refusals/"));
        assert!(!launch_first.pass().contains("host-refusals/"));
        assert_eq!(launch_first.prompts(), 2);

        let mut pass_first = rig("req-host-pass-first");
        assert_eq!(
            pass_first.submit(&binding(SESSION), "r1"),
            Ok(Receipt::Pending)
        );
        let path = pass_first.state().join(format!("seats/{SEAT}.json"));
        let raw = fs::read_to_string(&path)
            .unwrap()
            .replace(SESSION, "sess-2");
        fs::write(&path, raw).unwrap();
        let p1 = pass_first.pass();
        assert_locator_and_report(&pass_first.state(), &p1, SESSION_NOTE);
        assert_eq!(pass_first.launch_logged(), Ok((None, String::new())));
        assert!(!pass_first.pass().contains("host-refusals/"));
        assert_eq!(pass_first.prompts(), 2);
    }

    #[test]
    fn conversation_requests_once_host_exposes_refusal_report() {
        check_one_shot_mode("req-host-once", &["host", "--once"]);
    }

    #[test]
    fn conversation_requests_multi_once_host_exposes_refusal_report() {
        check_one_shot_mode("req-host-all-once", &["host", "--all", "--once"]);
    }

    #[test]
    fn conversation_requests_single_host_loop_exposes_refusal_report() {
        run_loop_refusal("req-host-single-loop", LoopMode::Single);
    }

    #[test]
    fn conversation_requests_multi_host_loop_exposes_refusal_report() {
        run_loop_refusal("req-host-multi-loop", LoopMode::All);
    }

    #[test]
    fn conversation_requests_restart_preserves_ended_seat_root_until_resolved() {
        check_restart_preserves_root("req-host-restart-exec", Receipt::Executing);
        check_restart_preserves_root("req-host-restart-indet", Receipt::Indeterminate);
    }

    #[test]
    fn conversation_requests_single_profile_missing_state_preserves_pending_and_blocks_writers() {
        let mut rig = rig("req-host-single-missing");
        let seat_path = rig.state().join(format!("seats/{SEAT}.json"));
        let saved = fs::read_to_string(&seat_path).unwrap();
        let b = binding(SESSION);
        assert_eq!(rig.submit(&b, "r1"), Ok(Receipt::Pending));
        fs::remove_file(&seat_path).unwrap();
        assert!(
            rig.launch_logged()
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        let pass_err = rig.pass();
        assert!(pass_err.contains("REQUESTS_BLOCKED"), "{pass_err}");
        assert!(
            !pass_err.contains("conversation request is refused"),
            "{pass_err}"
        );
        assert_eq!(rig.prompts(), 1);
        assert!(!seat_path.exists());
        let attach_out = rig.attach(&[]);
        assert!(attach_out.contains("ATTACH_BLOCKED"), "{attach_out}");
        assert!(!hold_file_path(&rig.w).exists());
        let journal = ConversationRequests::open(&rig.state(), "acme");
        assert_eq!(journal.status(&b, "r1"), Ok(Some(Receipt::Pending)));
        fs::write(&seat_path, &saved).unwrap();
        assert_eq!(
            rig.launch_logged(),
            Ok((Some(String::from(TEXT)), String::new()))
        );
        fs::write(&seat_path, saved.replace(SESSION, "sess-moved")).unwrap();
        let (found, err) = rig.launch_logged().unwrap();
        assert_eq!(found, None);
        assert!(err.contains("host-refusals/"), "{err}");
        assert!(!err.contains("conversation request is refused"), "{err}");
        assert_eq!(report_names(&rig.state()), vec![format!("{SEAT}.0.log")]);
        assert_eq!(read_report(&rig.state(), 0), format!("{SESSION_NOTE}\n"));
        assert_eq!(
            journal.status(&b, "r1"),
            Ok(Some(Receipt::Refused(Reason::SessionChanged)))
        );
    }

    #[test]
    fn conversation_requests_failed_stderr_and_readonly_host_log_still_publish_refusal_report() {
        let mut single = rig("req-host-zero-cap");
        assert_eq!(single.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        write_key(&single.keys.host, "surface", CHAT, [0x99; 32]);
        let keys = single.keys.host.clone();
        let mut sink = [0_u8; 0];
        let done = single
            .host()
            .launch_request(&keys, SEAT, &mut sink.as_mut_slice());
        assert_eq!(done, Ok(None));
        assert_eq!(single.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
        assert_eq!(report_names(&single.state()), vec![format!("{SEAT}.0.log")]);
        assert_eq!(read_report(&single.state(), 0), format!("{REVOKED_NOTE}\n"));
        assert_eq!(single.pass(), "");
        assert_eq!(single.prompts(), 2);

        let mut multi = rig("req-host-ro-log");
        multi.w.telar().args(["resume", "acme"]).assert().code(0);
        assert_eq!(multi.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        multi.host = None;
        let log_path = multi.state().join("host.log");
        fs::write(&log_path, "").unwrap();
        let guard = TemporaryMode::set(&log_path, 0o400);
        let (_, log0) = run_once_cli(&multi, &["host", "--all", "--once"], None);
        assert_eq!(log0, "");
        assert_eq!(multi.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
        assert_eq!(report_names(&multi.state()), vec![format!("{SEAT}.0.log")]);
        assert_eq!(read_report(&multi.state(), 0), format!("{REVOKED_NOTE}\n"));
        drop(guard);
        let (_, log1) = run_once_cli(&multi, &["host", "--all", "--once"], None);
        assert!(!log1.contains("conversation request is refused"), "{log1}");
        assert_eq!(report_names(&multi.state()), vec![format!("{SEAT}.0.log")]);
        assert_eq!(multi.prompts(), 2);
    }

    #[test]
    fn conversation_requests_readonly_refusal_reports_dir_blocks_and_recovers_after_restart() {
        let mut rig = rig("req-host-ro-reports");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        let reports = rig.state().join("host-refusals");
        fs::create_dir_all(&reports).unwrap();
        fs::set_permissions(&reports, Permissions::from_mode(0o700)).unwrap();
        write_key(&rig.keys.host, "surface", CHAT, [0x99; 32]);
        let guard = TemporaryMode::set(&reports, 0o500);
        let keys = rig.keys.host.clone();
        let failed = rig.host().launch_request(&keys, SEAT, &mut Vec::new());
        assert!(failed.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED")));
        assert_eq!(report_names(&rig.state()), Vec::<String>::new());
        let journal = ConversationRequests::open(&rig.state(), "acme");
        assert!(
            journal
                .status(&binding(SESSION), "r1")
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        let attach_out = rig.attach(&[]);
        assert!(attach_out.contains("ATTACH_BLOCKED"), "{attach_out}");
        assert!(!hold_file_path(&rig.w).exists());
        rig.open();
        let blocked = rig.pass();
        assert!(blocked.contains("REQUESTS_BLOCKED"), "{blocked}");
        assert_eq!(rig.prompts(), 1);
        drop(guard);
        rig.open();
        let p1 = rig.pass();
        assert!(p1.contains("host-refusals/"), "{p1}");
        assert!(!p1.contains("conversation request is refused"), "{p1}");
        assert_eq!(report_names(&rig.state()), vec![format!("{SEAT}.0.log")]);
        assert_eq!(read_report(&rig.state(), 0), format!("{REVOKED_NOTE}\n"));
        assert_eq!(rig.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
        let p2 = rig.pass();
        assert!(!p2.contains("host-refusals/"), "{p2}");
        assert_eq!(report_names(&rig.state()), vec![format!("{SEAT}.0.log")]);
        assert_eq!(rig.prompts(), 2);
    }
}
