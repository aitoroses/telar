#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{SettleMode, TURN_HASH_CAP, TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_turn_budget_test::tests::PeerMeteredSource;
    use super::super::js_transport::JsTransport;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_js::VerifiedModule;
    use telar_powers::process::CallDeadline;
    use telar_scenario::plugin::{PluginError, PluginTransport, decode_wire_frame};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const TURN_CAP: usize = 262_144;

    struct WireHarness {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        hist: Arc<Mutex<NativeHistory>>,
        creds: PathBuf,
    }

    fn open_wire_harness(label: &str, f1_body: &str, f2_body: &str) -> WireHarness {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        fs::write(&f1, f1_body.replace("__CWD__", &cwd)).unwrap();
        fs::write(&f2, f2_body.replace("__CWD__", &cwd)).unwrap();
        route_two(&routes, &cwd, &f1, &f2);
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let (source, _) = PeerMeteredSource::new(Arc::clone(&hist));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let ep = ConversationEndpoint::open(&sock_dir, &creds, auth, Box::new(source)).unwrap();
        WireHarness {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock: ManualClock::new(TimestampMs::new(1_000)),
            hist,
            creds,
        }
    }

    fn route_two(routes: &Routes, cwd: &str, f1: &Path, f2: &Path) {
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "s1",
            (cwd, cwd, &f1.display().to_string()),
        );
        set_test_route(
            routes,
            SEAT2,
            "gen-2",
            "s2",
            (cwd, cwd, &f2.display().to_string()),
        );
    }

    fn assert_bounded_turn(tag: &str, step: usize) -> observe::ObservedTurnBytes {
        for (seat, obs) in observe::snapshot() {
            assert!(
                obs.read <= TURN_CAP,
                "{tag} turn {step}: {seat} read {} > {TURN_CAP}",
                obs.read
            );
            assert!(
                obs.hash.saturating_add(obs.js_source_digest) <= TURN_CAP,
                "{tag} turn {step}: {seat} source hash {} > {TURN_CAP}",
                obs.hash.saturating_add(obs.js_source_digest)
            );
            assert!(
                obs.total_encode() <= TURN_CAP,
                "{tag} turn {step}: {seat} encode {} (req={} resp={} page={}) > {TURN_CAP}",
                obs.total_encode(),
                obs.bridge_req,
                obs.bridge_resp,
                obs.encode
            );
        }
        observe::seat_bytes(SEAT1)
    }

    fn lone_surrogate_row(block_count: usize) -> String {
        let uuid = "\\ud800".repeat(1_000);
        let mut blocks = String::new();
        for idx in 0..block_count {
            if idx > 0 {
                blocks.push(',');
            }
            blocks.push_str(r#"{"type":"text","text":"a"}"#);
        }
        format!(
            "{{\"sessionId\":\"s1\",\"cwd\":\"__CWD__\",\"timestamp\":\"2026-12-14T10:00:00.000Z\",\"type\":\"user\",\"uuid\":\"{uuid}\",\"message\":{{\"role\":\"user\",\"content\":[{blocks}]}}}}\n"
        )
    }

    fn blocks_row(uuid: &str, count: usize, text_fn: impl Fn(usize) -> String) -> String {
        let blocks: Vec<Value> = (0..count)
            .map(|i| json!({ "type": "text", "text": text_fn(i) }))
            .collect();
        json!({
            "sessionId": "s1",
            "cwd": "__CWD__",
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "user",
            "uuid": uuid,
            "message": { "role": "user", "content": blocks }
        })
        .to_string()
    }

    fn drive_rejection_with_sibling(h: &mut WireHarness, tag: &str) -> (bool, bool, usize, usize) {
        let mut ui1 = ClientSock::connect(h.ep.socket());
        let mut ui2 = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui1, ("surface", SEAT1), &h.creds);
        handshake(&mut h.ep, &h.clock, &mut ui2, ("surface", SEAT2), &h.creds);
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-s1" })));
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-s2" })));
        let (mut s1_err, mut s2_ok) = (false, false);
        let (mut max_resp, mut total_src_hash) = (0_usize, 0_usize);
        for step in 0..96_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let obs = assert_bounded_turn(tag, step);
            max_resp = max_resp.max(obs.bridge_resp);
            total_src_hash = total_src_hash.saturating_add(obs.js_source_digest);
            if ui1.drain().1.into_iter().any(|f| {
                f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
            }) {
                s1_err = true;
            }
            if ui2
                .drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                s2_ok = true;
            }
            if s1_err && s2_ok {
                break;
            }
        }
        (s1_err, s2_ok, max_resp, total_src_hash)
    }

    #[test]
    fn history_bridge_wire_lone_surrogates_and_escaping_stay_bounded() {
        let bad = lone_surrogate_row(100);
        let sib = format!("{}\n", user_line("s2", "__CWD__", "s2-0", "sib-ok"));
        let mut h = open_wire_harness("hb-wire-surr", &bad, &sib);
        let (s1_err, s2_ok, _, _) = drive_rejection_with_sibling(&mut h, "lone-surrogate");
        assert!(s1_err, "lone-surrogate row must be rejected cleanly");
        assert!(s2_ok, "sibling peer must advance while seat 1 fails");
    }

    fn collect_snapshot_frames(frames: Vec<Value>, items: &mut Vec<Value>) -> bool {
        let mut done = false;
        for f in frames {
            if f["kind"] != json!("snapshot") {
                continue;
            }
            items.extend(f["items"].as_array().unwrap().iter().cloned());
            if f["complete"] == json!(true) {
                done = true;
            }
        }
        done
    }

    #[test]
    fn history_bridge_wire_long_valid_id_500_blocks_and_oversize_first_item() {
        let valid_id = "字".repeat(1_000);
        let valid_row = blocks_row(&valid_id, 500, |i| format!("😀\"\t\\\x01\x1f-{i}"));
        let sib = format!("{}\n", user_line("s2", "__CWD__", "s2-0", "sib-ok"));
        let mut h = open_wire_harness("hb-wire-500", &format!("{valid_row}\n"), &sib);
        let mut ui1 = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui1, ("surface", SEAT1), &h.creds);
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-500" })));
        let mut items = Vec::new();
        let mut complete = false;
        for step in 0..256_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let _ = assert_bounded_turn("500-valid", step);
            if collect_snapshot_frames(ui1.drain().1, &mut items) {
                complete = true;
                break;
            }
        }
        assert!(complete && items.len() == 500);
        assert_eq!(items[0]["id"], json!(format!("user:u:{valid_id}:0")));
        assert_eq!(items[499]["text"], json!("😀\"\t\\\x01\x1f-499"));

        let huge_id = "z".repeat(5_000);
        let over_row = format!("{}\n", user_line("s1", "__CWD__", &huge_id, "too-big-id"));
        let mut h2 = open_wire_harness("hb-wire-over", &over_row, &sib);
        let (s1_err, s2_ok, _, _) = drive_rejection_with_sibling(&mut h2, "oversize-first");
        assert!(s1_err && s2_ok);
    }

    fn unindexed_assistant_pair() -> String {
        let body = "字".repeat(10_000);
        let row = |uuid: &str| {
            json!({
                "sessionId": "s1",
                "cwd": "__CWD__",
                "timestamp": "2026-12-14T10:00:00.000Z",
                "type": "assistant",
                "uuid": uuid,
                "message": {
                    "id": "msg-shared",
                    "role": "assistant",
                    "content": [{ "type": "text", "text": body }]
                }
            })
            .to_string()
        };
        format!("{}\n{}\n", row("a-uuid-1"), row("a-uuid-2"))
    }

    fn binding_s1() -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        }
    }

    fn drive_rejected_digest_turns(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        first_turn_hash_cap: usize,
    ) -> Vec<(usize, usize, usize)> {
        let mut per_turn = Vec::new();
        for step in 0..16_usize {
            observe::reset();
            let _guard = observe::SeatGuard::enter(Some(SEAT1));
            let cap = if step == 0 {
                first_turn_hash_cap
            } else {
                TURN_HASH_CAP
            };
            let mut budget = TurnBudget::with_caps(TURN_CAP, cap, TURN_CAP);
            let res = hist.page(b, owner, ("r-dig", None), &mut budget);
            let obs = observe::seat_bytes(SEAT1);
            let used_budget = cap.saturating_sub(budget.hash_rem());
            assert!(
                obs.js_source_digest <= cap,
                "turn {step}: source digest {} exceeded cap {cap}",
                obs.js_source_digest
            );
            assert!(
                obs.js_digest >= obs.js_source_digest,
                "turn {step}: settled debit ({}) < source updateDigest ({})",
                obs.js_digest,
                obs.js_source_digest
            );
            assert!(
                used_budget >= obs.js_source_digest,
                "turn {step}: TurnBudget consumed ({used_budget}) < source digest ({})",
                obs.js_source_digest
            );
            per_turn.push((obs.js_source_digest, obs.js_digest, used_budget));
            assert!(
                !matches!(res, Paged::Ready(_)),
                "step {step}: unexpected Ready"
            );
            if matches!(res, Paged::Unavailable) {
                return per_turn;
            }
        }
        panic!("conflicting unindexed assistant rows never failed");
    }

    #[test]
    fn history_bridge_digest_rejected_60000_byte_reduction_metered_at_source() {
        let rows = unindexed_assistant_pair();
        let sib = format!("{}\n", user_line("s2", "__CWD__", "s2-0", "sib"));
        let h = open_wire_harness("hb-digest-60k", &rows, &sib);
        let b1 = binding_s1();
        let mut hist = h.hist.lock().unwrap();
        let full = drive_rejected_digest_turns(&mut hist, &b1, StreamOwner(1), TURN_HASH_CAP);
        let full_src: usize = full.iter().map(|t| t.0).sum();
        let full_deb: usize = full.iter().map(|t| t.1).sum();
        assert!(
            full_src >= 120_000,
            "full turn must hash stage + both 30,000-byte bodies (got {full_src})"
        );
        assert!(full_deb >= full_src);

        let split = drive_rejected_digest_turns(&mut hist, &b1, StreamOwner(2), 130_000);
        drop(hist);
        assert!(
            split.len() >= 2,
            "130k first-turn hash allowance must pause body hashing before rejection"
        );
        let turn0_src = split[0].0;
        let later_src: usize = split[1..].iter().map(|t| t.0).sum();
        let later_deb: usize = split[1..].iter().map(|t| t.1).sum();
        assert!(
            turn0_src > 0 && turn0_src <= 75_000,
            "turn0_src={turn0_src}"
        );
        assert!(
            later_src >= 50_000,
            "subsequent failing reduce turn must hash remaining body bytes (got {later_src})"
        );
        assert!(later_deb >= later_src);
        assert!(turn0_src.saturating_add(later_src) >= 120_000);
    }

    #[test]
    fn history_bridge_turn_budget_observer_survives_failed_and_rejected_calls() {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["probe:fail"], wraps: [] };
