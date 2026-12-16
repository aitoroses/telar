#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::acp_runtime::tests::{run_session_pass, world_watch_env, write_fake_acp};
    use crate::attach::tests::files_at;
    use crate::attach::tests::{
        acp_turns, attach_cfg, combined_out, hold_file_path, mkfifo, wait_for_attach,
        write_fake_resume,
    };
    use crate::attach_conversation::tests::{CHAT, TERMINAL, install_chat, methods};
    use crate::conversation_kit::{Keys, UI_KEY, key_path, write_key};
    use crate::host_runners::tests::World;
    use crate::support::{TemporaryMode, telar_process};
    use serde_json::{Value, json};
    use std::fs::{self, File, Permissions};
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::thread;
    use telar_cli::cli::{Binding, ConversationRequests, HostSession, Reason, Receipt};
    use telar_core::protocol::sha256_hex;
    use telar_core::world::{ManualClock, TimestampMs};

    pub(crate) const SEAT: &str = "s-000001";
    pub(crate) const SESSION: &str = "sess-chat-1";
    pub(crate) const TEXT: &str = "please rerun the failing check";

    pub(crate) struct Rig {
        pub(crate) w: World,
        pub(crate) keys: Keys,
        pub(crate) host: Option<HostSession>,
        pub(crate) clock: ManualClock,
        pub(crate) at: i64,
        pub(crate) fifos: (PathBuf, PathBuf),
    }

    pub(crate) fn binding(session: &str) -> Binding {
        let profile = "telar.std/runtime/acp/1@acct-rev";
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from(SEAT),
            generation: sha256_hex(&format!("{profile}\0{session}")),
        }
    }

    pub(crate) fn rig(tag: &str) -> Rig {
        rig_with_prompt_gate(tag, None)
    }

    pub(crate) fn rig_with_prompt_gate(tag: &str, gate: Option<&Path>) -> Rig {
        let w = World::new(tag);
        let idle = json!({ "sessionId": SESSION, "currentModelId": "model-a", "usage": { "inputTokens": 3, "outputTokens": 1 } });
        let fail = json!({ "sessionId": SESSION, "currentModelId": "model-a", "failReason": "overloaded" });
        let mut next = idle.clone();
        if let Some(path) = gate {
            next["holdSocket"] = json!(path);
        }
        let acp = write_fake_acp(&w, &acp_turns(&w, &json!([fail, next, idle])));
        let fifos = (w.dir.join("enter.fifo"), w.dir.join("release.fifo"));
        mkfifo(&fifos.0);
        mkfifo(&fifos.1);
        let res = write_fake_resume(
            &w,
            &json!({
                "log": w.dir.join("resume.jsonl").display().to_string(),
                "enterFifo": fifos.0.display().to_string(),
                "releaseFifo": fifos.1.display().to_string()
            }),
        );
        install_chat(&w, &attach_cfg(&acp, &res, None));
        w.telar().arg("check").assert().code(0);
        let mut rig = Rig {
            keys: Keys::new(&format!("{tag}-keys")),
            host: None,
            clock: ManualClock::new(TimestampMs::new(1_000)),
            at: 1_000,
            fifos,
            w,
        };
        rig.open();
        rig.pass();
        rig
    }

    pub(crate) type LaunchLog = (Option<String>, String);

    impl Rig {
        pub(crate) fn open(&mut self) {
            self.host = None;
            let host = HostSession::open(world_watch_env(&self.w)).unwrap();
            self.host = Some(host.join_turns());
        }

        pub(crate) fn host(&mut self) -> &mut HostSession {
            self.host.as_mut().unwrap()
        }

        pub(crate) fn pass(&mut self) -> String {
            self.at = self.at.checked_add(60_000).unwrap();
            let host = self.host.as_mut().unwrap();
            run_session_pass(host, &mut self.clock, self.at).1
        }

        pub(crate) fn submit(&mut self, b: &Binding, id: &str) -> Result<Receipt, String> {
            let keys = self.keys.host.clone();
            self.host().submit_request(&keys, (b, id), TEXT)
        }

        pub(crate) fn launch(&mut self) -> Result<Option<String>, String> {
            self.launch_logged().map(|(text, _)| text)
        }

        pub(crate) fn launch_logged(&mut self) -> Result<LaunchLog, String> {
            let keys = self.keys.host.clone();
            let mut err = Vec::new();
            let found = self.host().launch_request(&keys, SEAT, &mut err)?;
            Ok((
                found.map(|c| c.text),
                String::from_utf8_lossy(&err).into_owned(),
            ))
        }

        pub(crate) fn status(&self, id: &str) -> Option<Receipt> {
            let journal = ConversationRequests::open(&self.state(), "acme");
            journal.status(&binding(SESSION), id).unwrap()
        }

        pub(crate) fn state(&self) -> PathBuf {
            self.w.xdg[2].join("telar/acme")
        }

        pub(crate) fn attach(&self, extra: &[&str]) -> String {
            let mut args = vec!["attach", SEAT, "--surface", TERMINAL];
            args.extend(extra);
            let out = self.w.telar().args(&args).output().unwrap();
            assert!(!out.status.success());
            combined_out(&out)
        }

        pub(crate) fn prompts(&self) -> usize {
            methods(&self.w, "session/prompt")
        }
    }

    #[test]
    fn conversation_requests_race_background_selection_waits_for_the_reservation() {
        let mut control = rig("req-bg-control");
        control.pass();
        assert_eq!(control.prompts(), 2);
        let mut rig = rig("req-bg");
        assert_eq!(rig.prompts(), 1);
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        rig.pass();
        rig.pass();
        assert_eq!(rig.prompts(), 1);
        fs::remove_dir_all(&rig.keys.host).unwrap();
        assert_eq!(rig.launch(), Ok(None));
        assert_eq!(rig.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
        rig.pass();
        assert_eq!(rig.prompts(), 2);
    }

    #[test]
    fn conversation_requests_race_admission_first_blocks_both_terminal_attaches() {
        let mut rig = rig("req-admit-first");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        for extra in [&[][..], &["--now"][..]] {
            let out = rig.attach(extra);
            assert!(
                out.contains("ATTACH_BLOCKED") && out.contains("conversation request"),
                "{out}"
            );
            assert!(!hold_file_path(&rig.w).exists());
        }
        assert_eq!(rig.status("r1"), Some(Receipt::Pending));
        assert_eq!(rig.prompts(), 1);
    }

    #[test]
    fn conversation_requests_race_terminal_first_refuses_admission_visibly() {
        let mut rig = rig("req-terminal-first");
        rig.host = None;
        let (w, keys, (enter, release)) = (&rig.w, rig.keys.host.clone(), rig.fifos.clone());
        thread::scope(|s| {
            let args = ["attach", SEAT, "--surface", TERMINAL];
            let attach = s.spawn(move || w.telar().args(args).output().unwrap());
            let rel = wait_for_attach(&enter, &release);
            let mut host = HostSession::open(world_watch_env(w)).unwrap().join_turns();
            let mut clock = ManualClock::new(TimestampMs::new(500_000));
            run_session_pass(&mut host, &mut clock, 500_000);
            let held = host.submit_request(&keys, (&binding(SESSION), "r1"), TEXT);
            assert_eq!(held, Ok(Receipt::Refused(Reason::Held)));
            drop(host);
            drop(rel);
            let done = attach.join().unwrap();
            assert!(done.status.success(), "{}", combined_out(&done));
        });
        rig.open();
        rig.pass();
        assert_eq!(rig.status("r1"), Some(Receipt::Refused(Reason::Held)));
        assert_eq!(rig.submit(&binding(SESSION), "r2"), Ok(Receipt::Pending));
    }

    #[test]
    fn conversation_requests_restart_keeps_the_admitted_request_for_launch() {
        let mut rig = rig("req-host-restart");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        rig.open();
        rig.pass();
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        assert_eq!(rig.launch(), Ok(Some(String::from(TEXT))));
        assert_eq!(rig.status("r1"), Some(Receipt::Pending));
        assert_eq!(rig.prompts(), 1);
    }

    #[test]
    fn conversation_requests_stale_binding_or_session_change_admits_nothing() {
        let mut rig = rig("req-host-stale");
        let stale = rig.submit(&binding("sess-other"), "r1");
        assert!(stale.is_err_and(|e| e.starts_with("STALE_BINDING")));
        assert!(!rig.state().join("requests").exists());
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        let path = rig.state().join(format!("seats/{SEAT}.json"));
        let mut seat: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        for v in seat["profileSessions"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            *v = json!("sess-moved");
        }
        fs::write(&path, seat.to_string()).unwrap();
        assert_eq!(rig.launch(), Ok(None));
        let moved = Receipt::Refused(Reason::SessionChanged);
        assert_eq!(rig.status("r1"), Some(moved));
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(!raw.contains(TEXT));
    }

    #[test]
    fn conversation_requests_stale_binding_after_key_rotation_refuses_launch() {
        let mut rig = rig("req-host-rotate");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        write_key(&rig.keys.host, "surface", CHAT, [3; 32]);
        assert_eq!(rig.launch(), Ok(None));
        assert_eq!(rig.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
    }

    #[test]
    fn conversation_requests_closed_seat_sweep_refuses_visibly_and_removes_the_journal() {
        let mut rig = rig("req-host-ended");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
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
        assert_eq!(rig.status("r1"), Some(Receipt::Pending));
        let swept = rig.pass();
        assert!(swept.contains("host-refusals/"), "{swept}");
        assert!(
            !swept.contains("conversation request is refused"),
            "{swept}"
        );
        assert!(!swept.contains(TEXT) && !swept.contains("r1"), "{swept}");
        let report =
            fs::read_to_string(rig.state().join(format!("host-refusals/{SEAT}.0.log"))).unwrap();
        assert_eq!(
            report,
            "seat s-000001: its conversation request is refused: the seat ended\n"
        );
        assert!(!rig.state().join(format!("requests/{SEAT}.json")).exists());
        assert_eq!(rig.launch(), Ok(None));
        assert_eq!(rig.status("r1"), None);
    }

    #[test]
    fn conversation_requests_restart_reconcile_refuses_a_revoked_request() {
        let mut rig = rig("req-reconcile");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        rig.host = None;
        fs::remove_file(key_path(&rig.keys.host, "surface", CHAT)).unwrap();
        let req_path = rig.state().join(format!("requests/{SEAT}.json"));
        let updates = files_at(&rig.state())
            .watch(&format!("requests/{SEAT}.json"))
            .unwrap();
        let mut host = telar_process()
            .arg("host")
            .current_dir(&rig.w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", rig.w.bin.display()))
            .env("XDG_CONFIG_HOME", &rig.w.xdg[0])
            .env("XDG_DATA_HOME", &rig.w.xdg[1])
            .env("XDG_STATE_HOME", &rig.w.xdg[2])
            .env("TELAR_CONVERSATION_CREDENTIALS", &rig.keys.host)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        for _ in 0..200 {
            if fs::read_to_string(&req_path).is_ok_and(|raw| raw.contains("\"revoked\"")) {
                break;
            }
            updates.recv().unwrap();
        }
        host.kill().unwrap();
        host.wait().unwrap();
        assert_eq!(rig.status("r1"), Some(Receipt::Refused(Reason::Revoked)));
    }

    #[test]
    fn conversation_requests_damaged_journal_blocks_only_the_writers_of_its_seat() {
        let mut rig = rig("req-host-damaged");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        fs::write(rig.state().join(format!("requests/{SEAT}.json")), "{").unwrap();
        let deferred = rig.pass();
        assert!(deferred.contains("REQUESTS_BLOCKED"), "{deferred}");
        assert_eq!(rig.prompts(), 1);
        let out = rig.attach(&[]);
        assert!(out.contains("REQUESTS_BLOCKED"), "{out}");
        assert!(!hold_file_path(&rig.w).exists());
    }

    #[test]
    fn conversation_requests_indeterminate_keeps_writer_gates_and_recovery_on_seat_end() {
        let mut rig = rig("req-host-indeterminate");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        let journal = ConversationRequests::open(&rig.state(), "acme");
        let cand = journal.candidate(SEAT).unwrap().unwrap();
        assert_eq!(journal.begin(&cand, "turn-1"), Ok(Receipt::Executing));
        assert_eq!(
            journal.resolve(&binding(SESSION), "r1", "turn-1", None),
            Ok(Receipt::Indeterminate)
        );
        rig.pass();
        assert_eq!(rig.prompts(), 1);
        for extra in [&[][..], &["--now"][..]] {
            let out = rig.attach(extra);
            assert!(out.contains("ATTACH_BLOCKED"), "{out}");
            assert!(!hold_file_path(&rig.w).exists());
        }
        assert_eq!(
            rig.submit(&binding(SESSION), "r2"),
            Ok(Receipt::Refused(Reason::SecondPending))
        );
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
        let swept = rig.pass();
        assert!(swept.contains("REQUESTS_BLOCKED"), "{swept}");
        assert!(rig.state().join(format!("requests/{SEAT}.json")).exists());
        assert!(rig.state().join(format!("seats/{SEAT}.json")).exists());
        assert_eq!(rig.status("r1"), Some(Receipt::Indeterminate));
        assert_eq!(
            journal.resolve(&binding(SESSION), "r1", "turn-1", Some("work-1")),
            Ok(Receipt::Settled {
                work: "work-1".into()
            })
        );
        rig.pass();
        assert!(!rig.state().join(format!("requests/{SEAT}.json")).exists());
    }

    #[test]
    fn conversation_requests_inconclusive_reads_preserve_reservation_until_recovery() {
        let mut rig = rig("req-host-inconclusive");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        let seat_path = rig.state().join(format!("seats/{SEAT}.json"));
        let saved_seat = fs::read_to_string(&seat_path).unwrap();
        fs::write(&seat_path, "{").unwrap();
        let deferred = rig.pass();
        assert!(deferred.contains("REQUESTS_BLOCKED"), "{deferred}");
        assert_eq!(rig.prompts(), 1);
        assert!(
            rig.launch()
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        assert_eq!(rig.status("r1"), Some(Receipt::Pending));
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(raw.contains(TEXT), "{raw}");
        fs::write(&seat_path, &saved_seat).unwrap();
        assert_eq!(rig.launch(), Ok(Some(String::from(TEXT))));
        let key = key_path(&rig.keys.host, "surface", CHAT);
        let guard = TemporaryMode::set(&key, 0o000).unwrap();
        assert!(
            rig.launch()
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        assert_eq!(rig.status("r1"), Some(Receipt::Pending));
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(raw.contains(TEXT), "{raw}");
        drop(guard);
        assert_eq!(rig.launch(), Ok(Some(String::from(TEXT))));
    }

    #[test]
    fn conversation_requests_session_change_with_no_client_emits_visible_refusal_once() {
        let mut rig = rig("req-host-session-visible");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        let path = rig.state().join(format!("seats/{SEAT}.json"));
        let mut seat: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        for v in seat["profileSessions"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            *v = json!("sess-moved");
        }
        fs::write(&path, seat.to_string()).unwrap();
        let first = rig.pass();
        assert!(first.contains("host-refusals/"), "{first}");
        assert!(
            !first.contains("conversation request is refused"),
            "{first}"
        );
        assert!(!first.contains(TEXT) && !first.contains("r1"), "{first}");
        let report =
            fs::read_to_string(rig.state().join(format!("host-refusals/{SEAT}.0.log"))).unwrap();
        assert_eq!(
            report,
            "seat s-000001: its conversation request is refused: its session changed\n"
        );
        assert_eq!(
            rig.status("r1"),
            Some(Receipt::Refused(Reason::SessionChanged))
        );
        let raw = fs::read_to_string(rig.state().join(format!("requests/{SEAT}.json"))).unwrap();
        assert!(!raw.contains(TEXT), "{raw}");
        let second = rig.pass();
        assert!(!second.contains("host-refusals/"), "{second}");
        assert_eq!(rig.prompts(), 2);
    }

    #[test]
    fn conversation_requests_unsynced_journal_keeps_writers_blocked() {
        let mut rig = rig("req-host-unsynced");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        let journal = ConversationRequests::open(&rig.state(), "acme");
        let cand = journal.candidate(SEAT).unwrap().unwrap();
        journal.begin(&cand, "turn-1").unwrap();
        journal
            .resolve(&binding(SESSION), "r1", "turn-1", Some("work-1"))
            .unwrap();
        let dir = rig.state().join("requests");
        let guard = TemporaryMode::set(&dir, 0o300).unwrap();
        let deferred = rig.pass();
        assert!(deferred.contains("REQUESTS_BLOCKED"), "{deferred}");
        assert_eq!(rig.prompts(), 1);
        let out = rig.attach(&[]);
        assert!(out.contains("REQUESTS_BLOCKED"), "{out}");
        assert!(!hold_file_path(&rig.w).exists());
        drop(guard);
        rig.pass();
        assert_eq!(rig.prompts(), 2);
    }

    fn assert_revoked_host_output(rig: &Rig, req_path: &Path, stderr: &str) {
        assert_eq!(
            rig.status("r1"),
            Some(Receipt::Refused(Reason::Revoked)),
            "{stderr}"
        );
        let raw = fs::read_to_string(req_path).unwrap();
        assert!(!raw.contains(TEXT), "{raw}");
        assert!(stderr.contains("host-refusals/"), "{stderr}");
        assert!(
            !stderr.contains("conversation request is refused"),
            "{stderr}"
        );
        assert!(!stderr.contains(TEXT) && !stderr.contains("r1"), "{stderr}");
        let report =
            fs::read_to_string(rig.state().join(format!("host-refusals/{SEAT}.0.log"))).unwrap();
        assert_eq!(
            report,
            "seat s-000001: its conversation request is refused: its surface authority was revoked\n"
        );
        assert!(rig.prompts() >= 2);
    }

    fn observed_prompts(bytes: &[u8]) -> usize {
        bytes
            .split_inclusive(|b| *b == b'\n')
            .filter(|line| line.ends_with(b"\n"))
            .map(|line| serde_json::from_slice::<Value>(line).unwrap())
            .filter(|entry| entry["method"] == "session/prompt")
            .count()
    }

    fn two_prompts_written(rig: &Rig) -> bool {
        let log = fs::read(rig.w.dir.join("acp.jsonl")).unwrap();
        log.ends_with(b"\n") && observed_prompts(&log) >= 2
    }

    #[test]
    fn conversation_requests_observe_only_terminated_prompt_records() {
        let mut bytes = br#"{"method":"session/prompt"}
{"method":"session/prompt","text":""#
            .to_vec();
        bytes.push(0xc3);
        assert_eq!(observed_prompts(&bytes), 1);
        bytes.extend_from_slice(&[0xa9, b'"', b'}']);
        assert_eq!(observed_prompts(&bytes), 1);
        bytes.push(b'\n');
        assert_eq!(observed_prompts(&bytes), 2);
    }

    #[test]
    fn conversation_requests_scope_key_reuse_revokes_and_releases_writer() {
        let mut rig = rig("req-host-scope-reuse");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        write_key(&rig.keys.host, "operator", "", UI_KEY);
        assert!(
            rig.submit(&binding(SESSION), "r2")
                .is_err_and(|e| e.starts_with("STALE_BINDING"))
        );
        rig.host = None;
        let err_path = rig.w.dir.join("scope.stderr");
        let req_path = rig.state().join(format!("requests/{SEAT}.json"));
        let mut updates = files_at(&rig.state())
            .watch(&format!("requests/{SEAT}.json"))
            .unwrap();
        updates.add(&files_at(&rig.w.dir), "acp.jsonl").unwrap();
        let mut host = telar_process()
            .arg("host")
            .current_dir(&rig.w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", rig.w.bin.display()))
            .env("XDG_CONFIG_HOME", &rig.w.xdg[0])
            .env("XDG_DATA_HOME", &rig.w.xdg[1])
            .env("XDG_STATE_HOME", &rig.w.xdg[2])
            .env("TELAR_CONVERSATION_CREDENTIALS", &rig.keys.host)
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&err_path).unwrap()))
            .spawn()
            .unwrap();
        for _ in 0..200 {
            let revoked =
                fs::read_to_string(&req_path).is_ok_and(|raw| raw.contains("\"revoked\""));
            if revoked && two_prompts_written(&rig) {
                break;
            }
            updates.recv().unwrap();
        }
        host.kill().unwrap();
        host.wait().unwrap();
        let stderr = fs::read_to_string(&err_path).unwrap();
        assert_revoked_host_output(&rig, &req_path, &stderr);
    }

    #[test]
    fn conversation_requests_restart_without_credentials_reconciles_visibly_and_releases_writer() {
        let mut rig = rig("req-host-unset-creds");
        assert_eq!(rig.submit(&binding(SESSION), "r1"), Ok(Receipt::Pending));
        rig.host = None;
        let err_path = rig.w.dir.join("unset.stderr");
        let req_path = rig.state().join(format!("requests/{SEAT}.json"));
        let mut updates = files_at(&rig.state())
            .watch(&format!("requests/{SEAT}.json"))
            .unwrap();
        updates.add(&files_at(&rig.w.dir), "acp.jsonl").unwrap();
        let mut host = telar_process()
            .arg("host")
            .current_dir(&rig.w.dir)
            .env("PATH", format!("{}:/usr/bin:/bin", rig.w.bin.display()))
            .env("XDG_CONFIG_HOME", &rig.w.xdg[0])
            .env("XDG_DATA_HOME", &rig.w.xdg[1])
            .env("XDG_STATE_HOME", &rig.w.xdg[2])
            .env_remove("TELAR_CONVERSATION_CREDENTIALS")
            .stdout(Stdio::null())
            .stderr(Stdio::from(File::create(&err_path).unwrap()))
            .spawn()
            .unwrap();
        for _ in 0..200 {
            let revoked =
                fs::read_to_string(&req_path).is_ok_and(|raw| raw.contains("\"revoked\""));
            if revoked && two_prompts_written(&rig) {
                break;
            }
            updates.recv().unwrap();
        }
        host.kill().unwrap();
        host.wait().unwrap();
        let stderr = fs::read_to_string(&err_path).unwrap();
        assert_revoked_host_output(&rig, &req_path, &stderr);
        assert!(!rig.state().join("conversation/host.sock").exists());
    }

    pub(crate) fn machine_case_count(w: &World, machine_dir: &Path) -> usize {
        let out = w
            .telar()
            .current_dir(machine_dir)
            .args(["cases", "--all", "--flat", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        doc["rows"].as_array().map_or(0, Vec::len)
    }

    fn write_machine_cfg(machine_dir: &Path, a_provider: &str, b_provider: &str) {
        let cfg = format!(
            "import {{ machine }} from \"./installation.ts\";\nexport default machine.config({{ name: \"machine\", capacity: {{ turns: 1 }}, accounts: {{ \"acct-a\": {{ provider: \"{a_provider}\", cap: 1 }}, \"acct-b\": {{ provider: \"{b_provider}\", cap: 1 }} }}, installations: {{ acme: {{ accounts: [\"acct-a\", \"acct-b\"] }} }}, policy: {{ spend: [], quota: {{ refreshMs: 5000, staleAfterMs: 60000 }}, leases: {{ heartbeatMs: 1000, expiresAfterMs: 2000 }} }} }});\n"
        );
        fs::write(machine_dir.join("telar.config.ts"), cfg).unwrap();
    }

    pub(crate) fn setup_machine_policy_world(
        tag: &str,
    ) -> (World, PathBuf, HostSession, HostSession, ManualClock) {
        let w = World::new(tag);
        let machine_dir = w.dir.parent().unwrap().join("machine");
        fs::create_dir_all(&machine_dir).unwrap();
        fs::write(
            machine_dir.join("installation.ts"),
            "import { machine as std } from \"telar/std\";\nexport const machine = std.withReaders({ low: (_, at) => ({ kind: \"observed\", observedAt: at, windows: [{ id: \"w\", usedFraction: 0.1 }] }), high: (_, at) => ({ kind: \"observed\", observedAt: at, windows: [{ id: \"w\", usedFraction: 1.0 }] }) });\nexport const { declare, call } = machine;\n",
        )
        .unwrap();
        w.telar()
            .current_dir(&machine_dir)
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        write_machine_cfg(&machine_dir, "low", "high");
        w.telar()
            .current_dir(&machine_dir)
            .arg("check")
            .assert()
            .code(0);
        let mut m_env = world_watch_env(&w);
        m_env.cwd = machine_dir.clone();
        let mut machine_host = HostSession::open(m_env).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_800_000_000_000));
        run_session_pass(&mut machine_host, &mut clock, 1_800_000_000_000);
        let fail_a = json!({ "sessionId": "sess-a", "currentModelId": "model-a", "failReason": "overloaded" });
        let idle_b = json!({ "sessionId": "sess-b", "currentModelId": "model-a", "usage": { "inputTokens": 3, "outputTokens": 1 } });
        let acp = write_fake_acp(&w, &acp_turns(&w, &json!([fail_a, idle_b, idle_b])));
        let res = write_fake_resume(
            &w,
            &json!({ "log": w.dir.join("resume.jsonl").display().to_string() }),
        );
        let cfg = attach_cfg(&acp, &res, None);
        install_chat(&w, &cfg);
        let team_cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Chat\" }} }}], seating: {{ roles: {{ reviewer: {{ machine: \"machine\", mode: \"turn\", surface: \"{CHAT}\", profiles: [{{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-a\", cfg: {cfg} }}, {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-b\", cfg: {cfg} }}] }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), team_cfg).unwrap();
        w.telar().arg("check").assert().code(0);
        let mut host = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        run_session_pass(&mut host, &mut clock, 1_800_000_005_000);
        (w, machine_dir, machine_host, host, clock)
    }

    pub(crate) fn prefer_profile_b(
        w: &World,
        machine_dir: &Path,
        machine_host: &mut HostSession,
        clock: &mut ManualClock,
    ) -> (Keys, Binding) {
        write_machine_cfg(machine_dir, "high", "low");
        w.telar()
            .current_dir(machine_dir)
            .arg("check")
            .assert()
            .code(0);
        run_session_pass(machine_host, clock, 1_800_000_065_000);
        let keys = Keys::new("req-host-machine-keys");
        let b = Binding {
            instance: "acme".into(),
            surface: CHAT.into(),
            seat: SEAT.into(),
            generation: sha256_hex("telar.std/runtime/acp/1@acct-a\0sess-a"),
        };
        (keys, b)
    }

    #[test]
    fn conversation_requests_reserved_seat_defers_before_machine_profile_selection() {
        let (w, machine_dir, mut machine_host, mut host, mut clock) =
            setup_machine_policy_world("req-host-machine-policy");
        assert_eq!(methods(&w, "session/prompt"), 1);
        let state_dir = w.xdg[2].join("telar/acme");
        let (seat_path, turn_path) = (
            state_dir.join(format!("seats/{SEAT}.json")),
            state_dir.join(format!("turns/{SEAT}.json")),
        );
        let read_json =
            |p: &Path| serde_json::from_str::<Value>(&fs::read_to_string(p).unwrap()).unwrap();
        assert!(read_json(&seat_path).get("activeProfileIndex").is_none());
        let (keys, b) = prefer_profile_b(&w, &machine_dir, &mut machine_host, &mut clock);
        assert_eq!(
            host.submit_request(&keys.host, (&b, "r1"), TEXT),
            Ok(Receipt::Pending)
        );
        let (grants_before, state_before, turn_before) = (
            machine_case_count(&w, &machine_dir),
            fs::read_to_string(&seat_path).unwrap(),
            fs::read_to_string(&turn_path).unwrap(),
        );
        run_session_pass(&mut host, &mut clock, 1_800_000_070_000);
        run_session_pass(&mut host, &mut clock, 1_800_000_075_000);
        assert_eq!(machine_case_count(&w, &machine_dir), grants_before);
        assert_eq!(fs::read_to_string(&seat_path).unwrap(), state_before);
        assert_eq!(fs::read_to_string(&turn_path).unwrap(), turn_before);
        assert_eq!(methods(&w, "session/prompt"), 1);
        let journal = ConversationRequests::open(&state_dir, "acme");
        assert_eq!(journal.status(&b, "r1"), Ok(Some(Receipt::Pending)));
        assert_eq!(
            host.launch_request(&keys.host, SEAT, &mut Vec::new())
                .unwrap()
                .map(|c| c.text),
            Some(String::from(TEXT))
        );
        journal.refuse_pending(SEAT, Reason::Revoked).unwrap();
        run_session_pass(&mut host, &mut clock, 1_800_000_080_000);
        assert!(machine_case_count(&w, &machine_dir) > grants_before);
        assert_eq!(read_json(&seat_path)["activeProfileIndex"], json!(1));
        assert_eq!(methods(&w, "session/prompt"), 2);
    }

    pub(crate) fn setup_two_seat_host_with_turns(
        tag: &str,
        turns: &Value,
    ) -> (World, HostSession, ManualClock) {
        let w = World::new(tag);
        let acp = write_fake_acp(&w, &acp_turns(&w, turns));
        let res = write_fake_resume(
            &w,
            &json!({ "log": w.dir.join("resume.jsonl").display().to_string() }),
        );
        let cfg = attach_cfg(&acp, &res, None);
        install_chat(&w, &cfg);
        let two = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"One\" }} }}, {{ kind: \"open\", protocol: \"review\", data: {{ title: \"Two\" }} }}], seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), two).unwrap();
        w.telar().arg("check").assert().code(0);
        let mut host = HostSession::open(world_watch_env(&w)).unwrap().join_turns();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        run_session_pass(&mut host, &mut clock, 61_000);
        (w, host, clock)
    }

    pub(crate) fn setup_two_seat_host(tag: &str) -> (World, HostSession, ManualClock) {
        let fail = json!({ "sessionId": SESSION, "currentModelId": "model-a", "failReason": "overloaded" });
        let idle = json!({ "sessionId": SESSION, "currentModelId": "model-a", "usage": { "inputTokens": 3, "outputTokens": 1 } });
        setup_two_seat_host_with_turns(tag, &json!([fail, fail, fail, idle, idle]))
    }

    #[test]
    fn conversation_requests_invalid_entry_and_marker_block_only_affected_seat() {
        let (w, mut host, mut clock) = setup_two_seat_host("req-host-two-seats");
        assert_eq!(methods(&w, "session/prompt"), 2);
        let req_dir = w.xdg[2].join("telar/acme/requests");
        fs::create_dir_all(&req_dir).unwrap();
        fs::set_permissions(&req_dir, Permissions::from_mode(0o700)).unwrap();
        let bad = req_dir.join(format!("{SEAT}.json"));
        symlink(w.dir.join("missing"), &bad).unwrap();
        let (_, err1) = run_session_pass(&mut host, &mut clock, 121_000);
        assert!(
            err1.contains(SEAT) && err1.contains("REQUESTS_BLOCKED"),
            "{err1}"
        );
        assert_eq!(methods(&w, "session/prompt"), 3);
        let attach1 = w
            .telar()
            .args(["attach", SEAT, "--surface", TERMINAL])
            .output()
            .unwrap();
        assert!(!attach1.status.success());
        assert!(combined_out(&attach1).contains("REQUESTS_BLOCKED"));
        let marker = "SYNTHETIC_MARKER_7742";
        fs::remove_file(&bad).unwrap();
        fs::write(
            &bad,
            format!(r#"{{"format":"{marker}","checksum":"x","body":{{}},"{marker}":1}}"#),
        )
        .unwrap();
        fs::set_permissions(&bad, Permissions::from_mode(0o600)).unwrap();
        let (_, err2) = run_session_pass(&mut host, &mut clock, 181_000);
        assert!(
            err2.contains(SEAT) && err2.contains("REQUESTS_BLOCKED"),
            "{err2}"
        );
        assert!(!err2.contains(marker), "{err2}");
        assert_eq!(methods(&w, "session/prompt"), 4);
        let attach2 = w
            .telar()
            .args(["attach", SEAT, "--surface", TERMINAL])
            .output()
            .unwrap();
        assert!(!attach2.status.success());
        let attach2_out = combined_out(&attach2);
        assert!(attach2_out.contains("REQUESTS_BLOCKED"), "{attach2_out}");
        assert!(!attach2_out.contains(marker), "{attach2_out}");
    }
}
