#[cfg(test)]
mod hardening_traces {
    use crate::conversation_history::tests::{
        append, install_claude, item, physical_work, registered, said_at, started, transcript,
        user_row,
    };
    use crate::conversation_kit::{
        CHAT, Keys, OPERATOR_KEY, SEAT, UI_KEY, Ui, authority, hex, mac,
    };
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use telar_cli::cli::{
        Authority, AuthorityUpdate, Binding, ConversationDriver, ConversationEndpoint,
        ConversationService, LivePermissions, Page, Paged, SnapshotSource, StreamOwner,
    };
    use telar_core::world::{Clock, ManualClock, TimestampMs};
    use telar_scratch::{Scratch, socket_dir};

    const SEAT_TWO: &str = "s-000002";

    #[derive(Clone)]
    struct SharedClock(Arc<Mutex<ManualClock>>);

    impl SharedClock {
        fn new(ms: i64) -> Self {
            Self(Arc::new(Mutex::new(ManualClock::new(TimestampMs::new(ms)))))
        }

        fn advance(&self, delta: u64) {
            self.0.lock().unwrap().advance_ms(delta).unwrap();
        }
    }

    impl Clock for SharedClock {
        fn now_utc_ms(&self) -> TimestampMs {
            self.0.lock().unwrap().now_utc_ms()
        }
    }

    fn drain_now(peer: &mut Ui) -> (bool, Vec<Value>) {
        let (open, _) = peer.peek();
        let mut out = Vec::new();
        while let Some(f) = peer.take_any_buffered() {
            out.push(f);
        }
        (open, out)
    }

    fn step_handshake(
        ep: &mut ConversationEndpoint,
        clock: &dyn Clock,
        peer: &mut Ui,
        (purpose, seat): (&str, &str),
        key: [u8; 32],
    ) -> Vec<Value> {
        let nonce = hex(&[17_u8; 32]);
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
        peer.send(&json!({ "proof": proof }).to_string());
        let _ = ep.turn_clock(clock);
        let (_, mut frames) = drain_now(peer);
        assert_eq!(frames.first(), Some(&json!({ "accepted": true })));
        frames.drain(..1);
        frames
    }

    fn stage_op_proof(
        ep: &mut ConversationEndpoint,
        clock: &dyn Clock,
        seat: &str,
    ) -> (Ui, String) {
        let mut op = Ui::connect(ep.socket());
        let nonce = hex(&[23_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": "operator",
            "surface": CHAT,
            "seat": seat,
            "nonce": nonce
        });
        op.send(&hello.to_string());
        let _ = ep.turn_clock(clock);
        let offer = drain_now(&mut op).1.into_iter().next().unwrap();
        let proof = mac(OPERATOR_KEY, "peer", "operator", &offer, &nonce);
        op.binding = offer["binding"].clone();
        (op, json!({ "proof": proof }).to_string())
    }

    #[derive(Default)]
    struct BackpressureState {
        pending_upserts: VecDeque<(Value, Value)>,
        active_epoch: String,
        staged: Option<String>,
        committed: usize,
        aborted: usize,
        releases: usize,
    }

    struct BackpressureSource(Arc<Mutex<BackpressureState>>);

