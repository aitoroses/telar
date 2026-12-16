#[cfg(test)]
mod tests {
    use super::super::conversation_auth::{Binding, Credentials, Purpose, Transcript};
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_delivery::WriteBlock;
    use super::super::conversation_endpoint::{
        ConversationEndpoint, Page, Paged, SnapshotSource, Upserts,
    };
    use super::super::conversation_host::{Authority, ConversationDriver, ConversationService};
    use super::super::conversation_lifecycle::{DeliverySeamPoint, SeamKind, StreamOwner};
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet, VecDeque};
    use std::fs;
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU8, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_core::world::{Clock, ManualClock, TimestampMs};
    use telar_scratch::{scratch, socket_dir};

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const UI_KEY: [u8; 32] = [7; 32];
    const OP_KEY: [u8; 32] = [9; 32];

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

    fn setup_creds(root: &Path) -> PathBuf {
        let creds = root.join("creds");
        write_key(&creds, "surface", CHAT, UI_KEY);
        write_key(&creds, "operator", "", OP_KEY);
        creds
    }

    fn auth_seats(seats: &[(&str, &str)]) -> Authority {
        Authority {
            instance: String::from("acme"),
            surfaces: BTreeSet::from([String::from(CHAT)]),
            seats: seats
                .iter()
                .map(|(s, g)| ((*s).to_owned(), (*g).to_owned()))
                .collect(),
            activity: BTreeMap::new(),
        }
    }

    struct RawSock {
        io: UnixStream,
        raw: Vec<u8>,
        parsed_pos: usize,
        binding: Value,
    }

    impl RawSock {
        fn connect(path: &Path) -> Self {
            let io = UnixStream::connect(path).unwrap();
            io.set_nonblocking(true).unwrap();
            Self {
                io,
                raw: Vec::new(),
                parsed_pos: 0,
                binding: Value::Null,
            }
        }

        fn send(&mut self, line: &str) {
            self.io.set_nonblocking(false).unwrap();
            self.io.write_all(format!("{line}\n").as_bytes()).unwrap();
            self.io.set_nonblocking(true).unwrap();
        }

        fn pull(&mut self) -> bool {
            let mut chunk = vec![0_u8; 65_536];
            loop {
                match self.io.read(&mut chunk) {
                    Ok(0) => return false,
                    Ok(n) => self.raw.extend_from_slice(&chunk[..n]),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return true,
                    Err(_) => return false,
                }
            }
        }

        fn next_frame(&mut self) -> (bool, Option<Value>) {
            let open = self.pull();
            let Some(rel) = self.raw[self.parsed_pos..].iter().position(|b| *b == b'\n') else {
                return (open, None);
            };
            let end = self.parsed_pos.saturating_add(rel).saturating_add(1);
            let slice = &self.raw[self.parsed_pos..end];
            let frame = serde_json::from_slice(slice).unwrap();
            self.parsed_pos = end;
            (open, Some(frame))
        }

        fn drain_frames(&mut self) -> (bool, Vec<Value>) {
            let open = self.pull();
            let mut out = Vec::new();
            while let Some(rel) = self.raw[self.parsed_pos..].iter().position(|b| *b == b'\n') {
                let end = self.parsed_pos.saturating_add(rel).saturating_add(1);
                let slice = &self.raw[self.parsed_pos..end];
                out.push(serde_json::from_slice(slice).unwrap());
                self.parsed_pos = end;
            }
            (open, out)
        }

        fn frame(&self, kind: &str, body: &Value) -> String {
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

    fn handshake_ep(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        sock: &mut RawSock,
        (purpose, seat): (&str, &str),
        creds: &Path,
    ) {
        let nonce = write_hex(&[17_u8; 32]);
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
        let offer = sock.drain_frames().1.into_iter().next().unwrap();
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
        let (_, frames) = sock.drain_frames();
        assert_eq!(frames.first(), Some(&json!({ "accepted": true })));
    }

    fn handshake_svc(sock: &mut RawSock, (purpose, seat): (&str, &str), creds: &Path) {
        let nonce = write_hex(&[19_u8; 32]);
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
        let offer = wait_one_frame(sock);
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
        let acc = wait_one_frame(sock);
        assert_eq!(acc, json!({ "accepted": true }));
    }

    fn wait_one_frame(sock: &mut RawSock) -> Value {
        loop {
            let (open, frame) = sock.next_frame();
            if let Some(first) = frame {
                return first;
            }
            assert!(open, "socket closed while waiting for frame");
            thread::yield_now();
        }
    }

    fn drain_to_eof_svc(sock: &mut RawSock) -> Vec<u8> {
        loop {
            if !sock.pull() {
                return sock.raw.clone();
            }
            thread::yield_now();
        }
    }

    fn drain_to_eof_ep(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        sock: &mut RawSock,
    ) -> Vec<u8> {
        for _ in 0..64 {
            let _ = ep.turn_clock(clock);
            if !sock.pull() {
                return sock.raw.clone();
            }
        }
        panic!("peer did not reach EOF");
    }

    type PrepareHook =
        Arc<dyn Fn() -> super::super::conversation_endpoint::WitnessStatus + Send + Sync>;

    #[derive(Default)]
    struct ScriptState {
        upserts: VecDeque<(Value, Value)>,
        committed: usize,
        aborted: usize,
        releases: usize,
        prepare_hook: Option<PrepareHook>,
    }

    struct ScriptSource(Arc<Mutex<ScriptState>>);

    impl SnapshotSource for ScriptSource {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-reg", "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "seed" }),
                ],
                complete: true,
                encoded_line: None,
                lease: None,
            })
        }

        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str, _: &mut TurnBudget) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-foc", "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "focused" }),
                ],
                complete: true,
                encoded_line: None,
                lease: None,
            })
        }

        fn prepare_focus_commit(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: &str,
            _: &mut TurnBudget,
        ) -> super::super::conversation_endpoint::WitnessStatus {
            let hook = self.0.lock().unwrap().prepare_hook.clone();
            hook.map_or(
                super::super::conversation_endpoint::WitnessStatus::Valid,
                |h| h(),
            )
        }

        fn commit_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> bool {
            let mut s = self.0.lock().unwrap();
            s.committed = s.committed.saturating_add(1);
            true
        }

        fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {
            let mut s = self.0.lock().unwrap();
            s.aborted = s.aborted.saturating_add(1);
        }

        fn changes(&mut self, _: &Binding, _: StreamOwner, _: &mut TurnBudget) -> Option<Upserts> {
            let mut s = self.0.lock().unwrap();
            Some(s.upserts.drain(..).map(|(c, v)| (c, v.into())).collect())
        }

        fn release(&mut self, _: &Binding, _: StreamOwner) {
            let mut s = self.0.lock().unwrap();
            s.releases = s.releases.saturating_add(1);
        }
    }

    struct SharedManualClock(Arc<Mutex<i64>>);

    impl Clock for SharedManualClock {
        fn now_utc_ms(&self) -> TimestampMs {
            TimestampMs::new(*self.0.lock().unwrap())
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum InvalidationKind {
        SameNameReset,
        Withdraw,
    }

    struct GatedService {
        _root: telar_scratch::Scratch,
        sock_dir: telar_scratch::Scratch,
        creds: PathBuf,
        st: Arc<Mutex<ScriptState>>,
        svc: Arc<ConversationService>,
        ui: RawSock,
        bytes_before: usize,
        entered_rx: mpsc::Receiver<()>,
        release_tx: mpsc::Sender<()>,
        release2_tx: mpsc::Sender<()>,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum GateMode {
        AfterPreflightOnce,
        LockedThenSecondPreflight,
    }

    fn connect_registered_ui(sock_path: &Path, creds: &Path) -> (RawSock, usize) {
        let mut ui = RawSock::connect(sock_path);
        handshake_svc(&mut ui, ("surface", SEAT1), creds);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let snap = loop {
            let f = wait_one_frame(&mut ui);
            if f["kind"] == json!("snapshot") {
                break f;
            }
        };
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        loop {
            let f = wait_one_frame(&mut ui);
            if f["kind"] == json!("activity") {
                break;
            }
        }
        let bytes_before = ui.raw.len();
        (ui, bytes_before)
    }

    fn make_gate_hook(
        mode: GateMode,
        entered_tx: mpsc::Sender<()>,
        rx1: Arc<Mutex<mpsc::Receiver<()>>>,
        rx2: Arc<Mutex<mpsc::Receiver<()>>>,
    ) -> super::super::conversation_lifecycle::DeliverySeamHook {
        let stage = Arc::new(AtomicU8::new(0));
        Arc::new(move |point, kind, sent| {
            if kind != SeamKind::Focus || sent != 0 {
                return;
            }
            let wait_first = (mode == GateMode::AfterPreflightOnce
                && point == DeliverySeamPoint::AfterPreflight)
                || (mode == GateMode::LockedThenSecondPreflight
                    && point == DeliverySeamPoint::AfterLockedValidation);
            if wait_first
                && stage
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let _sent = entered_tx.send(());
                let _recvd = rx1.lock().unwrap().recv();
            } else if mode == GateMode::LockedThenSecondPreflight
                && point == DeliverySeamPoint::AfterPreflight
                && stage
                    .compare_exchange(1, 2, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let _recvd = rx2.lock().unwrap().recv();
            }
        })
    }

    fn setup_gated_service(tag: &str, mode: GateMode) -> GatedService {
        let root = scratch(tag).unwrap();
        let sock_dir = socket_dir(tag).unwrap();
        let creds = setup_creds(&root);
        let st = Arc::new(Mutex::new(ScriptState::default()));
        let auth = auth_seats(&[(SEAT1, "gen-1")]);
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth.clone(),
            Box::new(ScriptSource(Arc::clone(&st))),
        )
        .unwrap();
        let sock_path = ep.socket().to_path_buf();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let (release2_tx, release2_rx) = mpsc::channel();
        let hook = make_gate_hook(
            mode,
            entered_tx,
            Arc::new(Mutex::new(release_rx)),
            Arc::new(Mutex::new(release2_rx)),
        );
        ep.set_delivery_seam(Some(hook));
        let clock = Box::new(SharedManualClock(Arc::new(Mutex::new(1_000))));
        let svc = Arc::new(ConversationService::start(Box::new(ep), clock).unwrap());
        svc.offer(auth);
        let (ui, bytes_before) = connect_registered_ui(&sock_path, &creds);
        GatedService {
            _root: root,
            sock_dir,
            creds,
            st,
            svc,
            ui,
            bytes_before,
            entered_rx,
            release_tx,
            release2_tx,
        }
    }

    fn run_reset_before_first_write_case(tag: &str, mode: InvalidationKind) {
        let mut g = setup_gated_service(tag, GateMode::AfterPreflightOnce);
        let mut op = RawSock::connect(&g.sock_dir.join("conversation/host.sock"));
        handshake_svc(&mut op, ("operator", SEAT1), &g.creds);
        g.entered_rx.recv().unwrap();
        match mode {
            InvalidationKind::SameNameReset => {
                g.svc.reset();
                g.svc.offer(auth_seats(&[(SEAT1, "gen-1")]));
            }
            InvalidationKind::Withdraw => g.svc.offer(auth_seats(&[])),
        }
        g.release_tx.send(()).unwrap();

        let op_reply = wait_one_frame(&mut op);
        assert_eq!(op_reply, json!({ "result": "REVOKED" }));
        let client_raw = drain_to_eof_svc(&mut g.ui);
        assert_eq!(
            client_raw.len(),
            g.bytes_before,
            "zero bytes of unstarted focus frame may be sent after preflight invalidation"
        );
        let guard = g.st.lock().unwrap();
        assert_eq!(guard.committed, 0);
        assert_eq!(guard.aborted, 1);
        drop(guard);
        drop(g.svc);
    }

    #[test]
    fn proof_delivery_reset_before_first_write_same_name_and_withdraw() {
        run_reset_before_first_write_case("prf-rst-same", InvalidationKind::SameNameReset);
        run_reset_before_first_write_case("prf-rst-wd", InvalidationKind::Withdraw);
    }

    #[test]
    fn proof_delivery_reset_before_first_write_reverse_locked_write_wins() {
        let mut g = setup_gated_service("prf-rst-rev", GateMode::LockedThenSecondPreflight);
        let mut op = RawSock::connect(&g.sock_dir.join("conversation/host.sock"));
        handshake_svc(&mut op, ("operator", SEAT1), &g.creds);
        g.entered_rx.recv().unwrap();

        let svc_c = Arc::clone(&g.svc);
        let (reset_done_tx, reset_done_rx) = mpsc::channel();
        let contender = thread::spawn(move || {
            svc_c.reset();
            let _sent = reset_done_tx.send(());
        });
        assert!(reset_done_rx.try_recv().is_err());
        g.release_tx.send(()).unwrap();
        contender.join().unwrap();
        reset_done_rx.recv().unwrap();
        let _sent = g.release2_tx.send(());

        let client_raw = drain_to_eof_svc(&mut g.ui);
        assert!(
            client_raw.len() > g.bytes_before,
            "locked write must complete before contending reset takes effect"
        );
        let post = &client_raw[g.bytes_before..];
        let mut lines = post.split(|b| *b == b'\n').filter(|l| !l.is_empty());
        let first_frame: Value = serde_json::from_slice(lines.next().unwrap()).unwrap();
        assert_eq!(first_frame["kind"], json!("focus"));
        assert!(
            lines.next().is_none(),
            "subsequent queued snapshot frame must be forbidden once reset takes effect"
        );
        assert_eq!(g.st.lock().unwrap().committed, 0);
        drop(g.svc);
    }

    #[test]
    fn proof_delivery_reset_before_first_write_after_wouldblock_registration_and_short_write() {
        let root = scratch("prf-rst-wb").unwrap();
        let sock_dir = socket_dir("prf-rst-wb").unwrap();
        let creds = setup_creds(&root);
        let st = Arc::new(Mutex::new(ScriptState::default()));
        let auth = auth_seats(&[(SEAT1, "gen-1")]);
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth.clone(),
            Box::new(ScriptSource(Arc::clone(&st))),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = RawSock::connect(ep.socket());
        handshake_ep(&mut ep, &clock, &mut ui, ("surface", SEAT1), &creds);
        let after_hs = ui.raw.len();

        ep.set_client_write_block(WriteBlock::BlockAlways);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-wb" })));
        let _ = ep.turn_clock(&clock);
        let _ = ui.pull();
        assert_eq!(
            ui.raw.len(),
            after_hs,
            "WouldBlock leaves registration snapshot unstarted at 0 bytes"
        );
        ep.set_authority(auth_seats(&[]));
        let raw = drain_to_eof_ep(&mut ep, &clock, &mut ui);
        assert_eq!(
            raw.len(),
            after_hs,
            "withdrawal after WouldBlock sends zero registration bytes"
        );

        ep.set_authority(auth);
        let mut ui2 = RawSock::connect(ep.socket());
        handshake_ep(&mut ep, &clock, &mut ui2, ("surface", SEAT1), &creds);
        let hs2 = ui2.raw.len();
        ep.set_client_write_cap(Some(24));
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-short" })));
        let _ = ep.turn_clock(&clock);
        let _ = ui2.pull();
        let written_now = usize::try_from(ep.client_written_bytes().unwrap()).unwrap();
        assert!(written_now > hs2);
        ep.set_authority(auth_seats(&[]));
        let raw2 = drain_to_eof_ep(&mut ep, &clock, &mut ui2);
        assert_eq!(
            raw2.len(),
            written_now,
            "stale partial cuts at exact sent prefix without suffix or error"
        );
    }

    fn encode_expected_upsert(binding: &Value, offset: u64, payload: &str) -> Vec<u8> {
        let mut f = json!({
            "format": "telar.conversation/1",
            "kind": "upsert",
            "cursor": { "epoch": "e-reg", "offset": offset },
            "item": {
                "id": format!("i-{offset}"),
                "order": offset,
                "revision": offset,
                "role": "assistant",
                "text": payload
            }
        });
        for (k, v) in binding.as_object().unwrap() {
            f[k] = v.clone();
        }
        format!("{f}\n").into_bytes()
    }

    struct ExactPrefixCtx {
        _root: telar_scratch::Scratch,
        _sock_dir: telar_scratch::Scratch,
        creds: PathBuf,
        ep: ConversationEndpoint,
        st: Arc<Mutex<ScriptState>>,
        clock: ManualClock,
        ui: RawSock,
        base_prefix: Vec<u8>,
    }

    fn setup_exact_prefix_ep(tag: &str) -> ExactPrefixCtx {
        let root = scratch(tag).unwrap();
        let sock_dir = socket_dir(tag).unwrap();
        let creds = setup_creds(&root);
        let st = Arc::new(Mutex::new(ScriptState::default()));
        let auth = auth_seats(&[(SEAT1, "gen-1")]);
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth,
            Box::new(ScriptSource(Arc::clone(&st))),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = RawSock::connect(ep.socket());
        handshake_ep(&mut ep, &clock, &mut ui, ("surface", SEAT1), &creds);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = ep.turn_clock(&clock);
        let snap = ui
            .drain_frames()
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(&clock);
        let _ = ui.pull();
        let base_prefix = ui.raw.clone();
        ExactPrefixCtx {
            _root: root,
            _sock_dir: sock_dir,
            creds,
            ep,
            st,
            clock,
            ui,
            base_prefix,
        }
    }

    fn append_clean_close_error(ui: &RawSock, mode: &str, expected: &mut Vec<u8>) {
        if mode == "malformed" {
            let err = ui.frame("error", &json!({ "code": "INVALID_FRAME" }));
            expected.extend_from_slice(format!("{err}\n").as_bytes());
        } else if mode == "gap" {
            let err = ui.frame(
                "error",
                &json!({ "code": "CAPABILITY_UNAVAILABLE", "requestId": "r-1" }),
            );
            expected.extend_from_slice(format!("{err}\n").as_bytes());
        }
    }

    fn verify_exact_prefix_mode(tag: &str, mode: &str, cap: Option<usize>) {
        let mut ctx = setup_exact_prefix_ep(tag);
        let mut expected_stream = ctx.base_prefix;
        let payload = "x".repeat(16_384);
        for off in 2_u64..8 {
            ctx.st.lock().unwrap().upserts.push_back((
                json!({ "epoch": "e-reg", "offset": off }),
                json!({ "id": format!("i-{off}"), "order": off, "revision": off, "role": "assistant", "text": payload }),
            ));
            expected_stream.extend_from_slice(&encode_expected_upsert(
                &ctx.ui.binding,
                off,
                &payload,
            ));
        }
        if let Some(c) = cap {
            ctx.ep.set_client_write_cap(Some(c));
            let _ = ctx.ep.turn_clock(&ctx.clock);
            let _ = ctx.ui.pull();
        }
        let sent_at_invalidation = usize::try_from(ctx.ep.client_written_bytes().unwrap()).unwrap();
        let clean_boundary = cap.is_none();
        if !clean_boundary {
            assert!(sent_at_invalidation > 0);
            assert_ne!(
                expected_stream[sent_at_invalidation.saturating_sub(1)],
                b'\n',
                "capped write must pause strictly mid-frame"
            );
        }
        match mode {
            "revoke" => ctx.ep.set_authority(auth_seats(&[])),
            "malformed" => {
                ctx.ui.send("{not-json");
                let _ = ctx.ep.turn_clock(&ctx.clock);
            }
            "gap" => ctx.ep.authority_gap(),
            _ => panic!("unknown mode"),
        }
        let actual = drain_to_eof_ep(&mut ctx.ep, &ctx.clock, &mut ctx.ui);
        let mut expected = expected_stream[..sent_at_invalidation].to_vec();
        if clean_boundary {
            append_clean_close_error(&ctx.ui, mode, &mut expected);
        }
        assert_eq!(actual, expected, "exact raw prefix mismatch for {mode}");
    }

    #[test]
    fn proof_closing_exact_prefix_revoke_malformed_gap_and_short_writes() {
        verify_exact_prefix_mode("prf-cls-rev-part", "revoke", Some(512));
        verify_exact_prefix_mode("prf-cls-mal-part", "malformed", Some(512));
        verify_exact_prefix_mode("prf-cls-gap-part", "gap", Some(512));
        verify_exact_prefix_mode("prf-cls-rev-clean", "revoke", None);
        verify_exact_prefix_mode("prf-cls-mal-clean", "malformed", None);
        verify_exact_prefix_mode("prf-cls-gap-clean", "gap", None);
    }

    fn encode_expected_focus_frame(binding_val: &Value) -> Vec<u8> {
        let binding: Binding = serde_json::from_value(binding_val.clone()).unwrap();
        let body = json!({ "requestId": "placeholder" });
        let mut dec = super::super::conversation_wire::Decoder::load().unwrap();
        let line = dec.encode(&binding, "focus", &body).unwrap();
        format!("{line}\n").into_bytes()
    }

    fn verify_operator_eof_preserves_unstarted_focus() {
        let mut ctx = setup_exact_prefix_ep("prf-cls-op-zero");
        ctx.ep.set_client_write_block(WriteBlock::BlockAlways);
        let mut op = RawSock::connect(ctx.ep.socket());
        handshake_ep(
            &mut ctx.ep,
            &ctx.clock,
            &mut op,
            ("operator", SEAT1),
            &ctx.creds,
        );
        let _ = ctx.ep.turn_clock(&ctx.clock);
        drop(op);
        ctx.ep.set_client_write_block(WriteBlock::Open);
        let _ = ctx.ep.turn_clock(&ctx.clock);
        let _ = ctx.ui.pull();
        assert_eq!(
            ctx.ui.raw, ctx.base_prefix,
            "operator EOF before first focus write must leave raw buffer equal to base"
        );
        assert_eq!(ctx.st.lock().unwrap().aborted, 1);

        ctx.st.lock().unwrap().upserts.push_back((
            json!({ "epoch": "e-reg", "offset": 2 }),
            json!({ "id": "live-ok", "order": 2, "revision": 2, "role": "assistant", "text": "still-alive" }),
        ));
        let _ = ctx.ep.turn_clock(&ctx.clock);
        let (open, frames) = ctx.ui.drain_frames();
        assert!(
            open,
            "healthy registration must survive unstarted focus abort"
        );
        assert!(
            frames
                .iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!("still-alive"))
        );
    }

    #[test]
    fn proof_closing_exact_prefix_operator_eof_after_short_focus_write() {
        let mut ctx = setup_exact_prefix_ep("prf-cls-op-part");
        let base_len = ctx.base_prefix.len();
        let focus_bytes = encode_expected_focus_frame(&ctx.ui.binding);
        ctx.ep.set_client_write_block(WriteBlock::BlockAlways);
        let mut op = RawSock::connect(ctx.ep.socket());
        handshake_ep(
            &mut ctx.ep,
            &ctx.clock,
            &mut op,
            ("operator", SEAT1),
            &ctx.creds,
        );
        let _ = ctx.ep.turn_clock(&ctx.clock);
        assert_eq!(
            ctx.ep.client_written_bytes().unwrap(),
            u64::try_from(base_len).unwrap()
        );

        let op_slot = Arc::new(Mutex::new(Some(op)));
        let op_in_hook = Arc::clone(&op_slot);
        ctx.ep
            .set_delivery_seam(Some(Arc::new(move |point, kind, sent| {
                if point == DeliverySeamPoint::AfterPreflight
                    && kind == SeamKind::Focus
                    && sent == 24
                {
                    drop(op_in_hook.lock().unwrap().take());
                }
            })));
        ctx.ep.set_client_write_cap(Some(24));
        ctx.ep.set_client_write_block(WriteBlock::Open);
        let _ = ctx.ep.turn_clock(&ctx.clock);
        let actual = drain_to_eof_ep(&mut ctx.ep, &ctx.clock, &mut ctx.ui);
        let mut expected = ctx.base_prefix.clone();
        expected.extend_from_slice(&focus_bytes[..24]);
        assert_eq!(
            actual, expected,
            "operator EOF after 24-byte short focus write must equal exact base + first 24 focus bytes"
        );
        assert_eq!(ctx.st.lock().unwrap().aborted, 1);
        assert_eq!(ctx.st.lock().unwrap().committed, 0);
        verify_operator_eof_preserves_unstarted_focus();
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AckSeamAction {
        ResetBeforeLock,
        CommitAfterOffer,
    }

    struct AckGatedSvc {
        _root: telar_scratch::Scratch,
        _sock_dir: telar_scratch::Scratch,
        creds: PathBuf,
        sock_path: PathBuf,
        st: Arc<Mutex<ScriptState>>,
        svc: Arc<ConversationService>,
        entered_rx: mpsc::Receiver<()>,
        release_tx: mpsc::Sender<()>,
    }

    fn open_ack_gated_service(tag: &str) -> AckGatedSvc {
        let root = scratch(tag).unwrap();
        let sock_dir = socket_dir(tag).unwrap();
        let creds = setup_creds(&root);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let rx = Arc::new(Mutex::new(release_rx));
        let stage = Arc::new(AtomicU8::new(0));
        let st = Arc::new(Mutex::new(ScriptState {
            prepare_hook: Some(Arc::new(move || {
                if stage
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    let _sent = entered_tx.send(());
                    let _recvd = rx.lock().unwrap().recv();
                }
                super::super::conversation_endpoint::WitnessStatus::Valid
            })),
            ..ScriptState::default()
        }));
        let auth = auth_seats(&[(SEAT1, "gen-1")]);
        let ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth.clone(),
            Box::new(ScriptSource(Arc::clone(&st))),
        )
        .unwrap();
        let sock_path = ep.socket().to_path_buf();
        let clock = Box::new(SharedManualClock(Arc::new(Mutex::new(1_000))));
        let svc = Arc::new(ConversationService::start(Box::new(ep), clock).unwrap());
        svc.offer(auth);
        AckGatedSvc {
            _root: root,
            _sock_dir: sock_dir,
            creds,
            sock_path,
            st,
            svc,
            entered_rx,
            release_tx,
        }
    }

    fn run_ack_prepare_seam_case(tag: &str, action: AckSeamAction) {
        let g = open_ack_gated_service(tag);
        let (mut ui, _) = connect_registered_ui(&g.sock_path, &g.creds);
        let mut op = RawSock::connect(&g.sock_path);
        handshake_svc(&mut op, ("operator", SEAT1), &g.creds);
        let foc_snap = loop {
            let f = wait_one_frame(&mut ui);
            if f["kind"] == json!("snapshot") {
                break f;
            }
        };
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": foc_snap["requestId"], "cursor": foc_snap["cursor"] }),
        ));
        g.entered_rx.recv().unwrap();
        g.svc.offer(auth_seats(&[(SEAT1, "gen-1")]));
        if action == AckSeamAction::ResetBeforeLock {
            g.svc.reset();
        }
        g.release_tx.send(()).unwrap();
        let op_reply = wait_one_frame(&mut op);
        if action == AckSeamAction::ResetBeforeLock {
            assert_eq!(op_reply, json!({ "result": "REVOKED" }));
            assert_eq!(g.st.lock().unwrap().committed, 0);
            assert_eq!(g.st.lock().unwrap().aborted, 1);
        } else {
            assert_eq!(op_reply, json!({ "result": "FOCUSED" }));
            assert_eq!(g.st.lock().unwrap().committed, 1);
            assert_eq!(g.st.lock().unwrap().aborted, 0);
        }
        drop(g.svc);
    }

    #[test]
    fn proof_delivery_ack_and_focus_revalidation_outside_lock_and_winning_reset() {
        run_ack_prepare_seam_case("prf-ack-reset", AckSeamAction::ResetBeforeLock);
        run_ack_prepare_seam_case("prf-ack-commit", AckSeamAction::CommitAfterOffer);
    }
}
