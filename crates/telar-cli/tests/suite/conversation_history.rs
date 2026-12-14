#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::attach::tests::hold_file_path;
    use crate::attach_conversation::tests::{CHAT, install_chat, methods};
    use crate::conversation_kit::{UI_KEY, hex, mac, recv, send};
    use crate::conversation_lifecycle::host::term;
    use crate::conversation_progress::tests::{Chat, connect};
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::{BufReader, Seek, SeekFrom, Write};
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::process::Child;

    pub(crate) const SESSION: &str = "sess-chat-1";

    pub(crate) fn install_claude(w: &World, cfg: &Value) {
        let mut cfg = cfg.clone();
        cfg["env"] = json!({ "CLAUDE_CONFIG_DIR": w.dir.join("claude").display().to_string() });
        cfg["transcriptLayout"] = json!("claude-project");
        install_chat(w, &cfg);
    }

    pub(crate) fn physical_work(chat: &Chat) -> String {
        let work = chat.w.xdg[2].join("telar/acme/seat-roots/s-000001/work");
        fs::canonicalize(work).unwrap().display().to_string()
    }

    pub(crate) fn transcript(chat: &Chat, cwd: &str) -> PathBuf {
        let dir: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let path = chat.w.dir.join("claude/projects").join(dir);
        fs::create_dir_all(&path).unwrap();
        path.join(format!("{SESSION}.jsonl"))
    }

    pub(crate) fn rec(cwd: &str, extra: &Value) -> String {
        let at = "2026-12-14T10:00:00.000Z";
        let mut r = json!({ "sessionId": SESSION, "cwd": cwd, "timestamp": at });
        r.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        r.to_string()
    }

    pub(crate) fn user_row(cwd: &str, uuid: &str, text: &str) -> String {
        rec(
            cwd,
            &json!({ "type": "user", "uuid": uuid, "message": { "role": "user", "content": text } }),
        )
    }

    pub(crate) fn said_at(cwd: &str, (uuid, id, idx): (&str, &str, u64), text: &str) -> String {
        let message =
            json!({ "id": id, "role": "assistant", "content": [{ "type": "text", "text": text }] });
        rec(
            cwd,
            &json!({ "type": "assistant", "uuid": uuid, "apiBlockIndex": idx, "message": message }),
        )
    }

    fn user_tail(cwd: &str, text: &str) -> String {
        let at = "2026-12-14T10:00:00.000Z";
        format!(
            "age\":{{\"role\":\"user\",\"content\":{}}},\"sessionId\":\"{SESSION}\",\"cwd\":{},\"timestamp\":\"{at}\"}}\n",
            json!(text),
            json!(cwd)
        )
    }

    pub(crate) fn rows(cwd: &str) -> String {
        let user = user_row(cwd, "u-1", "hello");
        let think = rec(
            cwd,
            &json!({ "type": "assistant", "uuid": "a-1", "apiBlockIndex": 0, "message": { "id": "msg-1", "role": "assistant", "content": [{ "type": "thinking", "thinking": "hidden" }] } }),
        );
        let said = said_at(cwd, ("a-2", "msg-1", 1), "Hi there");
        format!("{user}\n{think}\n{said}\n{{\"type\":\"user\",\"uuid\":\"u-2\",\"mess")
    }

    fn surface(chat: &Chat) -> (BufReader<UnixStream>, Value) {
        let passes = chat.passes();
        let nonce = hex(&[3_u8; 32]);
        loop {
            let mut io = BufReader::new(connect(&chat.socket()));
            let hello = json!({ "auth": "telar.conversation-auth/1", "purpose": "surface", "surface": CHAT, "seat": "s-000001", "nonce": nonce });
            send(&mut io, &hello);
            let offer: Value = serde_json::from_str(&recv(&mut io)).unwrap();
            if offer["refused"] == json!("UNKNOWN_BINDING") {
                passes.recv().unwrap();
                continue;
            }
            let proof = mac(UI_KEY, "peer", "surface", &offer, &nonce);
            send(&mut io, &json!({ "proof": proof }));
            assert_eq!(recv(&mut io).trim(), r#"{"accepted":true}"#);
            return (io, offer["binding"].clone());
        }
    }

    pub(crate) struct Client {
        io: BufReader<UnixStream>,
        binding: Value,
        pub(crate) activity: Vec<Value>,
    }

    impl Client {
        pub(crate) fn send(&mut self, kind: &str, body: &Value) {
            let mut frame = json!({ "format": "telar.conversation/1", "kind": kind });
            let fields = self.binding.as_object().unwrap().iter();
            let obj = frame.as_object_mut().unwrap();
            obj.extend(
                fields
                    .chain(body.as_object().unwrap())
                    .map(|(k, v)| (k.clone(), v.clone())),
            );
            send(&mut self.io, &frame);
        }

        pub(crate) fn line(&mut self) -> Value {
            serde_json::from_str(&recv(&mut self.io)).unwrap_or(Value::Null)
        }

        pub(crate) fn recv(&mut self) -> Value {
            let mut frame = self.line();
            while frame["kind"] == "activity" {
                self.activity.push(frame);
                frame = self.line();
            }
            frame
        }

        pub(crate) fn next_activity(&mut self, want: &str) -> Value {
            if let Some(pos) = self.activity.iter().position(|f| f["state"] == want) {
                return self.activity.drain(..=pos).next_back().unwrap();
            }
            self.activity.clear();
            let mut frame = self.line();
            while frame["kind"] != "activity" || frame["state"] != want {
                assert_ne!(frame, Value::Null, "closed before activity {want}");
                frame = self.line();
            }
            frame
        }
    }

    pub(crate) fn registered(chat: &Chat, cursor: Option<&Value>) -> (Client, Value) {
        let (io, binding) = surface(chat);
        let mut ui = Client {
            io,
            binding,
            activity: Vec::new(),
        };
        let mut body = json!({ "requestId": "r-1" });
        if let Some(c) = cursor {
            body["cursor"] = c.clone();
        }
        ui.send("register", &body);
        let reply = ui.recv();
        (ui, reply)
    }

    fn register(chat: &Chat) -> Value {
        registered(chat, None).1
    }

    pub(crate) fn append(path: &Path, text: &str) {
        append_bytes(path, text.as_bytes());
    }

    fn append_bytes(path: &Path, bytes: &[u8]) {
        let mut file = OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(bytes).unwrap();
    }

    pub(crate) fn item(id: &str, (order, revision): (u64, u64), role: &str, text: &str) -> Value {
        json!({ "id": id, "order": order, "revision": revision, "role": role, "text": text })
    }

    struct Running(Option<Child>, Option<UnixStream>);

    impl Running {
        fn stop(mut self, chat: &Chat) {
            drop(self.1.take());
            chat.wait_works(1);
            term(self.0.as_mut().unwrap());
            self.0 = None;
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            if let Some(mut host) = self.0.take() {
                drop(host.kill());
                drop(host.wait());
            }
        }
    }

    fn started(tag: &str, install: fn(&World, &Value)) -> (Chat, Running) {
        let chat = Chat::with(tag, install, |turn| vec![turn]);
        let host = chat.spawn(&["host"], Some(&chat.keys.host));
        let (held, _) = chat.hold.accept().unwrap();
        chat.wait_socket();
        (chat, Running(Some(host), Some(held)))
    }

    #[test]
    fn a_registered_client_reads_the_seats_visible_claude_text_without_touching_the_seat() {
        let (chat, host) = started("conv-hist-claude", install_claude);
        let cwd = physical_work(&chat);
        fs::write(transcript(&chat, &cwd), rows(&cwd)).unwrap();
        let snapshot = register(&chat);
        assert_eq!(snapshot["kind"], json!("snapshot"), "{snapshot}");
        assert_eq!(snapshot["requestId"], json!("r-1"));
        assert_eq!(snapshot["complete"], json!(true));
        assert_eq!(snapshot["cursor"]["offset"], json!(2));
        let items = json!([
            { "id": "user:u:u-1:0", "order": 0, "revision": 0, "role": "user", "text": "hello" },
            { "id": "assistant:m:msg-1:1", "order": 1, "revision": 2, "role": "assistant", "text": "Hi there" }
        ]);
        assert_eq!(snapshot["items"], items);
        assert_eq!(methods(&chat.w, "session/prompt"), 1);
        assert_eq!(methods(&chat.w, "session/load"), 0);
        assert_eq!(chat.works(), 0);
        assert!(!hold_file_path(&chat.w).exists());
        host.stop(&chat);
    }

    #[test]
    fn conversation_history_streams_complete_appends_in_order_after_the_catch_up() {
        let (chat, host) = started("conv-hist-stream", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, rows(&cwd)).unwrap();
        let (mut ui, snapshot) = registered(&chat, None);
        let epoch = snapshot["cursor"]["epoch"].clone();
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snapshot["cursor"] }),
        );
        let replay = said_at(&cwd, ("a-2", "msg-1", 1), "Hi there");
        let edit = said_at(&cwd, ("a-2b", "msg-1", 1), "Hi there!");
        let same = said_at(&cwd, ("a-3", "msg-2", 0), "Hi there!");
        let done = user_row(&cwd, "u-3", "done \u{2713}");
        let mark = done.find('\u{2713}').unwrap();
        let (head, tail) = done.as_bytes().split_at(mark + 2);
        append(
            &path,
            &format!("{}{replay}\n{edit}\n{same}\n", user_tail(&cwd, "hello")),
        );
        append_bytes(&path, head);
        let expected = [
            item("assistant:m:msg-1:1", (1, 5), "assistant", "Hi there!"),
            item("user:u:u-2:0", (2, 3), "user", "hello"),
            item("assistant:m:msg-2:0", (3, 6), "assistant", "Hi there!"),
        ];
        for (n, want) in expected.iter().enumerate() {
            let got = ui.recv();
            assert_eq!((&got["kind"], &got["item"]), (&json!("upsert"), want));
            let offset = u64::try_from(n).unwrap() + 3;
            assert_eq!(got["cursor"], json!({ "epoch": epoch, "offset": offset }));
        }
        append_bytes(&path, tail);
        append_bytes(&path, b"\n");
        let got = ui.recv();
        assert_eq!(
            (&got["kind"], &got["item"], &got["cursor"]),
            (
                &json!("upsert"),
                &item("user:u:u-3:0", (4, 7), "user", "done \u{2713}"),
                &json!({ "epoch": epoch, "offset": 6 }),
            )
        );
        let first = ui.activity.first().cloned().unwrap_or_default();
        assert_eq!(first["state"], json!("running"), "{first}");
        assert_eq!(first["attemptId"].as_str().map(str::len), Some(64));
        assert_eq!(methods(&chat.w, "session/prompt"), 1);
        assert_eq!(methods(&chat.w, "session/load"), 0);
        assert!(!hold_file_path(&chat.w).exists());
        host.stop(&chat);
    }

    #[test]
    fn conversation_history_snapshot_race_delivers_appends_during_paging_once_after_ack() {
        let (chat, host) = started("conv-hist-race", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        let big = "x".repeat(280_000);
        let initial = format!(
            "{}\n{}\n{}\n",
            user_row(&cwd, "u-1", &big),
            said_at(&cwd, ("a-1", "msg-1", 0), &big),
            user_row(&cwd, "u-2", "third"),
        );
        fs::write(&path, initial).unwrap();
        let (mut ui, p1) = registered(&chat, None);
        assert_eq!(
            (&p1["kind"], &p1["complete"]),
            (&json!("snapshot"), &json!(false))
        );
        let epoch = p1["cursor"]["epoch"].clone();
        append(
            &path,
            &format!("{}\n", user_row(&cwd, "u-3", "during-paging")),
        );
        let p2 = ui.recv();
        assert_eq!(
            (&p2["kind"], &p2["complete"]),
            (&json!("snapshot"), &json!(true))
        );
        assert_eq!(p2["cursor"], json!({ "epoch": epoch, "offset": 3 }));
        let mut ids: Vec<&str> = p1["items"]
            .as_array()
            .unwrap()
            .iter()
            .chain(p2["items"].as_array().unwrap())
            .filter_map(|i| i["id"].as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, ["assistant:m:msg-1:0", "user:u:u-1:0", "user:u:u-2:0"]);
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": p2["cursor"] }),
        );
        let late = ui.recv();
        assert_eq!(
            (&late["kind"], &late["cursor"], &late["item"]),
            (
                &json!("upsert"),
                &json!({ "epoch": epoch, "offset": 4 }),
                &item("user:u:u-3:0", (3, 3), "user", "during-paging"),
            )
        );
        host.stop(&chat);
    }

    fn expect_gap(ui: &mut Client) {
        let gap = ui.recv();
        assert_eq!(
            (&gap["kind"], &gap["code"], &gap["requestId"]),
            (
                &json!("error"),
                &json!("CAPABILITY_UNAVAILABLE"),
                &json!("r-1")
            )
        );
        assert_eq!(ui.recv(), Value::Null);
    }

    #[test]
    fn conversation_history_replacement_truncation_and_same_length_edit_gap_and_reconcile() {
        let (chat, host) = started("conv-hist-gap", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        let base = rows(&cwd);
        fs::write(&path, &base).unwrap();
        let (mut ui, snap1) = registered(&chat, None);
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap1["cursor"] }),
        );
        let next = path.with_extension("next");
        fs::write(&next, format!("{base}{}", user_tail(&cwd, "hello"))).unwrap();
        fs::rename(&next, &path).unwrap();
        expect_gap(&mut ui);
        let (mut ui2, snap2) = registered(&chat, Some(&snap1["cursor"]));
        assert_ne!(snap2["cursor"]["epoch"], snap1["cursor"]["epoch"]);
        ui2.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap2["cursor"] }),
        );
        let pos = fs::read_to_string(&path)
            .unwrap()
            .find("\"hello\"")
            .unwrap();
        let mut f = OpenOptions::new().write(true).open(&path).unwrap();
        f.seek(SeekFrom::Start(u64::try_from(pos + 1).unwrap()))
            .unwrap();
        f.write_all(b"hxllo").unwrap();
        drop(f);
        expect_gap(&mut ui2);
        let (mut ui3, snap3) = registered(&chat, Some(&snap2["cursor"]));
        assert_ne!(snap3["cursor"]["epoch"], snap2["cursor"]["epoch"]);
        assert_eq!(snap3["items"][0]["text"], json!("hxllo"));
        ui3.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap3["cursor"] }),
        );
        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(10)
            .unwrap();
        expect_gap(&mut ui3);
        host.stop(&chat);
    }

    #[test]
    fn conversation_history_reconnect_resumes_its_epoch_with_only_what_changed() {
        let (chat, host) = started("conv-hist-resume", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, rows(&cwd)).unwrap();
        let (mut ui, snapshot) = registered(&chat, None);
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snapshot["cursor"] }),
        );
        drop(ui);
        let edit = said_at(&cwd, ("a-2b", "msg-1", 1), "Revised");
        append(&path, &format!("{}{edit}\n", user_tail(&cwd, "again")));
        let (_again, resumed) = registered(&chat, Some(&snapshot["cursor"]));
        assert_eq!(resumed["kind"], json!("snapshot"), "{resumed}");
        let epoch = &snapshot["cursor"]["epoch"];
        assert_eq!(resumed["cursor"], json!({ "epoch": epoch, "offset": 4 }));
        assert_eq!(
            resumed["items"],
            json!([
                item("assistant:m:msg-1:1", (1, 4), "assistant", "Revised"),
                item("user:u:u-2:0", (2, 3), "user", "again"),
            ])
        );
        host.stop(&chat);
    }

    #[test]
    fn a_missing_transcript_or_an_unpriced_layout_is_unavailable() {
        let (chat, host) = started("conv-hist-absent", install_claude);
        let refused = register(&chat);
        assert_eq!(refused["kind"], json!("error"), "{refused}");
        assert_eq!(refused["code"], json!("CAPABILITY_UNAVAILABLE"));
        assert_eq!(refused["requestId"], json!("r-1"));
        host.stop(&chat);
        let (plain, host) = started("conv-hist-plain", install_chat);
        let refused = register(&plain);
        assert_eq!(
            refused["code"],
            json!("CAPABILITY_UNAVAILABLE"),
            "{refused}"
        );
        assert_eq!(methods(&plain.w, "session/prompt"), 1);
        host.stop(&plain);
    }
}