    impl SnapshotSource for BackpressureSource {
        fn page(&mut self, _: &Binding, _: StreamOwner, _: &str, _: Option<&Value>) -> Paged {
            let mut s = self.0.lock().unwrap();
            s.active_epoch = String::from("e-reg");
            drop(s);
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-reg", "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "init" }),
                ],
                complete: true,
            })
        }

        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> Paged {
            let mut s = self.0.lock().unwrap();
            s.staged = Some(String::from("e-focus"));
            drop(s);
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-focus", "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "foc" }),
                ],
                complete: true,
            })
        }

        fn commit_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> bool {
            let mut s = self.0.lock().unwrap();
            let ok = s.staged.take().is_some_and(|ep| {
                s.active_epoch = ep;
                s.committed = s.committed.saturating_add(1);
                true
            });
            drop(s);
            ok
        }

        fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {
            let mut s = self.0.lock().unwrap();
            if s.staged.take().is_some() {
                s.aborted = s.aborted.saturating_add(1);
            }
        }

        fn changes(&mut self, _: &Binding, _: StreamOwner) -> Option<Vec<(Value, Value)>> {
            let mut s = self.0.lock().unwrap();
            let out: Vec<_> = s.pending_upserts.drain(..).collect();
            drop(s);
            Some(out)
        }

        fn release(&mut self, _: &Binding, _: StreamOwner) {
            let mut s = self.0.lock().unwrap();
            s.releases = s.releases.saturating_add(1);
        }
    }

    type BackpressureRig = (
        Scratch,
        Keys,
        ConversationEndpoint,
        Arc<Mutex<BackpressureState>>,
        SharedClock,
        Ui,
    );

    fn setup_backpressure(tag: &str) -> BackpressureRig {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let st = Arc::new(Mutex::new(BackpressureState::default()));
        let ep = ConversationEndpoint::open(
            &dir,
            &keys.host,
            authority("gen-1"),
            Box::new(BackpressureSource(Arc::clone(&st))),
        )
        .unwrap();
        let clock = SharedClock::new(1_000);
        let mut ep = ep;
        let mut ui = Ui::connect(ep.socket());
        step_handshake(&mut ep, &clock, &mut ui, ("surface", SEAT), UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = ep.turn_clock(&clock);
        let snap = drain_now(&mut ui)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(&clock);
        drop(drain_now(&mut ui));
        (dir, keys, ep, st, clock, ui)
    }

    fn push_bulk_upserts(st: &Arc<Mutex<BackpressureState>>, count: u64, size: usize) {
        let pad = "p".repeat(size);
        let mut batch = Vec::with_capacity(usize::try_from(count).unwrap_or(0));
        for i in 0..count {
            let off = i.saturating_add(2);
            batch.push((
                json!({ "epoch": "e-reg", "offset": off }),
                json!({ "id": format!("bulk-{i}"), "order": off, "revision": off, "role": "assistant", "text": pad }),
            ));
        }
        st.lock().unwrap().pending_upserts.extend(batch);
    }

    fn verify_backpressured_retired_focus() {
        let (_dir, _keys, mut ep, st, clock, mut ui) = setup_backpressure("bp-focus-retire");
        push_bulk_upserts(&st, 24, 65_536);
        let _ = ep.turn_clock(&clock);

        let (mut op, proof) = stage_op_proof(&mut ep, &clock, SEAT);
        op.send(&proof);
        let _ = ep.turn_clock(&clock);
        drop(op);
        let _ = ep.turn_clock(&clock);

        let (committed, aborted) = {
            let s = st.lock().unwrap();
            (s.committed, s.aborted)
        };
        assert_eq!((committed, aborted), (0, 1));

        let mut received = Vec::new();
        for _ in 0..32 {
            let _ = ep.turn_clock(&clock);
            let (_, batch) = drain_now(&mut ui);
            if batch.is_empty() && received.len() >= 24 {
                break;
            }
            received.extend(batch);
        }
        assert!(
            !received
                .iter()
                .any(|f| f["kind"] == json!("focus") || f["kind"] == json!("snapshot"))
        );
        assert_eq!(
            received
                .iter()
                .filter(|f| f["kind"] == json!("upsert"))
                .count(),
            24
        );

        st.lock().unwrap().pending_upserts.push_back((
            json!({ "epoch": "e-reg", "offset": 99 }),
            json!({ "id": "after-retire", "order": 99, "revision": 99, "role": "assistant", "text": "orig" }),
        ));
        let _ = ep.turn_clock(&clock);
        let (_, tail) = drain_now(&mut ui);
        assert!(
            tail.iter()
                .any(|f| f["kind"] == json!("upsert") && f["cursor"]["epoch"] == json!("e-reg"))
        );
    }

    fn verify_operator_proof_with_extra_line_and_drop() {
        let (_dir, _keys, mut ep, st, clock, mut ui) = setup_backpressure("bp-extra-drop");
        let (mut op_extra, proof_extra) = stage_op_proof(&mut ep, &clock, SEAT);
        op_extra.send(&format!("{proof_extra}\nextra-line"));
        let _ = ep.turn_clock(&clock);
        let (_, frames) = drain_now(&mut ui);
        assert!(
            !frames
                .iter()
                .any(|f| f["kind"] == json!("focus") || f["kind"] == json!("snapshot"))
        );

        let (mut op_drop, proof_drop) = stage_op_proof(&mut ep, &clock, SEAT);
        op_drop.send(&proof_drop);
        let _ = ep.turn_clock(&clock);
        drop(drain_now(&mut op_drop));
        drop(drain_now(&mut ui));
        drop(ep);
        assert_eq!(
            drain_now(&mut op_drop).1,
            vec![json!({ "result": "HOST_STOPPED" })]
        );
        let s = st.lock().unwrap();
        assert_eq!((s.committed, s.aborted, s.releases), (0, 1, 1));
    }

    fn verify_fresh_stream_after_readd(
        ep: &mut ConversationEndpoint,
        clock: &SharedClock,
        st: &Arc<Mutex<BackpressureState>>,
    ) {
        ep.set_authority(authority("gen-1"));
        let mut fresh = Ui::connect(ep.socket());
        step_handshake(ep, clock, &mut fresh, ("surface", SEAT), UI_KEY);
        fresh.send(&fresh.frame("register", &json!({ "requestId": "r-fresh" })));
        let _ = ep.turn_clock(clock);
        let snap = drain_now(&mut fresh)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        fresh.send(&fresh.frame(
            "ack",
            &json!({ "requestId": "r-fresh", "cursor": snap["cursor"] }),
        ));
        st.lock().unwrap().pending_upserts.push_back((
            json!({ "epoch": "e-reg", "offset": 50 }),
            json!({ "id": "live-new", "order": 50, "revision": 50, "role": "assistant", "text": "ok" }),
        ));
        let _ = ep.turn_clock(clock);
        let (_, after) = drain_now(&mut fresh);
        assert!(
            after
                .iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["id"] == json!("live-new"))
        );
    }

    fn expected_bulk_stream(binding: &Value, count: usize, len: usize) -> Vec<u8> {
        let payload = "p".repeat(len);
        let mut out = Vec::new();
        for i in 0..count {
            let off = u64::try_from(i).unwrap().saturating_add(2);
            let mut f = json!({
                "format": "telar.conversation/1",
                "kind": "upsert",
                "cursor": { "epoch": "e-reg", "offset": off },
                "item": {
                    "id": format!("bulk-{i}"),
                    "order": off,
                    "revision": off,
                    "role": "assistant",
                    "text": payload
                }
            });
            for (k, v) in binding.as_object().unwrap() {
                f[k] = v.clone();
            }
            out.extend_from_slice(format!("{f}\n").as_bytes());
        }
        out
    }

    fn drain_raw_until_closed(
        ep: &mut ConversationEndpoint,
        clock: &SharedClock,
        ui: &mut Ui,
    ) -> Vec<u8> {
        let mut raw = Vec::new();
        let mut still_open = true;
        for _ in 0..32 {
            let _ = ep.turn_clock(clock);
            let (open, _) = ui.peek();
            raw.extend_from_slice(&ui.take_raw_buffered());
            if !open {
                still_open = false;
                break;
            }
        }
        assert!(!still_open);
        raw
    }

    fn verify_backpressured_close_kind(tag: &str, mode: &str) {
        let (_dir, _keys, mut ep, st, clock, mut ui) = setup_backpressure(tag);
        let before_bulk = ep.counters().bytes_written;
        drop(ui.take_raw_buffered());
        push_bulk_upserts(&st, 24, 65_536);
        let _ = ep.turn_clock(&clock);
        let written_bulk =
            usize::try_from(ep.counters().bytes_written.saturating_sub(before_bulk)).unwrap();
        let full_stream = expected_bulk_stream(&ui.binding, 24, 65_536);
        assert!(written_bulk < full_stream.len());

        match mode {
            "revoke" => {
                let mut withdrawn = authority("gen-1");
                withdrawn.seats.clear();
                ep.set_authority(withdrawn);
            }
            "malformed" => {
                ui.send("{malformed");
            }
            "gap" => {
                ep.authority_gap();
            }
            _ => panic!("unknown mode {mode}"),
        }
        let _ = ep.turn_clock(&clock);
        let raw = drain_raw_until_closed(&mut ep, &clock, &mut ui);
        let expected_prefix = full_stream[..written_bulk].to_vec();
        let clean_boundary = expected_prefix.last().is_none_or(|b| *b == b'\n');
        let mut expected = expected_prefix;
        if clean_boundary && mode == "malformed" {
            let err = ui.frame("error", &json!({ "code": "INVALID_FRAME" }));
            expected.extend_from_slice(format!("{err}\n").as_bytes());
        } else if clean_boundary && mode == "gap" {
            let err = ui.frame(
                "error",
                &json!({ "code": "CAPABILITY_UNAVAILABLE", "requestId": "r-1" }),
            );
            expected.extend_from_slice(format!("{err}\n").as_bytes());
        }
        assert_eq!(raw, expected, "raw prefix mismatch for {mode}");
        assert_eq!(st.lock().unwrap().releases, 1);
        verify_fresh_stream_after_readd(&mut ep, &clock, &st);
    }

    fn verify_backpressured_withdrawal_and_replacement() {
        verify_backpressured_close_kind("bp-withdraw", "revoke");
        verify_backpressured_close_kind("bp-malformed", "malformed");
        verify_backpressured_close_kind("bp-gap", "gap");
    }

    #[test]
    fn lifecycle_trace_backpressure_retired_focus_and_drop_and_withdrawn_close() {
        verify_backpressured_retired_focus();
        verify_operator_proof_with_extra_line_and_drop();
        verify_backpressured_withdrawal_and_replacement();
    }

    type GateSlot = Arc<Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>>;

    struct ReloadSource {
        three_pages: bool,
        reg_pages: VecDeque<Page>,
        next_gate: GateSlot,
        committed: Arc<Mutex<usize>>,
        aborted: Arc<Mutex<usize>>,
    }

    impl SnapshotSource for ReloadSource {
        fn page(&mut self, _: &Binding, owner: StreamOwner, _: &str, _: Option<&Value>) -> Paged {
            let ep = format!("e-{}", owner.0);
            if self.three_pages {
                self.reg_pages = VecDeque::from([
                    Page {
                        cursor: json!({ "epoch": ep, "offset": 2 }),
                        items: vec![
                            json!({ "id": "m2", "order": 2, "revision": 0, "role": "user", "text": "p2" }),
                        ],
                        complete: false,
                    },
                    Page {
                        cursor: json!({ "epoch": ep, "offset": 3 }),
                        items: vec![
                            json!({ "id": "m3", "order": 3, "revision": 0, "role": "user", "text": "p3" }),
                        ],
                        complete: true,
                    },
                ]);
                return Paged::Ready(Page {
                    cursor: json!({ "epoch": ep, "offset": 1 }),
                    items: vec![
                        json!({ "id": "m1", "order": 1, "revision": 0, "role": "user", "text": "p1" }),
                    ],
                    complete: false,
                });
            }
            Paged::Ready(Page {
                cursor: json!({ "epoch": ep, "offset": 1 }),
                items: vec![
                    json!({ "id": "m1", "order": 1, "revision": 0, "role": "user", "text": "p1" }),
                ],
                complete: true,
            })
        }

        fn next(&mut self, _: &Binding, _: StreamOwner, _: &Value) -> Paged {
            let pair = self.next_gate.lock().unwrap().take();
            if let Some((entered, release)) = pair {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            self.reg_pages
                .pop_front()
                .map_or(Paged::Unavailable, Paged::Ready)
        }

        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-foc", "offset": 1 }),
                items: vec![
                    json!({ "id": "m1", "order": 1, "revision": 0, "role": "user", "text": "f" }),
                ],
                complete: true,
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

    struct GatedDriver {
        inner: ConversationEndpoint,
        gate: GateSlot,
    }

    impl ConversationDriver for GatedDriver {
        fn turn(&mut self, now_ms: i64) -> usize {
            self.inner.turn(now_ms)
        }

        fn turn_clock(&mut self, clock: &dyn Clock) -> usize {
            let pair = self.gate.lock().unwrap().take();
            if let Some((entered, release)) = pair {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            self.inner.turn_clock(clock)
        }

        fn wait(&self, timeout: Duration) {
            self.inner.wait(timeout);
        }

        fn set_authority(&mut self, authority: Authority) {
            self.inner.set_authority(authority);
        }

        fn attach_live(&mut self, live: LivePermissions) {
            self.inner.attach_live(live);
        }

        fn apply_update(&mut self, update: AuthorityUpdate) {
            self.inner.apply_update(update);
        }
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

    fn handshake_live(peer: &mut Ui, purpose: &str, key: [u8; 32]) {
        let nonce = hex(&[31_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": purpose,
            "surface": CHAT,
            "seat": SEAT,
            "nonce": nonce
        });
        peer.send(&hello.to_string());
        let offer = recv_live(peer);
        let proof = mac(key, "peer", purpose, &offer, &nonce);
        peer.send(&json!({ "proof": proof }).to_string());
        assert_eq!(recv_live(peer), json!({ "accepted": true }));
        peer.binding = offer["binding"].clone();
    }

    fn arm_service_gate(gate: &GateSlot, svc: &ConversationService) -> mpsc::Sender<()> {
        let ((entered, reached), (release, held_rx)) = (mpsc::channel(), mpsc::channel());
        *gate.lock().unwrap() = Some((entered, held_rx));
        svc.offer(authority("gen-1"));
        reached.recv().unwrap();
        release
    }

    fn assert_three_page_fresh_register(sock: &Path) {
        let mut fresh = Ui::connect(sock);
        handshake_live(&mut fresh, "surface", UI_KEY);
        fresh.send(&fresh.frame("register", &json!({ "requestId": "r-new" })));
        let p1 = recv_non_activity_live(&mut fresh);
        let p2 = recv_non_activity_live(&mut fresh);
        let p3 = recv_non_activity_live(&mut fresh);
        assert_eq!(
            (&p1["complete"], &p2["complete"], &p3["complete"]),
            (&json!(false), &json!(false), &json!(true))
        );
    }

    fn verify_reload_during_paging() {
        let (dir, keys) = (socket_dir("reload-page").unwrap(), Keys::new("reload-page"));
        let next_gate: GateSlot = Arc::default();
        let ((entered, reached), (release, held_rx)) = (mpsc::channel(), mpsc::channel());
        *next_gate.lock().unwrap() = Some((entered, held_rx));
        let src = Box::new(ReloadSource {
            three_pages: true,
            reg_pages: VecDeque::new(),
            next_gate: Arc::clone(&next_gate),
            committed: Arc::default(),
            aborted: Arc::default(),
        });
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let sock = ep.socket().to_path_buf();
        let svc = ConversationService::start(
            Box::new(ep),
            Box::new(ManualClock::new(TimestampMs::new(1_000))),
        )
        .unwrap();

        let mut ui = Ui::connect(&sock);
        handshake_live(&mut ui, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let page1 = recv_non_activity_live(&mut ui);
        assert_eq!(
            (
                &page1["kind"],
                &page1["complete"],
                &page1["cursor"]["offset"]
            ),
            (&json!("snapshot"), &json!(false), &json!(1))
        );
        reached.recv().unwrap();
        svc.reset();
        svc.offer(authority("gen-1"));
        release.send(()).unwrap();
        loop {
            let (open, _) = ui.peek();
            if !open {
                break;
            }
            if let Some(frame) = ui.take_any_buffered() {
                assert_ne!(frame["complete"], json!(true));
            }
        }
        assert_three_page_fresh_register(&sock);
        drop(svc);
    }

    fn start_reload_service(
        tag: &str,
        src: ReloadSource,
    ) -> (Scratch, Keys, PathBuf, GateSlot, ConversationService) {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), Box::new(src))
            .unwrap();
        let sock = ep.socket().to_path_buf();
        let gate: GateSlot = Arc::default();
        let drv = GatedDriver {
            inner: ep,
            gate: Arc::clone(&gate),
        };
        let svc = ConversationService::start(
            Box::new(drv),
            Box::new(ManualClock::new(TimestampMs::new(1_000))),
        )
        .unwrap();
        (dir, keys, sock, gate, svc)
    }

    fn verify_reload_during_pending_focus() {
        let committed = Arc::new(Mutex::new(0_usize));
        let aborted = Arc::new(Mutex::new(0_usize));
        let src = ReloadSource {
            three_pages: false,
            reg_pages: VecDeque::new(),
            next_gate: Arc::default(),
            committed: Arc::clone(&committed),
            aborted: Arc::clone(&aborted),
        };
        let (_dir, _keys, sock, gate, svc) = start_reload_service("reload-foc", src);
        let (mut ui, mut op) = (Ui::connect(&sock), Ui::connect(&sock));
        handshake_live(&mut ui, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let snap = recv_non_activity_live(&mut ui);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        handshake_live(&mut op, "operator", OPERATOR_KEY);
        let lead = recv_non_activity_live(&mut ui);
        let fpage = recv_non_activity_live(&mut ui);

        let rel = arm_service_gate(&gate, &svc);
        svc.reset();
        svc.offer(authority("gen-1"));
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": fpage["cursor"] }),
        ));
        rel.send(()).unwrap();

        assert_eq!(recv_live(&mut op), json!({ "result": "REVOKED" }));
        assert_eq!(
            (*committed.lock().unwrap(), *aborted.lock().unwrap()),
            (0, 1)
        );
        let mut fresh = Ui::connect(&sock);
        handshake_live(&mut fresh, "surface", UI_KEY);
        fresh.send(&fresh.frame("register", &json!({ "requestId": "r-2" })));
        assert_eq!(
            recv_non_activity_live(&mut fresh)["kind"],
            json!("snapshot")
        );
        drop(svc);
    }

    #[test]
    fn lifecycle_trace_reload_unchanged_names_invalidates_paging_and_pending_focus() {
        verify_reload_during_paging();
        verify_reload_during_pending_focus();
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum RouteMode {
        Pending,
        Ready,
    }

    struct AdvancingClockSource {
        clock: SharedClock,
        advance_on_seat: String,
        advance_ms: u64,
        route_mode: Arc<Mutex<RouteMode>>,
        committed: Arc<Mutex<usize>>,
        aborted: Arc<Mutex<usize>>,
        releases: Arc<Mutex<usize>>,
    }

    impl SnapshotSource for AdvancingClockSource {
        fn page(&mut self, binding: &Binding, _: StreamOwner, _: &str, _: Option<&Value>) -> Paged {
            if *self.route_mode.lock().unwrap() == RouteMode::Pending {
                return Paged::Pending;
            }
            if binding.seat == self.advance_on_seat && self.advance_ms > 0 {
                self.clock.advance(self.advance_ms);
            }
            Paged::Ready(Page {
                cursor: json!({ "epoch": format!("e-{}", binding.seat), "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "ok" }),
                ],
                complete: true,
            })
        }

        fn focus(&mut self, binding: &Binding, _: StreamOwner, _: &str) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": format!("ef-{}", binding.seat), "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "foc" }),
                ],
                complete: true,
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

        fn release(&mut self, _: &Binding, _: StreamOwner) {
            let mut n = self.releases.lock().unwrap();
            *n = n.saturating_add(1);
        }
    }

    fn open_focus_for_seat(
        ep: &mut ConversationEndpoint,
        clock: &SharedClock,
        peer: &mut Ui,
        seat: &str,
    ) -> (Ui, Value, Value) {
        peer.send(&peer.frame("register", &json!({ "requestId": "r-2" })));
        let _ = ep.turn_clock(clock);
        let snap = drain_now(peer)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        peer.send(&peer.frame(
            "ack",
            &json!({ "requestId": "r-2", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(clock);
        drop(drain_now(peer));

        let (mut op, proof) = stage_op_proof(ep, clock, seat);
        op.send(&proof);
        let _ = ep.turn_clock(clock);
        drop(drain_now(&mut op));
        let (_, fframes) = drain_now(peer);
        let lead = fframes
            .iter()
            .find(|f| f["kind"] == json!("focus"))
            .unwrap()
            .clone();
        let fsnap = fframes
            .iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap()
            .clone();
        (op, lead, fsnap)
    }

    fn verify_focus_expiry_during_earlier_peer_read(tag: &str, advance_ms: u64, want: &str) {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let mut two = authority("gen-1");
        two.seats.insert(SEAT_TWO.to_owned(), String::from("gen-2"));
        let clock = SharedClock::new(1_000);
        let committed = Arc::new(Mutex::new(0_usize));
        let aborted = Arc::new(Mutex::new(0_usize));
        let src = Box::new(AdvancingClockSource {
            clock: clock.clone(),
            advance_on_seat: SEAT.to_owned(),
            advance_ms,
            route_mode: Arc::new(Mutex::new(RouteMode::Ready)),
            committed: Arc::clone(&committed),
            aborted: Arc::clone(&aborted),
            releases: Arc::default(),
        });
        let mut ep = ConversationEndpoint::open(&dir, &keys.host, two, src).unwrap();

        let (mut p1, mut p2) = (Ui::connect(ep.socket()), Ui::connect(ep.socket()));
        step_handshake(&mut ep, &clock, &mut p1, ("surface", SEAT), UI_KEY);
        step_handshake(&mut ep, &clock, &mut p2, ("surface", SEAT_TWO), UI_KEY);
        let (mut op2, lead, fsnap) = open_focus_for_seat(&mut ep, &clock, &mut p2, SEAT_TWO);

        p1.send(&p1.frame("register", &json!({ "requestId": "r-1" })));
        p2.send(&p2.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": fsnap["cursor"] }),
        ));
        let _ = ep.turn_clock(&clock);
        assert_eq!(drain_now(&mut op2).1, vec![json!({ "result": want })]);
        let expected = if want == "FOCUSED" { (1, 0) } else { (0, 1) };
        assert_eq!(
            (*committed.lock().unwrap(), *aborted.lock().unwrap()),
            expected
        );
    }

    fn verify_pending_route_late_ready(
        tag: &str,
        pre_advance: u64,
        in_page_advance: u64,
        want_kind: &str,
    ) {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let clock = SharedClock::new(1_000);
        let mode = Arc::new(Mutex::new(RouteMode::Pending));
        let releases = Arc::new(Mutex::new(0_usize));
        let src = Box::new(AdvancingClockSource {
            clock: clock.clone(),
            advance_on_seat: SEAT.to_owned(),
            advance_ms: in_page_advance,
            route_mode: Arc::clone(&mode),
            committed: Arc::default(),
            aborted: Arc::default(),
            releases: Arc::clone(&releases),
        });
        let mut ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let mut ui = Ui::connect(ep.socket());
        step_handshake(&mut ep, &clock, &mut ui, ("surface", SEAT), UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = ep.turn_clock(&clock);
        assert!(
            !drain_now(&mut ui)
                .1
                .iter()
                .any(|f| f["kind"] == json!("snapshot"))
        );

        *mode.lock().unwrap() = RouteMode::Ready;
        clock.advance(pre_advance);
        let _ = ep.turn_clock(&clock);
        let (_, frames) = drain_now(&mut ui);
        assert!(frames.iter().any(|f| f["kind"] == json!(want_kind)));
        if want_kind == "error" {
            assert!(
                frames
                    .iter()
                    .any(|f| f["code"] == json!("CAPABILITY_UNAVAILABLE"))
            );
            assert!(*releases.lock().unwrap() >= 1);
        }
    }

    #[test]
    fn lifecycle_trace_live_clock_expires_focus_during_earlier_read_and_rejects_late_ready() {
        verify_focus_expiry_during_earlier_peer_read("clk-exp", 10_001, "TIMEOUT");
        verify_focus_expiry_during_earlier_peer_read("clk-ok", 9_999, "FOCUSED");
        verify_pending_route_late_ready("route-late-pre", 10_001, 0, "error");
        verify_pending_route_late_ready("route-late-mid", 5_000, 6_000, "error");
        verify_pending_route_late_ready("route-ok", 5_000, 4_000, "snapshot");
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Cadence {
        Batched,
        Separate,
    }

    fn run_revision_cadence(tag: &str, cadence: Cadence) -> Vec<(Value, Value)> {
        let (chat, host) = started(tag, install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(
            &path,
            format!("{}\n", said_at(&cwd, ("a-1", "msg-1", 0), "A-v0")),
        )
        .unwrap();
        let (mut ui, snap) = registered(&chat, None);
        assert_eq!(
            snap["items"],
            json!([item("assistant:m:msg-1:0", (0, 0), "assistant", "A-v0")])
        );
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        let rec1 = format!("{}\n", said_at(&cwd, ("a-1", "msg-1", 0), "A-v1"));
        let rec2 = format!("{}\n", user_row(&cwd, "u-b", "B-v0"));
        let rec3 = format!("{}\n", said_at(&cwd, ("a-1", "msg-1", 0), "A-v2"));

        let mut got = Vec::new();
        match cadence {
            Cadence::Batched => {
                append(&path, &format!("{rec1}{rec2}{rec3}"));
                for _ in 0..3 {
                    let u = ui.recv();
                    assert_eq!(u["kind"], json!("upsert"));
                    got.push((u["cursor"]["offset"].clone(), u["item"].clone()));
                }
            }
            Cadence::Separate => {
                for rec in [&rec1, &rec2, &rec3] {
                    append(&path, rec);
                    let u = ui.recv();
                    assert_eq!(u["kind"], json!("upsert"));
                    got.push((u["cursor"]["offset"].clone(), u["item"].clone()));
                }
            }
        }
        host.stop(&chat);
        got
    }

    #[test]
    fn lifecycle_trace_native_revisions_match_across_batched_and_separate_reads() {
        let batched = run_revision_cadence("rev-batched", Cadence::Batched);
        let separate = run_revision_cadence("rev-separate", Cadence::Separate);
        let expected = vec![
            (
                json!(2),
                item("assistant:m:msg-1:0", (0, 1), "assistant", "A-v1"),
            ),
            (json!(3), item("user:u:u-b:0", (1, 2), "user", "B-v0")),
            (
                json!(4),
                item("assistant:m:msg-1:0", (0, 3), "assistant", "A-v2"),
            ),
        ];
        assert_eq!(batched, expected);
        assert_eq!(separate, expected);
    }
}
