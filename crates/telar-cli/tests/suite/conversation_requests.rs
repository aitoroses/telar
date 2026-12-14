#[cfg(test)]
mod tests {
    use crate::support::TemporaryMode;
    use serde_json::{Value, json};
    use std::fs::{self, File, Permissions};
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::panic::catch_unwind;
    use std::path::{Path, PathBuf};
    use std::process::Child;
    use telar_cli::cli::{Binding, Candidate, ConversationRequests, Reason, Receipt, Target};
    use telar_core::protocol::{canonicalize_json, sha256_hex};
    use telar_scratch::{Scratch, scratch};

    const SEAT: &str = "s-000001";
    const TEXT: &str = "please look at the failing check";

    struct Rig {
        root: Scratch,
        state: PathBuf,
        requests: ConversationRequests,
    }

    fn rig(tag: &str) -> Rig {
        let root = scratch(tag).unwrap();
        let state = root.join("state/telar/demo");
        fs::create_dir_all(&state).unwrap();
        let requests = ConversationRequests::open(&state, "demo");
        Rig {
            root,
            state,
            requests,
        }
    }

    fn binding(surface: &str, generation: &str) -> Binding {
        Binding {
            instance: String::from("demo"),
            surface: String::from(surface),
            seat: String::from(SEAT),
            generation: String::from(generation),
        }
    }

    fn bb() -> Binding {
        binding("bb", "g1")
    }

    fn target() -> Target {
        Target::new("claude", "session-1", "auth-1")
    }

    impl Rig {
        fn journal(&self) -> PathBuf {
            self.state.join("requests").join(format!("{SEAT}.json"))
        }

        fn submit(&self, b: &Binding, id: &str, text: &str) -> Result<Receipt, String> {
            self.requests.submit(b, id, &target(), text)
        }

        fn candidate(&self) -> Candidate {
            self.requests.candidate(SEAT).unwrap().unwrap()
        }

        fn files_holding(&self, needle: &str) -> Vec<PathBuf> {
            let mut found = Vec::new();
            walk(&self.root, needle.as_bytes(), &mut found);
            found
        }
    }

    fn walk(dir: &Path, needle: &[u8], found: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            if meta.is_dir() {
                walk(&path, needle, found);
                continue;
            }
            let bytes = if meta.is_file() {
                fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            if bytes.windows(needle.len()).any(|w| w == needle) {
                found.push(path);
            }
        }
    }

    #[test]
    fn conversation_requests_lost_ack_retry_returns_the_same_receipt_and_one_request() {
        let rig = rig("req-lost-ack");
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
        assert_eq!(rig.requests.status(&bb(), "r1"), Ok(Some(Receipt::Pending)));
        assert_eq!(rig.candidate().id, "r1");
        let raw = fs::read_to_string(rig.journal()).unwrap();
        assert_eq!(raw.matches("\"r1\"").count(), 1, "{raw}");
        assert_eq!(rig.requests.status(&bb(), "never-sent"), Ok(None));
        assert_eq!(rig.files_holding("never-sent"), Vec::<PathBuf>::new());
    }

    #[test]
    fn conversation_requests_conflict_on_any_changed_byte_kind_or_target_even_after_settlement() {
        let rig = rig("req-conflict");
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
        let changed = format!("{TEXT} ");
        let conflict = |r: Result<Receipt, String>| r.is_err_and(|e| e.starts_with("CONFLICT"));
        assert!(conflict(rig.submit(&bb(), "r1", &changed)));
        let other = Target::new("claude", "session-2", "auth-1");
        assert!(conflict(rig.requests.submit(&bb(), "r1", &other, TEXT)));
        let cand = rig.candidate();
        assert_eq!(rig.requests.begin(&cand, "turn-1"), Ok(Receipt::Executing));
        let work = rig.requests.resolve(&bb(), "r1", "turn-1", Some("work-1"));
        assert_eq!(
            work,
            Ok(Receipt::Settled {
                work: "work-1".into()
            })
        );
        assert_eq!(rig.submit(&bb(), "r1", TEXT), work);
        assert!(conflict(rig.submit(&bb(), "r1", &changed)));
        assert!(conflict(rig.requests.resolve(
            &bb(),
            "r1",
            "turn-1",
            Some("work-2")
        )));
        assert!(conflict(rig.requests.resolve(&bb(), "r1", "turn-1", None)));
    }

