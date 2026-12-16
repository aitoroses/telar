#[cfg(test)]
mod lifecycle_traces {
    use crate::conversation_kit::{
        CHAT, Keys, OPERATOR_KEY, Pages, Rig, SEAT, UI_KEY, Ui, authority, hex, history, mac,
    };
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, mpsc};
    use telar_cli::cli::{
        Authority, AuthorityUpdate, Binding, ConversationDriver, ConversationEndpoint,
        ConversationService, LivePermissions, Page, Paged, SnapshotSource, StreamOwner, TurnBudget,
    };
    use telar_core::world::{Clock, ManualClock, TimestampMs};
    use telar_scratch::{Scratch, socket_dir};

    const SEAT_TWO: &str = "s-000002";

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PeerOrder {
        OperatorFirst,
        ClientFirst,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum WithdrawKind {
        Seat,
        Surface,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum ReapOrder {
        RegisterBeforeReap,
        ReapBeforeRegister,
    }

    fn padded_register(
        ui: &Ui,
        request_id: &str,
        cursor: Option<&Value>,
        total_with_lf: usize,
    ) -> String {
        let mut body = json!({ "requestId": request_id });
        if let Some(c) = cursor {
            body["cursor"] = c.clone();
        }
        let base = ui.frame("register", &body);
        let pad = total_with_lf
            .checked_sub(base.len().checked_add(1).unwrap())
            .unwrap();
        let (head, tail) = base.split_at(base.len().checked_sub(1).unwrap());
        format!("{head}{}{tail}", " ".repeat(pad))
    }

    fn drain_now(peer: &mut Ui) -> (bool, Vec<Value>) {
        let (open, _) = peer.peek();
        let mut out = Vec::new();
        while let Some(frame) = peer.take_any_buffered() {
            out.push(frame);
        }
        (open, out)
    }

    fn focus_and_ack(rig: &mut Rig, ui: &mut Ui) {
        let focus = rig.focus(Duration::from_secs(10));
        let lead = ui.recv(rig).unwrap();
        let page = ui.recv(rig).unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": page["cursor"] }),
        ));
        rig.finish(focus).unwrap();
    }

    fn assert_budget_refusal(tag: &str, req_id: &str, cursor: Option<&Value>, ack_cursor: &Value) {
        let mut rig = Rig::new(tag, Some(history(2)));
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        let reg = padded_register(&ui, req_id, cursor, 65_536);
        assert_eq!(reg.len().checked_add(1).unwrap(), 65_536);
        let ack = ui.frame("ack", &json!({ "requestId": req_id, "cursor": ack_cursor }));
        ui.raw(format!("{reg}\n{ack}\n").as_bytes());
        let frames = ui.frames(&mut rig);
        assert!(frames.iter().any(|f| {
            f["kind"] == json!("error")
                && f["code"] == json!("REFUSED")
                && f["requestId"] == json!(req_id)
        }));
        let err = rig.finish(rig.focus(Duration::from_secs(10))).unwrap_err();
        assert!(err.starts_with("CONVERSATION_NO_CLIENT"), "{err}");
        ui.send(&ack);
        let _ = rig.ep.turn(rig.now);
        focus_and_ack(&mut rig, &mut ui);
    }

    #[test]
    fn lifecycle_trace_queued_ack_beyond_read_budget_is_refused_then_fresh_ack_focuses() {
        let cursor = json!({ "epoch": "e1", "offset": 2 });
        assert_budget_refusal("trace-budget-fwd", "r-1", None, &cursor);
        assert_budget_refusal("trace-budget-cur", "r-c", Some(&cursor), &cursor);

        let mut rev = Rig::new("trace-budget-rev", Some(history(2)));
        let mut ui2 = rev.ui();
        ui2.handshake(&mut rev, "surface", UI_KEY);
        ui2.send(&padded_register(&ui2, "r-1", None, 65_536));
        let snap = ui2.recv(&mut rev).unwrap();
        assert_eq!(
            (&snap["kind"], &snap["complete"], &snap["cursor"]),
            (&json!("snapshot"), &json!(true), &cursor)
        );
        ui2.send(&ui2.frame("ack", &json!({ "requestId": "r-1", "cursor": cursor })));
        let _ = rev.ep.turn(rev.now);
        assert!(
            !drain_now(&mut ui2)
                .1
                .iter()
                .any(|f| f["kind"] == json!("error"))
        );
        focus_and_ack(&mut rev, &mut ui2);
    }

    struct FocusTraceSource {
        active: String,
        staged: Option<String>,
        committed: Arc<Mutex<usize>>,
        aborted: Arc<Mutex<usize>>,
        emit: Arc<Mutex<bool>>,
    }

    impl SnapshotSource for FocusTraceSource {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": self.active, "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "reg" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }

        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str, _: &mut TurnBudget) -> Paged {
            self.staged = Some(String::from("e-focus"));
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
            let Some(ep) = self.staged.take() else {
                return false;
            };
            self.active = ep;
            let mut n = self.committed.lock().unwrap();
            *n = n.saturating_add(1);
            true
        }

        fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {
            if self.staged.take().is_some() {
                let mut n = self.aborted.lock().unwrap();
                *n = n.saturating_add(1);
            }
        }

        fn changes(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<Vec<(Value, Value)>> {
            let mut emit = self.emit.lock().unwrap();
            if !*emit {
                return Some(Vec::new());
            }
            *emit = false;
            drop(emit);
            Some(vec![(
                json!({ "epoch": self.active, "offset": 2 }),
                json!({ "id": "m1", "order": 1, "revision": 1, "role": "user", "text": "after" }),
            )])
        }
    }

    fn stage_op_hello(rig: &mut Rig) -> (Ui, String) {
        let mut op = rig.ui();
        let nonce = hex(&[19_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": "operator",
            "surface": CHAT,
            "seat": SEAT,
            "nonce": nonce
        });
        op.send(&hello.to_string());
        let offer = op.recv(rig).unwrap();
        let proof = mac(OPERATOR_KEY, "peer", "operator", &offer, &nonce);
        (op, json!({ "proof": proof }).to_string())
    }

    struct FocusCase {
        rig: Rig,
        ui: Ui,
        op: Ui,
        req: String,
        cur: Value,
        committed: Arc<Mutex<usize>>,
        aborted: Arc<Mutex<usize>>,
        emit: Arc<Mutex<bool>>,
    }

    fn setup_focus_ack_pending(tag: &str, order: PeerOrder) -> FocusCase {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let committed = Arc::new(Mutex::new(0_usize));
        let aborted = Arc::new(Mutex::new(0_usize));
        let emit = Arc::new(Mutex::new(false));
        let src = Box::new(FocusTraceSource {
            active: String::from("e-reg"),
            staged: None,
            committed: Arc::clone(&committed),
            aborted: Arc::clone(&aborted),
            emit: Arc::clone(&emit),
        });
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let mut rig = Rig::from_parts(dir, keys, ep);
        let staged = (order == PeerOrder::OperatorFirst).then(|| stage_op_hello(&mut rig));
        let mut ui = rig.registered();
        let (mut op, proof) = staged.unwrap_or_else(|| stage_op_hello(&mut rig));
        op.send(&proof);
        assert_eq!(op.recv(&mut rig).unwrap(), json!({ "accepted": true }));
        let lead = ui.recv(&mut rig).unwrap();
        let page = ui.recv(&mut rig).unwrap();
        assert_eq!(
            (&lead["kind"], &page["complete"]),
            (&json!("focus"), &json!(true))
        );
        let req = lead["requestId"].as_str().unwrap().to_owned();
        FocusCase {
            rig,
            ui,
            op,
            req,
            cur: page["cursor"].clone(),
            committed,
            aborted,
            emit,
        }
    }

    fn assert_eof_before_ack(tag: &str, order: PeerOrder) {
        let mut c = setup_focus_ack_pending(tag, order);
        drop(c.op);
        c.ui.send(
            &c.ui
                .frame("ack", &json!({ "requestId": c.req, "cursor": c.cur })),
        );
        let _ = c.rig.ep.turn(c.rig.now);
        assert_eq!(
            (*c.committed.lock().unwrap(), *c.aborted.lock().unwrap()),
            (0, 1)
        );
        assert!(
            drain_now(&mut c.ui)
                .1
                .iter()
                .any(|f| f["kind"] == json!("error") && f["code"] == json!("REFUSED"))
        );
        *c.emit.lock().unwrap() = true;
        let _ = c.rig.ep.turn(c.rig.now);
        let frames = drain_now(&mut c.ui).1;
        let upsert = frames
            .iter()
            .find(|f| f["kind"] == json!("upsert"))
            .unwrap();
        assert_eq!(upsert["cursor"]["epoch"], json!("e-reg"));
    }

    fn assert_ack_before_eof(tag: &str, order: PeerOrder) {
        let mut r = setup_focus_ack_pending(tag, order);
        r.ui.send(
            &r.ui
                .frame("ack", &json!({ "requestId": r.req, "cursor": r.cur })),
        );
        let _ = r.rig.ep.turn(r.rig.now);
        assert_eq!(
            (*r.committed.lock().unwrap(), *r.aborted.lock().unwrap()),
            (1, 0)
        );
        assert_eq!(drain_now(&mut r.op).1, vec![json!({ "result": "FOCUSED" })]);
        drop(r.op);
        *r.emit.lock().unwrap() = true;
        let _ = r.rig.ep.turn(r.rig.now);
        assert_eq!(
            (*r.committed.lock().unwrap(), *r.aborted.lock().unwrap()),
            (1, 0)
        );
        let frames = drain_now(&mut r.ui).1;
        let upsert = frames
            .iter()
            .find(|f| f["kind"] == json!("upsert"))
            .unwrap();
        assert_eq!(upsert["cursor"]["epoch"], json!("e-focus"));
    }

    #[test]
    fn lifecycle_trace_focus_ack_vs_operator_eof_both_orders_and_peer_orders() {
        assert_eof_before_ack("trace-eof-oplow", PeerOrder::OperatorFirst);
        assert_ack_before_eof("trace-ack-oplow", PeerOrder::OperatorFirst);
        assert_eof_before_ack("trace-eof-uilo", PeerOrder::ClientFirst);
        assert_ack_before_eof("trace-ack-uilo", PeerOrder::ClientFirst);
    }

    type GateSlot = Arc<Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>>;

    struct GatedEndpoint {
        inner: ConversationEndpoint,
        gate: GateSlot,
    }

    impl ConversationDriver for GatedEndpoint {
        fn turn(&mut self, now_ms: i64) -> usize {
            let pair = self.gate.lock().unwrap().take();
            if let Some((entered, release)) = pair {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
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

        fn authority_gap(&mut self) {
            self.inner.authority_gap();
        }

        fn attach_live(&mut self, live: LivePermissions) {
            self.inner.attach_live(live);
        }

        fn apply_update(&mut self, update: AuthorityUpdate) {
            self.inner.apply_update(update);
        }
    }

    fn arm_gate(
        gate: &GateSlot,
        service: &ConversationService,
        nudge: Authority,
    ) -> mpsc::Sender<()> {
        let ((entered, reached), (release, held_rx)) = (mpsc::channel(), mpsc::channel());
        *gate.lock().unwrap() = Some((entered, held_rx));
        service.offer(nudge);
        reached.recv().unwrap();
        release
    }

    fn handshake_live(peer: &mut Ui, (purpose, seat): (&str, &str), key: [u8; 32]) {
        let nonce = hex(&[7_u8; 32]);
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

    fn register_live(peer: &mut Ui, seat: &str, request: &str) {
        handshake_live(peer, ("surface", seat), UI_KEY);
        peer.send(&peer.frame("register", &json!({ "requestId": request })));
        let snap = recv_non_activity_live(peer);
        peer.send(&peer.frame(
            "ack",
            &json!({ "requestId": request, "cursor": snap["cursor"] }),
        ));
    }

    fn start_gated(
        tag: &str,
        initial: Authority,
        src: Box<dyn SnapshotSource>,
    ) -> (PathBuf, GateSlot, ConversationService, Scratch, Keys) {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let ep = ConversationEndpoint::open(&dir, &keys.host, initial, src).unwrap();
        let sock = ep.socket().to_path_buf();
        let gate: GateSlot = Arc::default();
        let driver = GatedEndpoint {
            inner: ep,
            gate: Arc::clone(&gate),
        };
        let clock = Box::new(ManualClock::new(TimestampMs::new(1_000)));
        let service = ConversationService::start(Box::new(driver), clock).unwrap();
        (sock, gate, service, dir, keys)
    }

    fn run_gated_focus_revocation(tag: &str, replacement: Authority) {
        let committed = Arc::new(Mutex::new(0_usize));
        let aborted = Arc::new(Mutex::new(0_usize));
        let src = Box::new(FocusTraceSource {
            active: String::from("e-reg"),
            staged: None,
            committed: Arc::clone(&committed),
            aborted: Arc::clone(&aborted),
            emit: Arc::new(Mutex::new(false)),
        });
        let (sock, gate, service, _dir, _keys) = start_gated(tag, authority("gen-1"), src);
        let (mut ui, mut op) = (Ui::connect(&sock), Ui::connect(&sock));
        register_live(&mut ui, SEAT, "r-1");
        handshake_live(&mut op, ("operator", SEAT), OPERATOR_KEY);
        let lead = recv_non_activity_live(&mut ui);
        let fpage = recv_non_activity_live(&mut ui);
        assert_eq!(lead["kind"], json!("focus"));

        let release = arm_gate(&gate, &service, authority("gen-1"));
        let mut held = authority("gen-1");
        held.activity
            .insert(SEAT.to_owned(), json!({ "state": "held" }));
        service.offer(held);
        service.offer(replacement);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": fpage["cursor"] }),
        ));
        release.send(()).unwrap();

        assert_eq!(recv_live(&mut op), json!({ "result": "REVOKED" }));
        assert_eq!(
            (*committed.lock().unwrap(), *aborted.lock().unwrap()),
            (0, 1)
        );
        let mut saw_held = false;
        while let Some(frame) = try_recv_until_close(&mut ui) {
            if frame["kind"] == json!("activity") && frame["state"] == json!("held") {
                saw_held = true;
            }
        }
        assert!(!saw_held);
        drop(service);
    }

    #[test]
    fn lifecycle_trace_gated_worker_held_then_withdrawal_and_gen_change_abort_focus() {
        let mut withdrawn = authority("gen-1");
        withdrawn.seats.clear();
        run_gated_focus_revocation("trace-gated-withdraw", withdrawn);
        run_gated_focus_revocation("trace-gated-genchange", authority("gen-2"));
    }

    fn assert_readd_invalidates(tag: &str, kind: WithdrawKind) {
        let src = Box::new(Pages(Arc::default(), Arc::default(), Some(history(2))));
        let (sock, gate, service, _dir, _keys) = start_gated(tag, authority("gen-1"), src);
        let mut ui = Ui::connect(&sock);
        register_live(&mut ui, SEAT, "r-1");
        let release = arm_gate(&gate, &service, authority("gen-1"));
        let mut withdrawn = authority("gen-1");
        if kind == WithdrawKind::Surface {
            withdrawn.surfaces.clear();
        } else {
            withdrawn.seats.clear();
        }
        service.offer(withdrawn);
        service.offer(authority("gen-1"));
        release.send(()).unwrap();
        arm_gate(&gate, &service, authority("gen-1"))
            .send(())
            .unwrap();
        arm_gate(&gate, &service, authority("gen-1"))
            .send(())
            .unwrap();
        assert!(!drain_now(&mut ui).0);
        let mut fresh = Ui::connect(&sock);
        handshake_live(&mut fresh, ("surface", SEAT), UI_KEY);
        fresh.send(&fresh.frame("register", &json!({ "requestId": "r-2" })));
        assert_eq!(
            recv_non_activity_live(&mut fresh)["kind"],
            json!("snapshot")
        );
        drop(service);
    }

    #[test]
    fn lifecycle_trace_same_activity_withdraw_and_readd_and_surface_readd_invalidate_old_client() {
        assert_readd_invalidates("trace-readd-seat", WithdrawKind::Seat);
        assert_readd_invalidates("trace-readd-surf", WithdrawKind::Surface);
    }

    struct StalledPageSource {
        gate: GateSlot,
    }

    impl SnapshotSource for StalledPageSource {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            let pair = self.gate.lock().unwrap().take();
            if let Some((entered, release)) = pair {
                entered.send(()).unwrap();
                release.recv().unwrap();
            }
            Paged::Ready(history(2).into_iter().next().unwrap())
        }
    }

    fn verify_stalled_projection_withdrawal() {
        let (dir, keys) = (
            socket_dir("trace-stalled-page").unwrap(),
            Keys::new("trace-stalled-page"),
        );
        let page_gate: GateSlot = Arc::default();
        let ((entered, reached), (release, held_rx)) = (mpsc::channel(), mpsc::channel());
        *page_gate.lock().unwrap() = Some((entered, held_rx));
        let ep = ConversationEndpoint::open(
            &dir,
            &keys.host,
            authority("gen-1"),
            Box::new(StalledPageSource {
                gate: Arc::clone(&page_gate),
            }),
        )
        .unwrap();
        let sock = ep.socket().to_path_buf();
        let clock = Box::new(ManualClock::new(TimestampMs::new(1_000)));
        let service = ConversationService::start(Box::new(ep), clock).unwrap();
        let mut ui = Ui::connect(&sock);
        handshake_live(&mut ui, ("surface", SEAT), UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        reached.recv().unwrap();
        let mut withdrawn = authority("gen-1");
        withdrawn.seats.clear();
        service.offer(withdrawn);
        service.offer(authority("gen-1"));
        release.send(()).unwrap();
        let mut saw_snapshot = false;
        while let Some(frame) = try_recv_until_close(&mut ui) {
            if frame["kind"] == json!("snapshot") {
                saw_snapshot = true;
            }
        }
        assert!(!saw_snapshot);
        drop(service);
    }

    fn verify_overflow_isolates_unrelated_seat() {
        let mut two = authority("gen-1");
        two.seats.insert(SEAT_TWO.to_owned(), String::from("gen-2"));
        let src = Box::new(Pages(Arc::default(), Arc::default(), Some(history(2))));
        let (sock, gate, svc, _dir, _keys) = start_gated("trace-overflow-iso", two.clone(), src);
        let (mut c1, mut c2) = (Ui::connect(&sock), Ui::connect(&sock));
        register_live(&mut c1, SEAT, "r-1");
        register_live(&mut c2, SEAT_TWO, "r-2");
        let rel = arm_gate(&gate, &svc, two.clone());
        for i in 0..70_u32 {
            let mut next = two.clone();
            let st = if i % 2 == 0 { "held" } else { "idle" };
            next.activity
                .insert(SEAT.to_owned(), json!({ "state": st }));
            next.activity
                .insert(SEAT_TWO.to_owned(), json!({ "state": "idle" }));
            svc.offer(next);
        }
        rel.send(()).unwrap();
        let err1 = recv_non_activity_live(&mut c1);
        assert_eq!(
            (&err1["kind"], &err1["code"], &err1["requestId"]),
            (
                &json!("error"),
                &json!("CAPABILITY_UNAVAILABLE"),
                &json!("r-1")
            )
        );
        let mut op2 = Ui::connect(&sock);
        handshake_live(&mut op2, ("operator", SEAT_TWO), OPERATOR_KEY);
        let lead2 = recv_non_activity_live(&mut c2);
        let page2 = recv_non_activity_live(&mut c2);
        c2.send(&c2.frame(
            "ack",
            &json!({ "requestId": lead2["requestId"], "cursor": page2["cursor"] }),
        ));
        assert_eq!(recv_live(&mut op2), json!({ "result": "FOCUSED" }));
        drop(svc);
    }

    #[test]
    fn lifecycle_trace_withdrawal_during_stalled_projection_and_overflow_isolation() {
        verify_stalled_projection_withdrawal();
        verify_overflow_isolates_unrelated_seat();
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum SourceOp {
        Page(StreamOwner, String, bool),
        Release(StreamOwner, String),
        Changes(StreamOwner, String),
    }

    struct TrackedResumeSource {
        owner: Option<(StreamOwner, String)>,
        epoch: String,
        offset: u64,
        live_ready: Arc<Mutex<bool>>,
        ops: Arc<Mutex<Vec<SourceOp>>>,
    }

    impl SnapshotSource for TrackedResumeSource {
        fn page(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            (_, from): (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            let resumed = from.is_some_and(|c| {
                self.owner.is_none()
                    && self.epoch == binding.generation
                    && c["epoch"] == json!(self.epoch)
                    && c["offset"] == json!(self.offset)
            });
            self.ops.lock().unwrap().push(SourceOp::Page(
                owner,
                binding.generation.clone(),
                resumed,
            ));
            self.owner = Some((owner, binding.generation.clone()));
            if resumed {
                return Paged::Ready(Page {
                    cursor: json!({ "epoch": self.epoch, "offset": self.offset }),
                    items: Vec::new(),
                    complete: true,
                    encoded_line: None,
                });
            }
            self.epoch = binding.generation.clone();
            self.offset = 1;
            Paged::Ready(Page {
                cursor: json!({ "epoch": self.epoch, "offset": self.offset }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": self.epoch }),
                ],
                complete: true,
                encoded_line: None,
            })
        }

        fn changes(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<Vec<(Value, Value)>> {
            if self.owner.as_ref() != Some(&(owner, binding.generation.clone())) {
                return None;
            }
            let mut ready = self.live_ready.lock().unwrap();
            if !*ready {
                return Some(Vec::new());
            }
            *ready = false;
            drop(ready);
            self.offset = self.offset.saturating_add(1);
            self.ops
                .lock()
                .unwrap()
                .push(SourceOp::Changes(owner, binding.generation.clone()));
            Some(vec![(
                json!({ "epoch": self.epoch, "offset": self.offset }),
                json!({ "id": format!("m{}", self.offset), "order": self.offset, "revision": self.offset, "role": "assistant", "text": "live" }),
            )])
        }

        fn release(&mut self, binding: &Binding, owner: StreamOwner) {
            self.ops
                .lock()
                .unwrap()
                .push(SourceOp::Release(owner, binding.generation.clone()));
            if self.owner.as_ref() == Some(&(owner, binding.generation.clone())) {
                self.owner = None;
            }
        }
    }

    fn handshake_step(ep: &mut ConversationEndpoint, now: i64, peer: &mut Ui) {
        let nonce = hex(&[21_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": "surface",
            "surface": CHAT,
            "seat": SEAT,
            "nonce": nonce
        });
        peer.send(&hello.to_string());
        let _ = ep.turn(now);
        let offer = drain_now(peer).1.into_iter().next().unwrap();
        let proof = mac(UI_KEY, "peer", "surface", &offer, &nonce);
        peer.binding = offer["binding"].clone();
        peer.send(&json!({ "proof": proof }).to_string());
        let _ = ep.turn(now);
        assert_eq!(drain_now(peer).1, vec![json!({ "accepted": true })]);
    }

    fn register_and_ack(
        ep: &mut ConversationEndpoint,
        now: i64,
        peer: &mut Ui,
        req: &str,
        cursor: Option<&Value>,
    ) -> Value {
        let mut body = json!({ "requestId": req });
        if let Some(c) = cursor {
            body["cursor"] = c.clone();
        }
        peer.send(&peer.frame("register", &body));
        let _ = ep.turn(now);
        let snap = drain_now(peer)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        peer.send(&peer.frame(
            "ack",
            &json!({ "requestId": req, "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn(now);
        drop(drain_now(peer));
        snap
    }

    fn assert_live_upsert(
        ep: &mut ConversationEndpoint,
        now: i64,
        peer: &mut Ui,
        live_ready: &Arc<Mutex<bool>>,
        want_cursor: &Value,
    ) {
        *live_ready.lock().unwrap() = true;
        let _ = ep.turn(now);
        let upsert = drain_now(peer)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("upsert"))
            .unwrap();
        assert_eq!(upsert["cursor"], *want_cursor);
    }

    fn verify_same_gen_replacement(tag: &str, order: ReapOrder) {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let ops: Arc<Mutex<Vec<SourceOp>>> = Arc::default();
        let live_ready = Arc::new(Mutex::new(false));
        let src = Box::new(TrackedResumeSource {
            owner: None,
            epoch: String::new(),
            offset: 0,
            live_ready: Arc::clone(&live_ready),
            ops: Arc::clone(&ops),
        });
        let mut ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-A"), src).unwrap();
        let now = 1_000_i64;
        let (mut ui_a, mut ui_b) = (Ui::connect(ep.socket()), Ui::connect(ep.socket()));
        handshake_step(&mut ep, now, &mut ui_a);
        handshake_step(&mut ep, now, &mut ui_b);
        let snap_a = register_and_ack(&mut ep, now, &mut ui_a, "r-a", None);

        drop(ui_a);
        if order == ReapOrder::ReapBeforeRegister {
            let _ = ep.turn(now);
            assert_eq!(ops.lock().unwrap().len(), 2);
        } else {
            assert_eq!(ops.lock().unwrap().len(), 1);
        }
        let snap_b = register_and_ack(&mut ep, now, &mut ui_b, "r-b", Some(&snap_a["cursor"]));
        assert_eq!(
            (&snap_b["cursor"], &snap_b["items"], &snap_b["complete"]),
            (&snap_a["cursor"], &json!([]), &json!(true))
        );
        assert_live_upsert(
            &mut ep,
            now,
            &mut ui_b,
            &live_ready,
            &json!({ "epoch": "gen-A", "offset": 2 }),
        );
        assert_eq!(
            *ops.lock().unwrap(),
            vec![
                SourceOp::Page(StreamOwner(1), String::from("gen-A"), false),
                SourceOp::Release(StreamOwner(1), String::from("gen-A")),
                SourceOp::Page(StreamOwner(2), String::from("gen-A"), true),
                SourceOp::Changes(StreamOwner(2), String::from("gen-A")),
            ]
        );
    }

    fn verify_cross_gen_seam_guard(tag: &str) {
        let (dir, keys) = (socket_dir(tag).unwrap(), Keys::new(tag));
        let ops: Arc<Mutex<Vec<SourceOp>>> = Arc::default();
        let live_ready = Arc::new(Mutex::new(false));
        let src = Box::new(TrackedResumeSource {
            owner: None,
            epoch: String::new(),
            offset: 0,
            live_ready: Arc::clone(&live_ready),
            ops: Arc::clone(&ops),
        });
        let mut ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-A"), src).unwrap();
        let now = 1_000_i64;
        let mut ui_a = Ui::connect(ep.socket());
        handshake_step(&mut ep, now, &mut ui_a);
        let snap_a = register_and_ack(&mut ep, now, &mut ui_a, "r-a", None);
        ep.set_authority(authority("gen-B"));
        assert_eq!(
            *ops.lock().unwrap(),
            vec![
                SourceOp::Page(StreamOwner(1), String::from("gen-A"), false),
                SourceOp::Release(StreamOwner(1), String::from("gen-A")),
            ]
        );
        let mut ui_b = Ui::connect(ep.socket());
        handshake_step(&mut ep, now, &mut ui_b);
        let snap_b = register_and_ack(&mut ep, now, &mut ui_b, "r-b", Some(&snap_a["cursor"]));
        assert_eq!(snap_b["cursor"], json!({ "epoch": "gen-B", "offset": 1 }));
        assert_live_upsert(
            &mut ep,
            now,
            &mut ui_b,
            &live_ready,
            &json!({ "epoch": "gen-B", "offset": 2 }),
        );
    }

    #[test]
    fn lifecycle_trace_replacement_gen_a_revoked_b_registered_both_reap_orders() {
        verify_same_gen_replacement("trace-replace-same-reg", ReapOrder::RegisterBeforeReap);
        verify_same_gen_replacement("trace-replace-same-reap", ReapOrder::ReapBeforeRegister);
        verify_cross_gen_seam_guard("trace-replace-cross-gen");
    }

    #[test]
    fn lifecycle_trace_detached_unchanged_resume_preserves_epoch_and_delivers_live_append() {
        verify_same_gen_replacement("trace-detached-resume", ReapOrder::ReapBeforeRegister);
    }

    fn recv_live(peer: &mut Ui) -> Value {
        loop {
            let (open, _) = peer.peek();
            if let Some(frame) = peer.take_any_buffered() {
                return frame;
            }
            assert!(open, "peer closed before expected frame");
        }
    }

    fn try_recv_until_close(peer: &mut Ui) -> Option<Value> {
        loop {
            let (open, _) = peer.peek();
            if let Some(frame) = peer.take_any_buffered() {
                return Some(frame);
            }
            if !open {
                return None;
            }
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
}
