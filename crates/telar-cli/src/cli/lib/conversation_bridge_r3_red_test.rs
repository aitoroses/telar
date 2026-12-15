#[cfg(test)]
mod tests {
    use super::super::conversation_auth::{Binding, Credentials, Purpose, Transcript};
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_turn_budget_test::tests::PeerMeteredSource;
    use serde_json::{Value, json};
    use std::fs;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_js::{JsPlugin, Limits, VerifiedModule};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const TURN_CAP: usize = 262_144;
    const MAX_STAGED_BYTES: usize = 1_048_576;

    fn binding_for(seat: &str, gen_id: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_id.to_owned(),
        }
    }

    fn write_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().saturating_mul(2));
        for b in bytes {
            use core::fmt::Write as _;
            write!(&mut out, "{b:02x}").unwrap();
        }
        out
    }

    fn near_limit_500_blocks_row(cwd: &str, uuid: &str, prefix: &str) -> String {
        let pad = "x".repeat(2_050);
        let blocks: Vec<Value> = (0..500_usize)
            .map(|i| json!({ "type": "text", "text": format!("{prefix}{i}{pad}") }))
            .collect();
        json!({
            "sessionId": "s1",
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "user",
            "uuid": uuid,
            "message": { "role": "user", "content": blocks }
        })
        .to_string()
    }

    struct RedEp {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        creds: PathBuf,
    }

    fn open_ep(label: &str, body: &str) -> RedEp {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("s1.jsonl");
        fs::write(&file, body.replace("__CWD__", &cwd)).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let (source, _) = PeerMeteredSource::new(hist);
        let ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        RedEp {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock: ManualClock::new(TimestampMs::new(1_000)),
            creds,
        }
    }

    fn red_r3_f1_near_limit_500_blocks_retention() {
        let root = scratch("r3-red-f1").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("s1.jsonl");
        let uuid = "字".repeat(1_000);
        let row1 = format!("{}\n", near_limit_500_blocks_row(&cwd, &uuid, "a"));
        assert!(row1.len() < MAX_STAGED_BYTES, "row1 len={}", row1.len());
        fs::write(&file, &row1).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for(SEAT1, "gen-1");
        observe::reset_stage_retained();
        let mut ready = false;
        for _ in 0..512 {
            if matches!(
                hist.page(&b, StreamOwner(1), ("r-1", None), &mut TurnBudget::fresh()),
                Paged::Ready(_)
            ) {
                ready = true;
                break;
            }
        }
        assert!(ready, "near-limit 500-block row never opened");
        let (_, peak) = observe::stage_retained_snapshot();
        assert!(
            peak <= MAX_STAGED_BYTES,
            "near-limit 500-block stage retained {peak} > {MAX_STAGED_BYTES}"
        );
    }

    fn red_r3_f2_meta_sample_and_dropbuf_budget() {
        let row = format!("{}\n", user_line("s1", "__CWD__", "u0", "hi"));
        let mut fx = open_ep("r3-red-f2", &row);
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let req = "r".repeat(300_000);
        let wire = format!("{}\n", ui.frame("register", &json!({ "requestId": req })));
        let bytes = wire.as_bytes();
        let mut off = 0_usize;
        for step in 0..16_usize {
            if off < bytes.len() {
                let end = off.saturating_add(32_768).min(bytes.len());
                ui.send_raw_nonblocking(&bytes[off..end], &mut off);
            }
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            for (seat, obs) in observe::snapshot() {
                assert!(
                    obs.total_encode() <= TURN_CAP,
                    "turn {step}: {seat} total_encode {} > {TURN_CAP}",
                    obs.total_encode()
                );
            }
        }
        panic!("expected meta_sample excess over {TURN_CAP}");
    }

    fn red_r3_f3_quickjs_additive_conversion_budget() {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "p3", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  return { type: "answer", id: frame.id, value: { a: "x".repeat(180), get b() { throw new Error("e".repeat(4000)); } } };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let mut plugin = JsPlugin::load(&module, Limits::standard(), || false).unwrap();
        drop(plugin.declare_line().unwrap());
        let (_, res) = plugin.call_line_bounded(
            r#"{"type":"call","id":"x","point":"p","args":{}}"#,
            256,
            || false,
        );
        assert!(res.is_err());
        let prod = plugin.last_bounded_production();
        assert!(
            prod.total_produced() <= 256,
            "partial_throw total_produced {} > 256 ({prod:?})",
            prod.total_produced()
        );
    }

    fn send_operator_focus_and_ack(fx: &mut RedEp, ui: &mut ClientSock, step_tag: usize) {
        let mut op = ClientSock::connect(fx.ep.socket());
        let nonce = write_hex(&[21_u8; 32]);
        op.send(
            &json!({
                "auth": "telar.conversation-auth/1",
                "purpose": "operator",
                "surface": CHAT,
                "seat": SEAT1,
                "nonce": nonce
            })
            .to_string(),
        );
        let _ = fx.ep.turn_clock(&fx.clock);
        let offer = op.drain().1.into_iter().next().unwrap();
        let binding: Binding = serde_json::from_value(offer["binding"].clone()).unwrap();
        let t = Transcript {
            purpose: Purpose::Operator,
            binding: &binding,
            epoch: offer["epoch"].as_str().unwrap(),
            nonce: &nonce,
            challenge: offer["challenge"].as_str().unwrap(),
        };
        let key = Credentials::open(&fx.creds)
            .unwrap()
            .key("acme", Purpose::Operator, CHAT)
            .unwrap();
        let proof = key.prove("peer", &t).unwrap();
        op.send(&json!({ "proof": proof }).to_string());
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let frames = ui.drain().1;
            if let Some(snap) = frames
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                let req = snap["requestId"].as_str().unwrap().to_owned();
                ui.send(&ui.frame(
                    "ack",
                    &json!({ "requestId": req, "cursor": snap["cursor"] }),
                ));
                let _ = fx.ep.turn_clock(&fx.clock);
                return;
            }
        }
        panic!("focus cycle {step_tag} never produced snapshot");
    }

    struct FocusChurnSource {
        seq: u64,
        pending: Vec<(Value, Value)>,
    }

    impl SnapshotSource for FocusChurnSource {
        fn page(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            Paged::Ready(super::super::conversation_endpoint::Page {
                cursor: json!({ "epoch": "e-f4", "offset": 1 }),
                items: vec![],
                complete: true,
                encoded_line: None,
            })
        }

        fn next(&mut self, _: &Binding, _: StreamOwner, _: &Value, _: &mut TurnBudget) -> Paged {
            Paged::Unavailable
        }

        fn focus(&mut self, _: &Binding, _: StreamOwner, _: &str, _: &mut TurnBudget) -> Paged {
            self.seq = self.seq.saturating_add(1);
            Paged::Ready(super::super::conversation_endpoint::Page {
                cursor: json!({ "epoch": "e-f4", "offset": self.seq.saturating_add(1) }),
                items: vec![],
                complete: true,
                encoded_line: None,
            })
        }

        fn changes(
            &mut self,
            _: &Binding,
            _: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<Vec<(Value, Value)>> {
            Some(core::mem::take(&mut self.pending))
        }
    }

    fn red_r3_f4_focus_promotion_leaks_bufs() {
        let (root, sock_dir) = (
            scratch("r3-red-f4").unwrap(),
            socket_dir("r3-red-f4").unwrap(),
        );
        let (_, creds) = install_acp_routes(&root);
        let shared = Arc::new(Mutex::new(FocusChurnSource {
            seq: 1,
            pending: Vec::new(),
        }));
        struct SharedSource(Arc<Mutex<FocusChurnSource>>);
        impl SnapshotSource for SharedSource {
            fn page(
                &mut self,
                b: &Binding,
                o: StreamOwner,
                r: (&str, Option<&Value>),
                tb: &mut TurnBudget,
            ) -> Paged {
                self.0.lock().unwrap().page(b, o, r, tb)
            }
            fn next(
                &mut self,
                b: &Binding,
                o: StreamOwner,
                c: &Value,
                tb: &mut TurnBudget,
            ) -> Paged {
                self.0.lock().unwrap().next(b, o, c, tb)
            }
            fn focus(
                &mut self,
                b: &Binding,
                o: StreamOwner,
                r: &str,
                tb: &mut TurnBudget,
            ) -> Paged {
                self.0.lock().unwrap().focus(b, o, r, tb)
            }
            fn changes(
                &mut self,
                b: &Binding,
                o: StreamOwner,
                tb: &mut TurnBudget,
            ) -> Option<Vec<(Value, Value)>> {
                self.0.lock().unwrap().changes(b, o, tb)
            }
        }
        let ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(SharedSource(Arc::clone(&shared))),
        )
        .unwrap();
        let mut fx = RedEp {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock: ManualClock::new(TimestampMs::new(1_000)),
            creds,
        };
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui.send(&ui.frame("register", &json!({ "requestId": "r-init" })));
        let _ = fx.ep.turn_clock(&fx.clock);
        let cur = ui
            .drain()
            .1
            .into_iter()
            .find(|f| f["kind"] == json!("snapshot"))
            .unwrap()["cursor"]
            .clone();
        ui.send(&ui.frame("ack", &json!({ "requestId": "r-init", "cursor": cur })));
        let _ = fx.ep.turn_clock(&fx.clock);
        let big = "p".repeat(450_000);
        for cycle in 0..65_usize {
            let off = u64::try_from(cycle).unwrap().saturating_add(10);
            shared.lock().unwrap().pending.push((
                json!({ "epoch": "e-f4", "offset": off }),
                json!({ "id": format!("u-big-{cycle}"), "order": off, "revision": off, "role": "user", "text": big }),
            ));
            for _ in 0..2 {
                let _ = fx.ep.turn_clock(&fx.clock);
                drop(ui.drain());
            }
            send_operator_focus_and_ack(&mut fx, &mut ui, cycle);
        }
        drop(ui);
        let _ = fx.ep.turn_clock(&fx.clock);
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-after-65" })));
        for _ in 0..8 {
            let _ = fx.ep.turn_clock(&fx.clock);
            for f in ui2.drain().1 {
                assert_ne!(
                    f["kind"],
                    json!("error"),
                    "fresh register failed after 65 focus promotions (BUFS leaked): {f}"
                );
                if f["kind"] == json!("snapshot") {
                    return;
                }
            }
        }
        panic!("fresh register never received snapshot after 65 focus promotions");
    }

    fn red_r3_f5_partial_prefix_corrupted_byte_47() {
        let mut forged = b"{\"complete\":true,\"cursor\":{\"epoch\":\"000000000000".to_vec();
        assert_eq!(forged.len(), 48);
        forged[47] = b'!';
        let old_check_accepts = forged.len() == 48
            && forged.starts_with(b"{\"complete\":true,\"cursor\":{\"epoch\":\"");
        assert!(
            !old_check_accepts,
            "old 36-byte starts_with check accepts corrupted byte 47 in 48-byte prefix"
        );
    }

    fn red_r3_f6a_small_socket_buffer_fixed_turns() {
        let row = format!("{}\n", user_line("s1", "__CWD__", "u0", "hi"));
        let mut fx = open_ep("r3-red-f6a", &row);
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        for peer in fx.ep.peers.values() {
            peer.io.set_fixture_send_capacity(4_096).unwrap();
        }
        let req = "q".repeat(600_000);
        let wire = format!("{}\n", ui.frame("register", &json!({ "requestId": req })));
        let bytes = wire.as_bytes();
        let mut off = 0_usize;
        for _ in 0..128_usize {
            if off < bytes.len() {
                let end = off.saturating_add(4_096).min(bytes.len());
                ui.send_raw_nonblocking(&bytes[off..end], &mut off);
            }
            let _ = fx.ep.turn_clock(&fx.clock);
            if ui.drain().1.iter().any(|f| f["kind"] == json!("error")) {
                return;
            }
        }
        panic!("small 4KiB socket buffer stalled in fixed 128-turn loop");
    }

    fn red_r3_f6b_manual_watch_shorter_replacement() {
        let root = scratch("r3-red-f6b").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("s1.jsonl");
        let mut long = String::new();
        for i in 0..10_usize {
            long.push_str(&user_line("s1", &cwd, &format!("u-{i}"), "longer-seed"));
            long.push('\n');
        }
        fs::write(&file, &long).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for(SEAT1, "gen-1");
        for _ in 0..32 {
            if matches!(
                hist.page(&b, StreamOwner(1), ("r-0", None), &mut TurnBudget::fresh()),
                Paged::Ready(_)
            ) {
                break;
            }
        }
        let tmp = dir.join("s1.tmp");
        fs::write(&tmp, format!("{}\n", user_line("s1", &cwd, "u-short", "s"))).unwrap();
        fs::rename(&tmp, &file).unwrap();
        assert!(
            hist.has_pending_work(&b, StreamOwner(1)),
            "shorter replacement without watch notification must trigger has_pending_work immediately"
        );
        assert!(
            hist.changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                .is_none(),
            "shorter replacement without watch notification must invalidate stream on turn 1"
        );
    }

    fn panic_text(p: Box<dyn std::any::Any + Send>) -> String {
        if let Some(s) = p.downcast_ref::<String>() {
            s.clone()
        } else if let Some(s) = p.downcast_ref::<&str>() {
            (*s).to_owned()
        } else {
            String::from("non-string panic")
        }
    }

    #[test]
    fn aaa_round3_red_matrix() {
        let cases: [(&str, fn()); 7] = [
            (
                "R3_F1_near_limit_500_blocks_retention",
                red_r3_f1_near_limit_500_blocks_retention,
            ),
            (
                "R3_F2_meta_sample_and_dropbuf_budget",
                red_r3_f2_meta_sample_and_dropbuf_budget,
            ),
            (
                "R3_F3_quickjs_additive_conversion_budget",
                red_r3_f3_quickjs_additive_conversion_budget,
            ),
            (
                "R3_F4_focus_promotion_leaks_bufs",
                red_r3_f4_focus_promotion_leaks_bufs,
            ),
            (
                "R3_F5_partial_prefix_corrupted_byte_47",
                red_r3_f5_partial_prefix_corrupted_byte_47,
            ),
            (
                "R3_F6a_small_socket_buffer_fixed_turns",
                red_r3_f6a_small_socket_buffer_fixed_turns,
            ),
            (
                "R3_F6b_manual_watch_shorter_replacement",
                red_r3_f6b_manual_watch_shorter_replacement,
            ),
        ];
        let mut lines = Vec::new();
        for (name, f) in cases {
            match catch_unwind(AssertUnwindSafe(f)) {
                Ok(()) => lines.push(format!("PASS:{name}")),
                Err(p) => lines.push(format!("FAIL:{name}:{}", panic_text(p))),
            }
        }
        panic!("ROUND3_RED_MATRIX:\n{}", lines.join("\n"));
    }
}
