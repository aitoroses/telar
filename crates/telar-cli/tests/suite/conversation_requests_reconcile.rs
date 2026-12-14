#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::run_session_pass;
    use crate::attach::tests::{combined_out, hold_file_path};
    use crate::attach_conversation::tests::{CHAT, TERMINAL, methods};
    use crate::conversation_kit::{Keys, key_path, write_key};
    use crate::conversation_requests_host::tests::{
        Rig, SEAT, SESSION, TEXT, binding, machine_case_count, prefer_profile_b, rig,
        setup_machine_policy_world, setup_two_seat_host,
    };
    use crate::support::telar_process;
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use telar_cli::cli::{ConversationRequests, Reason, Receipt};

    const REVOKED_NOTE: &str =
        "seat s-000001: its conversation request is refused: its surface authority was revoked";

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
        assert!(!sock.exists());
        assert_eq!(rig.status("r1"), Some(Receipt::Pending));
        assert_eq!(rig.prompts(), 1);
        let key = key_path(&rig.keys.host, "surface", CHAT);
        fs::set_permissions(&key, Permissions::from_mode(0o000)).unwrap();
        let (stderr, log) = run_once_cli(&rig, args, Some(&rig.keys.host));
        let diag = if all_mode { log } else { stderr };
        assert!(diag.contains("REQUESTS_BLOCKED"), "{diag}");
        assert!(!diag.contains("conversation request is refused"), "{diag}");
        assert!(!diag.contains(TEXT) && !diag.contains("r1"), "{diag}");
        assert!(!sock.exists());
        assert_eq!(rig.status("r1"), Some(Receipt::Pending));
        fs::set_permissions(&key, Permissions::from_mode(0o600)).unwrap();
        rig.open();
        rig.pass();
        assert_eq!(rig.launch(), Ok(Some(String::from(TEXT))));
        rig.host = None;
        let (stderr1, log1) = run_once_cli(&rig, args, None);
        let diag1 = if all_mode { log1 } else { stderr1 };
        assert!(!sock.exists());
        assert_eq!(rig.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(!raw.contains(TEXT), "{raw}");
        assert_eq!(diag1.matches(REVOKED_NOTE).count(), 1, "{diag1}");
        assert!(!diag1.contains(TEXT) && !diag1.contains("r1"), "{diag1}");
        let (stderr2, log2) = run_once_cli(&rig, args, None);
        let diag2 = if all_mode { log2 } else { stderr2 };
        let expected = usize::from(all_mode);
        assert_eq!(diag2.matches(REVOKED_NOTE).count(), expected, "{diag2}");
        assert!(!sock.exists());
        assert_eq!(rig.prompts(), 2);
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
        fs::set_permissions(&seat_path, Permissions::from_mode(0o000)).unwrap();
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
        fs::set_permissions(&seat_path, Permissions::from_mode(0o600)).unwrap();
        let mut launch_err = Vec::new();
        let recovered = host
            .launch_request(&keys.host, SEAT, &mut launch_err)
            .unwrap()
            .map(|c| c.text);
        assert_eq!(recovered, Some(String::from(TEXT)));
        assert_eq!(launch_err, b"");
    }

    #[test]
    fn conversation_requests_launch_first_and_pass_first_emit_refusal_notice_once() {
        let mut launch_first = rig("req-host-launch-first");
        assert_eq!(
            launch_first.submit(&binding(SESSION), "r1"),
            Ok(Receipt::Pending)
        );
        write_key(&launch_first.keys.host, "surface", CHAT, [0x99; 32]);
        let (found, err) = launch_first.launch_logged().unwrap();
        assert_eq!(found, None);
        assert_eq!(err.matches(REVOKED_NOTE).count(), 1, "{err}");
        assert!(!err.contains(TEXT) && !err.contains("r1"), "{err}");
        assert_eq!(
            launch_first.status("r1"),
            Some(Receipt::Refused(Reason::Revoked))
        );
        let p1 = launch_first.pass();
        let p2 = launch_first.pass();
        assert!(!p1.contains("conversation request is refused"), "{p1}");
        assert!(!p2.contains("conversation request is refused"), "{p2}");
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
        let note = "seat s-000001: its conversation request is refused: its session changed";
        assert_eq!(p1.matches(note).count(), 1, "{p1}");
        assert!(!p1.contains(TEXT) && !p1.contains("r1"), "{p1}");
        let (found, launch_err) = pass_first.launch_logged().unwrap();
        assert_eq!(found, None);
        assert!(launch_err.is_empty(), "{launch_err}");
        let p2 = pass_first.pass();
        assert!(!p2.contains("conversation request is refused"), "{p2}");
        assert_eq!(pass_first.prompts(), 2);
    }

    #[test]
    fn conversation_requests_one_shot_hosts_reconcile_without_opening_socket() {
        check_one_shot_mode("req-host-once", &["host", "--once"]);
        check_one_shot_mode("req-host-all-once", &["host", "--all", "--once"]);
    }

    #[test]
    fn conversation_requests_restart_preserves_ended_seat_root_until_resolved() {
        check_restart_preserves_root("req-host-restart-exec", Receipt::Executing);
        check_restart_preserves_root("req-host-restart-indet", Receipt::Indeterminate);
    }
}
