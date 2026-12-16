#[cfg(test)]
mod tests {
    use super::super::conversation_auth::{Binding, Credentials, Purpose, Transcript};
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, PullStatus, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::{DeliverySeamPoint, SeamKind, StreamOwner};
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

    fn write_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len().saturating_mul(2));
        for b in bytes {
            use core::fmt::Write as _;
            write!(&mut out, "{b:02x}").unwrap();
        }
        out
    }

    fn operator_focus_status(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
    ) -> Option<String> {
        let mut op = ClientSock::connect(ep.socket());
        let nonce = write_hex(&[19_u8; 32]);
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
        let _ = ep.turn_clock(clock);
        let offer = op.drain().1.into_iter().next()?;
        let binding: Binding = serde_json::from_value(offer["binding"].clone()).ok()?;
        let t = Transcript {
            purpose: Purpose::Operator,
            binding: &binding,
            epoch: offer["epoch"].as_str()?,
            nonce: &nonce,
            challenge: offer["challenge"].as_str()?,
        };
        let key = Credentials::open(creds)
            .ok()?
            .key("acme", Purpose::Operator, "")
            .ok()?;
        let proof = key.prove("peer", &t)?;
        op.send(&json!({ "proof": proof }).to_string());
        for _ in 0..8 {
            let _ = ep.turn_clock(clock);
            if let Some(res) = op.drain().1.into_iter().find_map(|f| {
                f.get("result")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            }) {
                return Some(res);
            }
        }
        None
    }

    fn expected_error(req: &str, code: &str) -> String {
        format!(
            "{}\n",
            json!({
                "code": code,
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "kind": "error",
                "requestId": req,
                "seat": SEAT1,
                "surface": CHAT
            })
        )
    }

    fn expected_upsert(epoch: &str, offset: u64, item: &Value) -> String {
        format!(
            "{}\n",
            json!({
                "cursor": { "epoch": epoch, "offset": offset },
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "item": item,
                "kind": "upsert",
                "seat": SEAT1,
                "surface": CHAT
            })
        )
    }

    fn drain_to_eof_raw(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        raw: &mut Vec<u8>,
    ) {
        for _ in 0..64 {
            let st = ui.pull_eof_checked(raw);
            assert_ne!(st, PullStatus::Err, "socket read error is not EOF");
            if st == PullStatus::Eof {
                return;
            }
            let _ = ep.turn_clock(clock);
        }
        panic!("socket never reached genuine zero-byte EOF");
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

    fn await_live_upsert_raw(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        raw: &mut Vec<u8>,
    ) {
        for _ in 0..64 {
            let _ = ep.turn_clock(clock);
            let (_, frames) = pull_frames_raw(ui, raw);
            if frames.iter().any(|f| f["kind"] == json!("upsert")) {
                return;
            }
        }
        panic!("expected live upsert after ACK never arrived");
    }

    fn assert_barrier_replacement_wire(raw_b: &[u8], epoch_b: &str) {
        let snap_items = json!([{
            "id": "user:u:u-new:0",
            "order": 0,
            "revision": 0,
            "role": "user",
            "text": "fresh-row"
        }]);
        let live_item = json!({
            "id": "user:u:u-live:0",
            "order": 1,
            "revision": 1,
            "role": "user",
            "text": "post-ack-live"
        });
        let expected = format!(
            "{}{}{}",
            expected_activity_idle(),
            expected_snapshot("r-b", epoch_b, 1, &snap_items),
            expected_upsert(epoch_b, 2, &live_item),
        );
        assert_eq!(String::from_utf8_lossy(raw_b), expected);
    }

    fn ack_live_and_revoke_barrier(
        fx: &mut CaptureFixture,
        ui_b: &mut ClientSock,
        raw_b: &mut Vec<u8>,
        epoch_b: &str,
    ) {
        let acks_before = fx.ep.counters().ack_accepted;
        ui_b.send(&ui_b.frame(
            "ack",
            &json!({ "requestId": "r-b", "cursor": { "epoch": epoch_b, "offset": 1 } }),
        ));
        let _ = fx.ep.turn_clock(&fx.clock);
        assert_eq!(fx.ep.counters().ack_accepted, acks_before.saturating_add(1));
        append_raw(
            &fx.file,
            &format!("{}\n", user_line("s1", &fx.cwd, "u-live", "post-ack-live")),
        );
        await_live_upsert_raw(&mut fx.ep, &fx.clock, ui_b, raw_b);
        fx.ep.set_authority(auth_seats(&[]));
        drain_to_genuine_eof(&mut fx.ep, &fx.clock, ui_b, raw_b);
        fx.ep.set_authority(auth_seats(&[(SEAT1, "gen-1")]));
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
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
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        fs::write(
            &fx.tmp,
            format!("{}\n", user_line("s1", &fx.cwd, "u-new", "fresh-row")),
        )
        .unwrap();
        fs::rename(&fx.tmp, &fx.file).unwrap();
        let epoch_b = await_fresh_epoch_snapshot(&mut fx.ep, &fx.clock, &mut ui_b, &mut raw_b);
        assert_ne!(epoch_b, epoch_a);
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        ack_live_and_revoke_barrier(fx, &mut ui_b, &mut raw_b, &epoch_b);
        assert_barrier_replacement_wire(&raw_b, &epoch_b);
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

    fn assert_periodic_equal_stamp_49_then_50(hist: &mut NativeHistory, b: &Binding) {
        for _ in 1..=49_usize {
            assert!(!hist.has_pending_work(b, StreamOwner(1)));
            let (m0, _) = hist.metrics_snapshot();
            assert_eq!(
                hist.changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap()
                    .len(),
                0
            );
            let (m1, _) = hist.metrics_snapshot();
            assert_eq!(m1.read_bytes, m0.read_bytes);
            assert_eq!(m1.hash_bytes, m0.hash_bytes);
        }
        assert!(hist.has_pending_work(b, StreamOwner(1)));
        let mut got = Vec::new();
        for _ in 0..16 {
            got.extend(
                hist.changes(b, StreamOwner(1), &mut TurnBudget::fresh())
                    .unwrap(),
            );
            if !got.is_empty() {
                break;
            }
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].1.to_value_for_test()["text"], json!("same-len-row"));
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
        hist.freeze_stamp_to_current_for_test(&b);
        assert_periodic_equal_stamp_49_then_50(&mut hist, &b);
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
        assert_eq!(got[0].1.to_value_for_test()["text"], json!("real-watch-ok"));
    }

    fn establish_cut_seed_epoch(fx: &mut CaptureFixture) -> String {
        fs::write(
            &fx.tmp,
            format!("{}\n", user_line("s1", &fx.cwd, "u-cut-seed", "cut-seed")),
        )
        .unwrap();
        fs::rename(&fx.tmp, &fx.file).unwrap();
        let mut seed_ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut seed_ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let mut seed_raw = Vec::new();
        seed_ui.send(&seed_ui.frame("register", &json!({ "requestId": "r-cut-seed" })));
        let epoch = await_fresh_epoch_snapshot(&mut fx.ep, &fx.clock, &mut seed_ui, &mut seed_raw);
        seed_ui.send(&seed_ui.frame(
            "ack",
            &json!({ "requestId": "r-cut-seed", "cursor": { "epoch": epoch, "offset": 1 } }),
        ));
        for _ in 0..8 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        drop(seed_ui);
        for _ in 0..4 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        epoch
    }

    fn verify_partial_snapshot_cut(fx: &mut CaptureFixture) {
        let epoch = establish_cut_seed_epoch(fx);
        let expected_full = expected_snapshot("r-cap", &epoch, 1, &json!([]));
        let expected_48 = &expected_full.as_bytes()[..48];
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let (f_hook, t_hook, c_hook) = (fx.file.clone(), fx.tmp.clone(), fx.cwd.clone());
        fx.ep
            .set_delivery_seam(Some(Arc::new(move |point, kind, sent| {
                if point == DeliverySeamPoint::AfterPreflight
                    && kind == SeamKind::Stream
                    && sent == 24
                {
                    fs::write(
                        &t_hook,
                        format!("{}\n", user_line("s1", &c_hook, "u-rep2", "after-24b")),
                    )
                    .unwrap();
                    fs::rename(&t_hook, &f_hook).unwrap();
                }
            })));
        fx.ep.set_client_write_cap(Some(24));
        let mut raw = Vec::new();
        ui.send(&ui.frame(
            "register",
            &json!({ "requestId": "r-cap", "cursor": { "epoch": epoch, "offset": 1 } }),
        ));
        drain_to_eof_raw(&mut fx.ep, &fx.clock, &mut ui, &mut raw);
        fx.ep.set_delivery_seam(None);
        fx.ep.set_client_write_cap(None);
        assert_eq!(raw.len(), 48, "exact 48-byte partial snapshot cut expected");
        assert_eq!(
            raw.as_slice(),
            expected_48,
            "all 48 bytes must match fixture-derived snapshot prefix for epoch {epoch}"
        );
        let mut corrupted = raw.clone();
        corrupted[47] ^= 1;
        assert_ne!(corrupted.as_slice(), expected_48);
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
    }

    fn verify_pre_ack_same_name_reset(fx: &mut CaptureFixture) {
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let mut raw = Vec::new();
        ui.send(&ui.frame("register", &json!({ "requestId": "r-preack" })));
        let ep = await_fresh_epoch_snapshot(&mut fx.ep, &fx.clock, &mut ui, &mut raw);
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        fs::write(
            &fx.file,
            format!(
                "{}\n",
                user_line("s1", &fx.cwd, "u-same", "same-name-reset")
            ),
        )
        .unwrap();
        let acks_before = fx.ep.counters().ack_accepted;
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-preack", "cursor": { "epoch": ep, "offset": 1 } }),
        ));
        drain_to_genuine_eof(&mut fx.ep, &fx.clock, &mut ui, &mut raw);
        assert_eq!(fx.ep.counters().ack_accepted, acks_before);
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        let snap_items = json!([{
            "id": "user:u:u-rep2:0",
            "order": 0,
            "revision": 0,
            "role": "user",
            "text": "after-24b"
        }]);
        let expected = format!(
            "{}{}{}",
            expected_snapshot("r-preack", &ep, 1, &snap_items),
            expected_activity_idle(),
            expected_error("r-preack", "CAPABILITY_UNAVAILABLE"),
        );
        assert_eq!(String::from_utf8_lossy(&raw), expected);
    }

    #[derive(Clone, Copy)]
    enum PostAckReplace {
        Rename,
        SameName,
    }

    impl PostAckReplace {
        const fn labels(
            self,
        ) -> (
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
        ) {
            match self {
                Self::Rename => (
                    "r-post-ren",
                    "u-post-r",
                    "post-seed-r",
                    "u-live-r",
                    "live-ready-r",
                ),
                Self::SameName => (
                    "r-post-same",
                    "u-post-s",
                    "post-seed-s",
                    "u-live-s",
                    "live-ready-s",
                ),
            }
        }
    }

    fn assert_post_ack_wire(mode: PostAckReplace, ep: &str, raw: &[u8]) {
        let (req, seed_id, seed_txt, live_id, live_txt) = mode.labels();
        let snap_items = json!([{
            "id": format!("user:u:{seed_id}:0"),
            "order": 0,
            "revision": 0,
            "role": "user",
            "text": seed_txt
        }]);
        let live_item = json!({
            "id": format!("user:u:{live_id}:0"),
            "order": 1,
            "revision": 1,
            "role": "user",
            "text": live_txt
        });
        let expected = format!(
            "{}{}{}{}",
            expected_snapshot(req, ep, 1, &snap_items),
            expected_activity_idle(),
            expected_upsert(ep, 2, &live_item),
            expected_error(req, "CAPABILITY_UNAVAILABLE"),
        );
        assert_eq!(String::from_utf8_lossy(raw), expected);
    }

    fn verify_post_ack_rename_and_same_name(fx: &mut CaptureFixture, mode: PostAckReplace) {
        let (req, seed_id, seed_txt, live_id, live_txt) = mode.labels();
        fs::write(
            &fx.tmp,
            format!("{}\n", user_line("s1", &fx.cwd, seed_id, seed_txt)),
        )
        .unwrap();
        fs::rename(&fx.tmp, &fx.file).unwrap();
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let mut raw = Vec::new();
        ui.send(&ui.frame("register", &json!({ "requestId": req })));
        let ep = await_fresh_epoch_snapshot(&mut fx.ep, &fx.clock, &mut ui, &mut raw);
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        let acks_before = fx.ep.counters().ack_accepted;
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": req, "cursor": { "epoch": ep, "offset": 1 } }),
        ));
        let _ = fx.ep.turn_clock(&fx.clock);
        assert_eq!(fx.ep.counters().ack_accepted, acks_before.saturating_add(1));
        append_raw(
            &fx.file,
            &format!("{}\n", user_line("s1", &fx.cwd, live_id, live_txt)),
        );
        await_live_upsert_raw(&mut fx.ep, &fx.clock, &mut ui, &mut raw);
        let repl = format!("{}\n", user_line("s1", &fx.cwd, "u-after", "must-not-leak"));
        match mode {
            PostAckReplace::SameName => fs::write(&fx.file, repl).unwrap(),
            PostAckReplace::Rename => {
                fs::write(&fx.tmp, repl).unwrap();
                fs::rename(&fx.tmp, &fx.file).unwrap();
            }
        }
        drain_to_genuine_eof(&mut fx.ep, &fx.clock, &mut ui, &mut raw);
        assert_eq!(
            operator_focus_status(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        assert_post_ack_wire(mode, &ep, &raw);
    }

    #[test]
    fn history_replacement_capture_partial_prefix_pre_ack_post_ack_and_same_name() {
        let mut fx = setup_detached_capture_fixture("hb-rep-orders");
        verify_partial_snapshot_cut(&mut fx);
        verify_pre_ack_same_name_reset(&mut fx);
        verify_post_ack_rename_and_same_name(&mut fx, PostAckReplace::Rename);
        verify_post_ack_rename_and_same_name(&mut fx, PostAckReplace::SameName);
    }
}
