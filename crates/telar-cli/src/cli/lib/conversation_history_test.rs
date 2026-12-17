#[cfg(test)]
pub(super) mod tests {
    use super::super::Streams;
    use super::super::args::Format;
    use super::super::config_update::cmd_update;
    use super::super::conversation_auth::{Binding, Credentials, Purpose, Transcript};
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_endpoint::{
        ConversationEndpoint, Paged, SnapshotSource, WitnessStatus,
    };
    use super::super::conversation_history::{NativeHistory, Routes, reinstall, set_test_route};
    use super::super::conversation_host::{Authority, ConversationDriver};
    use super::super::conversation_inbound_frame::RequestId;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::home::InstallationHome;
    use super::super::host::load_host_state;
    use super::super::host_runner_test::unresolved_launch_crash::test_cli_env;
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs::{self, OpenOptions};
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, MutexGuard};
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_powers::process::ExitCode;
    use telar_scratch::{scratch, socket_dir};

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const UI_KEY: [u8; 32] = [7; 32];
    const OP_KEY: [u8; 32] = [9; 32];

    const INST: &str = concat!(
        "import { answer, contract, defineClass, defineInstallation, defineSurface, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { acpRuntime, terminalSurface } from \"telar/std\";\n",
        "const reviewer = role(\"reviewer\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [reviewer] });\n",
        "const empty = contract(\"empty\", {});\n",
        "const review = protocol(\"review\", { data: fields({ title: t.string({ nonEmpty: true }) }), states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [step(\"finish\", { from: \"open\", to: \"done\", needs: [answer(reviewer, empty)] })] });\n",
        "const chat = defineSurface({ id: \"acme/surface/chat/1\", mode: \"conversation\", conversation: 1, cfg: terminalSurface.cfg, inbox: terminalSurface.inbox, attach: () => ({ mode: \"conversation\" }) });\n",
        "export const acme = defineInstallation({ name: \"acme\", runtimes: [acpRuntime], surfaces: [chat], spec: () => installation({ name: \"acme\", roles: [reviewer], classes: [ops], protocols: [review], root: review, roster: { seating: {}, caps: {}, bindings: { reviewer: { by: \"case\" } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn write_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().saturating_mul(2));
        for b in bytes {
            use core::fmt::Write as _;
            write!(&mut out, "{b:02x}").unwrap();
        }
        out
    }

    fn write_key(dir: &Path, purpose: &str, surface: &str, key: [u8; 32]) {
        let scope = if purpose == "operator" { "" } else { surface };
        let name = sha256_bytes_hex(format!("acme\0{purpose}\0{scope}").as_bytes());
        fs::create_dir_all(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join(name);
        fs::write(&path, format!("{}\n", write_hex(&key))).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    }

    pub(in super::super) fn install_acp_routes(root: &Path) -> (Routes, PathBuf) {
        let team = root.join("team");
        fs::create_dir_all(&team).unwrap();
        fs::write(team.join("installation.ts"), INST).unwrap();
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"acme\", pollIntervalMs: 5000, initialCases: [{{ kind: \"open\", protocol: \"review\", data: {{ title: \"Chat\" }} }}], surfaces: {{ \"{CHAT}\": {{}} }}, seating: {{ roles: {{ reviewer: {{ mode: \"turn\", surface: \"{CHAT}\", profile: {{ runtime: \"telar.std/runtime/acp/1\", account: \"acct-test\", cfg: {{ executable: \"/bin/echo\", args: [] }} }} }} }} }} }} as never);\n"
        );
        fs::write(team.join("telar.config.ts"), cfg).unwrap();
        let env = test_cli_env(root);
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams {
            out: &mut out,
            err: &mut err,
            format: Format::Text,
        };
        assert_eq!(
            cmd_update(&team, &env, &mut streams).unwrap(),
            ExitCode::SUCCESS
        );
        let home = InstallationHome::resolve("acme", &env).unwrap();
        home.ensure_created(&team).unwrap();
        let loaded = load_host_state(&team).unwrap();
        let routes = Routes::default();
        reinstall(&routes, &loaded.config, &home);
        let creds = root.join("creds");
        write_key(&creds, "surface", CHAT, UI_KEY);
        write_key(&creds, "operator", "", OP_KEY);
        (routes, creds)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in super::super) enum PullStatus {
        Open,
        Eof,
        Err,
    }

    fn read_sock_eof(io: &mut UnixStream, raw: &mut Vec<u8>, buf: &mut Vec<u8>) -> PullStatus {
        let mut chunk = vec![0_u8; 65_536];
        loop {
            match io.read(&mut chunk) {
                Ok(0) => return PullStatus::Eof,
                Ok(n) => {
                    raw.extend_from_slice(&chunk[..n]);
                    buf.extend_from_slice(&chunk[..n]);
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => return PullStatus::Open,
                Err(_) => return PullStatus::Err,
            }
        }
    }

    pub(in super::super) struct ClientSock {
        io: UnixStream,
        pub(in super::super) buf: Vec<u8>,
        scanned: usize,
        binding: Value,
    }

    impl ClientSock {
        pub(in super::super) const fn drain_turns(base: usize, bytes: usize) -> usize {
            base.saturating_add(bytes.div_ceil(4096))
        }

        pub(in super::super) fn connect(path: &Path) -> Self {
            let io = UnixStream::connect(path).unwrap();
            io.set_nonblocking(true).unwrap();
            Self {
                io,
                buf: Vec::new(),
                scanned: 0,
                binding: Value::Null,
            }
        }

        pub(in super::super) fn send(&mut self, line: &str) {
            self.io.set_nonblocking(false).unwrap();
            self.io.write_all(format!("{line}\n").as_bytes()).unwrap();
            self.io.set_nonblocking(true).unwrap();
        }

        pub(in super::super) fn send_raw_nonblocking(&mut self, bytes: &[u8], off: &mut usize) {
            match self.io.write(bytes) {
                Ok(n) => *off = off.saturating_add(n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) => panic!("socket write error: {e}"),
            }
        }

        pub(in super::super) fn pull(&mut self) -> bool {
            let mut chunk = vec![0_u8; 65_536];
            loop {
                match self.io.read(&mut chunk) {
                    Ok(0) => return false,
                    Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                    Err(_) => return false,
                }
            }
        }

        pub(in super::super) fn pull_eof_checked(&mut self, raw: &mut Vec<u8>) -> PullStatus {
            read_sock_eof(&mut self.io, raw, &mut self.buf)
        }

        pub(in super::super) fn next_line(&mut self) -> Option<Vec<u8>> {
            let suffix = &self.buf[self.scanned..];
            let Some(offset) = suffix.iter().position(|&b| b == b'\n') else {
                self.scanned = self.buf.len();
                return None;
            };
            let at = self.scanned.saturating_add(offset);
            self.scanned = 0;
            Some(self.buf.drain(..=at).collect())
        }

        pub(in super::super) fn drain(&mut self) -> (bool, Vec<Value>) {
            let open = self.pull();
            let mut out = Vec::new();
            while let Some(line) = self.next_line() {
                out.push(serde_json::from_slice(&line).unwrap());
            }
            (open, out)
        }

        pub(in super::super) fn frame(&self, kind: &str, body: &Value) -> String {
            let mut f = json!({ "format": "telar.conversation/1", "kind": kind });
            for (k, v) in self
                .binding
                .as_object()
                .unwrap()
                .iter()
                .chain(body.as_object().unwrap())
            {
                f[k] = v.clone();
            }
            f.to_string()
        }
    }

    pub(in super::super) fn handshake(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        sock: &mut ClientSock,
        (purpose, seat): (&str, &str),
        creds: &Path,
    ) {
        let nonce = write_hex(&[13_u8; 32]);
        sock.send(
            &json!({
                "auth": "telar.conversation-auth/1",
                "purpose": purpose,
                "surface": CHAT,
                "seat": seat,
                "nonce": nonce
            })
            .to_string(),
        );
        let _ = ep.turn_clock(clock);
        let offer = sock.drain().1.into_iter().next().unwrap();
        let binding: Binding = serde_json::from_value(offer["binding"].clone()).unwrap();
        let (p, surface) = if purpose == "operator" {
            (Purpose::Operator, "")
        } else {
            (Purpose::Surface, CHAT)
        };
        let t = Transcript {
            purpose: p,
            binding: &binding,
            epoch: offer["epoch"].as_str().unwrap(),
            nonce: &nonce,
            challenge: offer["challenge"].as_str().unwrap(),
        };
        let key = Credentials::open(creds)
            .unwrap()
            .key("acme", p, surface)
            .unwrap();
        let proof = key.prove("peer", &t).unwrap();
        sock.binding = offer["binding"].clone();
        sock.send(&json!({ "proof": proof }).to_string());
        let _ = ep.turn_clock(clock);
        let (_, frames) = sock.drain();
        assert_eq!(frames.first(), Some(&json!({ "accepted": true })));
    }

    pub(in super::super) fn user_line(session: &str, cwd: &str, uuid: &str, text: &str) -> String {
        json!({
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "user",
            "uuid": uuid,
            "message": { "role": "user", "content": text }
        })
        .to_string()
    }

    fn assistant_line(
        session: &str,
        cwd: &str,
        (uuid, msg_id): (&str, &str),
        text: &str,
    ) -> String {
        json!({
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "assistant",
            "uuid": uuid,
            "apiBlockIndex": 0,
            "message": {
                "id": msg_id,
                "role": "assistant",
                "content": [{ "type": "text", "text": text }]
            }
        })
        .to_string()
    }

    fn hidden_line(session: &str, cwd: &str, idx: usize) -> String {
        json!({
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "progress",
            "uuid": format!("hid-{idx}"),
            "data": { "step": idx, "detail": "internal-progress-event" }
        })
        .to_string()
    }

    fn append_file(path: &Path, text: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.sync_all().unwrap();
    }

    type HeldReleases = Arc<Mutex<Vec<(Binding, StreamOwner)>>>;

    pub(in super::super) struct SharedHistory {
        pub(in super::super) inner: Arc<Mutex<NativeHistory>>,
        pub(in super::super) hold_gen: Option<String>,
        pub(in super::super) held: HeldReleases,
    }

    impl SharedHistory {
        fn h(&self) -> MutexGuard<'_, NativeHistory> {
            self.inner.lock().unwrap()
        }
    }

    impl SnapshotSource for SharedHistory {
        fn page(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: (&str, Option<&Value>),
            budget: &mut TurnBudget,
        ) -> Paged {
            self.h().page(binding, owner, request, budget)
        }
        fn page_req(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: (&RequestId, Option<&Value>),
            budget: &mut TurnBudget,
        ) -> Paged {
            self.h().page_req(binding, owner, request, budget)
        }
        fn focus(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: &str,
            budget: &mut TurnBudget,
        ) -> Paged {
            self.h().focus(binding, owner, request, budget)
        }
        fn next(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            from: &Value,
            budget: &mut TurnBudget,
        ) -> Paged {
            self.h().next(binding, owner, from, budget)
        }
        fn prepare_focus_commit(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: &str,
            budget: &mut TurnBudget,
        ) -> WitnessStatus {
            self.h()
                .prepare_focus_commit(binding, owner, request, budget)
        }
        fn commit_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) -> bool {
            self.h().commit_focus(binding, owner, request)
        }
        fn abort_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) {
            self.h().abort_focus(binding, owner, request);
        }
        fn cleanup_displaced(&mut self) {
            self.h().cleanup_displaced();
        }
        fn revalidate_before_send(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            focus_req: Option<&str>,
            budget: &mut TurnBudget,
        ) -> WitnessStatus {
            self.h()
                .revalidate_before_send(binding, owner, focus_req, budget)
        }
        fn changes(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            budget: &mut TurnBudget,
        ) -> Option<super::super::conversation_endpoint::Upserts> {
            self.h().changes(binding, owner, budget)
        }
        fn has_pending_work(&self, binding: &Binding, owner: StreamOwner) -> bool {
            self.h().has_pending_work(binding, owner)
        }
        fn release(&mut self, binding: &Binding, owner: StreamOwner) {
            if self.hold_gen.as_deref() == Some(binding.generation.as_str()) {
                self.held.lock().unwrap().push((binding.clone(), owner));
                return;
            }
            self.h().release(binding, owner);
        }
        fn release_budgeted(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            budget: &mut TurnBudget,
        ) {
            if self.hold_gen.as_deref() == Some(binding.generation.as_str()) {
                self.held.lock().unwrap().push((binding.clone(), owner));
                return;
            }
            self.h().release_budgeted(binding, owner, budget);
        }
        fn service_cleanup(&mut self, active_owners: &BTreeSet<u64>) -> usize {
            self.h().service_cleanup(active_owners)
        }
        fn prune_authority(&mut self, s: &BTreeSet<String>, seats: &BTreeMap<String, String>) {
            self.h().prune_authority(s, seats);
        }
    }

    pub(in super::super) fn auth_seats(seats: &[(&str, &str)]) -> Authority {
        Authority {
            instance: String::from("acme"),
            surfaces: BTreeSet::from([CHAT.to_owned()]),
            seats: seats
                .iter()
                .map(|(s, g)| ((*s).to_owned(), (*g).to_owned()))
                .collect(),
            activity: BTreeMap::new(),
        }
    }

    fn write_two_page_transcript(path: &Path, session: &str, cwd: &str) {
        let body = "x".repeat(45_000);
        let mut out = String::new();
        for i in 0..16_usize {
            out.push_str(&user_line(session, cwd, &format!("u-{i}"), &body));
            out.push('\n');
        }
        fs::write(path, out).unwrap();
    }

    fn register_and_ack_all_pages(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        sock: &mut ClientSock,
        req: &str,
        cursor: Option<&Value>,
    ) -> (usize, Value) {
        let mut body = json!({ "requestId": req });
        if let Some(c) = cursor {
            body["cursor"] = c.clone();
        }
        sock.send(&sock.frame("register", &body));
        let mut pages = 0_usize;
        let mut last = Value::Null;
        let mut seen = Vec::new();
        for _ in 0..ClientSock::drain_turns(64, 2 * 1_048_576) {
            let _ = ep.turn_clock(clock);
            let batch = sock.drain().1;
            seen.extend(batch.clone());
            let snaps: Vec<Value> = batch
                .into_iter()
                .filter(|f| f["kind"] == json!("snapshot"))
                .collect();
            pages = pages.saturating_add(snaps.len());
            if let Some(done) = snaps.into_iter().find(|f| f["complete"] == json!(true)) {
                last = done["cursor"].clone();
                break;
            }
        }
        assert!(!last.is_null(), "snapshot never completed: {seen:?}");
        sock.send(&sock.frame("ack", &json!({ "requestId": req, "cursor": last })));
        let _ = ep.turn_clock(clock);
        drop(sock.drain());
        (pages, last)
    }

    fn expect_live_upsert_after_release(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui_b: &mut ClientSock,
        file_b: &Path,
        cwd: &str,
    ) {
        append_file(
            file_b,
            &format!(
                "{}\n",
                user_line("sess-b", cwd, "b-live", "after-delayed-release")
            ),
        );
        let mut got = None;
        for _ in 0..8 {
            let _ = ep.turn_clock(clock);
            got = ui_b
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("upsert"));
            if got.is_some() {
                break;
            }
        }
        let upsert =
            got.expect("gen-B never received projected upsert after delayed gen-A release");
        assert_eq!(upsert["item"]["text"], json!("after-delayed-release"));
    }

    fn write_delayed_release_files(tdir: &Path) -> (String, PathBuf, PathBuf) {
        fs::create_dir_all(tdir).unwrap();
        let dir = fs::canonicalize(tdir).unwrap();
        let cwd = dir.display().to_string();
        let (file_a, file_b) = (dir.join("sess-a.jsonl"), dir.join("sess-b.jsonl"));
        fs::write(
            &file_a,
            format!("{}\n", user_line("sess-a", &cwd, "a-0", "init-a")),
        )
        .unwrap();
        write_two_page_transcript(&file_b, "sess-b", &cwd);
        (cwd, file_a, file_b)
    }

    #[test]
    fn lifecycle_trace_native_history_delayed_release_real_ack_and_projected_append() {
        let (root, sock_dir) = (
            scratch("hist-delayed-real").unwrap(),
            socket_dir("hist-delayed-real").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file_a, file_b) = write_delayed_release_files(&root.join("transcripts"));
        set_test_route(
            &routes,
            SEAT1,
            "gen-A",
            "sess-a",
            (&cwd, &cwd, file_a.to_str().unwrap()),
        );

        let hist = Arc::new(Mutex::new(NativeHistory::new(Arc::clone(&routes))));
        let held: HeldReleases = Arc::default();
        let src = Box::new(SharedHistory {
            inner: Arc::clone(&hist),
            hold_gen: Some(String::from("gen-A")),
            held: Arc::clone(&held),
        });
        let auth = auth_seats(&[(SEAT1, "gen-A")]);
        let mut ep = ConversationEndpoint::open(&sock_dir, &creds, auth, src).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));

        let mut ui_a = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui_a, ("surface", SEAT1), &creds);
        assert_eq!(
            register_and_ack_all_pages(&mut ep, &clock, &mut ui_a, "r-a", None).0,
            1
        );

        set_test_route(
            &routes,
            SEAT1,
            "gen-B",
            "sess-b",
            (&cwd, &cwd, file_b.to_str().unwrap()),
        );
        ep.set_authority(auth_seats(&[(SEAT1, "gen-B")]));
        let _ = ep.turn_clock(&clock);
        assert_eq!(held.lock().unwrap().len(), 1);

        let mut ui_b = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui_b, ("surface", SEAT1), &creds);
        for peer in ep.peers.values() {
            peer.io.set_fixture_send_capacity(4096).unwrap();
        }
        assert!(register_and_ack_all_pages(&mut ep, &clock, &mut ui_b, "r-b", None).0 >= 2);

        let (old_binding, old_owner) = held.lock().unwrap().pop().unwrap();
        hist.lock().unwrap().release(&old_binding, old_owner);
        expect_live_upsert_after_release(&mut ep, &clock, &mut ui_b, &file_b, &cwd);
    }

    fn complete_focus_on_seat2(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui2: &mut ClientSock,
        creds: &Path,
    ) {
        let mut op = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut op, ("operator", SEAT2), creds);
        let mut lead = None;
        let mut snap = None;
        for _ in 0..8 {
            let _ = ep.turn_clock(clock);
            let frames = ui2.drain().1;
            lead = lead.or_else(|| frames.iter().find(|f| f["kind"] == json!("focus")).cloned());
            snap = snap.or_else(|| {
                frames
                    .iter()
                    .find(|f| f["kind"] == json!("snapshot"))
                    .cloned()
            });
            if lead.is_some() && snap.is_some() {
                break;
            }
        }
        let (lead, snap) = (lead.unwrap(), snap.unwrap());
        ui2.send(&ui2.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(clock);
        assert_eq!(op.drain().1, vec![json!({ "result": "FOCUSED" })]);
    }

    fn append_hidden_burst(path: &Path, session: &str, cwd: &str, start: usize, extra: &str) {
        let mut burst = String::new();
        for i in 0..1_000_usize {
            burst.push_str(&hidden_line(session, cwd, start.saturating_add(i)));
            burst.push('\n');
        }
        burst.push_str(extra);
        append_file(path, &burst);
    }

    fn verify_live_burst_and_seat2(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        hist: &Arc<Mutex<NativeHistory>>,
        (ui1, ui2): (&mut ClientSock, &mut ClientSock),
        (file1, cwd, creds): (&Path, &str, &Path),
    ) -> Value {
        let (calls_before, bytes_before) = hist.lock().unwrap().proj_stats();
        let extra = format!(
            "{}\n{}\n",
            assistant_line("sess-1", cwd, ("a-1", "msg-a"), "A-v2"),
            user_line("sess-1", cwd, "u-b", "B-live")
        );
        append_hidden_burst(file1, "sess-1", cwd, 0, &extra);

        let _ = ep.turn_clock(clock);
        let (_, early) = ui1.drain();
        assert!(
            early.is_empty(),
            "1000-line burst should span multiple bounded turns"
        );
        complete_focus_on_seat2(ep, clock, ui2, creds);
        assert!(
            ui1.drain().1.is_empty(),
            "seat 2 should complete focus while seat 1 burst is still in progress"
        );

        let mut upserts = Vec::new();
        for _ in 0..64 {
            let _ = ep.turn_clock(clock);
            upserts.extend(
                ui1.drain()
                    .1
                    .into_iter()
                    .filter(|f| f["kind"] == json!("upsert")),
            );
            if upserts.len() >= 2 {
                break;
            }
        }
        assert_eq!(upserts.len(), 2);
        assert_eq!(upserts[0]["item"]["text"], json!("A-v2"));
        assert_eq!(upserts[1]["item"]["text"], json!("B-live"));
        let (calls_after, bytes_after) = hist.lock().unwrap().proj_stats();
        let (d_calls, d_bytes) = (
            calls_after.saturating_sub(calls_before),
            bytes_after.saturating_sub(bytes_before),
        );
        assert!(
            d_calls <= 24,
            "expected bounded chunked calls, got {d_calls}"
        );
        assert!(d_bytes < 1_000_000, "expected linear bytes, got {d_bytes}");
        upserts[1]["cursor"].clone()
    }

    fn assert_proj_delta(
        hist: &Arc<Mutex<NativeHistory>>,
        before: (usize, usize),
        (max_calls, max_bytes): (usize, usize),
    ) {
        let (calls_after, bytes_after) = hist.lock().unwrap().proj_stats();
        let (d_calls, d_bytes) = (
            calls_after.saturating_sub(before.0),
            bytes_after.saturating_sub(before.1),
        );
        assert!(
            d_calls <= max_calls,
            "expected bounded calls, got {d_calls}"
        );
        assert!(d_bytes < max_bytes, "expected linear bytes, got {d_bytes}");
    }

    fn verify_resume_burst_and_seat2(
        (ep, clock): (&mut ConversationEndpoint, &ManualClock),
        hist: &Arc<Mutex<NativeHistory>>,
        ui2: &mut ClientSock,
        (file1, cwd, creds): (&Path, &str, &Path),
        last_cursor: &Value,
    ) {
        let extra = format!("{}\n", user_line("sess-1", cwd, "u-c", "C-resumed"));
        append_hidden_burst(file1, "sess-1", cwd, 1_000, &extra);
        let before = hist.lock().unwrap().proj_stats();

        let mut resumed = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut resumed, ("surface", SEAT1), creds);
        resumed.send(&resumed.frame(
            "register",
            &json!({ "requestId": "r-res", "cursor": last_cursor }),
        ));
        let _ = ep.turn_clock(clock);
        assert!(
            !resumed
                .drain()
                .1
                .iter()
                .any(|f| f["kind"] == json!("snapshot"))
        );
        complete_focus_on_seat2(ep, clock, ui2, creds);
        assert!(
            !resumed
                .drain()
                .1
                .iter()
                .any(|f| f["kind"] == json!("snapshot"))
        );

        let mut snap = None;
        for _ in 0..64 {
            let _ = ep.turn_clock(clock);
            snap = resumed
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            if snap.is_some() {
                break;
            }
        }
        let snap = snap.expect("resumed snapshot never completed");
        assert_eq!(snap["cursor"]["epoch"], last_cursor["epoch"]);
        assert_eq!(snap["items"].as_array().unwrap().len(), 1);
        assert_eq!(snap["items"][0]["text"], json!("C-resumed"));
        assert_proj_delta(hist, before, (48, 2_000_000));
    }

    fn write_large_prefix_pair(tdir: &Path) -> (String, PathBuf, PathBuf) {
        fs::create_dir_all(tdir).unwrap();
        let dir = fs::canonicalize(tdir).unwrap();
        let cwd = dir.display().to_string();
        let (file1, file2) = (dir.join("sess-1.jsonl"), dir.join("sess-2.jsonl"));
        let pad = "p".repeat(60_000);
        let mut prefix = String::new();
        for i in 0..8_usize {
            prefix.push_str(&user_line("sess-1", &cwd, &format!("p-{i}"), &pad));
            prefix.push('\n');
        }
        prefix.push_str(&assistant_line("sess-1", &cwd, ("a-0", "msg-a"), "A-v1"));
        prefix.push('\n');
        fs::write(&file1, prefix).unwrap();
        fs::write(
            &file2,
            format!("{}\n", user_line("sess-2", &cwd, "s2-0", "seat2")),
        )
        .unwrap();
        (cwd, file1, file2)
    }

    fn connect_two_ready_seats(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
    ) -> (ClientSock, ClientSock) {
        let (mut ui1, mut ui2) = (
            ClientSock::connect(ep.socket()),
            ClientSock::connect(ep.socket()),
        );
        handshake(ep, clock, &mut ui1, ("surface", SEAT1), creds);
        handshake(ep, clock, &mut ui2, ("surface", SEAT2), creds);
        drop(register_and_ack_all_pages(ep, clock, &mut ui1, "r-1", None));
        drop(register_and_ack_all_pages(ep, clock, &mut ui2, "r-2", None));
        (ui1, ui2)
    }

    #[test]
    fn lifecycle_trace_native_history_bounded_burst_work_counts_second_seat_and_resume() {
        let (root, sock_dir) = (
            scratch("hist-bounded-burst").unwrap(),
            socket_dir("hist-bounded-burst").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file1, file2) = write_large_prefix_pair(&root.join("transcripts"));
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "sess-1",
            (&cwd, &cwd, file1.to_str().unwrap()),
        );
        set_test_route(
            &routes,
            SEAT2,
            "gen-2",
            "sess-2",
            (&cwd, &cwd, file2.to_str().unwrap()),
        );

        let hist = Arc::new(Mutex::new(NativeHistory::new(Arc::clone(&routes))));
        let src = Box::new(SharedHistory {
            inner: Arc::clone(&hist),
            hold_gen: None,
            held: Arc::default(),
        });
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep = ConversationEndpoint::open(&sock_dir, &creds, auth, src).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let (mut ui1, mut ui2) = connect_two_ready_seats(&mut ep, &clock, &creds);

        let last_cursor = verify_live_burst_and_seat2(
            &mut ep,
            &clock,
            &hist,
            (&mut ui1, &mut ui2),
            (&file1, &cwd, &creds),
        );
        drop(ui1);
        let _ = ep.turn_clock(&clock);
        verify_resume_burst_and_seat2(
            (&mut ep, &clock),
            &hist,
            &mut ui2,
            (&file1, &cwd, &creds),
            &last_cursor,
        );
    }

    fn drain_complete_focus_snapshot(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
    ) -> Value {
        for _ in 0..256 {
            let _ = ep.turn_clock(clock);
            let found = ui
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            if let Some(snap) = found {
                return snap;
            }
        }
        panic!("focus snapshot never completed");
    }

    fn drive_chunked_ack_with_sibling(
        (ep, clock): (&mut ConversationEndpoint, &ManualClock),
        hist: &Arc<Mutex<NativeHistory>>,
        (op, ui2): (&mut ClientSock, &mut ClientSock),
    ) -> (bool, bool) {
        let (mut s2_before_focus, mut op_focused) = (false, false);
        for _ in 0..64 {
            let (before, _) = hist.lock().unwrap().metrics_snapshot();
            let _ = ep.turn_clock(clock);
            let (after, _) = hist.lock().unwrap().metrics_snapshot();
            assert!(
                after.read_bytes.saturating_sub(before.read_bytes) <= 262_144 + 2_048,
                "single turn must not verify whole 479 KB prefix"
            );
            assert!(
                after.hash_bytes.saturating_sub(before.hash_bytes) <= 262_144 + 2_048,
                "single turn must not hash whole 479 KB prefix"
            );
            let s2_hit = ui2
                .drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            let op_hit = op
                .drain()
                .1
                .into_iter()
                .any(|f| f == json!({ "result": "FOCUSED" }));
            if s2_hit && !op_focused {
                s2_before_focus = true;
            }
            if op_hit {
                op_focused = true;
                break;
            }
        }
        (s2_before_focus, op_focused)
    }

    fn write_two_seat_ack_fixture(routes: &Routes, dir: &Path) -> (String, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file1, file2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        let mut big = String::new();
        for i in 0..2_048_usize {
            big.push_str(&user_line("sess-1", &cwd, &format!("u-{i}"), "row-body"));
            big.push('\n');
        }
        fs::write(&file1, big).unwrap();
        fs::write(
            &file2,
            format!("{}\n", user_line("sess-2", &cwd, "u-s2", "s2-ready")),
        )
        .unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "sess-1",
            (&cwd, &cwd, file1.to_str().unwrap()),
        );
        set_test_route(
            routes,
            SEAT2,
            "gen-2",
            "sess-2",
            (&cwd, &cwd, file2.to_str().unwrap()),
        );
        (cwd, file1)
    }

    #[test]
    fn proof_delivery_ack_and_focus_endpoint_chunked_prepare_and_sibling_progress() {
        let (root, sock_dir) = (
            scratch("prf-ep-ack-chunk").unwrap(),
            socket_dir("prf-ep-ack-chunk").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file1) = write_two_seat_ack_fixture(&routes, &root.join("transcripts"));
        let hist = Arc::new(Mutex::new(NativeHistory::new(Arc::clone(&routes))));
        let src = Box::new(SharedHistory {
            inner: Arc::clone(&hist),
            hold_gen: None,
            held: Arc::default(),
        });
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep = ConversationEndpoint::open(&sock_dir, &creds, auth, src).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui1 = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui1, ("surface", SEAT1), &creds);
        drop(register_and_ack_all_pages(
            &mut ep, &clock, &mut ui1, "r-1", None,
        ));
        let mut ui2 = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui2, ("surface", SEAT2), &creds);
        let mut op = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut op, ("operator", SEAT1), &creds);
        let foc = drain_complete_focus_snapshot(&mut ep, &clock, &mut ui1);
        append_file(
            &file1,
            &format!(
                "{}\n",
                user_line("sess-1", &cwd, "u-pre-ack", "pre-ack-item")
            ),
        );
        ui1.send(&ui1.frame(
            "ack",
            &json!({ "requestId": foc["requestId"], "cursor": foc["cursor"] }),
        ));
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-s2" })));
        let (s2_before_focus, op_focused) =
            drive_chunked_ack_with_sibling((&mut ep, &clock), &hist, (&mut op, &mut ui2));
        assert!(op_focused && s2_before_focus);
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (2, 2));
        assert!((0..80).any(|_| {
            let _ = ep.turn_clock(&clock);
            ui1.drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!("pre-ack-item"))
        }));
    }
}