    #[test]
    fn conversation_requests_second_pending_is_refused_durably_and_visibly() {
        let rig = rig("req-second");
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
        let second = Receipt::Refused(Reason::SecondPending);
        let other = binding("cli", "g1");
        let second_text = "distinct second payload";
        assert_eq!(rig.submit(&other, "r2", second_text), Ok(second.clone()));
        assert_eq!(rig.submit(&other, "r2", second_text), Ok(second.clone()));
        assert_eq!(rig.requests.status(&other, "r2"), Ok(Some(second)));
        assert_eq!(rig.files_holding(second_text), Vec::<PathBuf>::new());
        assert_eq!(rig.candidate().id, "r1");
        let cand = rig.candidate();
        rig.requests.begin(&cand, "turn-1").unwrap();
        let busy = rig.submit(&bb(), "r3", "third");
        assert_eq!(busy, Ok(Receipt::Refused(Reason::SecondPending)));
        rig.requests
            .resolve(&bb(), "r1", "turn-1", Some("work-1"))
            .unwrap();
        assert_eq!(rig.submit(&bb(), "r4", "fourth"), Ok(Receipt::Pending));
    }

    #[test]
    fn conversation_requests_restart_keeps_the_pending_request_and_its_exact_text() {
        let rig = rig("req-restart");
        let text = "  keep\u{1}every byte\n";
        assert_eq!(rig.submit(&bb(), "r1", text), Ok(Receipt::Pending));
        let reopened = ConversationRequests::open(&rig.state, "demo");
        let cand = reopened.candidate(SEAT).unwrap().unwrap();
        assert_eq!((cand.id.as_str(), cand.text.as_str()), ("r1", text));
        assert_eq!((cand.binding, cand.target), (bb(), target()));
        assert_eq!(reopened.status(&bb(), "r1"), Ok(Some(Receipt::Pending)));
        let meta = fs::metadata(rig.journal()).unwrap();
        assert_eq!(meta.mode() & 0o777, 0o600);
        let dir = fs::metadata(rig.state.join("requests")).unwrap();
        assert_eq!(dir.mode() & 0o777, 0o700);
    }

    #[test]
    fn conversation_requests_stale_binding_is_refused_and_other_bindings_see_nothing() {
        let rig = rig("req-stale");
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
        let mut foreign = bb();
        foreign.instance = String::from("other");
        let stale = rig.submit(&foreign, "r9", TEXT);
        assert!(stale.is_err_and(|e| e.starts_with("STALE_BINDING")));
        let lookup = rig.requests.status(&foreign, "r1");
        assert!(lookup.is_err_and(|e| e.starts_with("STALE_BINDING")));
        for seat in ["", "../x", "a/b", ".hidden"] {
            let mut bad = bb();
            bad.seat = String::from(seat);
            let refused = rig.submit(&bad, "r9", TEXT);
            assert!(
                refused.is_err_and(|e| e.starts_with("STALE_BINDING")),
                "{seat:?}"
            );
        }
        assert_eq!(rig.requests.status(&binding("bb", "g2"), "r1"), Ok(None));
        assert_eq!(rig.requests.status(&binding("cli", "g1"), "r1"), Ok(None));
        let renewed = rig.submit(&binding("bb", "g2"), "r1", TEXT);
        assert_eq!(renewed, Ok(Receipt::Refused(Reason::SecondPending)));
    }

    #[test]
    fn conversation_requests_closed_seat_refuses_pending_and_removes_the_journal() {
        let rig = rig("req-closed");
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
        assert_eq!(
            rig.requests.refuse_pending(SEAT, Reason::SeatEnded),
            Ok(true)
        );
        assert_eq!(
            rig.requests.refuse_pending(SEAT, Reason::SeatEnded),
            Ok(false)
        );
        let ended = Some(Receipt::Refused(Reason::SeatEnded));
        assert_eq!(rig.requests.status(&bb(), "r1"), Ok(ended));
        assert_eq!(rig.files_holding(TEXT), Vec::<PathBuf>::new());
        assert_eq!(rig.requests.candidate(SEAT), Ok(None));
        let staged = rig
            .state
            .join("requests")
            .join(format!(".{SEAT}.json.crash"));
        fs::write(&staged, "partial").unwrap();
        fs::set_permissions(&staged, Permissions::from_mode(0o600)).unwrap();
        assert_eq!(rig.requests.close(SEAT), Ok(()));
        assert!(!rig.journal().exists() && !staged.exists());
        assert_eq!(rig.requests.status(&bb(), "r1"), Ok(None));
    }

