#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod cases {
    use crate::attach::tests::{assert_replay_ok, combined_out, mkfifo, write_fake_resume};
    use crate::conversation_kit::{Keys, UI_KEY, WRONG_KEY, write_key};
    use crate::conversation_submit_support::support::{
        CHAT, Mode, PROFILE_A, SEAT, SESSION, SubmitRig, T0, TERMINAL, assert_usd_close,
        attach_fails_with, binding, binding_for, make_idle_seat, profile_cfg, prompt_text,
        try_wait_for_prompt_ready, unit_usage, wait_for_prompt_ready, work_ids, work_outcomes,
        write_config_cases, write_submit_acp, write_submit_acp_cfg,
    };
    use crate::host_runners::tests::World;
    use crate::support::TemporaryMode;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions, Permissions};
    use std::io::{self, Seek, SeekFrom, Write};
    use std::iter::repeat_n;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::Receiver;
    use telar_cli::cli::{ConversationRequests, Reason, Receipt};
    use telar_core::world::{ManualClock, TimestampMs};

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ExpectedLong {
        Settled,
        Refused,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum LaunchFlag {
        Unresolved,
        Resolved,
    }

    fn two_seat_rig(tag: &str, mode: Mode, long_session: &str) -> SubmitRig {
        let full_tag = format!("{tag}-{}", mode.as_str());
        let w = World::new(&full_tag);
        let base_turns = json!([{ "usage": unit_usage() }]);
        let mut seed = SubmitRig::new(&format!("{tag}-seed"), mode, &json!([]));
        let inst = fs::read_to_string(seed.w.dir.join("installation.ts")).unwrap();
        seed.host = None;
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let acp_log = w.dir.join("acp-a.jsonl");
        let by_seat = json!({
            "acme/s-000001": long_session,
            "acme/s-000002": "sess-sibling",
        });
        let acp_a = write_submit_acp_cfg(&w, "a", &acp_log, &base_turns, &by_seat);
        let fifos = (w.dir.join("enter.fifo"), w.dir.join("release.fifo"));
        mkfifo(&fifos.0);
        mkfifo(&fifos.1);
        let resume = write_fake_resume(
            &w,
            &json!({
                "log": w.dir.join("resume.jsonl").display().to_string(),
                "enterFifo": fifos.0.display().to_string(),
                "releaseFifo": fifos.1.display().to_string(),
            }),
        );
        let profiles = vec![("acct-a", profile_cfg(&w, &acp_a, &resume))];
        write_config_cases(&w, mode, &profiles, "", 2);
        w.telar().arg("check").assert().code(0);
        let mut rig = SubmitRig {
            keys: Keys::new(&format!("{full_tag}-keys")),
            host: None,
            clock: ManualClock::new(TimestampMs::new(T0)),
            at: T0,
            acp_log,
            fifos,
            w,
        };
        rig.open_joined();
        rig
    }

    fn answer_seat_case(rig: &SubmitRig, seat: &str, case_id: &str) {
        let ans = rig.w.dir.join(format!("ans-{seat}.json"));
        fs::write(&ans, "{}").unwrap();
        let out = rig
            .w
            .telar()
            .env("TELAR_SEAT", format!("acme/{seat}"))
            .args(["answer", case_id])
            .arg(&ans)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
    }

    fn send_note_on_case(rig: &SubmitRig, case_id: &str, body: &str) {
        let msg = rig.w.dir.join(format!("msg-{case_id}.json"));
        let payload = json!({ "to": "reviewer", "kind": "note", "payload": { "text": body } });
        fs::write(&msg, payload.to_string()).unwrap();
        let out = rig
            .w
            .telar()
            .args(["send", case_id])
            .arg(&msg)
            .args(["--as", "owner"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", combined_out(&out));
    }

    fn check_long_session_len(mode: Mode, len: usize, expected: ExpectedLong) {
        let long_sid = "s".repeat(len);
        let mut rig = two_seat_rig(&format!("submit-long-{len}"), mode, &long_sid);
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        answer_seat_case(&rig, "s-000001", "c-000001");
        answer_seat_case(&rig, "s-000002", "c-000002");
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        let b = binding_for(PROFILE_A, &long_sid);
        let keys = rig.keys.host.clone();
        assert_eq!(
            rig.host()
                .submit_request(&keys, (&b, "r-long"), "long session submit"),
            Ok(Receipt::Pending)
        );
        send_note_on_case(&rig, "c-000002", "sibling seat waiting");
        drop(rig.pass());
        let st = rig.host().request_status(&b, "r-long").unwrap().unwrap();
        let canonical = format!("{long_sid}:turn-2");
        match expected {
            ExpectedLong::Settled => {
                assert_eq!(
                    st.receipt,
                    Receipt::Settled {
                        work: canonical.clone()
                    }
                );
                assert!(work_ids(&rig).contains(&canonical));
                assert_eq!(rig.prompt_events().len(), 4);
            }
            ExpectedLong::Refused => {
                assert_eq!(st.receipt, Receipt::Refused(Reason::LaunchFailed));
                assert!(st.notice.is_some());
                assert!(
                    ConversationRequests::open(&rig.state(), "acme")
                        .candidate(SEAT)
                        .unwrap()
                        .is_none()
                );
                assert_eq!(rig.prompt_events().len(), 3);
                assert!(work_ids(&rig).iter().any(|w| w == "sess-sibling:turn-2"));
            }
        }
        assert_replay_ok(&rig.w);
    }

    pub(crate) fn check_long_session_sibling(mode: Mode) {
        check_long_session_len(mode, 121, ExpectedLong::Settled);
        check_long_session_len(mode, 122, ExpectedLong::Refused);
    }

    fn write_interrupted_state(rig: &SubmitRig, flag: LaunchFlag) {
        let seat_path = rig.state().join(format!("seats/{SEAT}.json"));
        let mut st_json: Value =
            serde_json::from_str(&fs::read_to_string(&seat_path).unwrap()).unwrap();
        st_json["lastState"] = json!("working");
        st_json["activePgid"] = Value::Null;
        st_json["launchUnresolved"] = json!(flag == LaunchFlag::Unresolved);
        st_json["completionConflict"] = Value::Null;
        fs::write(&seat_path, st_json.to_string()).unwrap();
        let turn_path = rig.state().join(format!("turns/{SEAT}.json"));
        let mut turn_json: Value =
            serde_json::from_str(&fs::read_to_string(&turn_path).unwrap()).unwrap();
        turn_json["phase"] = json!("woken");
        turn_json["toldTurn"] = json!("turn:1");
        turn_json["reason"] = Value::Null;
        turn_json["prior"] = Value::Null;
        fs::write(&turn_path, turn_json.to_string()).unwrap();
    }

    pub(crate) fn check_interrupted_wake(mode: Mode) {
        let mut rig = make_idle_seat(
            "submit-interrupted-wake",
            mode,
            vec![
                json!({ "sessionId": SESSION, "usage": unit_usage() }),
                json!({ "sessionId": SESSION, "usage": unit_usage() }),
            ],
        );
        rig.send_message_to_reviewer("interrupted background work");
        write_interrupted_state(&rig, LaunchFlag::Unresolved);
        assert_eq!(
            rig.submit("r1", "submit over interrupted wake"),
            Ok(Receipt::Pending)
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 1);
        assert_eq!(rig.journal_receipt("r1"), Some(Receipt::Pending));
        write_interrupted_state(&rig, LaunchFlag::Resolved);
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        assert!(prompt_text(&rig.prompt_events()[1]).contains("submit over interrupted wake"));
        assert_eq!(
            rig.status("r1").unwrap().receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-2")
            }
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 3);
        assert!(!prompt_text(&rig.prompt_events()[2]).contains("submit over interrupted wake"));
        assert_eq!(
            work_ids(&rig),
            vec![
                format!("{SESSION}:turn-1"),
                format!("{SESSION}:turn-2"),
                format!("{SESSION}:turn-3"),
            ]
        );
        assert_usd_close(rig.total_usd(), 6.0);
        assert_replay_ok(&rig.w);
    }

    fn partial_user_json(cwd: &str, uuid: &str, text: &str) -> String {
        json!({
            "sessionId": SESSION,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "user",
            "uuid": uuid,
            "message": { "role": "user", "content": text },
        })
        .to_string()
    }

    pub(crate) fn check_partial_tail(mode: Mode) {
        let mut rig = make_idle_seat(
            "submit-echo-partial",
            mode,
            vec![
                json!({ "sessionId": SESSION, "usage": unit_usage(), "appendRaw": "\n" }),
                json!({
                    "sessionId": SESSION,
                    "usage": unit_usage(),
                    "appendRaw": "\n",
                    "appendRows": [{ "uuid": "u-fresh-2", "text": "fresh submit" }],
                }),
            ],
        );
        let (cwd, path) = (rig.seat_cwd(), rig.transcript_path());
        fs::write(
            &path,
            partial_user_json(&cwd, "u-prelaunch-no-lf", "prior 1"),
        )
        .unwrap();
        assert_eq!(rig.submit("r1", "lf only turn"), Ok(Receipt::Pending));
        drop(rig.pass());
        let st1 = rig.status("r1").unwrap();
        assert_eq!(
            st1.receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-2")
            }
        );
        assert_eq!(st1.native_item_id, None);
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(partial_user_json(&cwd, "u-prelaunch-2", "prior 2").as_bytes())
            .unwrap();
        f.flush().unwrap();
        assert_eq!(rig.submit("r2", "fresh submit"), Ok(Receipt::Pending));
        drop(rig.pass());
        assert_eq!(
            rig.status("r2").unwrap().native_item_id.as_deref(),
            Some("user:u:u-fresh-2:0")
        );
        assert_eq!(rig.works().len(), 3);
        assert_usd_close(rig.total_usd(), 6.0);
        assert_replay_ok(&rig.w);
    }

    fn padded_user_line(cwd: &str, uuid: &str, target_len: usize) -> Vec<u8> {
        let base = partial_user_json(cwd, uuid, "forged");
        let pad = target_len
            .checked_sub(base.len().saturating_add(1))
            .unwrap();
        let mut out = base.into_bytes();
        out.extend(repeat_n(b' ', pad));
        out.push(b'\n');
        assert_eq!(out.len(), target_len);
        out
    }

    fn overwrite_in_place(path: &Path, offset: u64, bytes: &[u8], expected_ino: u64) {
        let mut file = OpenOptions::new().write(true).open(path).unwrap();
        file.seek(SeekFrom::Start(offset)).unwrap();
        file.write_all(bytes).unwrap();
        file.flush().unwrap();
        assert_eq!(fs::metadata(path).unwrap().ino(), expected_ino);
    }

    fn rewrite_turn_bytes(
        path: &Path,
        cwd: &str,
        uuid: &str,
        (offset, len, ino): (usize, usize, u64),
    ) {
        let bytes = padded_user_line(cwd, uuid, len);
        overwrite_in_place(path, u64::try_from(offset).unwrap(), &bytes, ino);
    }

    pub(crate) fn check_same_inode_rewrite(mode: Mode) {
        let long_text = "x".repeat(200);
        let mut rig = make_idle_seat(
            "submit-echo-same-ino",
            mode,
            vec![
                json!({
                    "sessionId": SESSION,
                    "usage": unit_usage(),
                    "appendRows": [{ "kind": "assistant", "uuid": "a-only-1", "msgId": "msg-a1", "text": long_text }],
                }),
                json!({
                    "sessionId": SESSION,
                    "usage": unit_usage(),
                    "appendRows": [{ "uuid": "u-real-2", "text": long_text }],
                }),
            ],
        );
        let (cwd, path) = (rig.seat_cwd(), rig.transcript_path());
        fs::write(&path, "").unwrap();
        assert_eq!(rig.submit("r1", "assistant only"), Ok(Receipt::Pending));
        drop(rig.pass());
        assert_eq!(rig.status("r1").unwrap().native_item_id, None);
        let meta1 = fs::metadata(&path).unwrap();
        let len1 = usize::try_from(meta1.len()).unwrap();
        rewrite_turn_bytes(&path, &cwd, "u-forged-1", (0, len1, meta1.ino()));
        assert_eq!(rig.status("r1").unwrap().native_item_id, None);
        assert_eq!(rig.status("r1").unwrap().native_item_id, None);
        assert_eq!(
            rig.submit("r2", "matched then forged"),
            Ok(Receipt::Pending)
        );
        drop(rig.pass());
        assert_eq!(
            rig.status("r2").unwrap().native_item_id.as_deref(),
            Some("user:u:u-real-2:0")
        );
        let total = usize::try_from(fs::metadata(&path).unwrap().len()).unwrap();
        let len2 = total.checked_sub(len1).unwrap();
        rewrite_turn_bytes(&path, &cwd, "u-forged-2", (len1, len2, meta1.ino()));
        assert_eq!(rig.status("r2").unwrap().native_item_id, None);
        assert_replay_ok(&rig.w);
    }

    pub(crate) fn check_interrupted_refusal_status(mode: Mode) {
        let mut rig = make_idle_seat(
            "submit-ref-status-ack",
            mode,
            vec![json!({ "sessionId": SESSION, "usage": unit_usage() })],
        );
        assert_eq!(
            rig.submit("r1", "interrupted refusal"),
            Ok(Receipt::Pending)
        );
        let reports = rig.state().join("host-refusals");
        fs::create_dir_all(&reports).unwrap();
        fs::set_permissions(&reports, Permissions::from_mode(0o700)).unwrap();
        let guard = TemporaryMode::set(&reports, 0o500).unwrap();
        rig.host().unset_conversation_credentials();
        drop(rig.pass());
        drop(guard);
        let req_path = rig.state().join(format!("requests/{SEAT}.json"));
        let raw_before = fs::read_to_string(&req_path).unwrap();
        assert!(raw_before.contains("\"refusing\""), "{raw_before}");
        attach_fails_with(
            &rig,
            &["attach", SEAT, "--surface", TERMINAL, "--now"],
            "ATTACH_BLOCKED",
        );
        let st = rig.status("r1").unwrap();
        assert_eq!(st.receipt, Receipt::Refused(Reason::Revoked));
        assert!(st.notice.is_some());
        let raw_after = fs::read_to_string(&req_path).unwrap();
        assert!(
            raw_after.contains("\"refused\"") && !raw_after.contains("\"refusing\""),
            "{raw_after}"
        );
        assert!(reports.join(format!("{SEAT}.0.log")).exists());
        assert_eq!(
            rig.submit("r2", "after refusal cleared"),
            Ok(Receipt::Pending)
        );
        assert_eq!(
            rig.host()
                .request_status(&binding(), "r1")
                .unwrap()
                .unwrap()
                .receipt,
            Receipt::Refused(Reason::Revoked)
        );
        assert_replay_ok(&rig.w);
    }

    pub(crate) fn check_stale_working_clear(mode: Mode) {
        let mut rig = make_idle_seat(
            "submit-stale-clear",
            mode,
            vec![
                json!({ "sessionId": SESSION, "usage": unit_usage() }),
                json!({ "sessionId": SESSION, "usage": unit_usage() }),
            ],
        );
        rig.send_message_to_reviewer("background after stale working");
        let seat_path = rig.state().join(format!("seats/{SEAT}.json"));
        let mut st_json: Value =
            serde_json::from_str(&fs::read_to_string(&seat_path).unwrap()).unwrap();
        st_json["lastState"] = json!("working");
        fs::write(&seat_path, st_json.to_string()).unwrap();
        let turn_path = rig.state().join(format!("turns/{SEAT}.json"));
        let before: Value = serde_json::from_str(&fs::read_to_string(&turn_path).unwrap()).unwrap();
        assert_eq!(before["phase"], json!("clear"), "{before}");
        assert_eq!(
            rig.submit("r1", "submit over stale working"),
            Ok(Receipt::Pending)
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        assert!(prompt_text(&rig.prompt_events()[1]).contains("submit over stale working"));
        assert_eq!(
            rig.status("r1").unwrap().receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-2")
            }
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 3);
        assert_eq!(
            work_ids(&rig),
            vec![
                format!("{SESSION}:turn-1"),
                format!("{SESSION}:turn-2"),
                format!("{SESSION}:turn-3"),
            ]
        );
        assert_usd_close(rig.total_usd(), 6.0);
        assert_replay_ok(&rig.w);
    }

    pub(crate) fn check_stale_working_after_failed_refusal_publish() {
        let mut rig = make_idle_seat(
            "submit-stale-ref-pub",
            Mode::Turn,
            vec![json!({
                "sessionId": SESSION,
                "loadSessionId": "sess-wrong-999",
                "usage": unit_usage(),
            })],
        );
        let reports = rig.state().join("host-refusals");
        fs::create_dir_all(&reports).unwrap();
        fs::set_permissions(&reports, Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            rig.submit("r1", "wrong session first"),
            Ok(Receipt::Pending)
        );
        let guard = TemporaryMode::set(&reports, 0o500).unwrap();
        drop(rig.pass());
        drop(guard);
        let st1 = rig.status("r1").unwrap();
        assert_eq!(st1.receipt, Receipt::Refused(Reason::SessionChanged));
        let _acp = write_submit_acp(
            &rig.w,
            "a",
            &rig.acp_log,
            &json!([
                { "sessionId": SESSION, "usage": unit_usage() },
                { "sessionId": SESSION, "usage": unit_usage() },
            ]),
        );
        assert_eq!(
            rig.submit("r2", "fresh after refusal"),
            Ok(Receipt::Pending)
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        assert!(prompt_text(&rig.prompt_events()[1]).contains("fresh after refusal"));
        assert_eq!(
            rig.status("r2").unwrap().receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-2")
            }
        );
        assert_eq!(
            work_ids(&rig),
            vec![format!("{SESSION}:turn-1"), format!("{SESSION}:turn-2")]
        );
        assert_usd_close(rig.total_usd(), 4.0);
        assert_replay_ok(&rig.w);
    }

    fn start_busy_background_turn(tag: &str, mode: Mode) -> (SubmitRig, PathBuf) {
        let mut rig = make_idle_seat(tag, mode, vec![]);
        let (ready, rel) = (
            rig.w.dir.join("busy-rev-ready.flag"),
            rig.w.dir.join("busy-rev-rel.fifo"),
        );
        mkfifo(&rel);
        let _acp = write_submit_acp(
            &rig.w,
            "a",
            &rig.acp_log,
            &json!([
                { "sessionId": SESSION, "usage": unit_usage() },
                { "sessionId": SESSION, "usage": unit_usage(), "readyFile": ready, "releaseFifo": rel },
                { "sessionId": SESSION, "usage": unit_usage() },
            ]),
        );
        rig.send_message_to_reviewer("background turn while key rotates");
        rig.open_async();
        drop(rig.pass());
        wait_for_prompt_ready(&mut rig, &ready);
        (rig, rel)
    }

    pub(crate) fn check_busy_revoked_refusal(mode: Mode) {
        let (mut rig, rel) = start_busy_background_turn("submit-busy-revoke", mode);
        assert_eq!(
            rig.submit("r1", "revoked during busy background turn"),
            Ok(Receipt::Pending)
        );
        write_key(&rig.keys.host, "surface", CHAT, WRONG_KEY);
        let diag = rig.pass();
        assert_eq!(
            rig.journal_receipt("r1"),
            Some(Receipt::Refused(Reason::Revoked))
        );
        assert!(
            rig.state()
                .join(format!("host-refusals/{SEAT}.0.log"))
                .exists()
        );
        assert!(diag.contains("host-refusals"), "{diag}");
        write_key(&rig.keys.host, "surface", CHAT, UI_KEY);
        fs::write(&rel, "go\n").unwrap();
        assert!(rig.host().wait_for_finished_turn());
        drop(rig.pass());
        rig.open_joined();
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 2);
        assert_eq!(
            work_ids(&rig),
            vec![format!("{SESSION}:turn-1"), format!("{SESSION}:turn-2")]
        );
        assert_usd_close(rig.total_usd(), 4.0);
        assert_eq!(
            rig.status("r1").unwrap().receipt,
            Receipt::Refused(Reason::Revoked)
        );
        assert_eq!(
            rig.submit("r2", "fresh intent after restore"),
            Ok(Receipt::Pending)
        );
        drop(rig.pass());
        assert_eq!(rig.prompt_events().len(), 3);
        assert!(prompt_text(&rig.prompt_events()[2]).contains("fresh intent after restore"));
        assert_eq!(
            rig.status("r2").unwrap().receipt,
            Receipt::Settled {
                work: format!("{SESSION}:turn-3")
            }
        );
        assert_usd_close(rig.total_usd(), 6.0);
        assert_replay_ok(&rig.w);
    }

    pub(crate) fn check_ready_marker_failure_and_absent_worker() {
        let mut failed = make_idle_seat(
            "submit-ready-early-fail",
            Mode::Turn,
            vec![json!({
                "sessionId": SESSION,
                "loadSessionId": "sess-wrong-999",
                "usage": unit_usage(),
            })],
        );
        let ready = failed.w.dir.join("early-fail-ready.flag");
        assert_eq!(
            failed.submit("r1", "fails before prompt"),
            Ok(Receipt::Pending)
        );
        failed.open_async();
        drop(failed.pass());
        assert!(failed.host().wait_for_finished_turn());
        assert_eq!(failed.prompt_events().len(), 1);
        let err = try_wait_for_prompt_ready(&mut failed, &ready).unwrap_err();
        assert!(
            err.contains("worker exited before publishing ready marker"),
            "{err}"
        );
        assert_eq!(
            failed.status("r1").unwrap().receipt,
            Receipt::Refused(Reason::SessionChanged)
        );
        let mut idle = make_idle_seat("submit-ready-no-worker", Mode::Turn, vec![]);
        idle.open_async();
        drop(idle.pass());
        let missing = idle.w.dir.join("no-worker-ready.flag");
        let err = try_wait_for_prompt_ready(&mut idle, &missing).unwrap_err();
        assert!(
            err.contains("no worker running while waiting for ready marker"),
            "{err}"
        );
        let published = idle.w.dir.join("already-ready.flag");
        fs::write(&published, "go\n").unwrap();
        assert_eq!(try_wait_for_prompt_ready(&mut idle, &published), Ok(()));
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum RefusalSchedule {
        Overlap,
        Control,
    }

    impl RefusalSchedule {
        pub(crate) const ALL: [Self; 2] = [Self::Overlap, Self::Control];
    }

    struct RefusalOverlapWriter {
        buf: Vec<u8>,
        rel: PathBuf,
        worker_done: Option<Receiver<()>>,
        triggered: bool,
    }

    impl RefusalOverlapWriter {
        fn release(&mut self) -> io::Result<()> {
            self.triggered = true;
            fs::write(&self.rel, "go\n")?;
            self.worker_done
                .take()
                .map_or(Ok(()), |rx| rx.recv().map_err(io::Error::other))
        }
    }

    impl Write for RefusalOverlapWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.buf.extend_from_slice(buf);
            if !self.triggered && String::from_utf8_lossy(&self.buf).contains("host-refusals") {
                self.release()?;
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn double_usage() -> Value {
        json!({ "inputTokens": 2000, "outputTokens": 1000 })
    }

    fn start_paid_background_turn(tag: &str, mode: Mode) -> (SubmitRig, PathBuf) {
        let mut rig = make_idle_seat(tag, mode, vec![]);
        let (ready, rel) = (
            rig.w.dir.join("overlap-ready.flag"),
            rig.w.dir.join("overlap-rel.fifo"),
        );
        mkfifo(&rel);
        let _acp = write_submit_acp(
            &rig.w,
            "a",
            &rig.acp_log,
            &json!([
                { "sessionId": SESSION, "usage": unit_usage() },
                { "sessionId": SESSION, "usage": double_usage(), "readyFile": ready, "releaseFifo": rel },
                { "sessionId": SESSION, "usage": unit_usage() },
            ]),
        );
        rig.send_message_to_reviewer("background turn paid 4 usd");
        rig.open_async();
        drop(rig.pass());
        wait_for_prompt_ready(&mut rig, &ready);
        (rig, rel)
    }

    fn run_refusal_pass_for_schedule(
        rig: &mut SubmitRig,
        rel: &Path,
        schedule: RefusalSchedule,
    ) -> String {
        let worker_done = rig.host().watch_worker_finish();
        match schedule {
            RefusalSchedule::Overlap => {
                rig.at = rig.at.checked_add(1_000).unwrap();
                rig.clock.set(TimestampMs::new(rig.at));
                let mut writer = RefusalOverlapWriter {
                    buf: Vec::new(),
                    rel: rel.to_path_buf(),
                    worker_done: Some(worker_done),
                    triggered: false,
                };
                rig.host
                    .as_mut()
                    .unwrap()
                    .run_pass_with_clock(&rig.clock, &mut writer)
                    .unwrap();
                assert!(writer.triggered, "host-refusals locator write not seen");
                String::from_utf8_lossy(&writer.buf).into_owned()
            }
            RefusalSchedule::Control => {
                let diag = rig.pass();
                fs::write(rel, "go\n").unwrap();
                worker_done.recv().unwrap();
                diag
            }
        }
    }

    fn assert_single_refusal_report(rig: &SubmitRig, diag: &str) {
        assert_eq!(
            rig.journal_receipt("r1"),
            Some(Receipt::Refused(Reason::Revoked))
        );
        let reports_dir = rig.state().join("host-refusals");
        let files: Vec<String> = fs::read_dir(&reports_dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(files, vec![format!("{SEAT}.0.log")]);
        assert!(diag.contains("host-refusals"), "{diag}");
    }

    fn assert_paid_background_settled_once(rig: &mut SubmitRig, refused_text: &str) {
        let prompts = rig.prompt_events();
        assert!(
            !prompts
                .iter()
                .any(|p| prompt_text(p).contains(refused_text)),
            "refused text was dispatched"
        );
        assert_eq!(prompts.len(), 2);
        assert_eq!(
            work_ids(rig),
            vec![format!("{SESSION}:turn-1"), format!("{SESSION}:turn-2")]
        );
        assert_eq!(work_outcomes(rig), vec!["done", "done"]);
        let works = rig.works();
        assert_eq!(
            works[1]["evidence"]["readings"]["tokens.input"],
            json!(2000)
        );
        assert_eq!(
            works[1]["evidence"]["readings"]["tokens.output"],
            json!(1000)
        );
        assert_usd_close(
            works[1]["evidence"]["readings"]["usd"].as_f64().unwrap(),
            4.0,
        );
        assert_usd_close(rig.total_usd(), 6.0);
        assert_eq!(
            rig.status("r1").unwrap().receipt,
            Receipt::Refused(Reason::Revoked)
        );
        assert_replay_ok(&rig.w);
    }

    pub(crate) fn check_busy_refusal_schedule(mode: Mode, schedule: RefusalSchedule) {
        let tag = format!("submit-refusal-{schedule:?}");
        let (mut rig, rel) = start_paid_background_turn(&tag, mode);
        let refused_text = "DISTINCT_REFUSED_TEXT_NEVER_DISPATCHED";
        assert_eq!(rig.submit("r1", refused_text), Ok(Receipt::Pending));
        write_key(&rig.keys.host, "surface", CHAT, WRONG_KEY);
        let diag = run_refusal_pass_for_schedule(&mut rig, &rel, schedule);
        assert_single_refusal_report(&rig, &diag);
        write_key(&rig.keys.host, "surface", CHAT, UI_KEY);
        assert!(rig.host().wait_for_finished_turn());
        drop(rig.pass());
        rig.open_joined();
        for _ in 0..3 {
            drop(rig.pass());
        }
        assert_paid_background_settled_once(&mut rig, refused_text);
    }
}
