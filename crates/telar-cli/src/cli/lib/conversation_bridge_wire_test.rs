#[cfg(test)]
mod tests {
    use super::super::conversation_budget::observe;
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_turn_budget_test::tests::PeerMeteredSource;
    use super::super::js_transport::JsTransport;
    use serde_json::{Value, json};
    use std::fs;
    use std::panic::catch_unwind;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_js::VerifiedModule;
    use telar_powers::process::CallDeadline;
    use telar_scenario::plugin::{PluginTransport, decode_wire_frame};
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

    #[test]
    fn history_bridge_digest_rejected_60000_byte_reduction_metered_at_source() {
        let rows = unindexed_assistant_pair();
        let sib = format!("{}\n", user_line("s2", "__CWD__", "s2-0", "sib"));
        let mut h = open_wire_harness("hb-digest-60k", &rows, &sib);
        let mut ui1 = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui1, ("surface", SEAT1), &h.creds);
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-dig" })));
        let (mut saw_err, mut src_tot, mut obs_tot) = (false, 0_usize, 0_usize);
        for step in 0..64_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let obs = assert_bounded_turn("digest-60k", step);
            src_tot = src_tot.saturating_add(obs.js_source_digest);
            obs_tot = obs_tot.saturating_add(obs.js_digest);
            if ui1.drain().1.into_iter().any(|f| {
                f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
            }) {
                saw_err = true;
                break;
            }
        }
        let metrics_hash = h.hist.lock().unwrap().metrics_snapshot().0.hash_bytes;
        assert!(saw_err, "conflicting unindexed assistant rows must fail");
        assert!(src_tot > 0, "updateDigest source probe must observe work");
        assert_eq!(
            obs_tot, src_tot,
            "transport digest observer ({obs_tot}) missed source updateDigest work ({src_tot})"
        );
        assert!(
            metrics_hash >= src_tot,
            "accounted hash_bytes ({metrics_hash}) < source digest ({src_tot})"
        );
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
    }

    type RedCase = (&'static str, fn());

    fn run_red_case(name: &str, f: fn()) -> String {
        match catch_unwind(f) {
            Ok(()) => format!("PASS:{name}"),
            Err(payload) => {
                let msg = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("panic");
                format!("FAIL:{name}: {msg}")
            }
        }
    }

    #[test]
    fn aaa_history_bridge_red_matrix() {
        use super::super::conversation_bridge_capture_test::tests as cap;
        use super::super::conversation_bridge_progress_test::tests as prog;
        let cases: [RedCase; 8] = [
            (
                "wire",
                history_bridge_wire_lone_surrogates_and_escaping_stay_bounded,
            ),
            (
                "final_more_864",
                prog::history_bridge_final_more_864_interval_and_adjacent_lengths,
            ),
            (
                "final_more_392k",
                prog::history_bridge_final_more_392644_spilled_row_and_sibling_progress,
            ),
            (
                "cleanup_513",
                prog::history_bridge_cleanup_64_rejected_513_block_stages_and_live_peer,
            ),
            (
                "digest_60k",
                history_bridge_digest_rejected_60000_byte_reduction_metered_at_source,
            ),
            (
                "replacement_capture",
                cap::history_replacement_capture_registration_to_eof_fixture_derived,
            ),
            (
                "idle_poll",
                cap::history_idle_poll_delayed_dirty_after_900k_tail_and_has_pending_work,
            ),
            (
                "turn_budget_obs",
                history_bridge_turn_budget_observer_survives_failed_and_rejected_calls,
            ),
        ];
        let lines: Vec<String> = cases.into_iter().map(|(n, f)| run_red_case(n, f)).collect();
        panic!("RED_BASELINE_MATRIX:\n{}", lines.join("\n"));
    }
}