    #[test]
    fn conversation_requests_closed_seat_keeps_a_journal_whose_request_may_have_been_sent() {
        let rig = rig("req-closed-sent");
        rig.submit(&bb(), "r1", TEXT).unwrap();
        rig.requests.begin(&rig.candidate(), "turn-1").unwrap();
        assert_eq!(
            rig.requests.refuse_pending(SEAT, Reason::Revoked),
            Ok(false)
        );
        assert!(rig.requests.close(SEAT).is_err());
        assert_eq!(
            rig.requests.status(&bb(), "r1"),
            Ok(Some(Receipt::Executing))
        );
        let unsure = rig.requests.resolve(&bb(), "r1", "turn-1", None);
        assert_eq!(unsure, Ok(Receipt::Indeterminate));
        assert_eq!(rig.requests.resolve(&bb(), "r1", "turn-1", None), unsure);
        assert_eq!(
            rig.submit(&bb(), "r2", "second"),
            Ok(Receipt::Refused(Reason::SecondPending))
        );
        assert!(
            rig.requests
                .close(SEAT)
                .is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        );
        assert!(rig.journal().exists());
        assert!(
            rig.requests
                .resolve(&bb(), "r1", "turn-2", Some("work-1"))
                .is_err_and(|e| e.starts_with("CONFLICT"))
        );
        assert_eq!(
            rig.requests.resolve(&bb(), "r1", "turn-1", Some("work-1")),
            Ok(Receipt::Settled {
                work: "work-1".into()
            })
        );
        assert_eq!(rig.requests.close(SEAT), Ok(()));
        assert!(!rig.journal().exists());
    }

    #[test]
    fn conversation_requests_launch_needs_the_exact_current_reservation() {
        let rig = rig("req-launch");
        rig.submit(&bb(), "r1", TEXT).unwrap();
        let cand = rig.candidate();
        let mut changed = cand.clone();
        changed.text.push('!');
        let conflict = |r: Result<Receipt, String>| r.is_err_and(|e| e.starts_with("CONFLICT"));
        assert!(conflict(rig.requests.begin(&changed, "turn-1")));
        let mut moved = cand.clone();
        moved.target = Target::new("codex", "session-1", "auth-1");
        assert!(conflict(rig.requests.begin(&moved, "turn-1")));
        assert!(conflict(rig.requests.resolve(
            &bb(),
            "r1",
            "turn-1",
            Some("work-1")
        )));
        assert_eq!(rig.requests.begin(&cand, "turn-1"), Ok(Receipt::Executing));
        assert_eq!(rig.requests.begin(&cand, "turn-1"), Ok(Receipt::Executing));
        assert!(conflict(rig.requests.begin(&cand, "turn-2")));
        assert!(conflict(rig.requests.resolve(
            &bb(),
            "r1",
            "turn-2",
            Some("work-1")
        )));
        assert_eq!(rig.files_holding(TEXT), Vec::<PathBuf>::new());
        assert_eq!(rig.requests.candidate(SEAT), Ok(None));
    }

    #[test]
    fn conversation_requests_no_trail_or_text_outside_the_private_journal() {
        let rig = rig("req-no-trail");
        rig.submit(&bb(), "r1", TEXT).unwrap();
        assert_eq!(rig.files_holding(TEXT), vec![rig.journal()]);
        assert_eq!(rig.files_holding("r1"), vec![rig.journal()]);
        let other = ConversationRequests::open(&rig.state, "demo");
        let elsewhere = binding("bb", "g1");
        let mut seat2 = elsewhere.clone();
        seat2.seat = String::from("s-000002");
        assert_eq!(
            other.submit(&seat2, "r1", &target(), "x"),
            Ok(Receipt::Pending)
        );
        assert_eq!(
            rig.requests.status(&elsewhere, "r1"),
            Ok(Some(Receipt::Pending))
        );
    }

