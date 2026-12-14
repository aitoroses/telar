#[cfg(test)]
mod tests {
    use crate::attach::tests::hold_file_path;
    use crate::attach_conversation::tests::{CHAT, install_chat, methods};
    use crate::conversation_kit::{UI_KEY, hex, mac, recv, send};
    use crate::conversation_lifecycle::host::term;
    use crate::conversation_progress::tests::{Chat, connect};
    use crate::host_runners::tests::World;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::BufReader;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::process::Child;

    const SESSION: &str = "sess-chat-1";

    fn install_claude(w: &World, cfg: &Value) {
        let mut cfg = cfg.clone();
        cfg["env"] = json!({ "CLAUDE_CONFIG_DIR": w.dir.join("claude").display().to_string() });
        cfg["transcriptLayout"] = json!("claude-project");
        install_chat(w, &cfg);
    }

    fn physical_work(chat: &Chat) -> String {
        let work = chat.w.xdg[2].join("telar/acme/seat-roots/s-000001/work");
        fs::canonicalize(work).unwrap().display().to_string()
    }

    fn transcript(chat: &Chat, cwd: &str) -> PathBuf {
        let dir: String = cwd
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let path = chat.w.dir.join("claude/projects").join(dir);
        fs::create_dir_all(&path).unwrap();
        path.join(format!("{SESSION}.jsonl"))
    }

    fn rows(cwd: &str) -> String {
        let at = "2026-12-14T10:00:00.000Z";
        let head = json!({ "sessionId": SESSION, "cwd": cwd, "timestamp": at });
        let rec = |extra: Value| {
            let mut r = head.clone();
            r.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            r.to_string()
        };
        let user = rec(
            json!({ "type": "user", "uuid": "u-1", "message": { "role": "user", "content": "hello" } }),
        );
        let think = rec(
            json!({ "type": "assistant", "uuid": "a-1", "apiBlockIndex": 0, "message": { "id": "msg-1", "role": "assistant", "content": [{ "type": "thinking", "thinking": "hidden" }] } }),
        );
        let said = rec(
            json!({ "type": "assistant", "uuid": "a-2", "apiBlockIndex": 1, "message": { "id": "msg-1", "role": "assistant", "content": [{ "type": "text", "text": "Hi there" }] } }),
        );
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

    fn register(chat: &Chat) -> Value {
        let (mut io, binding) = surface(chat);
        let mut frame =
            json!({ "format": "telar.conversation/1", "kind": "register", "requestId": "r-1" });
        frame
            .as_object_mut()
            .unwrap()
            .extend(binding.as_object().unwrap().clone());
        send(&mut io, &frame);
        serde_json::from_str(&recv(&mut io)).unwrap()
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
