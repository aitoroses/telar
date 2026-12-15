#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, PullStatus, auth_seats, handshake, install_acp_routes, user_line,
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

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const TURN_CAP: usize = 262_144;

    use core::any::Any;
    use std::panic::catch_unwind;

    type RedCase = (&'static str, fn());

    fn panic_msg(err: &(dyn Any + Send)) -> String {
        err.downcast_ref::<&str>().map_or_else(
            || {
                err.downcast_ref::<String>()
                    .cloned()
                    .unwrap_or_else(|| String::from("panic"))
            },
            |s| (*s).to_owned(),
        )
    }

    #[test]
    fn aaa_round2_red_matrix() {
        use super::super::conversation_bridge_r2_test::tests as r2;
        let cases: [RedCase; 8] = [
            (
                "F1_500_block_separate_chunk_revision",
                r2::run_finding_1_500_block_separate_chunk_revision,
            ),
            (
                "F2_300k_register_and_error_budget",
                r2::run_finding_2_300k_register_and_error_budget,
            ),
            (
                "F3_quickjs_preflight_and_plain_object",
                r2::run_finding_3_quickjs_preflight_and_plain_object,
            ),
            (
                "F4_same_seat_surviving_surface_churn",
                r2::run_finding_4_same_seat_surviving_surface_churn,
            ),
            (
                "F5_world_retire_destroys_staged_pool_context",
                r2::run_finding_5_world_retire_destroys_staged_pool_context,
            ),
            (
                "F6_partial_snapshot_boundary_eof",
                r2::run_finding_6_partial_snapshot_boundary_eof,
            ),
            (
                "F7_rejected_digest_independent_observer",
                r2::run_finding_7_rejected_digest_independent_observer,
            ),
            (
                "F8_periodic_poll_exact_boundary",
                r2::run_finding_8_periodic_poll_exact_boundary,
            ),
        ];
        let mut lines = Vec::new();
        for (name, run) in cases {
            match catch_unwind(run) {
                Ok(()) => lines.push(format!("PASS:{name}")),
                Err(e) => lines.push(format!("FAIL:{name}:{}", panic_msg(e.as_ref()))),
            }
        }
        panic!("ROUND2_RED_MATRIX:\n{}", lines.join("\n"));
    }

    fn binding_for(seat: &str, gen_id: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_id.to_owned(),
        }
    }

    fn append_raw(path: &Path, text: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn hidden_row(session: &str, cwd: &str, uuid: &str, payload: &str) -> String {
        json!({
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "type": "progress",
            "uuid": uuid,
            "data": { "text": payload }
        })
        .to_string()
    }

    fn pull_frames_raw(ui: &mut ClientSock, raw: &mut Vec<u8>) -> (PullStatus, Vec<Value>) {
        let status = ui.pull_eof_checked(raw);
        let mut frames = Vec::new();
        while let Some(pos) = ui.buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = ui.buf.drain(..=pos).collect();
            let _ = line.pop();
            frames.push(serde_json::from_slice(&line).unwrap());
        }
        (status, frames)
    }

    fn drain_to_genuine_eof(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        raw: &mut Vec<u8>,
    ) {
        for _ in 0..64 {
            let (st, _) = pull_frames_raw(ui, raw);
            assert_ne!(st, PullStatus::Err, "socket read error is not EOF");
            if st == PullStatus::Eof {
                assert!(ui.buf.is_empty(), "partial frame remained at EOF");
                return;
            }
            let _ = ep.turn_clock(clock);
        }
        panic!("socket never reached genuine zero-byte EOF");
    }

    fn expected_activity_idle() -> String {
        format!(
            "{}\n",
            json!({
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "kind": "activity",
                "seat": SEAT1,
                "state": "idle",
                "surface": CHAT
            })
        )
    }

    fn expected_snapshot(req: &str, epoch: &str, offset: u64, items: &Value) -> String {
        format!(
            "{}\n",
            json!({
                "complete": true,
                "cursor": { "epoch": epoch, "offset": offset },
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "items": items,
                "kind": "snapshot",
                "requestId": req,
                "seat": SEAT1,
                "surface": CHAT
            })
        )
    }

    struct CaptureFixture {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        creds: PathBuf,
        cwd: String,
        file: PathBuf,
        tmp: PathBuf,
        init_cur: Value,
    }

    fn setup_detached_capture_fixture(label: &str) -> CaptureFixture {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file, tmp) = (dir.join("rep.jsonl"), dir.join("rep.tmp"));
        let mut body = String::new();
        let mut rows = 0_u64;
        while body.len() < 305_000 {
            body.push_str(&user_line("s1", &cwd, &format!("p-{rows}"), "prefix-row"));
            body.push('\n');
            rows = rows.saturating_add(1);
        }
        fs::write(&file, &body).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let (source, _) = PeerMeteredSource::new(hist);
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let init_cur = ack_and_detach(&mut ep, &clock, &creds);
        CaptureFixture {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock,
            creds,
            cwd,
            file,
            tmp,
            init_cur,
        }
    }

    fn ack_and_detach(ep: &mut ConversationEndpoint, clock: &ManualClock, creds: &Path) -> Value {
        let mut ui_a = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui_a, ("surface", SEAT1), creds);
        ui_a.send(&ui_a.frame("register", &json!({ "requestId": "r-a" })));
        let mut init_cur = None;
        for _ in 0..128 {
            let _ = ep.turn_clock(clock);
            if let Some(s) = ui_a
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                init_cur = Some(s["cursor"].clone());
                break;
            }
        }
        let init_cur = init_cur.expect("initial snapshot never completed");
        ui_a.send(&ui_a.frame("ack", &json!({ "requestId": "r-a", "cursor": init_cur })));
        let _ = ep.turn_clock(clock);
        drop(ui_a);
        let _ = ep.turn_clock(clock);
        init_cur
    }

    fn verify_staged_disconnect_no_unbudgeted_cleanup(fx: &mut CaptureFixture) {
        let big = "中".repeat(70_000);
        fs::write(
            &fx.file,
            format!("{}\n", user_line("s1", &fx.cwd, "u-stage-old", &big)),
        )
        .unwrap();
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui.send(&ui.frame("register", &json!({ "requestId": "r-stg" })));
        for _ in 0..2 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        observe::reset();
        fx.ep.set_authority(auth_seats(&[]));
        assert_eq!(
            observe::seat_bytes("_unscoped").total_encode(),
            0,
            "prune_authority cleanup must stay budgeted, not run unbudgeted under _unscoped"
        );
        drop(ui);
    }

    fn await_fresh_epoch_snapshot(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        raw: &mut Vec<u8>,
    ) -> String {
        for _ in 0..128 {
            observe::reset();
            let _ = ep.turn_clock(clock);
            assert_eq!(observe::seat_bytes("_unscoped").total_encode(), 0);
            let (_, frames) = pull_frames_raw(ui, raw);
            if let Some(s) = frames
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                return s["cursor"]["epoch"].as_str().unwrap().to_owned();
            }
        }
        panic!("fresh epoch snapshot never arrived");
    }

    fn verify_barrier_replacement_bytes(fx: &mut CaptureFixture) {
        let epoch_a = fx.init_cur["epoch"].as_str().unwrap().to_owned();
        append_raw(
            &fx.file,
            &format!("{}\n", user_line("s1", &fx.cwd, "u-delta", "delta-1")),
        );
        let mut ui_b = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui_b,
            ("surface", SEAT1),
            &fx.creds,
        );
        let mut raw_b = Vec::new();
        ui_b.send(&ui_b.frame(
            "register",
            &json!({ "requestId": "r-b", "cursor": fx.init_cur }),
        ));
        let _ = fx.ep.turn_clock(&fx.clock);
        let (_, early_frames) = pull_frames_raw(&mut ui_b, &mut raw_b);
        assert!(early_frames.iter().all(|f| f["kind"] != json!("snapshot")));
        fs::write(
            &fx.tmp,
            format!("{}\n", user_line("s1", &fx.cwd, "u-new", "fresh-row")),
        )
        .unwrap();
        fs::rename(&fx.tmp, &fx.file).unwrap();
        let epoch_b = await_fresh_epoch_snapshot(&mut fx.ep, &fx.clock, &mut ui_b, &mut raw_b);
        assert_ne!(epoch_b, epoch_a);
        let expected_items = json!([{
            "id": "user:u:u-new:0",
            "order": 0,
            "revision": 0,
            "role": "user",
            "text": "fresh-row"
        }]);
        ui_b.send(&ui_b.frame(
            "ack",
            &json!({ "requestId": "r-b", "cursor": { "epoch": epoch_b, "offset": 1 } }),
        ));
        let _ = fx.ep.turn_clock(&fx.clock);
        fx.ep.set_authority(auth_seats(&[]));
        drain_to_genuine_eof(&mut fx.ep, &fx.clock, &mut ui_b, &mut raw_b);
        let expected = format!(
            "{}{}",
            expected_activity_idle(),
            expected_snapshot("r-b", &epoch_b, 1, &expected_items),
        );
        assert_eq!(String::from_utf8_lossy(&raw_b), expected);
    }

    #[test]
    fn history_replacement_capture_registration_to_eof_fixture_derived() {
        let mut fx = setup_detached_capture_fixture("hb-rep-cap");
        verify_barrier_replacement_bytes(&mut fx);
        fx.ep.set_authority(auth_seats(&[(SEAT1, "gen-1")]));
        verify_staged_disconnect_no_unbudgeted_cleanup(&mut fx);
    }

    fn open_one(hist: &mut NativeHistory, b: &Binding, owner: StreamOwner, req: &str) {
        for _ in 0..128 {
            if matches!(
                hist.page(b, owner, (req, None), &mut TurnBudget::fresh()),
                Paged::Ready(_)
            ) {
                return;
            }
        }
        panic!("open never reached Ready");
    }

    fn drain_idle_changes(hist: &mut NativeHistory, b: &Binding, max_turns: usize) {
        for _ in 0..max_turns {
            drop(
                hist.changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap(),
            );
            if !hist.has_pending_work(b, StreamOwner(1)) {
                break;
            }
        }
    }

    fn assert_four_zero_io_turns(hist: &mut NativeHistory, b: &Binding) {
        for _ in 0..4 {
            let (b0, _) = hist.metrics_snapshot();
            assert_eq!(
                hist.changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap()
                    .len(),
                0
            );
            let (b1, _) = hist.metrics_snapshot();
            assert_eq!(b1.read_bytes, b0.read_bytes);
            assert_eq!(b1.hash_bytes, b0.hash_bytes);
        }
    }

    #[test]
    fn history_idle_poll_delayed_dirty_after_900k_tail_and_has_pending_work() {
        let root = scratch("hb-idle-900k").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("spill.jsonl");
        let committed = format!("{}\n", user_line("s1", &cwd, "u-0", "seed"));
        let hidden = hidden_row("s1", &cwd, "h-900k", &"t".repeat(900_000));
        fs::write(&file, format!("{committed}{hidden}")).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for(SEAT1, "gen-1");
        open_one(&mut hist, &b, StreamOwner(1), "r-open");

        append_raw(&file, "\n");
        drain_idle_changes(&mut hist, &b, 24);
        assert!(!hist.has_pending_work(&b, StreamOwner(1)));
        assert_four_zero_io_turns(&mut hist, &b);

        hist.inject_dirty_for_test(&b);
        assert!(
            hist.has_pending_work(&b, StreamOwner(1)),
            "has_pending_work must reflect pending dirty watch latch"
        );
        let (before, _) = hist.metrics_snapshot();
        let ups = hist
            .changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
            .unwrap();
        let (after, _) = hist.metrics_snapshot();
        assert_eq!(ups.len(), 0);
        assert_eq!(after.read_bytes.saturating_sub(before.read_bytes), TURN_CAP);
    }

    #[test]
    fn history_idle_poll_periodic_equal_stamp_rewrite_and_concurrent_dirty() {
        let root = scratch("hb-idle-eq").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("eq.jsonl");
        let base = format!("{}\n", user_line("s1", &cwd, "u-0", &"p".repeat(300_000)));
        let r1 = user_line("s1", &cwd, "u-1", "same-len-row");
        let (with_sp, with_lf) = (format!("{base}{r1} "), format!("{base}{r1}\n"));
        fs::write(&file, &with_sp).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for(SEAT1, "gen-1");
        open_one(&mut hist, &b, StreamOwner(1), "r-0");

        hist.inject_dirty_for_test(&b);
        assert!(hist.has_pending_work(&b, StreamOwner(1)));
        drop(
            hist.changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                .unwrap(),
        );
        hist.inject_dirty_for_test(&b);
        drop(
            hist.changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                .unwrap(),
        );
        assert!(
            hist.has_pending_work(&b, StreamOwner(1)),
            "dirty arriving during multi-turn verify must not be discarded by adopt_verified_stamp"
        );
        drain_idle_changes(&mut hist, &b, 8);
        fs::write(&file, &with_lf).unwrap();
        let mut got = Vec::new();
        for _ in 0..64 {
            got.extend(
                hist.changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap(),
            );
            if !got.is_empty() {
                break;
            }
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1["text"], json!("same-len-row"));
    }

    #[test]
    fn history_idle_poll_real_watcher_bounded_wakeup() {
        let root = scratch("hb-idle-real").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("real.jsonl");
        fs::write(&file, format!("{}\n", user_line("s1", &cwd, "u-0", "seed"))).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new(routes);
        let b = binding_for(SEAT1, "gen-1");
        open_one(&mut hist, &b, StreamOwner(1), "r-0");
        append_raw(
            &file,
            &format!("{}\n", user_line("s1", &cwd, "u-1", "real-watch-ok")),
        );
        let mut got = Vec::new();
        for _ in 0..24 {
            let (before, _) = hist.metrics_snapshot();
            got.extend(
                hist.changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap(),
            );
            let (after, _) = hist.metrics_snapshot();
            assert!(after.read_bytes.saturating_sub(before.read_bytes) <= TURN_CAP);
            if !got.is_empty() {
                break;
            }
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1["text"], json!("real-watch-ok"));
    }

    fn verify_partial_24b_replacement(fx: &mut CaptureFixture) {
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        fx.ep.set_client_write_cap(Some(24));
        ui.send(&ui.frame("register", &json!({ "requestId": "r-cap" })));
        let mut raw = Vec::new();
        let mut saw_bytes = false;
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            drop(pull_frames_raw(&mut ui, &mut raw));
            if raw.len() >= 24 {
                saw_bytes = true;
                break;
            }
        }
        assert!(saw_bytes);
        fs::write(
            &fx.tmp,
            format!("{}\n", user_line("s1", &fx.cwd, "u-rep2", "after-24b")),
        )
        .unwrap();
        fs::rename(&fx.tmp, &fx.file).unwrap();
        fx.ep.set_client_write_cap(None);
        drain_to_genuine_eof(&mut fx.ep, &fx.clock, &mut ui, &mut raw);
    }

    #[test]
    fn history_replacement_capture_partial_prefix_pre_ack_post_ack_and_same_name() {
        let mut fx = setup_detached_capture_fixture("hb-rep-orders");
        verify_partial_24b_replacement(&mut fx);

        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        let mut raw2 = Vec::new();
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-preack" })));
        let ep2 = await_fresh_epoch_snapshot(&mut fx.ep, &fx.clock, &mut ui2, &mut raw2);
        fs::write(
            &fx.file,
            format!(
                "{}\n",
                user_line("s1", &fx.cwd, "u-same", "same-name-reset")
            ),
        )
        .unwrap();
        ui2.send(&ui2.frame(
            "ack",
            &json!({ "requestId": "r-preack", "cursor": { "epoch": ep2, "offset": 1 } }),
        ));
        drain_to_genuine_eof(&mut fx.ep, &fx.clock, &mut ui2, &mut raw2);
        let text2 = String::from_utf8_lossy(&raw2);
        assert!(text2.contains("CAPABILITY_UNAVAILABLE"));
        assert!(!text2.contains("same-name-reset"));
    }
}
