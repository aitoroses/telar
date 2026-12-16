#[cfg(test)]
pub(super) mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TURN_ENCODE_CAP, TURN_HASH_CAP, TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, Routes, reinstall, set_test_route};
    use super::super::conversation_history_stage::{
        StageEdge, StagePick, pick_stage_span_from_rest,
    };
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_turn_budget_test::tests::PeerMeteredSource;
    use super::super::js_transport::fail_next_drop_replies_for_test;
    use serde_json::{Value, json};
    use std::collections::BTreeSet;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const SEAT3: &str = "s-000003";
    const TURN_CAP: usize = 262_144;

    fn binding_for(seat: &str, gen_id: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: seat.to_owned(),
            generation: gen_id.to_owned(),
        }
    }

    fn append_raw(path: &Path, text: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn blocks_row(session: &str, cwd: &str, uuid: &str, count: usize) -> String {
        let blocks: Vec<Value> = (0..count)
            .map(|i| json!({ "type": "text", "text": format!("b-{i}") }))
            .collect();
        json!({
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "user",
            "uuid": uuid,
            "message": { "role": "user", "content": blocks }
        })
        .to_string()
    }

    fn assert_empty_finalization(pos: usize, req_fixed: usize, avail: usize, max_hash: usize) {
        let fin = pick_stage_span_from_rest((pos, pos, pos), "", (req_fixed, avail, max_hash));
        let StagePick::Ready(fspan) = fin else {
            panic!("separate empty finalization did not fire at pos={pos}");
        };
        assert!(fspan.edge == StageEdge::Final);
        assert_eq!(fspan.start, pos);
        assert_eq!(fspan.end, pos);
    }

    #[test]
    fn history_bridge_final_more_864_interval_and_adjacent_lengths() {
        let req_fixed = 530_usize;
        let avail = TURN_ENCODE_CAP.saturating_sub(req_fixed);
        let max_hash = TURN_HASH_CAP.saturating_sub(1);
        let buf = "a".repeat(261_359);
        for rem in 260_494..=261_359_usize {
            let rest = buf.get(..rem).unwrap();
            let total = 100_usize.saturating_add(rem);
            let pick =
                pick_stage_span_from_rest((100, total, total), rest, (req_fixed, avail, max_hash));
            let StagePick::Ready(span) = pick else {
                panic!("fresh-page stall at rem={rem} (req_fixed={req_fixed})");
            };
            assert!(
                span.end > span.start,
                "span must consume bytes at rem={rem}"
            );
            if span.end == total && span.edge == StageEdge::More {
                assert_empty_finalization(total, req_fixed, avail, max_hash);
            }
        }
    }

    fn assert_bounded_seats(tag: &str, step: usize) {
        for (seat, obs) in observe::snapshot() {
            assert!(
                obs.read <= TURN_CAP
                    && obs.hash.saturating_add(obs.js_source_digest) <= TURN_CAP
                    && obs.total_encode() <= TURN_CAP,
                "{tag} step {step} {seat}: read={} hash={} enc={}",
                obs.read,
                obs.hash.saturating_add(obs.js_source_digest),
                obs.total_encode()
            );
        }
    }

    fn spilled_row_of_len(cwd: &str, target_len: usize) -> (String, String) {
        let probe = format!("{}\n", user_line("s1", cwd, "u-392k", ""));
        let body_len = target_len.saturating_sub(probe.len());
        let body = "x".repeat(body_len);
        let row = format!("{}\n", user_line("s1", cwd, "u-392k", &body));
        assert_eq!(row.len(), target_len);
        (row, body)
    }

    fn collect_snaps(frames: Vec<Value>, out: &mut Vec<Value>) -> bool {
        let mut done = false;
        for f in frames {
            if f["kind"] != json!("snapshot") {
                continue;
            }
            out.extend(f["items"].as_array().unwrap().iter().cloned());
            if f["complete"] == json!(true) {
                done = true;
            }
        }
        done
    }

    fn drive_two_seats_to_complete(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui1: &mut ClientSock,
        ui2: &mut ClientSock,
    ) -> (Vec<Value>, bool, bool) {
        let (mut s1_items, mut s1_done, mut s2_done) = (Vec::new(), false, false);
        let mut s2_items = Vec::new();
        for step in 0..128_usize {
            observe::reset();
            let _ = ep.turn_clock(clock);
            assert_bounded_seats("392k-spill", step);
            s1_done = s1_done || collect_snaps(ui1.drain().1, &mut s1_items);
            s2_done = s2_done || collect_snaps(ui2.drain().1, &mut s2_items);
            if s1_done && s2_done {
                break;
            }
        }
        (s1_items, s1_done, s2_done)
    }

    #[test]
    fn history_bridge_final_more_392644_spilled_row_and_sibling_progress() {
        let (root, sock_dir) = (
            scratch("hb-fm-392k").unwrap(),
            socket_dir("hb-fm-392k").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        let (row, body) = spilled_row_of_len(&cwd, 392_644);
        fs::write(&f1, &row).unwrap();
        fs::write(&f2, format!("{}\n", user_line("s2", &cwd, "s2-0", "sib"))).unwrap();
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
        let mut ep = ConversationEndpoint::open(&sock_dir, &creds, auth, Box::new(source)).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui1 = ClientSock::connect(ep.socket());
        let mut ui2 = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui1, ("surface", SEAT1), &creds);
        handshake(&mut ep, &clock, &mut ui2, ("surface", SEAT2), &creds);
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-392k" })));
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-s2" })));
        let (s1_items, s1_done, s2_done) =
            drive_two_seats_to_complete(&mut ep, &clock, &mut ui1, &mut ui2);
        assert!(s2_done, "sibling must complete");
        assert!(
            s1_done,
            "392644-byte spilled row must finish without stalling"
        );
        assert_eq!(s1_items.len(), 1);
        assert_eq!(s1_items[0]["text"], json!(body));
    }

    struct CleanupRoutes {
        _root: Scratch,
        routes: Routes,
        cwd: String,
        f1: PathBuf,
        f2: PathBuf,
        f3: PathBuf,
    }

    fn setup_cleanup_routes(label: &str) -> CleanupRoutes {
        let root = scratch(label).unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        CleanupRoutes {
            _root: root,
            routes,
            cwd,
            f1: dir.join("s1.jsonl"),
            f2: dir.join("s2.jsonl"),
            f3: dir.join("s3.jsonl"),
        }
    }

    fn drive_one_rejected_513_stage(
        hist: &mut NativeHistory,
        b2: &Binding,
        owner: StreamOwner,
        idx: usize,
    ) {
        let req = format!("r-513-{idx}");
        let mut failed = false;
        for _ in 0..32 {
            let mut budget = TurnBudget::fresh();
            match hist.page(b2, owner, (&req, None), &mut budget) {
                Paged::Pending => {}
                Paged::Unavailable => {
                    failed = true;
                    break;
                }
                Paged::Ready(_) => panic!("513-block row must be rejected"),
            }
        }
        assert!(failed, "513-block stage {idx} did not reject");
        hist.release(b2, owner);
    }

    fn drain_ready_text(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
        fail_msg: &str,
    ) -> Value {
        for _ in 0..32 {
            match hist.page(b, owner, (req, None), &mut TurnBudget::fresh()) {
                Paged::Pending => {}
                Paged::Ready(p) => return p.decoded_items()[0]["text"].clone(),
                Paged::Unavailable => panic!("{fail_msg}"),
            }
        }
        panic!("{fail_msg}");
    }

    fn init_three_cleanup_routes(r: &CleanupRoutes, big1: &str) {
        fs::write(
            &r.f1,
            format!("{}\n", user_line("s1", &r.cwd, "u-live", big1)),
        )
        .unwrap();
        fs::write(
            &r.f2,
            format!("{}\n", blocks_row("s2", &r.cwd, "u-513", 513)),
        )
        .unwrap();
        fs::write(
            &r.f3,
            format!("{}\n", user_line("s3", &r.cwd, "u-s3", "healthy-s3")),
        )
        .unwrap();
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
        set_test_route(
            &r.routes,
            SEAT3,
            "gen-3",
            "s3",
            (&r.cwd, &r.cwd, &r.f3.display().to_string()),
        );
    }

    #[test]
    fn history_bridge_cleanup_64_rejected_513_block_stages_and_live_peer() {
        let r = setup_cleanup_routes("hb-clean-64");
        let big1 = "中".repeat(70_000);
        init_three_cleanup_routes(&r, &big1);
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&r.routes));
        let (b1, b2, b3) = (
            binding_for(SEAT1, "gen-1"),
            binding_for(SEAT2, "gen-2"),
            binding_for(SEAT3, "gen-3"),
        );
        for _ in 0..8 {
            drop(hist.page(
                &b1,
                StreamOwner(1),
                ("r-live", None),
                &mut TurnBudget::fresh(),
            ));
            if hist.retained_js_bytes() > 0 {
                break;
            }
        }
        assert!(hist.retained_js_bytes() > 0);
        for i in 0..64_usize {
            let owner = StreamOwner(100_u64.saturating_add(u64::try_from(i).unwrap()));
            drive_one_rejected_513_stage(&mut hist, &b2, owner, i);
        }
        let s3_text = drain_ready_text(
            &mut hist,
            &b3,
            StreamOwner(3),
            "r-s3",
            "64 rejected 513-block stages starved healthy seat 3",
        );
        assert_eq!(s3_text, json!("healthy-s3"));
        let s1_text = drain_ready_text(
            &mut hist,
            &b1,
            StreamOwner(1),
            "r-live",
            "live seat 1 was evicted or broken",
        );
        assert_eq!(s1_text, json!(big1));
        hist.release(&b1, StreamOwner(1));
        hist.release(&b3, StreamOwner(3));
        append_raw(&r.f3, "");
        assert_eq!(hist.retained_js_bytes(), 0);
    }

    #[test]
    fn history_bridge_final_more_deep_path_multibyte_crlf_and_exhausted_turn() {
        let root = scratch("hb-fm-edge").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let deep = root
            .join("a".repeat(32))
            .join("b".repeat(32))
            .join("c".repeat(32))
            .join("d".repeat(32));
        fs::create_dir_all(&deep).unwrap();
        let cwd = deep.canonicalize().unwrap().display().to_string();
        let file = deep.join("edge.jsonl");
        let body = format!("{}{}", "é".repeat(65_000), "😀".repeat(32_000));
        let row = user_line("s1", &cwd, "u-edge", &body);
        fs::write(&file, &row).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for(SEAT1, "gen-1");
        let first = loop {
            if let Paged::Ready(p) =
                hist.page(&b, StreamOwner(1), ("r-0", None), &mut TurnBudget::fresh())
            {
                break p;
            }
        };
        assert_eq!(first.decoded_items().len(), 0);
        append_raw(&file, "\r\n");
        let mut got = Vec::new();
        for _ in 0..64 {
            let mut tight = TurnBudget::fresh();
            tight.charge_encode(TURN_ENCODE_CAP.saturating_sub(2_048));
            drop(hist.changes(&b, StreamOwner(1), &mut tight).unwrap());
            got.extend(
                hist.changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap(),
            );
            if !got.is_empty() {
                break;
            }
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.to_value_for_test()["text"], json!(body));
    }

    #[test]
    fn history_rejected_exchange_preserves_remaining_turn_credit() {
        use super::super::conversation_history_index::HistoryMetrics;
        use super::super::conversation_history_stage::call_staged_bounded;
        use super::super::js_transport::JsTransport;
        use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
        use telar_js::VerifiedModule;
        use telar_powers::process::CallDeadline;
        let src = br#"
export const declare = { type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["runtime:history"], wraps: [] };
export function call() { throw new Error("z".repeat(300000)); }
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src)).unwrap();
        let module = VerifiedModule::from_bytes(src, &hash).unwrap();
        let (_root, _, _, mut world) = open_test_world("bounded-remaining");
        for cap in [256, TURN_ENCODE_CAP - 1024] {
            world.transport =
                Some(JsTransport::open(&module, CallDeadline::default_call()).unwrap());
            let mut budget = TurnBudget::fresh();
            let mut metrics = HistoryMetrics::default();
            let _guard = observe::SeatGuard::enter(Some(SEAT1));
            observe::reset();
            let answer = call_staged_bounded(
                &mut world,
                ((&json!({}), "s1", "/cwd"), String::new(), &json!({})),
                (1024, cap),
                (&mut budget, &mut metrics),
            );
            assert!(answer.is_none());
            let obs = observe::seat_bytes(SEAT1);
            assert!(obs.bridge_req > 0 && obs.bridge_req <= 1024);
            assert_eq!(obs.bridge_resp, cap);
            let remaining = TURN_ENCODE_CAP - 1024 - cap;
            assert_eq!(budget.encode_rem(), remaining);
            assert!(budget.reserve_encode(remaining + 1).is_none());
            assert!(budget.reserve_encode(remaining).is_some());
        }
    }

    pub(in super::super) fn open_test_world(
        label: &str,
    ) -> (
        Scratch,
        super::super::config::HostConfig,
        super::super::home::InstallationHome,
        super::super::runner_impl::InstallationWorld,
    ) {
        let dummy_root = scratch(label).unwrap();
        let (_, _) = install_acp_routes(&dummy_root);
        let env =
            super::super::host_runner_test::unresolved_launch_crash::test_cli_env(&dummy_root);
        let home = super::super::home::InstallationHome::resolve("acme", &env).unwrap();
        let loaded = super::super::host::load_host_state(&dummy_root.join("team")).unwrap();
        let world =
            super::super::runner_impl::InstallationWorld::open(&loaded.config, &home).unwrap();
        (dummy_root, loaded.config, home, world)
    }

    fn stage_one_real_id(hist: &mut NativeHistory, b1: &Binding, owner: StreamOwner) -> String {
        for _ in 0..8 {
            drop(hist.page(b1, owner, ("r-stage", None), &mut TurnBudget::fresh()));
            if let Some(id) = hist.active_stage_ids_for_test().into_iter().next() {
                return id;
            }
        }
        panic!("real staged chunk id must be created");
    }

    fn verify_real_lost_drop_ack_and_recovery(
        hist: &mut NativeHistory,
        b1: &Binding,
        b3: &Binding,
    ) {
        let real_id = stage_one_real_id(hist, b1, StreamOwner(11));
        hist.release(b1, StreamOwner(11));
        assert!(hist.closing_stage_ids_for_test().contains(&real_id));
        let active = BTreeSet::from([3_u64, 12_u64]);
        drop(hist.page(
            b3,
            StreamOwner(3),
            ("r-sib-1", None),
            &mut TurnBudget::fresh(),
        ));
        fail_next_drop_replies_for_test(1);
        observe::reset();
        let _ = hist.service_cleanup(&active);
        assert_eq!(observe::seat_bytes("_unscoped").total_encode(), 0);
        assert!(observe::seat_bytes(SEAT1).total_encode() <= TURN_ENCODE_CAP);
        assert!(hist.closing_stage_ids_for_test().contains(&real_id));
        observe::reset();
        let _ = hist.service_cleanup(&active);
        assert_eq!(observe::seat_bytes("_unscoped").total_encode(), 0);
        assert!(observe::seat_bytes(SEAT1).total_encode() <= TURN_ENCODE_CAP);
        assert!(!hist.closing_stage_ids_for_test().contains(&real_id));
        let mut ok_reg = false;
        for _ in 0..16 {
            if matches!(
                hist.page(
                    b3,
                    StreamOwner(3),
                    ("r-sib-2", None),
                    &mut TurnBudget::fresh()
                ),
                Paged::Ready(_)
            ) {
                ok_reg = true;
                break;
            }
        }
        assert!(ok_reg, "surviving owner registration must succeed");
    }

    #[test]
    fn history_bridge_cleanup_failed_drop_retained_and_world_reload_keeps_obligations() {
        let r = setup_cleanup_routes("hb-clean-reload");
        let big1 = "中".repeat(70_000);
        init_three_cleanup_routes(&r, &big1);
        let mut hist = NativeHistory::new(Arc::clone(&r.routes));
        let b1 = binding_for(SEAT1, "gen-1");
        let b3_ok = binding_for(SEAT3, "gen-3");
        verify_real_lost_drop_ack_and_recovery(&mut hist, &b1, &b3_ok);

        for _ in 0..8 {
            drop(hist.page(
                &b1,
                StreamOwner(1),
                ("r-live", None),
                &mut TurnBudget::fresh(),
            ));
            if hist.retained_js_bytes() > 0 {
                break;
            }
        }
        let live_bytes = hist.retained_js_bytes();
        assert!(live_bytes > 0);
        let (_dummy, mut cfg, home, _world) = open_test_world("hb-clean-world");

        cfg.js_pool = None;
        cfg.checkout_dir = r.f2.clone();
        reinstall(&r.routes, &cfg, &home);
        set_test_route(
            &r.routes,
            SEAT3,
            "gen-3",
            "s3",
            (&r.cwd, &r.cwd, &r.f3.display().to_string()),
        );
        let b3 = binding_for(SEAT3, "gen-3");
        assert_eq!(
            hist.page(
                &b3,
                StreamOwner(3),
                ("r-bad", None),
                &mut TurnBudget::fresh()
            ),
            Paged::Unavailable
        );
        assert_eq!(hist.retained_js_bytes(), live_bytes);
    }
}