    #[test]
    fn conversation_requests_damaged_journal_blocks_only_its_seat() {
        let rig = rig("req-damaged");
        rig.submit(&bb(), "r1", TEXT).unwrap();
        rig.submit(&binding("cli", "g1"), "r2", "other").unwrap();
        let good = fs::read_to_string(rig.journal()).unwrap();
        let tampered = good.replacen("second-pending", "seat-ended", 1);
        let mut seat2 = bb();
        seat2.seat = String::from("s-000002");
        for raw in [String::from("{"), tampered, good.replacen("/1", "/2", 1)] {
            fs::write(rig.journal(), &raw).unwrap();
            let blocked = rig.requests.status(&bb(), "r1");
            assert!(
                blocked.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED")),
                "{raw}"
            );
            assert!(rig.submit(&bb(), "r2", TEXT).is_err());
            assert!(rig.requests.close(SEAT).is_err());
            assert_eq!(fs::read_to_string(rig.journal()).unwrap(), raw);
        }
        assert_eq!(rig.submit(&seat2, "r1", TEXT), Ok(Receipt::Pending));
        fs::write(rig.journal(), &good).unwrap();
        fs::set_permissions(rig.journal(), Permissions::from_mode(0o644)).unwrap();
        assert!(rig.requests.status(&bb(), "r1").is_err());
        fs::remove_file(rig.journal()).unwrap();
        symlink(rig.root.join("elsewhere"), rig.journal()).unwrap();
        assert!(rig.requests.status(&bb(), "r1").is_err());
    }

    #[test]
    fn conversation_requests_busy_seat_guard_defers_without_acknowledgment() {
        let rig = rig("req-busy");
        fs::create_dir_all(rig.state.join("seats")).unwrap();
        let lock = File::create(rig.state.join(format!("seats/{SEAT}.lock"))).unwrap();
        lock.try_lock().unwrap();
        let busy = rig.submit(&bb(), "r1", TEXT);
        assert!(busy.is_err_and(|e| e.starts_with("SEAT_BUSY")));
        assert!(!rig.journal().exists());
        drop(lock);
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
    }

    #[test]
    fn conversation_requests_refuse_unbounded_input_without_writing() {
        let rig = rig("req-bounds");
        let long = "x".repeat(129);
        for (id, text) in [("", TEXT), (long.as_str(), TEXT), ("r1", "")] {
            assert!(
                rig.submit(&bb(), id, text)
                    .is_err_and(|e| e.starts_with("REFUSED"))
            );
        }
        let huge = "x".repeat(1_048_577);
        assert!(
            rig.submit(&bb(), "r1", &huge)
                .is_err_and(|e| e.starts_with("REFUSED"))
        );
        assert!(!rig.state.join("requests").exists());
        assert!(rig.submit(&bb(), "r0", "busy").is_ok());
        assert!(rig.submit(&bb(), "r1", "busy").is_ok());
        let mut doc: Value =
            serde_json::from_str(&fs::read_to_string(rig.journal()).unwrap()).unwrap();
        let template = doc["body"]["requests"][1].clone();
        let rows = doc["body"]["requests"].as_array_mut().unwrap();
        for n in 2..255 {
            let mut row = template.clone();
            row["id"] = json!(format!("r{n}"));
            rows.push(row);
        }
        doc["checksum"] = json!(sha256_hex(&canonicalize_json(&doc["body"]).unwrap()));
        fs::write(rig.journal(), doc.to_string()).unwrap();
        assert!(rig.submit(&bb(), "r255", TEXT).is_ok());
        let full = rig.submit(&bb(), "r256", TEXT);
        assert!(full.is_err_and(|e| e.starts_with("REFUSED")));
        assert_eq!(rig.requests.status(&bb(), "r0"), Ok(Some(Receipt::Pending)));
    }

