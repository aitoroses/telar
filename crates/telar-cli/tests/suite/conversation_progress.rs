#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::acp_runtime::tests::{read_acp_log, write_fake_acp};
    use crate::attach::tests::{acp_turns, attach_cfg, files_at, write_fake_resume};
    use crate::attach_conversation::tests::{assert_refused_unchanged, install_chat};
    use crate::conversation_kit::{
        CHAT, Keys, OPERATOR_KEY, Rig, UI_KEY, hex, history, recv, send,
    };
    use crate::host_runners::tests::World;
    use crate::support::{telar_bin, world_process};
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Stdio};
    use telar_cli::cli::Page;
    use telar_scratch::{Scratch, socket_dir};

    const LIMIT: Duration = Duration::from_secs(25);

    pub(crate) struct Chat {
        pub(crate) w: World,
        pub(crate) keys: Keys,
        pub(crate) hold: UnixListener,
        pub(crate) _sockets: Scratch,
    }

    impl Chat {
        pub(crate) fn new(tag: &str, turns: usize) -> Self {
            Self::with(tag, install_chat, |turn| vec![turn; turns])
        }

        pub(crate) fn with(
            tag: &str,
            install: fn(&World, &Value),
            script: impl FnOnce(Value) -> Vec<Value>,
        ) -> Self {
            let mut w = World::new(tag);
            let sockets = socket_dir(tag).unwrap();
            w.xdg[2] = sockets.join("state");
            let hold = sockets.join("hold.sock");
            let turn = json!({ "sessionId": "sess-chat-1", "currentModelId": "model-a", "holdSocket": hold.display().to_string(), "answerCase": "c-000001", "usage": { "inputTokens": 5, "outputTokens": 1 } });
            let acp = write_fake_acp(&w, &acp_turns(&w, &json!(script(turn))));
            let log = w.dir.join("resume.jsonl").display().to_string();
            let res = write_fake_resume(&w, &json!({ "log": log }));
            install(&w, &attach_cfg(&acp, &res, None));
            w.telar().arg("check").assert().code(0);
            Self {
                keys: Keys::new(tag),
                hold: UnixListener::bind(&hold).unwrap(),
                _sockets: sockets,
                w,
            }
        }

        pub(crate) fn socket(&self) -> PathBuf {
            self.w.xdg[2].join("telar/acme/conversation/host.sock")
        }

        pub(crate) fn spawn(&self, args: &[&str], keys: Option<&Path>) -> Child {
            let mut cmd = world_process(&self.w, telar_bin());
            cmd.args(args)
                .stdout(Stdio::null())
                .stderr(fs::File::create(self.w.dir.join("host.err")).unwrap());
            if let Some(dir) = keys {
                cmd.env("TELAR_CONVERSATION_CREDENTIALS", dir);
            }
            cmd.spawn().unwrap()
        }

        pub(crate) fn host_err(&self) -> String {
            fs::read_to_string(self.w.dir.join("host.err")).unwrap_or_default()
        }

        pub(crate) fn works(&self) -> usize {
            self.w.payloads("work-recorded").len()
        }

        pub(crate) fn wait_socket(&self) {
            let socket = self.socket();
            let state = files_at(&self.w.xdg[2].join("telar/acme"));
            if socket.exists() {
                return;
            }
            let mut watch = state.watch("conversation").unwrap();
            if socket.exists() {
                return;
            }
            watch.add_tree(&state, ".").unwrap();
            if socket.exists() {
                return;
            }
            watch.add(&files_at(&self.w.dir), "host.err").unwrap();
            let log = self.w.xdg[2].join("telar/acme/host.log");
            let stderr = self.w.dir.join("host.err");
            while !socket.exists() {
                let logs = [
                    fs::read(&stderr).unwrap_or_default(),
                    fs::read(&log).unwrap_or_default(),
                ];
                assert!(
                    !logs.iter().any(|bytes| startup_refused(bytes)),
                    "{:?}",
                    logs.each_ref().map(|bytes| String::from_utf8_lossy(bytes))
                );
                watch.recv().unwrap();
            }
        }

        pub(crate) fn hello(&self, purpose: &str, seat: &str) -> String {
            let mut io = BufReader::new(connect(&self.socket()));
            let hello = json!({ "auth": "telar.conversation-auth/1", "purpose": purpose, "surface": CHAT, "seat": seat, "nonce": "ab".repeat(32) });
            send(&mut io, &hello);
            recv(&mut io)
        }

        #[cfg(target_os = "macos")]
        pub(crate) fn pass_wakeup(&self) -> impl Fn() {
            use kqueue::{EventFilter, FilterFlag, Watcher};

            let mut queue = Watcher::new().unwrap();
            queue
                .add_filename(
                    self.w.xdg[2].join("telar/acme"),
                    EventFilter::EVFILT_VNODE,
                    FilterFlag::NOTE_WRITE,
                )
                .unwrap();
            queue.watch().unwrap();
            move || assert!(!queue.poll_forever(None).unwrap().is_err())
        }

        #[cfg(not(target_os = "macos"))]
        pub(crate) fn pass_wakeup(&self) -> impl Fn() {
            let passes = files_at(&self.w.xdg[2].join("telar/acme"))
                .watch("last-pass.json")
                .unwrap();
            move || {
                passes.recv().unwrap();
            }
        }

        fn last_pass(&self) -> Option<Value> {
            let path = self.w.xdg[2].join("telar/acme/last-pass.json");
            let record: Value = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
            record.get("lastPassAt").cloned()
        }

        pub(crate) fn wait_passes(&self, wakeup: impl Fn(), n: usize) {
            let mut seen: Vec<Value> = self.last_pass().into_iter().collect();
            let target = seen.len().checked_add(n).unwrap();
            while seen.len() < target {
                wakeup();
                seen.extend(self.last_pass());
                seen.dedup();
            }
        }

        pub(crate) fn wait_on_pass<T>(&self, read: impl Fn() -> Option<T>) -> T {
            if let Some(result) = read() {
                return result;
            }
            let wakeup = self.pass_wakeup();
            let mut result = read();
            while result.is_none() {
                wakeup();
                result = read();
            }
            result.unwrap()
        }

        pub(crate) fn bound_hello(&self, purpose: &str, seat: &str) -> String {
            self.wait_on_pass(|| {
                let reply = self.hello(purpose, seat);
                (!reply.contains("UNKNOWN_BINDING")).then_some(reply)
            })
        }

        pub(crate) fn wait_works(&self, n: usize) {
            self.wait_on_pass(|| (self.works() >= n).then_some(()));
        }

        pub(crate) fn wait_err(&self, needle: &str) {
            let watch = files_at(&self.w.dir).watch("host.err").unwrap();
            while !self.host_err().contains(needle) {
                watch.recv().unwrap();
            }
        }
    }

    fn startup_refused(bytes: &[u8]) -> bool {
        bytes
            .rsplit(|byte| *byte == b'\n')
            .skip(1)
            .map(String::from_utf8_lossy)
            .any(|l| l.contains("CONVERSATION_UNAVAILABLE") && !l.contains("has no usable key"))
    }

    #[test]
    fn the_startup_watcher_reads_only_complete_lines() {
        let report = b"CONVERSATION_UNAVAILABLE: acme/surface/chat/1 has no usable key (no surface credential); its connections are refused\n";
        let startup = b"CONVERSATION_UNAVAILABLE: TELAR_CONVERSATION_CREDENTIALS is not set\n";
        for cut in 0..=report.len() {
            assert!(!startup_refused(&report[..cut]), "{cut}");
        }
        let mut split = report.to_vec();
        for cut in 0..startup.len() {
            split.truncate(report.len());
            split.extend_from_slice(&startup[..cut]);
            assert!(!startup_refused(&split), "{split:?}");
        }
        assert!(startup_refused(startup));
        assert!(startup_refused(&[report.as_slice(), startup].concat()));
        assert!(startup_refused(
            &[startup.as_slice(), b"later diagnostic: \xc3"].concat()
        ));
    }

    fn files_under(mut stack: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut files = Vec::new();
        while let Some(path) = stack.pop() {
            if path.is_dir() {
                stack.extend(fs::read_dir(&path).unwrap().map(|e| e.unwrap().path()));
            } else if path.is_file() {
                files.push(path);
            }
        }
        files
    }

    fn assert_no_key_material(chat: &Chat) {
        let needles = [
            hex(&OPERATOR_KEY),
            hex(&UI_KEY),
            chat.keys.host.display().to_string(),
        ];
        let mut roots = chat.w.xdg.to_vec();
        roots.push(chat.w.dir.join("host.err"));
        for path in files_under(roots) {
            let bytes = String::from_utf8_lossy(&fs::read(&path).unwrap()).into_owned();
            let leaked = needles.iter().find(|n| bytes.contains(n.as_str()));
            assert!(leaked.is_none(), "{} holds {leaked:?}", path.display());
        }
    }

    pub(crate) fn connect(path: &PathBuf) -> UnixStream {
        UnixStream::connect(path).unwrap()
    }

    fn turns_progress_beside_a_stalled_peer(tag: &str, args: &[&str]) {
        let chat = Chat::new(tag, 1);
        if args.contains(&"--all") {
            chat.w.telar().args(["resume", "acme"]).assert().code(0);
        }
        let mut host = chat.spawn(args, Some(&chat.keys.host));
        let (held, _) = chat.hold.accept().unwrap();
        chat.wait_socket();
        let stalled = connect(&chat.socket());
        (&stalled).write_all(b"{\"auth\":\"telar.conv").unwrap();
        assert_refused_unchanged(&chat.w, &["attach", "s-000001"]);
        assert_refused_unchanged(&chat.w, &["attach", "s-000001", "--now"]);
        drop(held);
        chat.wait_works(1);
        let log = read_acp_log(&chat.w.dir.join("acp.jsonl"));
        let leaked = log
            .iter()
            .filter(|e| e["env"].is_object())
            .any(|e| e["env"]["TELAR_CONVERSATION_CREDENTIALS"] != json!("<unset>"));
        assert!(!leaked, "an adapter inherited the credential reference");
        host.kill().unwrap();
        host.wait().unwrap();
        drop(stalled);
        assert_no_key_material(&chat);
    }

    #[test]
    fn a_host_loop_collects_turns_beside_a_stalled_peer() {
        turns_progress_beside_a_stalled_peer("conv-prog-one", &["host"]);
    }

    #[test]
    fn a_host_all_loop_collects_turns_beside_a_stalled_peer() {
        turns_progress_beside_a_stalled_peer("conv-prog-all", &["host", "--all"]);
    }

    fn huge(pages: usize) -> Vec<Page> {
        let item = |i: usize| json!({ "id": format!("m{i}"), "order": i, "revision": 0, "role": "user", "text": "y".repeat(1_000_000) });
        (1..=pages)
            .map(|i| Page {
                cursor: json!({ "epoch": "e1", "offset": i }),
                items: vec![item(i)],
                complete: i == pages,
                encoded_line: None,
            })
            .collect()
    }

    #[test]
    fn a_reader_that_never_reads_is_disconnected_and_a_sibling_progresses() {
        let mut slow = Rig::new("prog-slow", Some(huge(5)));
        let mut sibling = Rig::new("prog-sib", Some(history(2)));
        let mut stuck = slow.ui();
        stuck.handshake(&mut slow, "surface", UI_KEY);
        stuck.send(&stuck.frame("register", &json!({ "requestId": "r-1" })));
        slow.settle();
        let mut ui = sibling.registered();
        let focus = sibling.focus(LIMIT);
        let lead = ui.recv(&mut sibling).unwrap();
        let page: Value = ui.recv(&mut sibling).unwrap();
        let ack = json!({ "requestId": lead["requestId"], "cursor": page["cursor"] });
        ui.send(&ui.frame("ack", &ack));
        assert_eq!(sibling.finish(focus), Ok(()));
        assert!(stuck.closed(&mut slow));
    }

    #[test]
    fn an_oversized_history_stops_fetching_pages_at_the_output_budget() {
        let mut rig = Rig::new("prog-budget", Some(huge(40)));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        rig.settle();
        let fetched = rig.asked.lock().unwrap().len();
        assert!(fetched <= 5, "{fetched}");
        assert!(ui.closed(&mut rig));
    }
}