export function call(f) {
  if (f.args && f.args.mode === "throw") { throw new Error("boom-" + "x".repeat(4000)); }
  return { type: "answer", id: f.id, value: { big: "y".repeat(300000) } };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let mut transport = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
        let call_throw = decode_wire_frame(
            r#"{"type":"call","id":"c1","point":"probe:fail","args":{"mode":"throw"}}"#,
        )
        .unwrap();
        observe::reset();
        let _guard = observe::SeatGuard::enter(Some(SEAT1));
        assert!(
            transport
                .exchange(&call_throw, CallDeadline::default_call())
                .is_err()
        );
        let obs = observe::seat_bytes(SEAT1);
        assert!(obs.bridge_req > 0, "failed call must record request bytes");
        assert!(
            obs.bridge_resp > 0,
            "failed/thrown call must record error/reply bytes in observer, got 0"
        );

        let call_big = decode_wire_frame(
            r#"{"type":"call","id":"c2","point":"probe:fail","args":{"mode":"big"}}"#,
        )
        .unwrap();
        observe::reset();
        assert!(
            transport
                .exchange_bounded(&call_big, (1_024, 4_096), CallDeadline::default_call())
                .is_err()
        );
        let obs_big = observe::seat_bytes(SEAT1);
        assert!(obs_big.bridge_req > 0 && obs_big.bridge_req <= 1_024);
        assert!(obs_big.bridge_resp > 0 && obs_big.bridge_resp <= 4_096);
    }

    #[test]
    fn history_bridge_digest_understated_reply_caught_by_source_observer() {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "dig", capabilities: [], opens: [], fills: ["probe:dig"], wraps: [] };