    #[test]
    fn conversation_requests_failed_sync_assertion_restores_scratch_access() {
        let rig = rig("req-sync-cleanup");
        let original = fs::metadata(&rig.state).unwrap().permissions();
        let failure = catch_unwind(|| {
            let _guard = TemporaryMode::set(&rig.state, 0o300).unwrap();
            panic!("simulated assertion failure");
        });
        let actual = fs::metadata(&rig.state).unwrap().permissions();
        fs::set_permissions(&rig.state, original.clone()).unwrap();
        assert!(failure.is_err());
        assert_eq!(actual, original);
    }

    #[test]
    fn conversation_requests_sync_failures_after_mkdir_and_rename_block_retries_and_restart() {
        fn blocked<T>(r: Result<T, String>) -> bool {
            r.is_err_and(|e| e.starts_with("REQUESTS_BLOCKED"))
        }
        let rig = rig("req-sync-boundaries");
        fs::create_dir_all(rig.state.join("seats")).unwrap();
        let guard = TemporaryMode::set(&rig.state, 0o300).unwrap();
        assert!(blocked(rig.submit(&bb(), "r1", TEXT)));
        assert!(rig.state.join("requests").is_dir());
        assert!(!rig.journal().exists());
        assert!(blocked(rig.submit(&bb(), "r1", TEXT)));
        let mut seat2 = bb();
        seat2.seat = String::from("s-000002");
        assert!(blocked(rig.submit(&seat2, "r1", TEXT)));
        drop(guard);
        assert_eq!(rig.submit(&bb(), "r1", TEXT), Ok(Receipt::Pending));
        let reopened = ConversationRequests::open(&rig.state, "demo");
        assert_eq!(reopened.status(&bb(), "r1"), Ok(Some(Receipt::Pending)));
        let cand = reopened.candidate(SEAT).unwrap().unwrap();
        assert_eq!(reopened.begin(&cand, "turn-1"), Ok(Receipt::Executing));
        let dir = rig.state.join("requests");
        let guard = TemporaryMode::set(&dir, 0o300).unwrap();
        let after_restart = ConversationRequests::open(&rig.state, "demo");
        assert!(blocked(after_restart.begin(&cand, "turn-1")));
        assert!(blocked(after_restart.status(&bb(), "r1")));
        assert!(blocked(after_restart.submit(&bb(), "r1", &target(), TEXT)));
        assert!(blocked(after_restart.candidate(SEAT)));
        drop(guard);
        assert_eq!(after_restart.begin(&cand, "turn-1"), Ok(Receipt::Executing));
        let settled = Receipt::Settled {
            work: "work-1".into(),
        };
        assert_eq!(
            after_restart.resolve(&bb(), "r1", "turn-1", Some("work-1")),
            Ok(settled.clone())
        );
        let guard = TemporaryMode::set(&dir, 0o300).unwrap();
        let restarted = ConversationRequests::open(&rig.state, "demo");
        assert!(blocked(restarted.resolve(
            &bb(),
            "r1",
            "turn-1",
            Some("work-1")
        )));
        assert!(blocked(restarted.status(&bb(), "r1")));
        drop(guard);
        assert_eq!(
            restarted.resolve(&bb(), "r1", "turn-1", Some("work-1")),
            Ok(settled.clone())
        );
        assert_eq!(restarted.status(&bb(), "r1"), Ok(Some(settled)));
    }

