#[cfg(test)]
mod proof_suite {
    use crate::attach::tests::hold_file_path;
    use crate::attach_conversation::tests::methods;
    use crate::conversation_history::tests::{
        append, install_claude, item, physical_work, rec, registered, said_at, started, transcript,
        user_row,
    };
    use crate::conversation_kit::{
        CHAT, Keys, OPERATOR_KEY, SEAT, UI_KEY, Ui, authority, hex, mac, within,
    };
    use crate::conversation_progress::tests::Chat;
    use core::time::Duration;
    use serde_json::{Value, json};
    use std::collections::VecDeque;
    use std::fs;
    use std::io::Write;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use telar_cli::cli::{
        Binding, ConversationDriver, ConversationEndpoint, FocusEnv, FocusTarget, Page, Paged,
        SnapshotSource, StreamOwner, TurnBudget, Upserts, request_focus,
    };
    use telar_core::world::{Clock, ManualClock, TimestampMs};
    use telar_scratch::socket_dir;

    #[derive(Default)]
    struct ProofSourceState {
        pending_upserts: VecDeque<(Value, Value)>,
        staged: Option<String>,
        committed: usize,
        aborted: usize,
    }

    struct ProofSource(Arc<Mutex<ProofSourceState>>);

    impl SnapshotSource for ProofSource {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-A", "offset": 1 }),
                items: vec![
                    json!({ "id": "m0", "order": 0, "revision": 0, "role": "user", "text": "seed" }),
                ],
                complete: true,
                encoded_line: None,
            })
        }

        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str, _: &mut TurnBudget) -> Paged {
            self.0.lock().unwrap().staged = Some(String::from("e-B"));
            Paged::Ready(Page {
                cursor: json!({ "epoch": "e-B", "offset": 1 }),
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
            let mut s = self.0.lock().unwrap();
            Some(
                s.pending_upserts
                    .drain(..)
                    .map(|(c, v)| (c, v.into()))
                    .collect(),
            )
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

    fn handshake(
        ep: &mut ConversationEndpoint,
        clock: &dyn Clock,
        peer: &mut Ui,
        purpose: &str,
        key: [u8; 32],
    ) {
        let nonce = hex(&[31_u8; 32]);
        let hello = json!({
            "auth": "telar.conversation-auth/1",
            "purpose": purpose,
            "surface": CHAT,
            "seat": SEAT,
            "nonce": nonce
        });
        peer.send(&hello.to_string());
        let _ = ep.turn_clock(clock);
        let offer = drain_now(peer).1.into_iter().next().unwrap();
        let proof = mac(key, "peer", purpose, &offer, &nonce);
        peer.binding = offer["binding"].clone();
        peer.send(&json!({ "proof": proof }).to_string());
        let _ = ep.turn_clock(clock);
        let (_, frames) = drain_now(peer);
        assert_eq!(frames.first(), Some(&json!({ "accepted": true })));
    }

    struct ReadyClient {
        _dir: telar_scratch::Scratch,
        _keys: Keys,
        ep: ConversationEndpoint,
        clock: ManualClock,
        ui: Ui,
        snap: Value,
    }

    fn setup_ready_client(tag: &str) -> ReadyClient {
        let dir = socket_dir(tag).unwrap();
        let keys = Keys::new(tag);
        let st = Arc::new(Mutex::new(ProofSourceState::default()));
        let mut ep = ConversationEndpoint::open(
            &dir,
            &keys.host,
            authority("gen-1"),
            Box::new(ProofSource(st)),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(10_000));
        let mut ui = Ui::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = ep.turn_clock(&clock);
        let snap = drain_now(&mut ui)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        ReadyClient {
            _dir: dir,
            _keys: keys,
            ep,
            clock,
            ui,
            snap,
        }
    }

    #[test]
    fn proof_delivery_ack_and_focus_rejects_early_duplicate_and_wrong_acks() {
        let ReadyClient {
            _dir,
            _keys,
            mut ep,
            clock,
            mut ui,
            snap,
        } = setup_ready_client("prf-ack-rej");
        let bad_acks = [
            json!({ "requestId": "r-wrong", "cursor": snap["cursor"] }),
            json!({ "requestId": "r-1", "cursor": { "epoch": "e-wrong", "offset": 1 } }),
            json!({ "requestId": "r-1", "cursor": { "epoch": "e-A", "offset": 0 } }),
        ];
        for body in &bad_acks {
            ui.send(&ui.frame("ack", body));
        }
        let _ = ep.turn_clock(&clock);
        let (_, replies) = drain_now(&mut ui);
        assert_eq!(replies.len(), 3);
        assert!(replies.iter().all(|f| f["code"] == json!("REFUSED")));
        assert_eq!(ep.counters().ack_refused, 3);
        assert_eq!(ep.counters().ack_accepted, 0);

        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(&clock);
        let (_, dup) = drain_now(&mut ui);
        assert_eq!(dup.len(), 1);
        assert_eq!(dup[0]["code"], json!("REFUSED"));
        assert_eq!(ep.counters().ack_accepted, 1);
        assert_eq!(ep.counters().ack_refused, 4);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum PeerOrder {
        OperatorFirst,
        ClientFirst,
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum RaceWinner {
        OperatorEof,
        ClientAck,
    }

    fn connect_pair_in_order(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        order: PeerOrder,
    ) -> (Ui, Ui) {
        let mut op = (order == PeerOrder::OperatorFirst).then(|| Ui::connect(ep.socket()));
        let mut ui = Ui::connect(ep.socket());
        handshake(ep, clock, &mut ui, "surface", UI_KEY);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let _ = ep.turn_clock(clock);
        let snap = drain_now(&mut ui)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(clock);
        let mut op = op.take().unwrap_or_else(|| Ui::connect(ep.socket()));
        handshake(ep, clock, &mut op, "operator", OPERATOR_KEY);
        (ui, op)
    }

    fn run_focus_eof_vs_ack(tag: &str, order: PeerOrder, winner: RaceWinner) {
        let dir = socket_dir(tag).unwrap();
        let keys = Keys::new(tag);
        let st = Arc::new(Mutex::new(ProofSourceState::default()));
        let mut ep = ConversationEndpoint::open(
            &dir,
            &keys.host,
            authority("gen-1"),
            Box::new(ProofSource(Arc::clone(&st))),
        )
        .unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(20_000));
        let (mut ui, mut op) = connect_pair_in_order(&mut ep, &clock, order);
        let _ = ep.turn_clock(&clock);
        let foc_snap = drain_now(&mut ui)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        let foc_ack = ui.frame(
            "ack",
            &json!({ "requestId": foc_snap["requestId"], "cursor": foc_snap["cursor"] }),
        );
        if winner == RaceWinner::OperatorEof {
            drop(op);
            let _ = ep.turn_clock(&clock);
            ui.send(&foc_ack);
            let _ = ep.turn_clock(&clock);
            let (_, res) = drain_now(&mut ui);
            assert!(res.iter().any(|f| f["code"] == json!("REFUSED")));
            assert_eq!(ep.counters().focus_committed, 0);
            assert_eq!(ep.counters().focus_aborted, 1);
            assert_eq!(st.lock().unwrap().committed, 0);
            assert_eq!(st.lock().unwrap().aborted, 1);
        } else {
            ui.send(&foc_ack);
            let _ = ep.turn_clock(&clock);
            let (_, op_out) = drain_now(&mut op);
            assert_eq!(op_out, vec![json!({ "result": "FOCUSED" })]);
            assert_eq!(ep.counters().focus_committed, 1);
            assert_eq!(ep.counters().focus_aborted, 0);
            clock.advance_ms(30_000).unwrap();
            let _ = ep.turn_clock(&clock);
            assert_eq!(
                ep.counters().focus_timed_out,
                0,
                "clock advance after FOCUSED must dispatch zero timeouts"
            );
        }
    }

    fn verify_focus_timeout_and_late_ack() {
        let ReadyClient {
            _dir,
            _keys,
            mut ep,
            mut clock,
            mut ui,
            snap,
        } = setup_ready_client("prf-foc-tmo");
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(&clock);
        let mut op = Ui::connect(ep.socket());
        handshake(&mut ep, &clock, &mut op, "operator", OPERATOR_KEY);
        let _ = ep.turn_clock(&clock);
        let foc_snap = drain_now(&mut ui)
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap();
        clock.advance_ms(15_000).unwrap();
        let _ = ep.turn_clock(&clock);
        let (_, op_out) = drain_now(&mut op);
        assert_eq!(op_out, vec![json!({ "result": "TIMEOUT" })]);
        assert_eq!(ep.counters().focus_timed_out, 1);
        assert_eq!(ep.counters().focus_aborted, 1);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": foc_snap["requestId"], "cursor": foc_snap["cursor"] }),
        ));
        let _ = ep.turn_clock(&clock);
        let (_, late) = drain_now(&mut ui);
        assert!(late.iter().any(|f| f["code"] == json!("REFUSED")));
        assert_eq!(ep.counters().focus_committed, 0);
    }

    #[test]
    fn proof_delivery_ack_and_focus_operator_eof_and_ack_both_orders() {
        run_focus_eof_vs_ack(
            "prf-foc-op-eof",
            PeerOrder::OperatorFirst,
            RaceWinner::OperatorEof,
        );
        run_focus_eof_vs_ack(
            "prf-foc-cl-eof",
            PeerOrder::ClientFirst,
            RaceWinner::OperatorEof,
        );
        run_focus_eof_vs_ack(
            "prf-foc-op-ack",
            PeerOrder::OperatorFirst,
            RaceWinner::ClientAck,
        );
        run_focus_eof_vs_ack(
            "prf-foc-cl-ack",
            PeerOrder::ClientFirst,
            RaceWinner::ClientAck,
        );
        verify_focus_timeout_and_late_ack();
    }

    fn bare_assistant(cwd: &str, uuid: &str, content: &Value) -> String {
        rec(
            cwd,
            &json!({ "type": "assistant", "uuid": uuid, "message": { "role": "assistant", "content": content } }),
        )
    }

    fn append_split_line(path: &Path, row: &str) {
        let bytes = row.as_bytes();
        let (head, tail) = bytes.split_at(bytes.len() / 2);
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(head).unwrap();
        file.write_all(tail).unwrap();
        file.write_all(b"\n").unwrap();
    }

    fn write_identity_seed(path: &Path, cwd: &str) {
        let seed_rows = [
            user_row(cwd, "u-1", "same"),
            bare_assistant(cwd, "a-bare", &json!([{ "type": "text", "text": "Hi" }])),
            said_at(cwd, ("a-bare", "msg-bare", 0), ""),
            rec(
                cwd,
                &json!({ "type": "assistant", "uuid": "h-think", "message": { "id": "m-h", "role": "assistant", "content": [{ "type": "thinking", "thinking": "secret" }] } }),
            ),
            user_row(cwd, "u-2", "same"),
            user_row(cwd, "u-1", "same"),
        ];
        fs::write(path, format!("{}\n", seed_rows.join("\n"))).unwrap();
    }

    fn append_identity_tail(path: &Path, cwd: &str) -> String {
        let tail_rows = [
            bare_assistant(
                cwd,
                "a-lat",
                &json!([{ "type": "thinking", "thinking": "h" }]),
            ),
            user_row(cwd, "u-mark", "marker"),
            said_at(cwd, ("a-lat", "msg-lat", 1), "Visible"),
            rec(
                cwd,
                &json!({ "type": "assistant", "apiBlockIndex": 0, "message": { "id": "msg-bare", "role": "assistant", "content": [{ "type": "text", "text": "Hi2" }] } }),
            ),
        ];
        for row in &tail_rows {
            append_split_line(path, row);
        }
        let stop = user_row(cwd, "u-stop", "stop");
        let (prefix, suffix) = stop.split_at(stop.floor_char_boundary(stop.len() / 2));
        append(path, prefix);
        format!("{suffix}\n")
    }

    #[test]
    fn proof_history_identity_visible_only_stable_anchors_and_splits() {
        let (chat, host) = started("prf-hist-id", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        write_identity_seed(&path, &cwd);

        let (mut ui, snap) = registered(&chat, None);
        assert_eq!(
            snap["items"],
            json!([
                item("user:u:u-1:0", (0, 0), "user", "same"),
                item("assistant:u:a-bare:0", (1, 1), "assistant", "Hi"),
                item("user:u:u-2:0", (2, 4), "user", "same"),
            ])
        );
        let suffix = append_identity_tail(&path, &cwd);
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        let got: Vec<(Value, Value)> = (0..4)
            .map(|index| {
                if index == 3 {
                    append(&path, &suffix);
                }
                let u = ui.recv();
                assert_eq!(u["kind"], json!("upsert"), "reply {u}");
                (u["cursor"]["offset"].clone(), u["item"].clone())
            })
            .collect();
        assert_eq!(
            got,
            vec![
                (json!(4), item("user:u:u-mark:0", (3, 7), "user", "marker")),
                (
                    json!(5),
                    item("assistant:m:msg-lat:1", (4, 8), "assistant", "Visible")
                ),
                (
                    json!(6),
                    item("assistant:u:a-bare:0", (1, 9), "assistant", "Hi2")
                ),
                (json!(7), item("user:u:u-stop:0", (5, 10), "user", "stop")),
            ]
        );
        host.stop(&chat);
    }

    fn attempt_focus(chat: &Chat) -> Result<(), String> {
        let (time, wait) = within(Duration::from_secs(5));
        let state_dir = chat.w.xdg[2].join("telar/acme");
        request_focus(
            &FocusEnv {
                state_dir: &state_dir,
                credentials: Some(&chat.keys.operator),
                seat_context: None,
                time,
                wait,
            },
            &FocusTarget {
                instance: "acme",
                surface: CHAT,
                seat: SEAT,
            },
        )
    }

    #[test]
    fn proof_observation_free_and_catchup_subscribe_partial_and_ack_gate() {
        let (chat, host) = started("prf-obs-free", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        let before_load = methods(&chat.w, "session/load");
        let before_prompt = methods(&chat.w, "session/prompt");
        let partial = user_row(&cwd, "u-part", "waiting-for-lf");
        fs::write(
            &path,
            format!("{}\n{partial}", user_row(&cwd, "u-0", "first")),
        )
        .unwrap();

        let (mut ui, snap) = registered(&chat, None);
        assert_eq!(
            snap["items"],
            json!([item("user:u:u-0:0", (0, 0), "user", "first")])
        );
        assert!(
            !hold_file_path(&chat.w).exists(),
            "observation must take no seat hold"
        );
        assert_eq!(methods(&chat.w, "session/load"), before_load);
        assert_eq!(methods(&chat.w, "session/prompt"), before_prompt);

        let pre_ack_focus = attempt_focus(&chat);
        assert!(
            pre_ack_focus
                .as_ref()
                .is_err_and(|e| e.starts_with("CONVERSATION_NO_CLIENT")),
            "focus must stay disabled before ACK: {pre_ack_focus:?}"
        );

        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );
        append(&path, "\n");
        let completed = ui.recv();
        assert_eq!(completed["kind"], json!("upsert"));
        assert_eq!(completed["item"]["text"], json!("waiting-for-lf"));
        assert_eq!(methods(&chat.w, "session/load"), before_load);
        assert_eq!(methods(&chat.w, "session/prompt"), before_prompt);
        host.stop(&chat);
    }

    #[test]
    fn proof_bounded_work_bursts_cadence_volume_and_other_seat() {
        let (chat, host) = started("prf-burst-vol", install_claude);
        let cwd = physical_work(&chat);
        let path = transcript(&chat, &cwd);
        fs::write(&path, format!("{}\n", user_row(&cwd, "u-init", "init"))).unwrap();
        let (mut ui, snap) = registered(&chat, None);
        ui.send(
            "ack",
            &json!({ "requestId": "r-1", "cursor": snap["cursor"] }),
        );

        let body = "v".repeat(280_000);
        let mut burst = String::new();
        for i in 0..16_usize {
            burst.push_str(&user_row(&cwd, &format!("vol-{i}"), &body));
            burst.push('\n');
        }
        append(&path, &burst);
        for i in 0..16_u64 {
            let u = ui.recv();
            assert_eq!(u["kind"], json!("upsert"));
            assert_eq!(u["cursor"]["offset"], json!(i.saturating_add(2)));
            assert_eq!(u["item"]["text"].as_str().map(str::len), Some(280_000));
        }
        host.stop(&chat);
    }
}