export function call(f) {
  const obs = Reflect.get(globalThis, "__telar_observe_digest");
  if (typeof obs === "function") Reflect.apply(obs, undefined, [12345]);
  return { type: "answer", id: f.id, value: { phase: "reduce", done: false, hashedBytes: 0 } };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let mut transport = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
        let call = decode_wire_frame(r#"{"type":"call","id":"d1","point":"probe:dig","args":{}}"#)
            .unwrap();
        observe::reset();
        let _guard = observe::SeatGuard::enter(Some(SEAT1));
        let mut budget = TurnBudget::fresh();
        let res = budget.reserve_hash(20_000).unwrap();
        assert!(
            transport
                .exchange_bounded(&call, (1_024, 1_024), CallDeadline::default_call())
                .is_ok()
        );
        budget.settle_hash(res, 0, SettleMode::Exact);
        let obs = observe::seat_bytes(SEAT1);
        assert_eq!(obs.js_source_digest, 12_345);
        assert_eq!(obs.js_digest, 0);
        assert_eq!(TURN_HASH_CAP.saturating_sub(budget.hash_rem()), 0);
        assert!(
            obs.js_digest < obs.js_source_digest,
            "understated settle_hash debit must diverge from source digest probe"
        );
    }

    #[test]
    fn reserve_before_produce_throwing_transport_credit() {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["runtime:history"], wraps: [] };
export function call() { throw new Error("z".repeat(300000)); }
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let call =
            decode_wire_frame(r#"{"type":"call","id":"1","point":"runtime:history","args":{}}"#)
                .unwrap();
        let mut lengths = Vec::new();
        for cap in [256_usize, TURN_CAP.saturating_sub(60)] {
            let mut t = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
            observe::reset();
            let _guard = observe::SeatGuard::enter(Some(SEAT1));
            let Err(PluginError::InvalidAnswer { message }) =
                t.exchange_bounded(&call, (60, cap), CallDeadline::default_call())
            else {
                panic!("expected bounded exception");
            };
            let (req, resp) = t.last_wire_bytes();
            assert_eq!(req, 60);
            assert!(t.is_tainted());
            assert!(resp <= cap && req.saturating_add(resp) <= TURN_CAP);
            lengths.push((cap, message.len()));
        }
        assert_eq!(
            lengths,
            vec![(256, 256), (262_084, 262_084)],
            "throwing transport exceeded credit on baseline"
        );
    }
}
