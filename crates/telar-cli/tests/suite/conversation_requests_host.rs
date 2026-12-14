#[cfg(test)]
mod tests {
    use crate::acp_runtime::tests::{run_session_pass, world_watch_env, write_fake_acp};
    use crate::attach::tests::files_at;
    use crate::attach::tests::{
        FifoGuard, acp_turns, attach_cfg, combined_out, hold_file_path, mkfifo, read_fifo_signal,
        write_fake_resume,
    };
    use crate::attach_conversation::tests::{CHAT, TERMINAL, install_chat, methods};
    use crate::conversation_kit::{Keys, key_path, write_key};
    use crate::host_runners::tests::World;
    use crate::support::telar_process;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::thread;
    use telar_cli::cli::{Binding, ConversationRequests, HostSession, Reason, Receipt};
    use telar_core::protocol::sha256_hex;
    use telar_core::world::{ManualClock, TimestampMs};

    const SEAT: &str = "s-000001";
    const SESSION: &str = "sess-chat-1";
    const TEXT: &str = "please rerun the failing check";

    struct Rig {
        w: World,
        keys: Keys,
        host: Option<HostSession>,
        clock: ManualClock,
        at: i64,
        fifos: (PathBuf, PathBuf),
    }

    fn binding(session: &str) -> Binding {
        let profile = "telar.std/runtime/acp/1@acct-rev";
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: String::from(SEAT),
            generation: sha256_hex(&format!("{profile}\0{session}")),
        }
    }

    fn rig(tag: &str) -> Rig {
        let w = World::new(tag);
        let idle = json!({ "sessionId": SESSION, "currentModelId": "model-a", "usage": { "inputTokens": 3, "outputTokens": 1 } });
        let fail = json!({ "sessionId": SESSION, "currentModelId": "model-a", "failReason": "overloaded" });
        let acp = write_fake_acp(&w, &acp_turns(&w, &json!([fail, idle, idle])));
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

    impl Rig {
        fn open(&mut self) {
            self.host = None;
            let host = HostSession::open(world_watch_env(&self.w)).unwrap();
            self.host = Some(host.join_turns());
        }

        fn host(&mut self) -> &mut HostSession {
            self.host.as_mut().unwrap()
        }

        fn pass(&mut self) -> String {
            self.at = self.at.checked_add(60_000).unwrap();
            let host = self.host.as_mut().unwrap();
            run_session_pass(host, &mut self.clock, self.at).1
        }

        fn submit(&mut self, b: &Binding, id: &str) -> Result<Receipt, String> {
            let keys = self.keys.host.clone();
            self.host().submit_request(&keys, (b, id), TEXT)
        }

        fn launch(&mut self) -> Result<Option<String>, String> {
            let keys = self.keys.host.clone();
            let found = self.host().launch_request(&keys, SEAT)?;
            Ok(found.map(|c| c.text))
        }

        fn status(&self, id: &str) -> Option<Receipt> {
            let journal = ConversationRequests::open(&self.state(), "acme");
            journal.status(&binding(SESSION), id).unwrap()
        }

        fn state(&self) -> PathBuf {
            self.w.xdg[2].join("telar/acme")
        }

        fn attach(&self, extra: &[&str]) -> String {
            let mut args = vec!["attach", SEAT, "--surface", TERMINAL];
            args.extend(extra);
            let out = self.w.telar().args(&args).output().unwrap();
            assert!(!out.status.success());
            combined_out(&out)
        }

        fn prompts(&self) -> usize {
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
            let rel = FifoGuard(release);
            read_fifo_signal(&enter);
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
        assert!(
            swept.contains("its conversation request is refused: the seat ended"),
            "{swept}"
        );
        assert!(!swept.contains(TEXT) && !swept.contains("r1"), "{swept}");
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
        let passes = files_at(&rig.state()).watch("last-pass.json").unwrap();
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
        let journal = ConversationRequests::open(&rig.state(), "acme");
        let revoked = Ok(Some(Receipt::Refused(Reason::Revoked)));
        for _ in 0..20 {
            if journal.status(&binding(SESSION), "r1") == revoked {
                break;
            }
            passes.recv().unwrap();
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
}
