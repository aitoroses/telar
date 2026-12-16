#[cfg(test)]
mod stream_and_focus_traces {
    use crate::conversation_history::tests::{
        append, install_claude, item, physical_work, rec, registered, said_at, started, transcript,
        user_row,
    };
    use crate::conversation_kit::{
        BULK_DRAIN_TURNS, CHAT, Keys, OPERATOR_KEY, SEAT, UI_KEY, Ui, authority, hex, mac,
    };
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex, mpsc};
    use telar_cli::cli::{
        Binding, ConversationDriver, ConversationEndpoint, ConversationService, Page, Paged,
        SnapshotSource, StreamOwner, TurnBudget, Upserts,
    };
    use telar_core::world::{Clock, ManualClock, TimestampMs};
    use telar_scratch::socket_dir;

    const SEAT_TWO: &str = "s-000002";

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Cadence {
        Batched,
        Separate,
    }

    fn two_block_assistant(cwd: &str, uuid: &str, msg_id: &str, a: &str, b: &str) -> String {
        let message = json!({
            "id": msg_id,
            "role": "assistant",
            "content": [
                { "type": "text", "text": a },
                { "type": "text", "text": b }
            ]
        });
        rec(
            cwd,
            &json!({ "type": "assistant", "uuid": uuid, "message": message }),
        )
    }

    fn run_two_block_cadence(tag: &str, cadence: Cadence) -> Vec<(Value, Value)> {
        let (chat, host) = started(tag, install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, format!("{}\n", user_row(&cwd, "u-0", "start"))).unwrap();
        let (mut ui, snap) = registered(&chat, None);
        assert_eq!(
            snap["items"],
            json!([item("user:u:u-0:0", (0, 0), "user", "start")])
        );
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        let rec1 = format!("{}\n", two_block_assistant(&cwd, "a-1", "msg-2", "A1", "B"));
        let rec2 = format!("{}\n", said_at(&cwd, ("a-2", "msg-2", 0), "A2"));
        let rec3 = format!("{}\n", user_row(&cwd, "u-stop", "stop"));

        let mut got = Vec::new();
        match cadence {
            Cadence::Batched => {
                append(&path, &format!("{rec1}{rec2}{rec3}"));
                for _ in 0..4 {
                    let u = ui.recv();
                    assert_eq!(u["kind"], json!("upsert"));
                    got.push((u["cursor"]["offset"].clone(), u["item"].clone()));
                }
            }
            Cadence::Separate => {
                append(&path, &rec1);
                for _ in 0..2 {
                    let u = ui.recv();
                    assert_eq!(u["kind"], json!("upsert"));
                    got.push((u["cursor"]["offset"].clone(), u["item"].clone()));
                }
                for next in [&rec2, &rec3] {
                    append(&path, next);
                    let u = ui.recv();
                    assert_eq!(u["kind"], json!("upsert"));
                    got.push((u["cursor"]["offset"].clone(), u["item"].clone()));
                }
            }
        }
        host.stop(&chat);
        got
    }

    fn verify_burst_cadence(tag: &str, count: usize, payload_len: usize) {
        let (chat, host) = started(tag, install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, format!("{}\n", user_row(&cwd, "u-init", "init"))).unwrap();
        let (mut ui, snap) = registered(&chat, None);
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );

        let payload = "q".repeat(payload_len);
        let mut burst = String::new();
        for i in 0..count {
            burst.push_str(&user_row(&cwd, &format!("big-{i}"), &payload));
            burst.push('\n');
        }
        append(&path, &burst);

        let count_u64 = u64::try_from(count).unwrap();
        for i in 0..count_u64 {
            let u = ui.recv();
            assert_eq!(u["kind"], json!("upsert"), "failed at item {i}: {u}");
            assert_eq!(u["cursor"]["offset"], json!(i.saturating_add(2)));
            assert_eq!(u["item"]["id"], json!(format!("user:u:big-{i}:0")));
            assert_eq!(u["item"]["text"].as_str().map(str::len), Some(payload_len));
        }
        append(&path, &format!("{}\n", user_row(&cwd, "u-after", "alive")));
        let tail = ui.recv();
        assert_eq!(tail["kind"], json!("upsert"));
        assert_eq!(tail["cursor"]["offset"], json!(count_u64.saturating_add(2)));
        assert_eq!(tail["item"]["text"], json!("alive"));
        host.stop(&chat);
    }

    #[test]
    fn lifecycle_trace_two_block_revisions_batched_and_separate() {
        let batched = run_two_block_cadence("two-blk-batched", Cadence::Batched);
        let separate = run_two_block_cadence("two-blk-separate", Cadence::Separate);
        let expected = vec![
            (
                json!(2),
                item("assistant:m:msg-2:0", (1, 1), "assistant", "A1"),
            ),
            (
                json!(3),
                item("assistant:m:msg-2:1", (2, 1), "assistant", "B"),
            ),
            (
                json!(4),
                item("assistant:m:msg-2:0", (1, 2), "assistant", "A2"),
            ),
            (json!(5), item("user:u:u-stop:0", (3, 3), "user", "stop")),
        ];
        assert_eq!(batched, expected);
        assert_eq!(separate, expected);
    }

    #[test]
    fn lifecycle_trace_cadence_eighty_items_and_tail() {
        verify_burst_cadence("burst-80-cadence", 80, 1_024);
    }

    #[test]
    fn lifecycle_trace_sustained_four_mib_volume_draining_client() {
        verify_burst_cadence("burst-4mib-vol", 16, 300_000);
    }

    fn drain_now(peer: &mut Ui) -> (bool, Vec<Value>) {
        let (open, _) = peer.peek();
        let mut out = Vec::new();
        while let Some(f) = peer.take_any_buffered() {
            out.push(f);
        }
        (open, out)
    }

    fn recv_live(peer: &mut Ui) -> Value {
        loop {
            let (open, _) = peer.peek();
            if let Some(frame) = peer.take_any_buffered() {
                return frame;
            }
            assert!(open, "peer closed before frame");
        }
    }

    fn recv_non_activity_live(peer: &mut Ui) -> Value {
        loop {
            let frame = recv_live(peer);
            if frame["kind"] != json!("activity") {
                return frame;
            }
        }
    }

    fn stage_hello(
        ep: &mut ConversationEndpoint,
        clock: &dyn Clock,
        peer: &mut Ui,
        (purpose, seat): (&str, &str),
        key: [u8; 32],
    ) -> String {
        let nonce = hex(&[29_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": purpose,
            "surface": CHAT,
            "seat": seat,
            "nonce": nonce
        });
        peer.send(&hello.to_string());
        let _ = ep.turn_clock(clock);
        let offer = drain_now(peer).1.into_iter().next().unwrap();
        let proof = mac(key, "peer", purpose, &offer, &nonce);
        peer.binding = offer["binding"].clone();
        json!({ "proof": proof }).to_string()
    }

    fn finish_proof(ep: &mut ConversationEndpoint, clock: &dyn Clock, peer: &mut Ui, proof: &str) {
        peer.send(proof);
        let _ = ep.turn_clock(clock);
        let (_, frames) = drain_now(peer);
        assert_eq!(frames.first(), Some(&json!({ "accepted": true })));
    }

    #[derive(Default)]
    struct FocusOrderState {
        pending_upserts: VecDeque<(Value, Value)>,
        staged: Option<String>,
        committed: usize,
        aborted: usize,
    }

    struct FocusOrderSource(Arc<Mutex<FocusOrderState>>);

    impl SnapshotSource for FocusOrderSource {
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
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "init" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }

        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str, _: &mut TurnBudget) -> Paged {
            self.0.lock().unwrap().staged = Some(String::from("e-focus"));
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-focus", "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "foc" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }

        fn commit_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> bool {
            let mut s = self.0.lock().unwrap();
            let ok = s.staged.take().is_some();
            if ok {
                s.committed = s.committed.saturating_add(1);
            }
            ok
        }

        fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {
            let mut s = self.0.lock().unwrap();
            if s.staged.take().is_some() {
                s.aborted = s.aborted.saturating_add(1);
            }
        }

        fn changes(&mut self, _: &Binding, _: StreamOwner, _: &mut TurnBudget) -> Option<Upserts> {
            Some(
                self.0
                    .lock()
                    .unwrap()
                    .pending_upserts
                    .drain(..)
                    .map(|(c, v)| (c, v.into()))
                    .collect(),
            )
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PeerOrder {
        ClientBeforeOp,
        OpBeforeClient,
    }

    fn connect_ordered_peers(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        order: PeerOrder,
    ) -> (Ui, Ui, String) {
        match order {
            PeerOrder::ClientBeforeOp => {
                let mut ui = Ui::connect(ep.socket());
                let ui_proof = stage_hello(ep, clock, &mut ui, ("surface", SEAT), UI_KEY);
                finish_proof(ep, clock, &mut ui, &ui_proof);
                let mut op = Ui::connect(ep.socket());
                let op_proof = stage_hello(ep, clock, &mut op, ("operator", SEAT), OPERATOR_KEY);
                (ui, op, op_proof)
            }
            PeerOrder::OpBeforeClient => {
                let mut op = Ui::connect(ep.socket());
                let op_proof = stage_hello(ep, clock, &mut op, ("operator", SEAT), OPERATOR_KEY);
                let mut ui = Ui::connect(ep.socket());
                let ui_proof = stage_hello(ep, clock, &mut ui, ("surface", SEAT), UI_KEY);
                finish_proof(ep, clock, &mut ui, &ui_proof);
                (ui, op, op_proof)
            }
        }
    }

    fn register_and_fill_upserts(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        st: &Arc<Mutex<FocusOrderState>>,
        ui: &mut Ui,
    ) {
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = ep.turn_clock(clock);
        let snap = drain_now(ui)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(clock);
        drop(drain_now(ui));

        let pad = "p".repeat(65_536);
        for i in 0..24_u64 {
            let off = i.saturating_add(2);
            st.lock().unwrap().pending_upserts.push_back((
                json!({ "epoch": "e-reg", "offset": off }),
                json!({ "id": format!("u-{i}"), "order": off, "revision": off, "role": "assistant", "text": pad }),
            ));
        }
        for _ in 0..4 {
            let _ = ep.turn_clock(clock);
        }
    }

    fn assert_exact_pre_flush_upserts(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        st: &Arc<Mutex<FocusOrderState>>,
        ui: &mut Ui,
        received: &[Value],
    ) {
        let got_offsets: Vec<u64> = received
            .iter()
            .map(|f| {
                assert_eq!(
                    f["kind"],
                    json!("upsert"),
                    "unexpected non-upsert frame: {f}"
                );
                serde_json::from_value(f["cursor"]["offset"].clone()).unwrap()
            })
            .collect();
        let want_offsets: Vec<u64> = (2..26).collect();
        assert_eq!(got_offsets, want_offsets);
        let s = st.lock().unwrap();
        assert_eq!((s.committed, s.aborted), (0, 1));
        drop(s);

        st.lock().unwrap().pending_upserts.push_back((
            json!({ "epoch": "e-reg", "offset": 99 }),
            json!({ "id": "after", "order": 99, "revision": 99, "role": "assistant", "text": "orig" }),
        ));
        let _ = ep.turn_clock(clock);
        let (_, tail) = drain_now(ui);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0]["kind"], json!("upsert"));
        assert_eq!(tail[0]["cursor"], json!({ "epoch": "e-reg", "offset": 99 }));
    }

    fn verify_pre_flush_guard_in_order(tag: &str, order: PeerOrder) {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let st = Arc::new(Mutex::new(FocusOrderState::default()));
        let mut ep = ConversationEndpoint::open(
            &dir,
            &keys.host,
            authority("gen-1"),
            Box::new(FocusOrderSource(Arc::clone(&st))),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let (mut ui, mut op, op_proof) = connect_ordered_peers(&mut ep, &clock, order);
        register_and_fill_upserts(&mut ep, &clock, &st, &mut ui);

        op.send(&op_proof);
        let _ = ep.turn_clock(&clock);
        assert_eq!(drain_now(&mut op).1, vec![json!({ "accepted": true })]);
        let (_, mut received) = drain_now(&mut ui);
        assert!(
            received.len() < 24,
            "expected queued upserts ahead of unstarted focus"
        );
        drop(op);

        for _ in 0..BULK_DRAIN_TURNS {
            let _ = ep.turn_clock(&clock);
            let (_, batch) = drain_now(&mut ui);
            if batch.is_empty() && received.len() >= 24 {
                break;
            }
            received.extend(batch);
        }
        assert_exact_pre_flush_upserts(&mut ep, &clock, &st, &mut ui, &received);
    }

    type GateSlot = Arc<Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>>;

    struct MidTurnResetSource {
        gate_seat: String,
        page_gate: GateSlot,
        committed: Arc<Mutex<usize>>,
        aborted: Arc<Mutex<usize>>,
    }

    impl SnapshotSource for MidTurnResetSource {
        fn page(
            &mut self,
            binding: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            let pair = (binding.seat == self.gate_seat)
                .then(|| self.page_gate.lock().unwrap().take())
                .flatten();
            if let Some((entered, release)) = pair {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            Paged::Ready(Page {
                cursor: json!({ "epoch": format!("e-{}", binding.seat), "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "ok" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }

        fn focus(
            &mut self,
            binding: &Binding,
            _: StreamOwner,
            _: &str,
            _: &mut TurnBudget,
        ) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": format!("ef-{}", binding.seat), "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "foc" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }

        fn commit_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> bool {
            let mut n = self.committed.lock().unwrap();
            *n = n.saturating_add(1);
            true
        }

        fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {
            let mut n = self.aborted.lock().unwrap();
            *n = n.saturating_add(1);
        }
    }

    fn handshake_live_seat(peer: &mut Ui, purpose: &str, seat: &str, key: [u8; 32]) {
        let nonce = hex(&[41_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": purpose,
            "surface": CHAT,
            "seat": seat,
            "nonce": nonce
        });
        peer.send(&hello.to_string());
        let offer = recv_live(peer);
        let proof = mac(key, "peer", purpose, &offer, &nonce);
        peer.send(&json!({ "proof": proof }).to_string());
        assert_eq!(recv_live(peer), json!({ "accepted": true }));
        peer.binding = offer["binding"].clone();
    }

    fn verify_fresh_seat2_focus(
        sock: &Path,
        committed: &Arc<Mutex<usize>>,
        aborted: &Arc<Mutex<usize>>,
    ) {
        let (mut fresh, mut fresh_op) = (Ui::connect(sock), Ui::connect(sock));
        handshake_live_seat(&mut fresh, "surface", SEAT_TWO, UI_KEY);
        fresh.send(&fresh.frame("register", &json!({ "requestId": "r-new" })));
        let reg_snap = recv_non_activity_live(&mut fresh);
        fresh.send(&fresh.frame(
            "ack",
            &json!({ "requestId": "r-new", "cursor": reg_snap["cursor"] }),
        ));
        handshake_live_seat(&mut fresh_op, "operator", SEAT_TWO, OPERATOR_KEY);
        let fresh_lead = recv_non_activity_live(&mut fresh);
        let fresh_page = recv_non_activity_live(&mut fresh);
        fresh.send(&fresh.frame(
            "ack",
            &json!({ "requestId": fresh_lead["requestId"], "cursor": fresh_page["cursor"] }),
        ));
        assert_eq!(recv_live(&mut fresh_op), json!({ "result": "FOCUSED" }));
        assert_eq!(
            (*committed.lock().unwrap(), *aborted.lock().unwrap()),
            (1, 1)
        );
    }

    fn setup_focus_await_ack_seat2(sock: &Path) -> (Ui, Ui, Ui, Value, Value) {
        let (mut p1, mut p2, mut op2) = (Ui::connect(sock), Ui::connect(sock), Ui::connect(sock));
        handshake_live_seat(&mut p1, "surface", SEAT, UI_KEY);
        handshake_live_seat(&mut p2, "surface", SEAT_TWO, UI_KEY);
        p2.send(&p2.frame("register", &json!({ "requestId": "r-2" })));
        let snap2 = recv_non_activity_live(&mut p2);
        p2.send(&p2.frame(
            "ack",
            &json!({ "requestId": "r-2", "cursor": snap2["cursor"] }),
        ));
        handshake_live_seat(&mut op2, "operator", SEAT_TWO, OPERATOR_KEY);
        let lead = recv_non_activity_live(&mut p2);
        let focus_page = recv_non_activity_live(&mut p2);
        (p1, p2, op2, lead, focus_page)
    }

    fn assert_revoked_eof(peer: &mut Ui) {
        loop {
            let (open, _) = peer.peek();
            assert!(
                peer.take_any_buffered().is_none(),
                "revoked client received unexpected frame after reset"
            );
            if !open {
                break;
            }
        }
    }

    fn verify_mid_turn_reset_blocks_validated_ack_with_unchanged_names() {
        let (dir, keys) = (
            socket_dir("mid-turn-rst").unwrap(),
            Keys::new("mid-turn-rst"),
        );
        let mut two = authority("gen-1");
        two.seats.insert(SEAT_TWO.to_owned(), String::from("gen-2"));
        let page_gate: GateSlot = Arc::default();
        let committed = Arc::new(Mutex::new(0_usize));
        let aborted = Arc::new(Mutex::new(0_usize));
        let src = Box::new(MidTurnResetSource {
            gate_seat: SEAT.to_owned(),
            page_gate: Arc::clone(&page_gate),
            committed: Arc::clone(&committed),
            aborted: Arc::clone(&aborted),
        });
        let ep = ConversationEndpoint::open(&dir, &keys.host, two.clone(), src).unwrap();
        let sock = ep.socket().to_path_buf();
        let svc = ConversationService::start(
            Box::new(ep),
            Box::new(ManualClock::new(TimestampMs::new(1_000))),
        )
        .unwrap();

        let (mut p1, mut p2, mut op2, lead, focus_page) = setup_focus_await_ack_seat2(&sock);
        let ((entered, reached), (release, held_rx)) = (mpsc::channel(), mpsc::channel());
        *page_gate.lock().unwrap() = Some((entered, held_rx));
        p1.send(&p1.frame("register", &json!({ "requestId": "r-1" })));
        reached.recv().unwrap();

        p2.send(&p2.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": focus_page["cursor"] }),
        ));
        svc.reset();
        svc.offer(two);
        release.send(()).unwrap();

        assert_eq!(recv_live(&mut op2), json!({ "result": "REVOKED" }));
        assert_revoked_eof(&mut p2);
        assert_eq!(
            (*committed.lock().unwrap(), *aborted.lock().unwrap()),
            (0, 1)
        );
        verify_fresh_seat2_focus(&sock, &committed, &aborted);
        drop(svc);
    }

    #[test]
    fn lifecycle_trace_focus_pre_flush_both_peer_orders_and_mid_turn_reset_linearization() {
        verify_pre_flush_guard_in_order("pre-flush-c-op", PeerOrder::ClientBeforeOp);
        verify_pre_flush_guard_in_order("pre-flush-op-c", PeerOrder::OpBeforeClient);
        verify_mid_turn_reset_blocks_validated_ack_with_unchanged_names();
    }
}
