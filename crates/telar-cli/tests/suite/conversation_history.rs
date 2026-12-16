#[cfg(test)]
#[expect(
    clippy::redundant_pub_crate,
    reason = "unreachable_pub refuses a bare pub in a helper module of the test binary"
)]
pub(crate) mod tests {
    use crate::attach::tests::hold_file_path;
    use crate::attach_conversation::tests::{CHAT, install_chat, methods};
    use crate::conversation_kit::{OPERATOR_KEY, UI_KEY, hex, mac, recv, send, write_key};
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
    const CHAT2: &str = "acme/surface/chat2/1";
    const UI_KEY2: [u8; 32] = [11; 32];

    const TWO_SURFACE_INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSurface, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime, terminalSurface } from \"telar/std\";\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\n",
        "const chat2 = defineSurface({ id: \"acme/surface/chat2/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], surfaces: [chat, chat2], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn install_two_surfaces(w: &World, cfg: &Value) {
        let mut cfg = cfg.clone();
        cfg["env"] = json!({ "CLAUDE_CONFIG_DIR": w.dir.join("claude").display().to_string() });
        cfg["transcriptLayout"] = json!("claude-project");
        fs::write(w.dir.join("installation.ts"), TWO_SURFACE_INST).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Chat\" }} }}], surfaces: {{ \"{CHAT}\": {{}}, \"{CHAT2}\": {{}} }}, seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n"
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

    fn install_many_surfaces(w: &World, cfg: &Value) {
        let mut cfg = cfg.clone();
        cfg["env"] = json!({ "CLAUDE_CONFIG_DIR": w.dir.join("claude").display().to_string() });
        cfg["transcriptLayout"] = json!("claude-project");
        let defs: Vec<String> = (0..33)
            .map(|i| format!("const s{i} = defineSurface({{ id: \"acme/surface/s{i}/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({{ mode: \"conversation\" }}) }});"))
            .collect();
        let list: Vec<String> = (0..33).map(|i| format!("s{i}")).collect();
        let map: Vec<String> = (0..33)
            .map(|i| format!("\"acme/surface/s{i}/1\": {{}}"))
            .collect();
        let inst = format!(
            "import {{ answer, contract, defineClass, defineInstallation, defineSurface, fields, installation, protocol, role, step, t }} from \"telar/spec\";\nimport {{ acpRuntime, terminalSurface }} from \"telar/std\";\nconst reviewer = role(\"reviewer\", {{ view: \"all\" }});\nconst ops = defineClass(\"ops\", {{ authorized: [reviewer] }});\nconst empty = contract(\"empty\", {{}});\nconst review = protocol(\"review\", {{ data: fields({{ title: t.string({{ nonEmpty: true }}) }}), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", {{ from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] }})] }});\n{}\nexport const acme = defineInstallation({{ name: \"acme\", runtimes: [acpRuntime], surfaces: [{}], spec: () => installation({{ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: {{ seating: {{}}, caps: {{}}, bindings: {{ reviewer: {{ by: \"case\" }} }} }} }}) }});\nexport const {{ declare, call }} = acme;\n",
            defs.join("\n"),
            list.join(", ")
        );
        fs::write(w.dir.join("installation.ts"), inst).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        let config = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 250, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Chat\" }} }}], surfaces: {{ {} }}, seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"acme/surface/s0/1\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-rev\", cfg: {cfg} }} }} }} }} }} as never);\n",
            map.join(", ")
        );
        fs::write(w.dir.join("telar.config.ts"), config).unwrap();
    }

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

    fn surface_as(chat: &Chat, surface: &str, key: [u8; 32]) -> (BufReader<UnixStream>, Value) {
        let passes = chat.passes();
        let nonce = hex(&[3_u8; 32]);
        loop {
            let mut io = BufReader::new(connect(&chat.socket()));
            let hello = json!({ "auth": "telar.conversation-auth/1", "purpose": "surface", "surface": surface, "seat": "s-000001", "nonce": nonce });
            send(&mut io, &hello);
            let offer: Value = serde_json::from_str(&recv(&mut io)).unwrap();
            if offer["refused"] == json!("UNKNOWN_BINDING") {
                passes.recv().unwrap();
                continue;
            }
            let proof = mac(key, "peer", "surface", &offer, &nonce);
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

    fn registered_as(
        chat: &Chat,
        (surface, key): (&str, [u8; 32]),
        cursor: Option<&Value>,
    ) -> (Client, Value) {
        let (io, binding) = surface_as(chat, surface, key);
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

    pub(crate) fn registered(chat: &Chat, cursor: Option<&Value>) -> (Client, Value) {
        registered_as(chat, (CHAT, UI_KEY), cursor)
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

    pub(crate) struct Running(Option<Child>, Option<UnixStream>);

    impl Running {
        pub(crate) fn stop(mut self, chat: &Chat) {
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

    pub(crate) fn started(tag: &str, install: fn(&World, &Value)) -> (Chat, Running) {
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
            item("user:u:u-2:0", (2, 3), "user", "hello"),
            item("assistant:m:msg-1:1", (1, 5), "assistant", "Hi there!"),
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

    #[test]
    fn conversation_history_scopes_streams_per_surface_and_verifies_partial_reconnect() {
        let chat = Chat::with("conv-hist-two", install_two_surfaces, |t| vec![t]);
        write_key(&chat.keys.host, "surface", CHAT2, UI_KEY2);
        let host = chat.spawn(&["host"], Some(&chat.keys.host));
        let (held, _) = chat.hold.accept().unwrap();
        let host = Running(Some(host), Some(held));
        chat.wait_socket();
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, format!("{}\n", user_row(&cwd, "u-1", "hi"))).unwrap();
        let (mut ui1, s1) = registered_as(&chat, (CHAT, UI_KEY), None);
        let (mut ui2, s2) = registered_as(&chat, (CHAT2, UI_KEY2), None);
        assert_ne!(s1["cursor"]["epoch"], s2["cursor"]["epoch"]);
        ui1.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": s1["cursor"] }),
        );
        ui2.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": s2["cursor"] }),
        );
        append(&path, &format!("{}\n", user_row(&cwd, "u-2", "both")));
        assert_eq!(ui1.recv()["item"]["id"], json!("user:u:u-2:0"));
        assert_eq!(ui2.recv()["item"]["id"], json!("user:u:u-2:0"));
        drop(ui1);
        append(
            &path,
            &format!("{}\n", user_row(&cwd, "u-3", "second-only")),
        );
        assert_eq!(ui2.recv()["item"]["id"], json!("user:u:u-3:0"));
        drop(ui2);
        let big = "y".repeat(280_000);
        let two = format!(
            "{}\n{}\n",
            user_row(&cwd, "u-b1", &big),
            said_at(&cwd, ("a-b1", "msg-b1", 0), &big)
        );
        replace_file(&path, &two);
        let (ui_part, p1) = registered_as(&chat, (CHAT, UI_KEY), None);
        assert_eq!(p1["complete"], json!(false), "{p1}");
        drop(ui_part);
        replace_file(&path, &format!("{}\n", user_row(&cwd, "u-new", "fresh")));
        let (_ui_re, fresh) = registered_as(&chat, (CHAT, UI_KEY), Some(&p1["cursor"]));
        assert_ne!(fresh["cursor"]["epoch"], p1["cursor"]["epoch"]);
        assert_eq!(fresh["complete"], json!(true));
        assert_eq!(fresh["items"][0]["id"], json!("user:u:u-new:0"));
        host.stop(&chat);
    }

    fn replace_file(path: &Path, text: &str) {
        let next = path.with_extension("next");
        fs::write(&next, text).unwrap();
        fs::rename(&next, path).unwrap();
    }

    #[test]
    fn conversation_history_orders_live_upserts_by_revision_and_resumes_between_them() {
        let (chat, host) = started("conv-hist-revorder", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, rows(&cwd)).unwrap();
        let (mut ui, snap) = registered(&chat, None);
        let epoch = snap["cursor"]["epoch"].clone();
        let edit = said_at(&cwd, ("a-2b", "msg-1", 1), "Later edit");
        append(&path, &format!("{}{edit}\n", user_tail(&cwd, "earlier")));
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        let first = ui.recv();
        let second = ui.recv();
        assert_eq!(
            (
                &first["item"]["id"],
                &first["item"]["revision"],
                &first["cursor"]["offset"]
            ),
            (&json!("user:u:u-2:0"), &json!(3), &json!(3))
        );
        assert_eq!(
            (
                &second["item"]["id"],
                &second["item"]["revision"],
                &second["cursor"]["offset"]
            ),
            (&json!("assistant:m:msg-1:1"), &json!(4), &json!(4))
        );
        drop(ui);
        let (_ui2, resumed) = registered(&chat, Some(&first["cursor"]));
        assert_eq!(resumed["cursor"], json!({ "epoch": epoch, "offset": 4 }));
        assert_eq!(
            resumed["items"],
            json!([item(
                "assistant:m:msg-1:1",
                (1, 4),
                "assistant",
                "Later edit"
            )])
        );
        host.stop(&chat);
    }

    #[test]
    fn conversation_history_enforces_encoded_page_limit_at_boundary_and_gaps_oversized_item() {
        let (chat, host) = started("conv-hist-limit", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, format!("{}\n", user_row(&cwd, "u-0", "seed"))).unwrap();
        let (ui0, seed) = registered(&chat, None);
        let base_frame = json!({
            "format": "telar.conversation/1",
            "kind": "snapshot",
            "instance": seed["instance"],
            "surface": seed["surface"],
            "seat": seed["seat"],
            "generation": seed["generation"],
            "requestId": "r-1",
            "cursor": { "epoch": seed["cursor"]["epoch"], "offset": 1 },
            "items": [item("user:u:u-fit:0", (0, 0), "user", "")],
            "complete": true
        })
        .to_string()
        .len();
        drop(ui0);
        let exact = "a".repeat(524_288_usize.checked_sub(base_frame).unwrap());
        let next = path.with_extension("fit");
        fs::write(&next, format!("{}\n", user_row(&cwd, "u-fit", &exact))).unwrap();
        fs::rename(&next, &path).unwrap();
        let (ui_fit, fit) = registered(&chat, None);
        assert_eq!(fit["kind"], json!("snapshot"), "{fit}");
        assert_eq!(fit["complete"], json!(true));
        assert!(fit.to_string().len() <= 524_288);
        drop(ui_fit);
        let too_big = "a".repeat(524_289_usize.checked_sub(base_frame).unwrap());
        let big = path.with_extension("big");
        fs::write(&big, format!("{}\n", user_row(&cwd, "u-fit", &too_big))).unwrap();
        fs::rename(&big, &path).unwrap();
        let (mut ui_big, err) = registered(&chat, None);
        assert_eq!(
            (&err["kind"], &err["code"], &err["requestId"]),
            (
                &json!("error"),
                &json!("CAPABILITY_UNAVAILABLE"),
                &json!("r-1")
            )
        );
        assert_eq!(ui_big.recv(), Value::Null);
        host.stop(&chat);
    }

    #[test]
    fn conversation_history_coalesces_pre_ack_writes_and_bounds_detached_checkpoints() {
        let chat = Chat::with("conv-hist-bound", install_many_surfaces, |t| vec![t]);
        let key = |i: u8| [i.wrapping_add(20); 32];
        for i in 0..33_u8 {
            write_key(
                &chat.keys.host,
                "surface",
                &format!("acme/surface/s{i}/1"),
                key(i),
            );
        }
        let host = chat.spawn(&["host"], Some(&chat.keys.host));
        let (held, _) = chat.hold.accept().unwrap();
        let host = Running(Some(host), Some(held));
        chat.wait_socket();
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, format!("{}\n", user_row(&cwd, "u-0", "seed"))).unwrap();
        let (mut ui0, snap0) = registered_as(&chat, ("acme/surface/s0/1", key(0)), None);
        for n in 1..=6 {
            append(
                &path,
                &format!("{}\n", user_row(&cwd, &format!("u-{n}"), &format!("m{n}"))),
            );
        }
        ui0.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap0["cursor"] }),
        );
        let mut last0 = snap0["cursor"].clone();
        for n in 1..=6 {
            let up = ui0.recv();
            assert_eq!(up["item"]["id"], json!(format!("user:u:u-{n}:0")));
            last0 = up["cursor"].clone();
        }
        drop(ui0);
        let mut last32 = Value::Null;
        for i in 1..=32_u8 {
            let surface = format!("acme/surface/s{i}/1");
            let (ui, snap) = registered_as(&chat, (&surface, key(i)), None);
            last32 = snap["cursor"].clone();
            drop(ui);
        }
        let (_ui0_re, fresh0) = registered_as(&chat, ("acme/surface/s0/1", key(0)), Some(&last0));
        assert_ne!(fresh0["cursor"]["epoch"], last0["epoch"]);
        assert_eq!(fresh0["items"].as_array().unwrap().len(), 7);
        let (_ui32_re, kept32) =
            registered_as(&chat, ("acme/surface/s32/1", key(32)), Some(&last32));
        assert_eq!(kept32["cursor"], last32);
        assert_eq!(kept32["items"], json!([]));
        host.stop(&chat);
    }

    fn begin_operator(chat: &Chat) -> (BufReader<UnixStream>, String) {
        let mut io = BufReader::new(connect(&chat.socket()));
        let nonce = hex(&[7; 32]);
        let hello = json!({ "auth": "telar.conversation-auth/1", "purpose": "operator", "surface": CHAT, "seat": "s-000001", "nonce": nonce });
        send(&mut io, &hello);
        let offer: Value = serde_json::from_str(&recv(&mut io)).unwrap();
        let proof = mac(OPERATOR_KEY, "peer", "operator", &offer, &nonce);
        (io, proof)
    }

    #[test]
    fn conversation_history_rolls_over_checkpoint_window_at_256_and_257_changes() {
        let (chat, host) = started("conv-hist-roll", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(
            &path,
            format!(
                "{}\n{}\n",
                user_row(&cwd, "u-0", "zero"),
                user_row(&cwd, "u-1", "one")
            ),
        )
        .unwrap();
        let (mut ui, snap) = registered(&chat, None);
        let e1 = snap["cursor"]["epoch"].clone();
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        drop(ui);
        let batch = |prefix: &str, count: usize| {
            let lines: Vec<String> = (1..=count)
                .map(|i| user_row(&cwd, &format!("{prefix}-{i}"), &format!("m{i}")))
                .collect();
            format!("{}\n", lines.join("\n"))
        };
        append(&path, &batch("a", 256));
        let (ui2, s2) = registered(&chat, Some(&snap["cursor"]));
        assert_eq!(s2["cursor"], json!({ "epoch": e1, "offset": 258 }), "{s2}");
        assert_eq!(s2["items"].as_array().unwrap().len(), 256);
        assert_eq!(s2["items"][0]["id"], json!("user:u:a-1:0"));
        drop(ui2);
        let (ui3, s3) = registered(&chat, Some(&snap["cursor"]));
        assert_eq!(s3["cursor"], json!({ "epoch": e1, "offset": 258 }));
        assert_eq!(s3["items"].as_array().unwrap().len(), 256);
        drop(ui3);
        append(&path, &format!("{}\n", user_row(&cwd, "a-257", "over")));
        let (ui4, s4) = registered(&chat, Some(&snap["cursor"]));
        let e2 = s4["cursor"]["epoch"].clone();
        assert_ne!(e2, e1, "cursor past floor must roll over to new epoch");
        assert_eq!(s4["items"].as_array().unwrap().len(), 259);
        drop(ui4);
        append(&path, &batch("b", 257));
        let (_ui5, s5) = registered(&chat, Some(&s4["cursor"]));
        assert_ne!(s5["cursor"]["epoch"], e2, "257 appends must roll over");
        assert_eq!(s5["items"].as_array().unwrap().len(), 516);
        host.stop(&chat);
    }

    #[test]
    fn conversation_history_breaks_tied_revisions_by_native_block_order_and_resumes_between_them() {
        let (chat, host) = started("conv-hist-tie", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(
            &path,
            format!("{}\n", said_at(&cwd, ("a-0", "msg-1", 1), "seed 1")),
        )
        .unwrap();
        let (mut ui, snap) = registered(&chat, None);
        let epoch = snap["cursor"]["epoch"].clone();
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        let both = rec(
            &cwd,
            &json!({ "type": "assistant", "uuid": "a-1", "apiBlockIndex": 0, "message": { "id": "msg-1", "role": "assistant", "content": [{ "type": "text", "text": "block 0" }, { "type": "text", "text": "block 1 edit" }] } }),
        );
        append(&path, &format!("{both}\n"));
        let first = ui.recv();
        let second = ui.recv();
        assert_eq!(
            (
                &first["item"]["id"],
                &first["item"]["revision"],
                &first["cursor"]["offset"]
            ),
            (&json!("assistant:m:msg-1:0"), &json!(1), &json!(2))
        );
        assert_eq!(
            (
                &second["item"]["id"],
                &second["item"]["revision"],
                &second["cursor"]["offset"]
            ),
            (&json!("assistant:m:msg-1:1"), &json!(1), &json!(3))
        );
        drop(ui);
        let (_ui2, resumed) = registered(&chat, Some(&first["cursor"]));
        assert_eq!(resumed["cursor"], json!({ "epoch": epoch, "offset": 3 }));
        assert_eq!(
            resumed["items"],
            json!([item(
                "assistant:m:msg-1:1",
                (0, 1),
                "assistant",
                "block 1 edit"
            )])
        );
        host.stop(&chat);
    }

    fn next_upsert(ui: &mut Client) -> Value {
        let mut frame = ui.recv();
        while frame["kind"] == "snapshot" {
            frame = ui.recv();
        }
        frame
    }

    fn assert_upsert(frame: &Value, epoch: &Value, id: &str) {
        assert_eq!(
            (
                &frame["kind"],
                &frame["cursor"]["epoch"],
                &frame["item"]["id"]
            ),
            (&json!("upsert"), epoch, &json!(id)),
            "{frame}"
        );
    }

    #[test]
    fn conversation_history_aborted_focus_preserves_ready_stream_and_pending_append() {
        let (chat, host) = started("conv-hist-abort-focus", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        let big = "z".repeat(280_000);
        let two = format!(
            "{}\n{}\n",
            user_row(&cwd, "u-b1", &big),
            said_at(&cwd, ("a-b1", "msg-b1", 0), &big)
        );
        fs::write(&path, two).unwrap();
        let (mut ui, p1) = registered(&chat, None);
        let p2 = ui.recv();
        assert_eq!(
            (&p1["complete"], &p2["complete"]),
            (&json!(false), &json!(true))
        );
        let e1 = p2["cursor"]["epoch"].clone();
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": p2["cursor"] }),
        );
        let (mut op, proof) = begin_operator(&chat);
        append(
            &path,
            &format!("{}\n", user_row(&cwd, "u-tail", "must arrive")),
        );
        send(&mut op, &json!({ "proof": proof }));
        assert_eq!(recv(&mut op).trim(), r#"{"accepted":true}"#);
        let mut lead = ui.recv();
        let seen_tail = lead["kind"] == "upsert" && lead["item"]["id"] == "user:u:u-tail:0";
        if seen_tail {
            assert_eq!(lead["cursor"]["epoch"], e1);
            lead = ui.recv();
        }
        let fp1 = ui.recv();
        let fp2 = ui.recv();
        assert_eq!(
            (&lead["kind"], &fp1["complete"], &fp2["complete"]),
            (&json!("focus"), &json!(false), &json!(true))
        );
        drop(op);
        if !seen_tail {
            assert_upsert(&next_upsert(&mut ui), &e1, "user:u:u-tail:0");
        }
        append(
            &path,
            &format!("{}\n", user_row(&cwd, "u-after", "also e1")),
        );
        assert_upsert(&next_upsert(&mut ui), &e1, "user:u:u-after:0");
        host.stop(&chat);
    }

    #[test]
    fn conversation_history_revoked_operator_focus_ack_keeps_registration_epoch() {
        let (chat, host) = started("conv-hist-rev-focus", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, format!("{}\n", user_row(&cwd, "u-1", "seed"))).unwrap();
        let (mut ui, snap) = registered(&chat, None);
        let e1 = snap["cursor"]["epoch"].clone();
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        let (mut op, proof) = begin_operator(&chat);
        send(&mut op, &json!({ "proof": proof }));
        assert_eq!(recv(&mut op).trim(), r#"{"accepted":true}"#);
        let lead = ui.recv();
        let fp = ui.recv();
        assert_eq!(
            (&lead["kind"], &fp["complete"]),
            (&json!("focus"), &json!(true))
        );
        assert_ne!(fp["cursor"]["epoch"], e1);
        write_key(&chat.keys.host, "operator", "", [13_u8; 32]);
        ui.send(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": fp["cursor"] }),
        );
        let res: Value = serde_json::from_str(&recv(&mut op)).unwrap();
        assert_eq!(res["result"], json!("REVOKED"), "{res}");
        let refused = ui.recv();
        assert_eq!(
            (&refused["kind"], &refused["code"], &refused["requestId"]),
            (&json!("error"), &json!("REFUSED"), &lead["requestId"])
        );
        append(&path, &format!("{}\n", user_row(&cwd, "u-2", "under e1")));
        assert_upsert(&next_upsert(&mut ui), &e1, "user:u:u-2:0");
        host.stop(&chat);
    }
}