    #[test]
    fn conversation_requests_damaged_journal_never_echoes_untrusted_content() {
        let rig = rig("req-sanitized");
        rig.submit(&bb(), "r1", TEXT).unwrap();
        let marker = "SYNTHETIC_MARKER_9911";
        let good = fs::read_to_string(rig.journal()).unwrap();
        let cases = [
            format!(r#"{{"format":"{marker}","checksum":"x","body":{{}}}}"#),
            format!(
                r#"{{"format":"telar.conversation-requests/1","checksum":"x","body":{{}},"{marker}":1}}"#
            ),
            good.replacen("telar.conversation-requests/1", marker, 1),
        ];
        for raw in cases {
            fs::write(rig.journal(), &raw).unwrap();
            for err in [
                rig.requests.status(&bb(), "r1").unwrap_err(),
                rig.submit(&bb(), "r2", TEXT).unwrap_err(),
                rig.requests.candidate(SEAT).unwrap_err(),
                rig.requests.close(SEAT).unwrap_err(),
            ] {
                assert!(err.starts_with("REQUESTS_BLOCKED"), "{err}");
                assert!(!err.contains(marker), "{err}");
            }
        }
    }

    #[test]
    #[ignore = "helper child process invoked by conversation_requests_killed_fixture_restores_directory_mode"]
    fn conversation_requests_killed_fixture_child() {
        use std::io::{self, BufRead, Write};

        let mut line = String::new();
        io::stdin().lock().read_line(&mut line).unwrap();
        let dir = PathBuf::from(line.trim());
        let _guard = TemporaryMode::set(&dir, 0o300).unwrap();
        let mut out = io::stdout().lock();
        out.write_all(b"READY\n").unwrap();
        out.flush().unwrap();
        let mut hold = String::new();
        drop(io::stdin().lock().read_line(&mut hold));
    }

    #[derive(Clone, Copy)]
    enum KillMode {
        Direct,
        ProcessGroup,
    }

    fn spawn_killed_fixture_child(mode: KillMode) -> Child {
        use std::env;
        use std::process::{Command, Stdio};

        let exe = env::current_exe().unwrap();
        let child_args = [
            "--exact",
            "conversation_requests::tests::conversation_requests_killed_fixture_child",
            "--ignored",
            "--nocapture",
        ];
        #[expect(
            clippy::disallowed_methods,
            reason = "test spawns its own test binary to verify SIGKILL cleanup"
        )]
        let mut cmd = match mode {
            KillMode::Direct => {
                let mut c = Command::new(&exe);
                c.args(child_args);
                c
            }
            KillMode::ProcessGroup => {
                let mut c = Command::new("python3");
                c.args([
                    "-c",
                    "import os,sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])",
                ])
                .arg(&exe)
                .args(child_args);
                c
            }
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn kill_fixture_child(child: &mut Child, mode: KillMode) {
        use std::process::Command;

        match mode {
            KillMode::Direct => child.kill().unwrap(),
            KillMode::ProcessGroup => {
                #[expect(
                    clippy::disallowed_methods,
                    reason = "test sends process-group SIGKILL matching nextest timeout termination"
                )]
                let status = Command::new("python3")
                    .args([
                        "-c",
                        "import os,signal,sys; os.killpg(int(sys.argv[1]), signal.SIGKILL)",
                        &child.id().to_string(),
                    ])
                    .status()
                    .unwrap();
                assert!(status.success());
            }
        }
        let status = child.wait().unwrap();
        assert!(!status.success());
    }

    fn check_killed_fixture_restores_mode(tag: &str, kill_mode: KillMode) {
        use std::io::{BufRead, BufReader, Read, Write};

        let root = scratch(tag).unwrap();
        let dir = root.join("requests");
        fs::create_dir_all(&dir).unwrap();
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
        let mut child = spawn_killed_fixture_child(kill_mode);
        let mut stdin = child.stdin.take().unwrap();
        writeln!(stdin, "{}", dir.display()).unwrap();
        stdin.flush().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let mut ready = String::new();
        while ready.trim() != "READY" {
            ready.clear();
            assert!(
                stdout.read_line(&mut ready).unwrap() > 0,
                "child exited before READY"
            );
        }
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o300);
        assert!(fs::read_dir(&dir).is_err());
        kill_fixture_child(&mut child, kill_mode);
        let mut stderr_tail = Vec::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_end(&mut stderr_tail)
            .unwrap();
        let mode = fs::metadata(&dir).unwrap().mode() & 0o777;
        let readable = fs::read_dir(&dir).is_ok();
        fs::set_permissions(&dir, Permissions::from_mode(0o700)).unwrap();
        assert_eq!(mode, 0o700, "directory mode stayed {mode:o} after SIGKILL");
        assert!(readable, "directory remained unreadable after SIGKILL");
        assert!(stderr_tail.is_empty(), "{stderr_tail:?}");
    }

    #[test]
    fn conversation_requests_killed_fixture_restores_directory_mode() {
        check_killed_fixture_restores_mode("req-killed-fixture-direct", KillMode::Direct);
        check_killed_fixture_restores_mode("req-killed-fixture-pgid", KillMode::ProcessGroup);
    }
}
