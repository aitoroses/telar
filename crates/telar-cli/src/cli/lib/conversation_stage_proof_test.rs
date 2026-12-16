#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_turn_budget_test::tests::PeerMeteredSource;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const TURN_CAP: usize = 262_144;

    fn append_raw(path: &Path, text: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn blocks_row(session: &str, cwd: &str, uuid: &str, count: usize, prefix: &str) -> String {
        let blocks: Vec<Value> = (0..count)
            .map(|i| json!({ "type": "text", "text": format!("{prefix}-{i}") }))
            .collect();
        json!({
            "type": "user",
            "sessionId": session,
            "cwd": cwd,
            "uuid": uuid,
            "message": { "role": "user", "content": blocks }
        })
        .to_string()
    }

    fn assert_all_seats_bounded(tag: &str, step: usize) -> observe::ObservedTurnBytes {
        for (seat, obs) in observe::snapshot() {
            assert!(
                obs.read <= TURN_CAP,
                "{tag} turn {step}: {seat} read {} > {TURN_CAP}",
                obs.read
            );
            assert!(
                obs.total_hash() <= TURN_CAP,
                "{tag} turn {step}: {seat} hash {} > {TURN_CAP}",
                obs.total_hash()
            );
            assert!(
                obs.total_encode() <= TURN_CAP,
                "{tag} turn {step}: {seat} encode {} > {TURN_CAP}",
                obs.total_encode()
            );
        }
        observe::seat_bytes(SEAT1)
    }

    fn add_obs(dst: &mut observe::ObservedTurnBytes, add: observe::ObservedTurnBytes) {
        dst.read = dst.read.saturating_add(add.read);
        dst.hash = dst.hash.saturating_add(add.hash);
        dst.encode = dst.encode.saturating_add(add.encode);
        dst.bridge_req = dst.bridge_req.saturating_add(add.bridge_req);
        dst.bridge_resp = dst.bridge_resp.saturating_add(add.bridge_resp);
        dst.js_digest = dst.js_digest.saturating_add(add.js_digest);
    }

    struct StageHarness {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        hist: Arc<Mutex<NativeHistory>>,
        creds: PathBuf,
        f1: PathBuf,
    }

    fn open_stage_harness(label: &str, f1_body: &str, f2_body: &str) -> StageHarness {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        fs::write(&f1, f1_body.replace("__CWD__", &cwd)).unwrap();
        fs::write(&f2, f2_body.replace("__CWD__", &cwd)).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &f1.display().to_string()),
        );
        set_test_route(
            &routes,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd, &cwd, &f2.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let (source, _) = PeerMeteredSource::new(Arc::clone(&hist));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let ep = ConversationEndpoint::open(&sock_dir, &creds, auth, Box::new(source)).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        StageHarness {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock,
            hist,
            creds,
            f1,
        }
    }

    struct RouteScratch {
        _root: Scratch,
        sock_dir: Scratch,
        routes: Routes,
        creds: PathBuf,
        cwd: String,
        f1: PathBuf,
        f2: PathBuf,
    }

    fn open_with_routes(label: &str) -> RouteScratch {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        RouteScratch {
            _root: root,
            sock_dir,
            routes,
            creds,
            cwd,
            f1,
            f2,
        }
    }

    fn consume_snapshot_frames(frames: Vec<Value>, items: &mut Vec<Value>) -> Option<Value> {
        for f in frames {
            assert_ne!(f["kind"], json!("error"), "unexpected error frame: {f}");
            if f["kind"] != json!("snapshot") {
                continue;
            }
            items.extend(f["items"].as_array()?.iter().cloned());
            if f["complete"] == json!(true) {
                return Some(f["cursor"].clone());
            }
        }
        None
    }

    fn collect_snapshot_items(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        tag: &str,
    ) -> (Vec<Value>, Value, observe::ObservedTurnBytes, usize) {
        let mut items = Vec::new();
        let mut tot = observe::ObservedTurnBytes::default();
        let mut digest_turns = 0_usize;
        for step in 0..256_usize {
            observe::reset();
            let _ = ep.turn_clock(clock);
            let obs = assert_all_seats_bounded(tag, step);
            if obs.js_digest > 0 {
                digest_turns = digest_turns.saturating_add(1);
            }
            add_obs(&mut tot, obs);
            if let Some(cur) = consume_snapshot_frames(ui.drain().1, &mut items) {
                return (items, cur, tot, digest_turns);
            }
        }
        panic!(
            "{tag}: snapshot did not complete (items={} tot={tot:?} digest_turns={digest_turns})",
            items.len()
        );
    }

    fn write_two_routes(r: &RouteScratch, b1: &str, b2: &str) {
        fs::write(&r.f1, b1).unwrap();
        fs::write(&r.f2, b2).unwrap();
        set_test_route(
            &r.routes,
            SEAT1,
            "gen-1",
            "s1",
            (&r.cwd, &r.cwd, &r.f1.display().to_string()),
        );
        set_test_route(
            &r.routes,
            SEAT2,
            "gen-2",
            "s2",
            (&r.cwd, &r.cwd, &r.f2.display().to_string()),
        );
    }

    #[test]
    fn proof_staged_reducer_500_block_row_and_multibyte_id_bounded_per_turn() {
        let r = open_with_routes("prf-r3-500blk");
        let mb_uuid = format!("{}{}", "é".repeat(500), "中".repeat(500));
        let body1 = format!(
            "{}\n{}\n",
            blocks_row("s1", &r.cwd, "u-500", 500, "blk"),
            user_line("s1", &r.cwd, &mb_uuid, "mb-id-body")
        );
        write_two_routes(
            &r,
            &body1,
            &format!("{}\n", user_line("s2", &r.cwd, "s2-0", "sib")),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new(r.routes)));
        let (source, _) = PeerMeteredSource::new(Arc::clone(&hist));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep =
            ConversationEndpoint::open(&r.sock_dir, &r.creds, auth, Box::new(source)).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));

        let mut ui1 = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui1, ("surface", SEAT1), &r.creds);
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-500" })));
        let (items, cursor, obs_tot, _) =
            collect_snapshot_items(&mut ep, &clock, &mut ui1, "500blk");
        assert_eq!(items.len(), 501);
        assert_eq!(items[0]["text"], json!("blk-0"));
        assert_eq!(items[499]["text"], json!("blk-499"));
        assert_eq!(items[500]["text"], json!("mb-id-body"));
        assert_eq!(items[500]["id"], json!(format!("user:u:{mb_uuid}:0")));
        assert!(obs_tot.bridge_resp > 0 && obs_tot.bridge_req > 0);

        ui1.send(&ui1.frame("ack", &json!({ "requestId": "r-500", "cursor": cursor })));
        let _ = ep.turn_clock(&clock);
        drop(ui1);
        let _ = ep.turn_clock(&clock);

        append_raw(
            &r.f1,
            &format!("{}\n", blocks_row("s1", &r.cwd, "u-200-b", 200, "res")),
        );
        let mut ui1_b = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui1_b, ("surface", SEAT1), &r.creds);
        ui1_b.send(&ui1_b.frame(
            "register",
            &json!({ "requestId": "r-200-res", "cursor": cursor }),
        ));
        let (res_items, res_cur, _, _) =
            collect_snapshot_items(&mut ep, &clock, &mut ui1_b, "200blk-res");
        assert_eq!(res_cur["epoch"], cursor["epoch"]);
        assert_eq!(res_items.len(), 200);
        assert_eq!(res_items[0]["text"], json!("res-0"));
        assert_eq!(res_items[199]["text"], json!("res-199"));
    }

    fn verify_malformed_row_hash_kept(h: &mut StageHarness, ui1: &mut ClientSock) {
        let bad_payload = "中".repeat(6_000);
        let malformed =
            format!("{{\"type\":\"user\",\"sessionId\":\"s1\",\"bad\":\"{bad_payload}\n");
        let hash_before = h.hist.lock().unwrap().metrics_snapshot().0.hash_bytes;
        append_raw(&h.f1, &malformed);

        let mut fail_obs = observe::ObservedTurnBytes::default();
        let mut saw_err = false;
        for step in 0..32_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            add_obs(&mut fail_obs, assert_all_seats_bounded("bad-row", step));
            if ui1.drain().1.into_iter().any(|f| {
                f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
            }) {
                saw_err = true;
                break;
            }
        }
        let hash_after = h.hist.lock().unwrap().metrics_snapshot().0.hash_bytes;
        assert!(
            saw_err,
            "malformed final row must emit CAPABILITY_UNAVAILABLE"
        );
        assert!(fail_obs.bridge_req > 18_000 && fail_obs.bridge_resp > 0);
        assert!(fail_obs.js_digest >= 18_000);
        assert!(hash_after.saturating_sub(hash_before) >= 18_000);
    }

    #[test]
    fn proof_multibyte_utf8_digest_oracle_and_rejected_row_keeps_debit_and_observation() {
        let mb_text = "中".repeat(100_000);
        let row = format!("{}\n", user_line("s1", "__CWD__", "u-mb-100k", &mb_text));
        let s2_row = format!("{}\n", user_line("s2", "__CWD__", "s2-0", "sib"));
        let mut h = open_stage_harness("prf-r3-mb-hash", &row, &s2_row);

        let mut ui1 = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui1, ("surface", SEAT1), &h.creds);
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-mb" })));
        let (items, cursor, obs_tot, digest_turns) =
            collect_snapshot_items(&mut h.ep, &h.clock, &mut ui1, "mb-100k");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["text"], json!(mb_text));
        assert!(
            obs_tot.js_digest >= 600_000,
            "100k 3-byte chars (300k UTF-8 bytes x2 passes) must observe >= 600k, got {}",
            obs_tot.js_digest
        );
        assert!(digest_turns >= 3);
        ui1.send(&ui1.frame("ack", &json!({ "requestId": "r-mb", "cursor": cursor })));
        let _ = h.ep.turn_clock(&h.clock);
        verify_malformed_row_hash_kept(&mut h, &mut ui1);
    }

    fn binding_for(seat: &str, gen_id: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: seat.to_owned(),
            generation: gen_id.to_owned(),
        }
    }

    fn stage_seat2_until_active(
        hist: &mut NativeHistory,
        b2: &Binding,
        owner: StreamOwner,
        req: &str,
        baseline: usize,
    ) {
        let mut s2_staged = false;
        for _ in 0..8 {
            let step = hist.page(b2, owner, (req, None), &mut TurnBudget::fresh());
            assert!(matches!(step, Paged::Pending));
            if hist.retained_js_bytes() > baseline {
                s2_staged = true;
                break;
            }
        }
        assert!(s2_staged, "{req} must create a JS stage");
    }

    fn drain_hist_page(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
    ) -> Value {
        for _ in 0..32 {
            match hist.page(b, owner, (req, None), &mut TurnBudget::fresh()) {
                Paged::Pending => {}
                Paged::Ready(p) => {
                    assert!(p.complete && p.decoded_items().len() == 1);
                    return p.decoded_items()[0]["text"].clone();
                }
                Paged::Unavailable => panic!("live stage was evicted or broken"),
            }
        }
        panic!("peer never completed after abandoned stages");
    }

    #[test]
    fn proof_abandoned_stages_reclaimed_and_never_evict_live_peer() {
        let r = open_with_routes("prf-r3-abandon");
        let big1 = "中".repeat(70_000);
        let big2 = "é".repeat(110_000);
        write_two_routes(
            &r,
            &format!("{}\n", user_line("s1", &r.cwd, "u-live-1", &big1)),
            &format!("{}\n", user_line("s2", &r.cwd, "u-ab-2", &big2)),
        );
        let mut hist = NativeHistory::new_with_manual_watch(r.routes);
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        stage_seat2_until_active(&mut hist, &b1, StreamOwner(1), "r-s1", 0);
        let s1_js_bytes = hist.retained_js_bytes();

        for i in 0..70_u64 {
            let owner = StreamOwner(100_u64.saturating_add(i));
            let req = format!("r-ab-{i}");
            stage_seat2_until_active(&mut hist, &b2, owner, &req, s1_js_bytes);
            if i % 2 == 1 {
                append_raw(
                    &r.f2,
                    &format!("{}\n", user_line("s2", &r.cwd, &format!("u-chg-{i}"), "x")),
                );
                drop(hist.page(&b2, owner, (&req, None), &mut TurnBudget::fresh()));
            }
            hist.release_budgeted(&b2, owner, &mut TurnBudget::fresh());
            assert_eq!(hist.retained_js_bytes(), s1_js_bytes);
        }
        let got = drain_hist_page(&mut hist, &b1, StreamOwner(1), "r-s1");
        assert_eq!(got, json!(big1));
        hist.release_budgeted(&b1, StreamOwner(1), &mut TurnBudget::fresh());
        assert_eq!(hist.retained_js_bytes(), 0);
    }
}
