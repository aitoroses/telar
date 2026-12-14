#[cfg(test)]
mod tests {
    use crate::conversation_kit::{
        CHAT, Keys, OPERATOR_KEY, Rig, SEAT, UI_KEY, Ui, WRONG_KEY, authority, hex, mac, write_key,
    };
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};
    use telar_cli::cli::{
        Binding, ConversationDriver, ConversationEndpoint, Page, Paged, SnapshotSource,
    };
    use telar_scratch::socket_dir;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum State {
        Authenticated,
        PendingRoute,
        CatchupPaging,
        CatchupAckPending,
        Ready,
        FocusPaging,
        FocusAckPending,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Event {
        Register,
        Ack,
        FocusOpen,
        ClientError,
        ClientEof,
        ReplacementRegister,
        RevokeOperator,
        ActivityGap,
    }

    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    enum Mode {
        #[default]
        Single,
        Pending,
        Paged,
    }

    const STATES: [State; 7] = [
        State::Authenticated,
        State::PendingRoute,
        State::CatchupPaging,
        State::CatchupAckPending,
        State::Ready,
        State::FocusPaging,
        State::FocusAckPending,
    ];

    const EVENTS: [Event; 8] = [
        Event::Register,
        Event::Ack,
        Event::FocusOpen,
        Event::ClientError,
        Event::ClientEof,
        Event::ReplacementRegister,
        Event::RevokeOperator,
        Event::ActivityGap,
    ];

    #[derive(Default)]
    struct Stats {
        mode: Mode,
        attached: usize,
        epoch: u64,
        reg_next: Option<Page>,
        focus_next: Option<Page>,
        focus_staged: usize,
        focus_committed: usize,
        focus_aborted: usize,
        resumed_same_epoch: usize,
        changes_polled: usize,
        changes_while_detached: usize,
    }

    struct MatrixSource(Arc<Mutex<Stats>>);

    fn mk_page(epoch: &str, offset: u64, mode: Mode) -> Page {
        Page {
            cursor: json!({ "epoch": epoch, "offset": offset }),
            items: vec![json!({
                "id": format!("m{offset}"),
                "order": offset,
                "revision": 0,
                "role": "user",
                "text": format!("t{offset}")
            })],
            complete: mode == Mode::Single,
        }
    }

    impl SnapshotSource for MatrixSource {
        fn page(&mut self, _: &Binding, _: &str, from: Option<&Value>) -> Paged {
            let mut s = self.0.lock().unwrap();
            if s.mode == Mode::Pending {
                return Paged::Pending;
            }
            if let Some(c) = from
                && s.attached == 0
                && s.epoch > 0
                && c["epoch"] == json!(format!("e{}", s.epoch))
            {
                s.attached = 1;
                s.resumed_same_epoch = s.resumed_same_epoch.saturating_add(1);
                drop(s);
                return Paged::Ready(Page {
                    cursor: c.clone(),
                    items: Vec::new(),
                    complete: true,
                });
            }
            s.epoch = s.epoch.saturating_add(1);
            let ep = format!("e{}", s.epoch);
            let paged = s.mode == Mode::Paged;
            s.attached = 1;
            if paged {
                s.reg_next = Some(mk_page(&ep, 2, Mode::Single));
                drop(s);
                Paged::Ready(mk_page(&ep, 1, Mode::Paged))
            } else {
                drop(s);
                Paged::Ready(mk_page(&ep, 1, Mode::Single))
            }
        }

        fn focus(&mut self, _: &Binding, _: &str) -> Paged {
            let mut s = self.0.lock().unwrap();
            let paged = s.mode == Mode::Paged;
            s.focus_staged = 1;
            if paged {
                s.focus_next = Some(mk_page("ef", 2, Mode::Single));
                drop(s);
                Paged::Ready(mk_page("ef", 1, Mode::Paged))
            } else {
                drop(s);
                Paged::Ready(mk_page("ef", 1, Mode::Single))
            }
        }

        fn next(&mut self, _: &Binding, _: &Value) -> Paged {
            let mut s = self.0.lock().unwrap();
            let out = s.focus_next.take().or_else(|| s.reg_next.take());
            drop(s);
            out.map_or(Paged::Unavailable, Paged::Ready)
        }

        fn commit_focus(&mut self, _: &Binding) {
            let mut s = self.0.lock().unwrap();
            if s.focus_staged > 0 {
                s.focus_staged = 0;
                s.focus_committed = s.focus_committed.saturating_add(1);
            }
        }

        fn abort_focus(&mut self, _: &Binding) {
            let mut s = self.0.lock().unwrap();
            if s.focus_staged > 0 {
                s.focus_staged = 0;
                s.focus_next = None;
                s.focus_aborted = s.focus_aborted.saturating_add(1);
            }
        }

        fn changes(&mut self, _: &Binding) -> Option<Vec<(Value, Value)>> {
            let mut s = self.0.lock().unwrap();
            s.changes_polled = s.changes_polled.saturating_add(1);
            if s.attached == 0 || s.focus_staged > 0 {
                s.changes_while_detached = s.changes_while_detached.saturating_add(1);
            }
            drop(s);
            Some(Vec::new())
        }

        fn release(&mut self, _: &Binding) {
            let mut s = self.0.lock().unwrap();
            s.attached = 0;
            s.reg_next = None;
            s.focus_next = None;
            s.focus_staged = 0;
        }
    }

    struct Env {
        rig: Rig,
        log: Arc<Mutex<Stats>>,
        ui: Option<Ui>,
        alt: Ui,
        op: Option<Ui>,
        ready_op: Option<(Ui, String)>,
        reg_cursor: Value,
        focus_req: String,
        focus_cursor: Value,
    }

    fn stage_operator(rig: &mut Rig) -> (Ui, String) {
        let mut op = rig.ui();
        let nonce = hex(&[17_u8; 32]);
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

    fn setup(state: State) -> Env {
        let dir = socket_dir("mat").unwrap();
        let keys = Keys::new("mat");
        let mode = match state {
            State::PendingRoute => Mode::Pending,
            State::CatchupPaging => Mode::Paged,
            State::Authenticated
            | State::CatchupAckPending
            | State::Ready
            | State::FocusPaging
            | State::FocusAckPending => Mode::Single,
        };
        let log = Arc::new(Mutex::new(Stats {
            mode,
            ..Stats::default()
        }));
        let src = Box::new(MatrixSource(Arc::clone(&log)));
        let ep = ConversationEndpoint::open(&dir, &keys.host, authority("gen-1"), src).unwrap();
        let mut rig = Rig::from_parts(dir, keys, ep);
        let mut ui = rig.ui();
        ui.handshake(&mut rig, "surface", UI_KEY);
        let mut alt = rig.ui();
        alt.handshake(&mut rig, "surface", UI_KEY);
        let ready_op = Some(stage_operator(&mut rig));
        let mut env = Env {
            rig,
            log,
            ui: Some(ui),
            alt,
            op: None,
            ready_op,
            reg_cursor: json!({ "epoch": "e1", "offset": 1 }),
            focus_req: String::from("f-none"),
            focus_cursor: json!({ "epoch": "ef", "offset": 1 }),
        };
        advance_to(&mut env, state);
        env
    }

    fn advance_to(env: &mut Env, state: State) {
        if state == State::Authenticated {
            return;
        }
        let ui = env.ui.as_mut().unwrap();
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        if state == State::PendingRoute {
            env.rig.ep.turn(env.rig.now);
            return;
        }
        if state == State::CatchupPaging {
            let p1 = ui.recv(&mut env.rig).unwrap();
            assert_eq!(p1["complete"], json!(false));
            return;
        }
        let snap = ui.recv(&mut env.rig).unwrap();
        env.reg_cursor = snap["cursor"].clone();
        if state == State::CatchupAckPending {
            return;
        }
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": env.reg_cursor }),
        ));
        env.rig.settle();
        if state == State::Ready {
            return;
        }
        env.log.lock().unwrap().mode = if state == State::FocusPaging {
            Mode::Paged
        } else {
            Mode::Single
        };
        let mut op = env.rig.ui();
        op.handshake(&mut env.rig, "operator", OPERATOR_KEY);
        let ui = env.ui.as_mut().unwrap();
        let lead = ui.recv(&mut env.rig).unwrap();
        let fp = ui.recv(&mut env.rig).unwrap();
        env.focus_req = lead["requestId"].as_str().unwrap().to_owned();
        env.focus_cursor = fp["cursor"].clone();
        env.op = Some(op);
    }

    fn send_ack(env: &mut Env, state: State) {
        let Some(ui) = env.ui.as_mut() else {
            return;
        };
        let body = if state == State::FocusAckPending {
            json!({ "requestId": env.focus_req, "cursor": env.focus_cursor })
        } else {
            json!({ "requestId": "r-1", "cursor": env.reg_cursor })
        };
        ui.send(&ui.frame("ack", &body));
    }

    fn apply_event(env: &mut Env, state: State, ev: Event) {
        match ev {
            Event::Register => {
                if let Some(ui) = env.ui.as_mut() {
                    ui.send(&ui.frame("register", &json!({ "requestId": "r-dup" })));
                }
            }
            Event::Ack => send_ack(env, state),
            Event::FocusOpen => {
                if let Some((mut op, proof)) = env.ready_op.take() {
                    op.send(&proof);
                    env.op = Some(op);
                }
            }
            Event::ClientError => {
                if let Some(ui) = env.ui.as_mut() {
                    ui.send(&ui.frame(
                        "error",
                        &json!({ "requestId": env.focus_req, "code": "REFUSED" }),
                    ));
                }
            }
            Event::ClientEof => drop(env.ui.take()),
            Event::ReplacementRegister => {
                env.log.lock().unwrap().mode = Mode::Single;
                let body = json!({ "requestId": "r-rep", "cursor": env.reg_cursor });
                env.alt.send(&env.alt.frame("register", &body));
            }
            Event::RevokeOperator => write_key(&env.rig.keys.host, "operator", "", WRONG_KEY),
            Event::ActivityGap => {
                let mut a = authority("gen-1");
                a.activity
                    .insert(SEAT.to_owned(), json!({ "state": "held" }));
                env.rig.ep.authority_gap();
                env.rig.ep.set_authority(a);
            }
        }
    }

    fn assert_focus_refused(rig: &mut Rig, tag: &str) {
        write_key(&rig.keys.host, "operator", "", OPERATOR_KEY);
        let mut probe = rig.ui();
        probe.handshake(rig, "operator", OPERATOR_KEY);
        let res = probe.recv(rig).unwrap();
        assert_eq!(res["result"], json!("NO_CLIENT"), "ready leak: {tag}");
    }

    fn assert_invariants(env: &mut Env, state: State, pair: (Event, Event)) {
        let (e1, e2) = pair;
        let tag = format!("{state:?} -> ({e1:?}, {e2:?})");
        let s = env.log.lock().unwrap();
        assert_eq!(s.changes_while_detached, 0, "{tag}");
        if matches!(e1, Event::RevokeOperator) || matches!(e2, Event::RevokeOperator) {
            assert_eq!(s.focus_committed, 0, "revoked op committed: {tag}");
        }
        if state != State::FocusAckPending {
            assert_eq!(s.focus_committed, 0, "focus committed outside ack: {tag}");
        }
        if matches!(state, State::CatchupAckPending | State::Ready)
            && e1 == Event::ClientEof
            && e2 == Event::ReplacementRegister
        {
            assert!(
                s.resumed_same_epoch > 0,
                "same-turn resume lost epoch: {tag}"
            );
            assert!(s.attached > 0, "reap released replacement stream: {tag}");
        }
        let could_become_ready = state == State::CatchupAckPending
            && (e1 == Event::Ack || e2 == Event::Ack)
            && e1 != Event::ClientEof
            && e2 != Event::ClientEof
            && e1 != Event::ActivityGap
            && e2 != Event::ActivityGap;
        if !matches!(
            state,
            State::Ready | State::FocusPaging | State::FocusAckPending
        ) && !could_become_ready
        {
            assert_eq!(s.changes_polled, 0, "streamed before ready: {tag}");
        }
        drop(s);
        if matches!(
            state,
            State::Authenticated | State::PendingRoute | State::CatchupPaging
        ) {
            assert_focus_refused(&mut env.rig, &tag);
        }
    }

    fn run_pair(state: State, e1: Event, e2: Event) {
        let mut env = setup(state);
        env.log.lock().unwrap().changes_polled = 0;
        apply_event(&mut env, state, e1);
        apply_event(&mut env, state, e2);
        env.rig.ep.turn(env.rig.now);
        env.rig.ep.turn(env.rig.now);
        assert_invariants(&mut env, state, (e1, e2));
        drop((env.ui, env.op, env.ready_op, env.alt));
        env.rig.settle();
        let s = env.log.lock().unwrap();
        let clean = s.attached == 0 && s.focus_staged == 0;
        drop(s);
        assert!(clean, "{state:?} ({e1:?},{e2:?})");
    }

    fn run_state(state: State) -> usize {
        let mut checked = 0_usize;
        for e1 in EVENTS {
            for e2 in EVENTS {
                run_pair(state, e1, e2);
                checked = checked.saturating_add(1);
            }
        }
        checked
    }

    #[test]
    fn exhaustive_ordered_event_pairs_hold_binding_invariants_across_all_states() {
        let checked: usize = STATES.into_iter().map(run_state).sum();
        assert_eq!(checked, 448);
    }
}
