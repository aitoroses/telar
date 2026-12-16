#[cfg(test)]
mod ordered_pairs {
    use crate::conversation_kit::{
        CHAT, Keys, OPERATOR_KEY, SEAT, UI_KEY, Ui, WRONG_KEY, authority, hex, mac, write_key,
    };
    use serde_json::{Value, json};
    use std::collections::{BTreeSet, VecDeque};
    use std::sync::{Arc, Mutex};
    use telar_cli::cli::{
        Binding, ConversationDriver, ConversationEndpoint, Page, Paged, SnapshotSource,
        StreamOwner, TurnBudget,
    };
    use telar_scratch::{Scratch, socket_dir};

    type PairSet = BTreeSet<(Phase, ObservedEvent, ObservedEvent)>;
    type PairStats = (usize, usize, usize, usize);
    type PairOutcome = (Vec<Value>, Vec<Value>, PairStats);
    type GuardRow = (Phase, Ev, Ev, &'static str);

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum ObservedEvent {
        Dispatched(Ev),
        GuardedTerminal(Ev),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Phase {
        Unregistered,
        PendingRoute,
        Paging,
        AwaitAck,
        Ready,
        FocusPaging,
        FocusAwaitAck,
        Closing,
        DeadBeforeReap,
        Closed,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum Ev {
        Register,
        Pump,
        Ack,
        FocusOpen,
        SecondOperator,
        ClientError,
        ClientEof,
        OperatorEof,
        OperatorExtraInput,
        OperatorTimeout,
        OperatorRevoke,
        ClientRevoke,
        MalformedFrame,
        ReplacementRegister,
        ActivityOverflow,
        RepeatAck,
    }

    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    enum SourceMode {
        #[default]
        Single,
        Pending,
        ThreePages,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PageEnd {
        More,
        Last,
    }

    #[derive(Default)]
    struct Oracle {
        mode: SourceMode,
        owner: Option<StreamOwner>,
        active_epoch: String,
        reg_pages: VecDeque<Page>,
        focus_pages: VecDeque<Page>,
        staged_focus: Option<(StreamOwner, String, String)>,
        committed: usize,
        aborted: usize,
        releases: Vec<StreamOwner>,
        resumed_same_epoch: usize,
        changes_without_owner: usize,
    }

    struct ScriptedSource(Arc<Mutex<Oracle>>);

    fn mk_page(epoch: &str, offset: u64, end: PageEnd) -> Page {
        Page {
            cursor: json!({ "epoch": epoch, "offset": offset }),
            items: vec![json!({
                "id": format!("m{offset}"),
                "order": offset,
                "revision": 0,
                "role": "user",
                "text": format!("p{offset}")
            })],
            complete: end == PageEnd::Last,
            encoded_line: None,
        }
    }

    impl SnapshotSource for ScriptedSource {
        fn page(
            &mut self,
            _: &Binding,
            owner: StreamOwner,
            (_, from): (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            let mut s = self.0.lock().unwrap();
            if s.mode == SourceMode::Pending {
                return Paged::Pending;
            }
            if let Some(c) = from
                && s.owner.is_none()
                && !s.active_epoch.is_empty()
                && c["epoch"] == json!(s.active_epoch)
            {
                s.owner = Some(owner);
                s.resumed_same_epoch = s.resumed_same_epoch.saturating_add(1);
                drop(s);
                return Paged::Ready(Page {
                    cursor: c.clone(),
                    items: Vec::new(),
                    complete: true,
                    encoded_line: None,
                });
            }
            s.owner = Some(owner);
            s.active_epoch = format!("e-{}", owner.0);
            let ep = s.active_epoch.clone();
            let first = if s.mode == SourceMode::ThreePages {
                s.reg_pages = VecDeque::from([
                    mk_page(&ep, 2, PageEnd::More),
                    mk_page(&ep, 3, PageEnd::Last),
                ]);
                mk_page(&ep, 1, PageEnd::More)
            } else {
                mk_page(&ep, 1, PageEnd::Last)
            };
            drop(s);
            Paged::Ready(first)
        }

        fn focus(
            &mut self,
            _: &Binding,
            owner: StreamOwner,
            request: &str,
            _: &mut TurnBudget,
        ) -> Paged {
            let mut s = self.0.lock().unwrap();
            if s.owner != Some(owner) {
                return Paged::Unavailable;
            }
            let ep = format!("ef-{}", request.chars().take(6).collect::<String>());
            s.staged_focus = Some((owner, request.to_owned(), ep.clone()));
            let first = if s.mode == SourceMode::ThreePages {
                s.focus_pages = VecDeque::from([
                    mk_page(&ep, 2, PageEnd::More),
                    mk_page(&ep, 3, PageEnd::Last),
                ]);
                mk_page(&ep, 1, PageEnd::More)
            } else {
                mk_page(&ep, 1, PageEnd::Last)
            };
            drop(s);
            Paged::Ready(first)
        }

        fn next(
            &mut self,
            _: &Binding,
            owner: StreamOwner,
            _: &Value,
            _: &mut TurnBudget,
        ) -> Paged {
            let mut s = self.0.lock().unwrap();
            if s.owner != Some(owner) {
                return Paged::Unavailable;
            }
            let page = s
                .focus_pages
                .pop_front()
                .or_else(|| s.reg_pages.pop_front());
            drop(s);
            page.map_or(Paged::Unavailable, Paged::Ready)
        }

        fn commit_focus(&mut self, _: &Binding, owner: StreamOwner, request: &str) -> bool {
            let mut s = self.0.lock().unwrap();
            let ok = if let Some((o, r, ep)) = s.staged_focus.take()
                && o == owner
                && r == request
            {
                s.active_epoch = ep;
                s.committed = s.committed.saturating_add(1);
                true
            } else {
                false
            };
            drop(s);
            ok
        }

        fn abort_focus(&mut self, _: &Binding, owner: StreamOwner, request: &str) {
            let mut s = self.0.lock().unwrap();
            if s.staged_focus
                .as_ref()
                .is_some_and(|(o, r, _)| *o == owner && r == request)
            {
                s.staged_focus = None;
                s.focus_pages.clear();
                s.aborted = s.aborted.saturating_add(1);
            }
        }

        fn changes(
            &mut self,
            _: &Binding,
            owner: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<Vec<(Value, Value)>> {
            let mut s = self.0.lock().unwrap();
            let bad = s.owner != Some(owner) || s.staged_focus.is_some();
            if bad {
                s.changes_without_owner = s.changes_without_owner.saturating_add(1);
            }
            drop(s);
            (!bad).then(Vec::new)
        }

        fn release(&mut self, _: &Binding, owner: StreamOwner) {
            let mut s = self.0.lock().unwrap();
            if s.owner == Some(owner) {
                s.owner = None;
                s.reg_pages.clear();
                s.focus_pages.clear();
                s.staged_focus = None;
                s.releases.push(owner);
            }
        }
    }

    struct Probe {
        _dir: Scratch,
        keys: Keys,
        ep: ConversationEndpoint,
        oracle: Arc<Mutex<Oracle>>,
        now: i64,
        ui: Option<Ui>,
        alt: Ui,
        op: Option<Ui>,
        second_op: Option<Ui>,
        staged_op: Option<(Ui, String)>,
        staged_op2: Option<(Ui, String)>,
        reg_cursor: Value,
        focus_req: String,
        focus_cursor: Value,
        observed_phase: Phase,
        observed: Vec<ObservedEvent>,
    }

    fn drain(peer: &mut Ui) -> (bool, Vec<Value>) {
        let (open, _) = peer.peek();
        let mut out = Vec::new();
        while let Some(f) = peer.take_any_buffered() {
            out.push(f);
        }
        (open, out)
    }

    fn has_code(frames: &[Value], code: &str) -> bool {
        frames.iter().any(|f| f["code"] == json!(code))
    }

    fn has_result(frames: &[Value], result: &str) -> bool {
        frames.iter().any(|f| f["result"] == json!(result))
    }

    fn has_complete_snapshot(frames: &[Value]) -> bool {
        frames
            .iter()
            .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
    }

    fn stage_op(ep: &mut ConversationEndpoint, now: i64, tag: u8) -> (Ui, String) {
        let mut peer = Ui::connect(ep.socket());
        let nonce = hex(&[tag; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": "operator",
            "surface": CHAT,
            "seat": SEAT,
            "nonce": nonce
        });
        peer.send(&hello.to_string());
        let _ = ep.turn(now);
        let offer = drain(&mut peer).1.into_iter().next().unwrap();
        let proof = mac(OPERATOR_KEY, "peer", "operator", &offer, &nonce);
        peer.binding = offer["binding"].clone();
        (peer, json!({ "proof": proof }).to_string())
    }

    fn step_surface_handshake(ep: &mut ConversationEndpoint, now: i64, peer: &mut Ui) {
        let nonce = hex(&[5_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": "surface",
            "surface": CHAT,
            "seat": SEAT,
            "nonce": nonce
        });
        peer.send(&hello.to_string());
        let _ = ep.turn(now);
        let offer = drain(peer).1.into_iter().next().unwrap();
        let proof = mac(UI_KEY, "peer", "surface", &offer, &nonce);
        peer.send(&json!({ "proof": proof }).to_string());
        let _ = ep.turn(now);
        assert_eq!(drain(peer).1.first(), Some(&json!({ "accepted": true })));
        peer.binding = offer["binding"].clone();
    }

    fn build_probe(phase: Phase) -> Probe {
        let (dir, keys) = (socket_dir("ord-pair").unwrap(), Keys::new("ord-pair"));
        let mode = match phase {
            Phase::PendingRoute => SourceMode::Pending,
            Phase::Paging => SourceMode::ThreePages,
            Phase::Unregistered
            | Phase::AwaitAck
            | Phase::Ready
            | Phase::FocusPaging
            | Phase::FocusAwaitAck
            | Phase::Closing
            | Phase::DeadBeforeReap
            | Phase::Closed => SourceMode::Single,
        };
        let oracle = Arc::new(Mutex::new(Oracle {
            mode,
            ..Oracle::default()
        }));
        let src = Box::new(ScriptedSource(Arc::clone(&oracle)));
        let mut ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let now = 1_000_i64;
        let (mut ui, mut alt) = (Ui::connect(ep.socket()), Ui::connect(ep.socket()));
        step_surface_handshake(&mut ep, now, &mut ui);
        step_surface_handshake(&mut ep, now, &mut alt);
        let staged_op = Some(stage_op(&mut ep, now, 9));
        let staged_op2 = Some(stage_op(&mut ep, now, 11));
        let mut p = Probe {
            _dir: dir,
            keys,
            ep,
            oracle,
            now,
            ui: Some(ui),
            alt,
            op: None,
            second_op: None,
            staged_op,
            staged_op2,
            reg_cursor: json!({ "epoch": "e-1", "offset": 1 }),
            focus_req: String::new(),
            focus_cursor: Value::Null,
            observed_phase: Phase::Unregistered,
            observed: Vec::new(),
        };
        drive_to_phase(&mut p, phase);
        assert_eq!(p.observed_phase, phase);
        p
    }

    fn drive_closing_with_backpressure(p: &mut Probe) {
        let ui = p.ui.as_mut().unwrap();
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = p.ep.turn(p.now);
        let (_, frames) = drain(ui);
        p.reg_cursor = frames
            .iter()
            .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            .unwrap()["cursor"]
            .clone();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": p.reg_cursor }),
        ));
        let _ = p.ep.turn(p.now);
        drop(drain(ui));
        assert!(p.oracle.lock().unwrap().owner.is_some());
        assert_eq!(p.oracle.lock().unwrap().releases.len(), 0);

        let req = ui.frame(
            "ack",
            &json!({ "requestId": "r".repeat(64), "cursor": { "epoch": "e-0", "offset": 1 } }),
        );
        let batch = format!("{req}\n").repeat(32);
        for _ in 0..8 {
            ui.raw(batch.as_bytes());
            let _ = p.ep.turn(p.now);
        }
        ui.send("{malformed");
        let _ = p.ep.turn(p.now);
        let s = p.oracle.lock().unwrap();
        assert_eq!(s.owner, None);
        assert_eq!(s.releases.len(), 1);
        drop(s);
        p.observed_phase = Phase::Closing;
    }

    fn drive_to_phase(p: &mut Probe, phase: Phase) {
        if phase == Phase::Unregistered {
            assert_eq!(p.oracle.lock().unwrap().owner, None);
            p.observed_phase = Phase::Unregistered;
            return;
        }
        if phase == Phase::Closing {
            drive_closing_with_backpressure(p);
            return;
        }
        let ui = p.ui.as_mut().unwrap();
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = p.ep.turn(p.now);
        let (_, frames) = drain(ui);
        if phase == Phase::PendingRoute {
            assert!(!frames.iter().any(|f| f["kind"] == json!("snapshot")));
            assert_eq!(p.oracle.lock().unwrap().owner, None);
            p.observed_phase = Phase::PendingRoute;
            return;
        }
        if phase == Phase::Paging {
            let snaps: Vec<&Value> = frames
                .iter()
                .filter(|f| f["kind"] == json!("snapshot"))
                .collect();
            assert_eq!(snaps.len(), 2);
            assert_eq!(snaps[1]["complete"], json!(false));
            assert_eq!(p.oracle.lock().unwrap().reg_pages.len(), 1);
            p.observed_phase = Phase::Paging;
            return;
        }
        p.reg_cursor = frames
            .iter()
            .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            .unwrap()["cursor"]
            .clone();
        drive_post_snapshot(p, phase);
    }

    fn drive_post_snapshot(p: &mut Probe, phase: Phase) {
        match phase {
            Phase::AwaitAck => {
                p.observed_phase = Phase::AwaitAck;
                return;
            }
            Phase::DeadBeforeReap => {
                drop(p.ui.take());
                assert!(p.oracle.lock().unwrap().owner.is_some());
                p.observed_phase = Phase::DeadBeforeReap;
                return;
            }
            Phase::Closed => {
                drop(p.ui.take());
                let _ = p.ep.turn(p.now);
                assert_eq!(p.oracle.lock().unwrap().owner, None);
                p.observed_phase = Phase::Closed;
                return;
            }
            Phase::Ready | Phase::FocusPaging | Phase::FocusAwaitAck => {}
            Phase::Unregistered | Phase::PendingRoute | Phase::Paging | Phase::Closing => return,
        }
        let ui = p.ui.as_mut().unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": p.reg_cursor }),
        ));
        let _ = p.ep.turn(p.now);
        drop(drain(ui));
        if phase == Phase::Ready {
            p.observed_phase = Phase::Ready;
            return;
        }
        open_focus_phase(p, phase);
    }

    fn open_focus_phase(p: &mut Probe, phase: Phase) {
        if phase == Phase::FocusPaging {
            p.oracle.lock().unwrap().mode = SourceMode::ThreePages;
        }
        let (mut op, proof) = p.staged_op.take().unwrap();
        op.send(&proof);
        let _ = p.ep.turn(p.now);
        assert_eq!(drain(&mut op).1.first(), Some(&json!({ "accepted": true })));
        let (_, focus_frames) = drain(p.ui.as_mut().unwrap());
        let lead = focus_frames
            .iter()
            .find(|f| f["kind"] == json!("focus"))
            .unwrap();
        p.focus_req = lead["requestId"].as_str().unwrap().to_owned();
        if phase == Phase::FocusPaging {
            let snaps: Vec<&Value> = focus_frames
                .iter()
                .filter(|f| f["kind"] == json!("snapshot"))
                .collect();
            assert_eq!(snaps.len(), 2);
            assert_eq!(snaps[1]["complete"], json!(false));
            assert_eq!(p.oracle.lock().unwrap().focus_pages.len(), 1);
            p.observed_phase = Phase::FocusPaging;
        } else {
            let fsnap = focus_frames
                .iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
                .unwrap();
            p.focus_cursor = fsnap["cursor"].clone();
            p.observed_phase = Phase::FocusAwaitAck;
        }
        p.op = Some(op);
    }

    fn send_client_event(p: &mut Probe, ev: Ev) -> bool {
        let Some(ui) = p.ui.as_mut() else {
            return false;
        };
        match ev {
            Ev::Register => ui.try_send(&ui.frame("register", &json!({ "requestId": "r-dup" }))),
            Ev::Ack => {
                let (req, cur) = if !p.focus_req.is_empty() && !p.focus_cursor.is_null() {
                    (p.focus_req.as_str(), &p.focus_cursor)
                } else {
                    ("r-1", &p.reg_cursor)
                };
                ui.try_send(&ui.frame("ack", &json!({ "requestId": req, "cursor": cur })))
            }
            Ev::RepeatAck => ui.try_send(&ui.frame(
                "ack",
                &json!({ "requestId": "r-1", "cursor": p.reg_cursor }),
            )),
            Ev::ClientError => {
                let req = if p.focus_req.is_empty() {
                    "r-1"
                } else {
                    p.focus_req.as_str()
                };
                ui.try_send(&ui.frame(
                    "error",
                    &json!({ "code": "CAPABILITY_UNAVAILABLE", "requestId": req }),
                ))
            }
            Ev::MalformedFrame => ui.try_send("{bad-json"),
            Ev::Pump
            | Ev::FocusOpen
            | Ev::SecondOperator
            | Ev::ClientEof
            | Ev::OperatorEof
            | Ev::OperatorExtraInput
            | Ev::OperatorTimeout
            | Ev::OperatorRevoke
            | Ev::ClientRevoke
            | Ev::ReplacementRegister
            | Ev::ActivityOverflow => false,
        }
    }

    fn dispatch_staged_operator(p: &mut Probe, ev: Ev) -> Vec<Value> {
        let (mut op, proof) = if ev == Ev::FocusOpen {
            p.staged_op.take().unwrap()
        } else {
            p.staged_op2.take().unwrap()
        };
        let sent = op.try_send(&proof);
        let _ = p.ep.turn(p.now);
        let (_, mut out) = drain(&mut op);
        assert!(sent);
        assert_eq!(out.first(), Some(&json!({ "accepted": true })));
        out.drain(..1);
        if let Some(ui) = p.ui.as_mut() {
            out.extend(drain(ui).1);
        }
        if ev == Ev::FocusOpen {
            p.op = Some(op);
        } else {
            p.second_op = Some(op);
        }
        p.observed.push(ObservedEvent::Dispatched(ev));
        out
    }

    fn apply_event_action(p: &mut Probe, ev: Ev) -> bool {
        match ev {
            Ev::ClientEof => p.ui.take().is_some(),
            Ev::OperatorEof => p.op.take().is_some(),
            Ev::OperatorExtraInput => {
                p.op.as_mut()
                    .is_some_and(|op| op.try_send("extra-unexpected"))
            }
            Ev::OperatorTimeout => {
                p.now = p.now.saturating_add(10_001);
                true
            }
            Ev::OperatorRevoke => {
                write_key(&p.keys.host, "operator", "", WRONG_KEY);
                true
            }
            Ev::ClientRevoke => {
                let mut revoked = authority("gen-1");
                revoked.seats.clear();
                p.ep.set_authority(revoked);
                true
            }
            Ev::ReplacementRegister => {
                let frame = p.alt.frame(
                    "register",
                    &json!({ "requestId": "r-alt", "cursor": p.reg_cursor }),
                );
                p.alt.try_send(&frame)
            }
            Ev::ActivityOverflow => {
                p.ep.authority_gap();
                true
            }
            Ev::Pump => true,
            Ev::Register | Ev::Ack | Ev::RepeatAck | Ev::ClientError | Ev::MalformedFrame => {
                send_client_event(p, ev)
            }
            Ev::FocusOpen | Ev::SecondOperator => false,
        }
    }

    fn apply_event(p: &mut Probe, ev: Ev) -> Vec<Value> {
        if matches!(ev, Ev::FocusOpen | Ev::SecondOperator) {
            return dispatch_staged_operator(p, ev);
        }
        let ok = apply_event_action(p, ev);
        let _ = p.ep.turn(p.now);
        let mut out = Vec::new();
        if let Some(ui) = p.ui.as_mut() {
            out.extend(drain(ui).1);
        }
        if let Some(op) = p.op.as_mut() {
            out.extend(drain(op).1);
        }
        out.extend(drain(&mut p.alt).1);
        p.observed.push(if ok {
            ObservedEvent::Dispatched(ev)
        } else {
            ObservedEvent::GuardedTerminal(ev)
        });
        out
    }

    fn record_observed_pair(
        exercised: &mut PairSet,
        phase: Phase,
        observed: &[ObservedEvent],
        expected: (ObservedEvent, ObservedEvent),
    ) -> Result<(), String> {
        let [first, second] = observed else {
            return Err(format!(
                "expected 2 observed events, got {}",
                observed.len()
            ));
        };
        if (*first, *second) != expected {
            return Err(format!(
                "expected {expected:?}, observed ({first:?}, {second:?})"
            ));
        }
        if !exercised.insert((phase, *first, *second)) {
            return Err(format!(
                "duplicate observed tuple ({phase:?}, {first:?}, {second:?})"
            ));
        }
        Ok(())
    }

    fn drain_closing(p: &mut Probe, second: &mut Vec<Value>) {
        for _ in 0..256 {
            let (open, frames) = drain(p.ui.as_mut().unwrap());
            second.extend(frames);
            if !open {
                return;
            }
            let _ = p.ep.turn(p.now);
        }
        panic!("closing peer never drained");
    }

    fn run_pair_expecting(
        exercised: &mut PairSet,
        phase: Phase,
        (first_ev, second_ev): (Ev, Ev),
        expected: (ObservedEvent, ObservedEvent),
    ) -> PairOutcome {
        let mut p = build_probe(phase);
        let init_phase = p.observed_phase;
        let first = apply_event(&mut p, first_ev);
        let mut second = apply_event(&mut p, second_ev);
        if phase == Phase::Closing {
            drain_closing(&mut p, &mut second);
        }
        record_observed_pair(exercised, init_phase, &p.observed, expected).unwrap();
        let s = p.oracle.lock().unwrap();
        assert_eq!(s.changes_without_owner, 0);
        let stats = (
            s.committed,
            s.aborted,
            s.resumed_same_epoch,
            s.releases.len(),
        );
        drop(s);
        (first, second, stats)
    }

    fn run_pair(exercised: &mut PairSet, phase: Phase, first_ev: Ev, second_ev: Ev) -> PairOutcome {
        run_pair_expecting(
            exercised,
            phase,
            (first_ev, second_ev),
            (
                ObservedEvent::Dispatched(first_ev),
                ObservedEvent::Dispatched(second_ev),
            ),
        )
    }

    fn check_pre_ready_pairs(ex: &mut PairSet) {
        let (a, b, _) = run_pair(ex, Phase::Unregistered, Ev::Ack, Ev::FocusOpen);
        assert!(has_code(&a, "REFUSED") && has_result(&b, "NO_CLIENT"));
        let (a, b, _) = run_pair(ex, Phase::Unregistered, Ev::FocusOpen, Ev::Ack);
        assert!(has_result(&a, "NO_CLIENT") && has_code(&b, "REFUSED"));

        let (a, b, _) = run_pair(ex, Phase::PendingRoute, Ev::Register, Ev::FocusOpen);
        assert!(has_code(&a, "CONFLICT") && has_result(&b, "NO_CLIENT"));
        let (a, b, _) = run_pair(ex, Phase::PendingRoute, Ev::FocusOpen, Ev::Register);
        assert!(has_result(&a, "NO_CLIENT") && has_code(&b, "CONFLICT"));

        let (a, _, _) = run_pair(ex, Phase::Paging, Ev::FocusOpen, Ev::Pump);
        assert!(has_result(&a, "NO_CLIENT") && has_complete_snapshot(&a));
        let (a, b, _) = run_pair(ex, Phase::Paging, Ev::Pump, Ev::FocusOpen);
        assert!(has_complete_snapshot(&a) && has_result(&b, "NO_CLIENT"));

        let (a, b, _) = run_pair(ex, Phase::AwaitAck, Ev::FocusOpen, Ev::Ack);
        assert!(has_result(&a, "NO_CLIENT") && !has_code(&b, "REFUSED"));
        let (a, b, _) = run_pair(ex, Phase::AwaitAck, Ev::Ack, Ev::FocusOpen);
        assert!(!has_code(&a, "REFUSED") && !has_result(&b, "NO_CLIENT"));

        let (a, b, _) = run_pair(ex, Phase::Ready, Ev::RepeatAck, Ev::Register);
        assert!(has_code(&a, "REFUSED") && has_code(&b, "CONFLICT"));
        let (a, b, _) = run_pair(ex, Phase::Ready, Ev::Register, Ev::RepeatAck);
        assert!(has_code(&a, "CONFLICT") && has_code(&b, "REFUSED"));
    }

    fn check_focus_pairs(ex: &mut PairSet) {
        let (a, _, s) = run_pair(ex, Phase::FocusPaging, Ev::SecondOperator, Ev::Pump);
        assert!(has_result(&a, "NO_CLIENT") && has_complete_snapshot(&a) && s.0 == 0);
        let (a, b, s) = run_pair(ex, Phase::FocusPaging, Ev::Pump, Ev::SecondOperator);
        assert!(has_complete_snapshot(&a) && has_result(&b, "NO_CLIENT") && s.0 == 0);

        let (a, b, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::OperatorEof, Ev::Ack);
        assert_eq!((s.0, s.1, a.len()), (0, 1, 0));
        assert!(has_code(&b, "REFUSED"));
        let (a, _, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::Ack, Ev::OperatorEof);
        assert_eq!((s.0, s.1), (1, 0));
        assert!(has_result(&a, "FOCUSED"));

        let (a, b, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::OperatorExtraInput, Ev::Ack);
        assert_eq!((s.0, s.1, a.len()), (0, 1, 0));
        assert!(has_code(&b, "REFUSED"));
        let (a, _, s) = run_pair_expecting(
            ex,
            Phase::FocusAwaitAck,
            (Ev::Ack, Ev::OperatorExtraInput),
            (
                ObservedEvent::Dispatched(Ev::Ack),
                ObservedEvent::GuardedTerminal(Ev::OperatorExtraInput),
            ),
        );
        assert_eq!((s.0, s.1), (1, 0));
        assert!(has_result(&a, "FOCUSED"));

        let (a, b, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::OperatorTimeout, Ev::Ack);
        assert_eq!((s.0, s.1), (0, 1));
        assert!(has_result(&a, "TIMEOUT") && has_code(&b, "REFUSED"));
        let (a, _, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::Ack, Ev::OperatorTimeout);
        assert_eq!((s.0, s.1), (1, 0));
        assert!(has_result(&a, "FOCUSED"));

        let (a, b, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::OperatorRevoke, Ev::Ack);
        assert_eq!((s.0, s.1), (0, 1));
        assert!(has_result(&a, "REVOKED") && has_code(&b, "REFUSED"));
        let (a, _, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::Ack, Ev::OperatorRevoke);
        assert_eq!((s.0, s.1), (1, 0));
        assert!(has_result(&a, "FOCUSED"));
    }

    fn check_terminal_pairs(ex: &mut PairSet) {
        let (a, b, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::ClientError, Ev::Ack);
        assert_eq!((s.0, s.1), (0, 1));
        assert!(has_result(&a, "UI_UNAVAILABLE") && has_code(&b, "REFUSED"));
        let (a, b, s) = run_pair(ex, Phase::FocusAwaitAck, Ev::Ack, Ev::ClientError);
        assert_eq!((s.0, s.1), (1, 0));
        assert!(has_result(&a, "FOCUSED") && !has_result(&b, "UI_UNAVAILABLE"));

        let (a, b, s) = run_pair_expecting(
            ex,
            Phase::FocusAwaitAck,
            (Ev::ClientRevoke, Ev::Ack),
            (
                ObservedEvent::Dispatched(Ev::ClientRevoke),
                ObservedEvent::GuardedTerminal(Ev::Ack),
            ),
        );
        assert_eq!((s.0, s.1, b.len()), (0, 1, 0));
        assert!(has_result(&a, "REVOKED"));
        let (_, _, s) = run_pair(
            ex,
            Phase::FocusAwaitAck,
            Ev::ClientEof,
            Ev::ReplacementRegister,
        );
        assert_eq!((s.0, s.1, s.2), (0, 1, 1));

        let (a, b, s) = run_pair(
            ex,
            Phase::Ready,
            Ev::ActivityOverflow,
            Ev::ReplacementRegister,
        );
        assert!(has_code(&a, "CAPABILITY_UNAVAILABLE") && has_complete_snapshot(&b) && s.2 == 1);
        let (a, b, s) = run_pair(
            ex,
            Phase::Ready,
            Ev::MalformedFrame,
            Ev::ReplacementRegister,
        );
        assert!(has_code(&a, "INVALID_FRAME") && has_complete_snapshot(&b) && s.2 == 1);

        let (a, _, s) = run_pair(ex, Phase::DeadBeforeReap, Ev::ReplacementRegister, Ev::Pump);
        assert!(has_complete_snapshot(&a) && (s.2, s.3) == (1, 1));
        let (_, b, s) = run_pair(ex, Phase::DeadBeforeReap, Ev::Pump, Ev::ReplacementRegister);
        assert!(has_complete_snapshot(&b) && (s.2, s.3) == (1, 1));

        let (a, b, s) = run_pair(ex, Phase::Closing, Ev::FocusOpen, Ev::Pump);
        assert!(
            has_result(&a, "NO_CLIENT")
                && (has_code(&a, "INVALID_FRAME") || has_code(&b, "INVALID_FRAME"))
                && s.3 == 1
        );
        let (a, _, s) = run_pair(ex, Phase::Closed, Ev::ReplacementRegister, Ev::FocusOpen);
        assert!(has_complete_snapshot(&a) && s.2 == 1);
    }

    #[test]
    fn lifecycle_trace_ordered_pairs_by_unique_exercised_tuple() {
        let mut exercised = BTreeSet::new();
        check_pre_ready_pairs(&mut exercised);
        check_focus_pairs(&mut exercised);
        check_terminal_pairs(&mut exercised);

        let unreachable_with_guards: &[GuardRow] = &[
            (
                Phase::Unregistered,
                Ev::OperatorEof,
                Ev::Ack,
                "no operator waiter exists before Ready",
            ),
            (
                Phase::PendingRoute,
                Ev::OperatorTimeout,
                Ev::Ack,
                "focus cannot open while route is pending",
            ),
            (
                Phase::Paging,
                Ev::OperatorRevoke,
                Ev::Ack,
                "focus cannot open during catch-up paging",
            ),
            (
                Phase::AwaitAck,
                Ev::OperatorExtraInput,
                Ev::Ack,
                "focus cannot open before catch-up ACK",
            ),
            (
                Phase::Closed,
                Ev::ClientError,
                Ev::Ack,
                "closed peer is already reaped from endpoint",
            ),
        ];
        for (ph, first_ev, second_ev, guard) in unreachable_with_guards {
            assert_ne!(*guard, "");
            assert!(!exercised.contains(&(
                *ph,
                ObservedEvent::Dispatched(*first_ev),
                ObservedEvent::Dispatched(*second_ev),
            )));
            assert!(!exercised.contains(&(
                *ph,
                ObservedEvent::Dispatched(*first_ev),
                ObservedEvent::GuardedTerminal(*second_ev),
            )));
        }
        assert_eq!(exercised.len(), 30);
    }

    #[test]
    fn lifecycle_trace_ordered_pairs_negative_control_rejects_omitted_event() {
        let mut exercised = BTreeSet::new();
        let mut p = build_probe(Phase::FocusAwaitAck);
        let init_phase = p.observed_phase;
        drop(apply_event(&mut p, Ev::OperatorEof));
        let err = record_observed_pair(
            &mut exercised,
            init_phase,
            &p.observed,
            (
                ObservedEvent::Dispatched(Ev::OperatorEof),
                ObservedEvent::Dispatched(Ev::Ack),
            ),
        )
        .unwrap_err();
        assert!(err.contains("expected 2 observed events, got 1"), "{err}");
        assert!(exercised.is_empty());

        drop(apply_event(&mut p, Ev::Ack));
        let wrong_kind = record_observed_pair(
            &mut exercised,
            init_phase,
            &p.observed,
            (
                ObservedEvent::Dispatched(Ev::OperatorEof),
                ObservedEvent::GuardedTerminal(Ev::Ack),
            ),
        )
        .unwrap_err();
        assert!(wrong_kind.contains("expected"), "{wrong_kind}");
        assert!(exercised.is_empty());
    }
}
