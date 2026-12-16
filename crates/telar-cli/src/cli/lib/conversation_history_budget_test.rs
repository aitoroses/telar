#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_delivery::{FOCUS_MS, WriteBlock};
    use super::super::conversation_endpoint::{ConversationEndpoint, Page, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, SharedHistory, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::{DeliverySeamPoint, SeamKind, StreamOwner};
    use super::super::conversation_native_history_test::tests::arm_24_byte_partial_write_seam;
    use super::super::conversation_turn_budget_test::tests::{PeerMeteredSource, TurnWorkMap};
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::{Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{scratch, socket_dir};

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const CHUNK_CAP: usize = 262_144;

    fn hidden_row(session: &str, cwd: &str, uuid: &str, thinking: &str) -> String {
        json!({
            "type": "assistant",
            "uuid": uuid,
            "sessionId": session,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "message": {
                "id": format!("m-{uuid}"),
                "role": "assistant",
                "model": "claude-opus-4-5",
                "content": [{ "type": "thinking", "thinking": thinking }]
            }
        })
        .to_string()
    }

    fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn binding_for(seat: &str, gen_str: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_str.to_owned(),
        }
    }

    fn route_seat(
        routes: &Routes,
        (seat, gen_str, sess): (&str, &str, &str),
        (cwd, path): (&str, &Path),
    ) {
        set_test_route(
            routes,
            seat,
            gen_str,
            sess,
            (cwd, cwd, &path.display().to_string()),
        );
    }

    fn shared_box(hist: &Arc<Mutex<NativeHistory>>) -> Box<SharedHistory> {
        Box::new(SharedHistory {
            inner: Arc::clone(hist),
            hold_gen: None,
            held: Arc::default(),
        })
    }

    fn register_and_ack(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        sock: &mut ClientSock,
        req: &str,
        cursor: Option<&Value>,
    ) -> Value {
        let body = cursor.map_or_else(
            || json!({ "requestId": req }),
            |c| json!({ "requestId": req, "cursor": c }),
        );
        sock.send(&sock.frame("register", &body));
        let mut last = None;
        for _ in 0..256 {
            let _ = ep.turn_clock(clock);
            let found = sock
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            if let Some(snap) = found {
                last = Some(snap);
                break;
            }
        }
        let snap = last.expect("snapshot never completed");
        sock.send(&sock.frame(
            "ack",
            &json!({ "requestId": req, "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(clock);
        snap
    }

    fn drain_next_one(
        hist: &mut NativeHistory,
        binding: &Binding,
        owner: StreamOwner,
        cur: &Value,
    ) -> Page {
        for _ in 0..64 {
            let mut budget = TurnBudget::fresh();
            match hist.next(binding, owner, cur, &mut budget) {
                Paged::Pending => {}
                Paged::Ready(p) => return p,
                Paged::Unavailable => panic!("next page failed"),
            }
        }
        panic!("next page stuck");
    }

    fn drive_open_all(
        hist: &mut NativeHistory,
        binding: &Binding,
        owner: StreamOwner,
        req: &str,
        from: Option<&Value>,
    ) -> (Vec<Page>, Vec<Value>) {
        let mut first = None;
        for _ in 0..256 {
            let (before, _) = hist.metrics_snapshot();
            let mut budget = TurnBudget::fresh();
            match hist.page(binding, owner, (req, from), &mut budget) {
                Paged::Pending => {
                    let (after, _) = hist.metrics_snapshot();
                    assert!(after.read_bytes.saturating_sub(before.read_bytes) <= CHUNK_CAP);
                    assert!(after.hash_bytes.saturating_sub(before.hash_bytes) <= CHUNK_CAP);
                    assert!(
                        after
                            .page_encode_bytes
                            .saturating_sub(before.page_encode_bytes)
                            <= CHUNK_CAP
                    );
                }
                Paged::Ready(p) => {
                    first = Some(p);
                    break;
                }
                Paged::Unavailable => panic!("unexpected Unavailable"),
            }
        }
        let first = first.expect("open did not reach Ready");
        let mut pages = vec![first.clone()];
        let mut cur = first.cursor;
        let mut done = first.complete;
        while !done {
            let p = drain_next_one(hist, binding, owner, &cur);
            cur = p.cursor.clone();
            done = p.complete;
            pages.push(p);
        }
        let items = pages.iter().flat_map(Page::decoded_items).collect();
        (pages, items)
    }

    fn assert_idle_zero_io(hist: &mut NativeHistory, binding: &Binding, owner: StreamOwner) {
        assert!(!hist.has_pending_work(binding, owner));
        for _ in 0..4 {
            let (before, _) = hist.metrics_snapshot();
            let mut budget = TurnBudget::fresh();
            let ups = hist.changes(binding, owner, &mut budget).unwrap();
            let (after, _) = hist.metrics_snapshot();
            assert_eq!(ups.len(), 0);
            assert_eq!(after.read_bytes, before.read_bytes);
            assert_eq!(after.hash_bytes, before.hash_bytes);
            assert!(!hist.has_pending_work(binding, owner));
        }
    }

    fn drain_changes_bounded(
        hist: &mut NativeHistory,
        binding: &Binding,
        owner: StreamOwner,
        max_polls: usize,
    ) -> Vec<Value> {
        let mut got = Vec::new();
        for _ in 0..max_polls {
            let (before, _) = hist.metrics_snapshot();
            let mut budget = TurnBudget::fresh();
            let ups = hist.changes(binding, owner, &mut budget).unwrap();
            let (after, _) = hist.metrics_snapshot();
            assert!(after.read_bytes.saturating_sub(before.read_bytes) <= CHUNK_CAP);
            assert!(after.hash_bytes.saturating_sub(before.hash_bytes) <= CHUNK_CAP);
            got.extend(ups.into_iter().map(|(_, item)| item.to_value_for_test()));
            if !hist.has_pending_work(binding, owner) {
                break;
            }
        }
        got
    }

    fn verify_large_prefix_grow_remove_and_corrupt(
        hist: &mut NativeHistory,
        b: &Binding,
        file: &Path,
        cwd: &str,
    ) {
        let committed_after_a = fs::metadata(file).unwrap().len();
        append_str(
            file,
            &user_line("sess-1", cwd, "u-tail-b", "completed-grow"),
        );
        assert_eq!(drain_changes_bounded(hist, b, StreamOwner(1), 12).len(), 0);
        assert_idle_zero_io(hist, b, StreamOwner(1));
        append_str(file, "\n");
        let got_b = drain_changes_bounded(hist, b, StreamOwner(1), 12);
        assert_eq!(got_b.len(), 1);
        assert_eq!(got_b[0]["text"], json!("completed-grow"));
        assert_idle_zero_io(hist, b, StreamOwner(1));

        let committed_after_b = fs::metadata(file).unwrap().len();
        assert!(committed_after_b > committed_after_a);
        append_str(file, &user_line("sess-1", cwd, "u-tail-c", "removed-tail"));
        assert_eq!(drain_changes_bounded(hist, b, StreamOwner(1), 12).len(), 0);
        assert_idle_zero_io(hist, b, StreamOwner(1));
        OpenOptions::new()
            .write(true)
            .open(file)
            .unwrap()
            .set_len(committed_after_b)
            .unwrap();
        assert_eq!(drain_changes_bounded(hist, b, StreamOwner(1), 12).len(), 0);
        assert_idle_zero_io(hist, b, StreamOwner(1));
        append_str(
            file,
            &format!(
                "{}\n",
                user_line("sess-1", cwd, "u-after-rm", "after-remove")
            ),
        );
        let got_c = drain_changes_bounded(hist, b, StreamOwner(1), 12);
        assert_eq!(got_c.len(), 1);
        assert_eq!(got_c[0]["text"], json!("after-remove"));

        append_str(file, "{\"partial\":");
        assert_eq!(drain_changes_bounded(hist, b, StreamOwner(1), 12).len(), 0);
        let mut corrupt = OpenOptions::new().write(true).open(file).unwrap();
        let _ = corrupt.seek(SeekFrom::Start(0)).unwrap();
        corrupt.write_all(b"X").unwrap();
        corrupt.flush().unwrap();
        assert!((0..12).any(|_| {
            let mut budget = TurnBudget::fresh();
            hist.changes(b, StreamOwner(1), &mut budget).is_none()
        }));
    }

    #[test]
    fn proof_observation_free_and_catchup_large_prefix_completed_tail_and_removed_tail() {
        let root = scratch("prf-large-prefix-tail").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("transcripts");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join("sess.jsonl");
        let mut content = String::new();
        let mut idx = 0_usize;
        while content.len() < 305_000 {
            content.push_str(&user_line(
                "sess-1",
                &cwd,
                &format!("p-{idx}"),
                "prefix-row",
            ));
            content.push('\n');
            idx = idx.saturating_add(1);
        }
        assert!(content.len() > 300_000);
        content.push_str(&user_line(
            "sess-1",
            &cwd,
            "u-tail-a",
            "completed-same-size",
        ));
        content.push(' ');
        fs::write(&file, &content).unwrap();
        route_seat(&routes, (SEAT1, "gen-1", "sess-1"), (&cwd, &file));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let b = binding_for(SEAT1, "gen-1");
        let (_, items) = drive_open_all(&mut hist, &b, StreamOwner(1), "r-open", None);
        assert_eq!(items.len(), idx);
        assert_idle_zero_io(&mut hist, &b, StreamOwner(1));

        let mut f = OpenOptions::new().write(true).open(&file).unwrap();
        let _ = f.seek(SeekFrom::End(-1)).unwrap();
        f.write_all(b"\n").unwrap();
        f.flush().unwrap();
        drop(f);
        hist.inject_dirty_for_test(&b);
        let got_a = drain_changes_bounded(&mut hist, &b, StreamOwner(1), 12);
        assert_eq!(got_a.len(), 1);
        assert_eq!(got_a[0]["text"], json!("completed-same-size"));
        assert_idle_zero_io(&mut hist, &b, StreamOwner(1));

        verify_large_prefix_grow_remove_and_corrupt(&mut hist, &b, &file, &cwd);
    }

    fn write_two_seat_fixture(routes: &Routes, dir: &Path, rows: usize) -> (String, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file1, file2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        let mut big = String::new();
        for i in 0..rows {
            big.push_str(&user_line("sess-1", &cwd, &format!("u-{i}"), "row-body"));
            big.push('\n');
        }
        fs::write(&file1, big).unwrap();
        fs::write(
            &file2,
            format!("{}\n", user_line("sess-2", &cwd, "u-s2", "s2-ready")),
        )
        .unwrap();
        route_seat(routes, (SEAT1, "gen-1", "sess-1"), (&cwd, &file1));
        route_seat(routes, (SEAT2, "gen-2", "sess-2"), (&cwd, &file2));
        (cwd, file1)
    }

    fn drive_blocked_send_turns(
        (ep, clock): (&mut ConversationEndpoint, &ManualClock),
        turn_work: &TurnWorkMap,
        (ui1, ui2): (&mut ClientSock, &mut ClientSock),
    ) -> (bool, Value) {
        let (mut s2_before_s1, mut s1_snap) = (false, None);
        for _ in 0..128 {
            turn_work.lock().unwrap().clear();
            let _ = ep.turn_clock(clock);
            for w in turn_work.lock().unwrap().values() {
                assert!(w.read <= CHUNK_CAP);
                assert!(w.hash <= CHUNK_CAP);
                assert!(w.encode <= CHUNK_CAP);
            }
            let s2_hit = ui2
                .drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            let s1_hit = ui1
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            if s2_hit && s1_snap.is_none() {
                s2_before_s1 = true;
            }
            if let Some(snap) = s1_hit {
                s1_snap = Some(snap);
                break;
            }
        }
        (s2_before_s1, s1_snap.expect("s1 snapshot never delivered"))
    }

    #[test]
    fn proof_delivery_ack_and_focus_blocked_send_revalidation_one_chunk_per_turn() {
        let (root, sock_dir) = (
            scratch("prf-send-one-chunk").unwrap(),
            socket_dir("prf-send-one-chunk").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file1) = write_two_seat_fixture(&routes, &root.join("transcripts"), 2_048);
        let hist = Arc::new(Mutex::new(NativeHistory::new(Arc::clone(&routes))));
        let (metered, turn_work) = PeerMeteredSource::new(Arc::clone(&hist));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep =
            ConversationEndpoint::open(&sock_dir, &creds, auth, Box::new(metered)).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let (mut ui1, mut ui2) = (
            ClientSock::connect(ep.socket()),
            ClientSock::connect(ep.socket()),
        );
        handshake(&mut ep, &clock, &mut ui1, ("surface", SEAT1), &creds);
        handshake(&mut ep, &clock, &mut ui2, ("surface", SEAT2), &creds);
        let written_before = ep.client_written_bytes().unwrap();
        ep.set_client_write_block(WriteBlock::BlockAlways);
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-s1" })));
        for _ in 0..80 {
            let _ = ep.turn_clock(&clock);
        }
        assert_eq!(ep.client_written_bytes(), Some(written_before));
        append_str(
            &file1,
            &format!(
                "{}\n",
                user_line("sess-1", &cwd, "u-after-blk", "after-block")
            ),
        );
        ep.set_client_write_block(WriteBlock::Open);
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-s2" })));
        let (s2_before_s1, snap) =
            drive_blocked_send_turns((&mut ep, &clock), &turn_work, (&mut ui1, &mut ui2));
        assert!(s2_before_s1);
        ui1.send(&ui1.frame(
            "ack",
            &json!({ "requestId": "r-s1", "cursor": snap["cursor"] }),
        ));
        assert!((0..80).any(|_| {
            let _ = ep.turn_clock(&clock);
            ui1.drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!("after-block"))
        }));
    }

    fn open_interleaved_expect_s2_first(
        hist: &mut NativeHistory,
        (b1, o1, r1): (&Binding, StreamOwner, &str),
        (b2, o2, r2): (&Binding, StreamOwner, &str),
    ) -> (bool, Page) {
        let (mut s2_ready, mut s1_ready) = (false, None);
        for _ in 0..128 {
            let (before, _) = hist.metrics_snapshot();
            let mut b1_budget = TurnBudget::fresh();
            match hist.page(b1, o1, (r1, None), &mut b1_budget) {
                Paged::Pending => {
                    let (after, _) = hist.metrics_snapshot();
                    assert!(after.read_bytes.saturating_sub(before.read_bytes) <= CHUNK_CAP);
                    assert!(after.hash_bytes.saturating_sub(before.hash_bytes) <= CHUNK_CAP);
                    assert!(
                        after
                            .page_encode_bytes
                            .saturating_sub(before.page_encode_bytes)
                            <= CHUNK_CAP
                    );
                }
                Paged::Ready(p) => {
                    s1_ready = Some(p);
                    break;
                }
                Paged::Unavailable => panic!("s1 open failed"),
            }
            let mut b2_budget = TurnBudget::fresh();
            if !s2_ready
                && matches!(
                    hist.page(b2, o2, (r2, None), &mut b2_budget),
                    Paged::Ready(_)
                )
            {
                s2_ready = true;
            }
        }
        (s2_ready, s1_ready.expect("s1 never reached Ready"))
    }

    fn verify_unterminated_spills(routes: &Routes, dir: &Path) {
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file1, file2) = (dir.join("spill1.jsonl"), dir.join("spill2.jsonl"));
        let committed = format!("{}\n", user_line("sess-1", &cwd, "u-0", "seed"));
        let giant_hidden = hidden_row("sess-1", &cwd, "h-big", &"t".repeat(900_000));
        fs::write(&file1, format!("{committed}{giant_hidden}")).unwrap();
        fs::write(
            &file2,
            format!("{}\n", user_line("sess-2", &cwd, "s2-0", "fast-s2")),
        )
        .unwrap();
        route_seat(routes, (SEAT1, "gen-1", "sess-1"), (&cwd, &file1));
        route_seat(routes, (SEAT2, "gen-2", "sess-2"), (&cwd, &file2));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-1"), binding_for(SEAT2, "gen-2"));
        let (s2_first, p1) = open_interleaved_expect_s2_first(
            &mut hist,
            (&b1, StreamOwner(1), "r-s1"),
            (&b2, StreamOwner(2), "r-s2"),
        );
        assert!(s2_first && p1.decoded_items().len() == 1);
        assert_idle_zero_io(&mut hist, &b1, StreamOwner(1));
        append_str(&file1, "\n");
        assert_eq!(
            drain_changes_bounded(&mut hist, &b1, StreamOwner(1), 24).len(),
            0
        );
        assert_idle_zero_io(&mut hist, &b1, StreamOwner(1));

        append_str(
            &file1,
            &user_line("sess-1", &cwd, "u-big-vis", &"v".repeat(350_000)),
        );
        assert_eq!(
            drain_changes_bounded(&mut hist, &b1, StreamOwner(1), 24).len(),
            0
        );
        assert_idle_zero_io(&mut hist, &b1, StreamOwner(1));
        append_str(&file1, "\n");
        let got = drain_changes_bounded(&mut hist, &b1, StreamOwner(1), 24);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["id"], json!("user:u:u-big-vis:0"));
        assert_idle_zero_io(&mut hist, &b1, StreamOwner(1));
    }

    fn verify_long_request_resume_and_reject(
        hist: &mut NativeHistory,
        (b1, b2): (&Binding, &Binding),
        (file1, cwd, epoch): (&Path, &str, &Value),
        long_req: &str,
    ) {
        let cur_before = json!({ "epoch": epoch, "offset": 128 });
        for i in 128..256_usize {
            append_str(
                file1,
                &format!("{}\n", user_line("sess-1", cwd, &format!("e-{i}"), "hi")),
            );
        }
        hist.inject_dirty_for_test(b1);
        assert_eq!(
            drain_changes_bounded(hist, b1, StreamOwner(10), 64).len(),
            128
        );
        hist.release(b1, StreamOwner(10));
        let (before_res, _) = hist.metrics_snapshot();
        let (pages, res_items) =
            drive_open_all(hist, b1, StreamOwner(12), long_req, Some(&cur_before));
        let (after_res, _) = hist.metrics_snapshot();
        assert_eq!(&pages[0].cursor["epoch"], epoch);
        assert_eq!(res_items.len(), 128);
        assert!(
            after_res
                .page_encode_bytes
                .saturating_sub(before_res.page_encode_bytes)
                < 200_000
        );
        let huge_req = "x".repeat(524_288);
        let mut rejected = false;
        for _ in 0..16 {
            let (pre_reject, _) = hist.metrics_snapshot();
            let mut budget = TurnBudget::fresh();
            let step = hist.page(b2, StreamOwner(13), (&huge_req, None), &mut budget);
            let (post_reject, _) = hist.metrics_snapshot();
            assert!(
                post_reject
                    .page_encode_bytes
                    .saturating_sub(pre_reject.page_encode_bytes)
                    <= CHUNK_CAP
            );
            match step {
                Paged::Pending => {}
                Paged::Unavailable => {
                    rejected = true;
                    break;
                }
                Paged::Ready(_) => panic!("huge request must be rejected"),
            }
        }
        assert!(rejected);
    }

    fn verify_long_request_envelope(routes: &Routes, dir: &Path) {
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file1, file2) = (dir.join("env1.jsonl"), dir.join("env2.jsonl"));
        let mut rows = String::new();
        for i in 0..128_usize {
            rows.push_str(&user_line("sess-1", &cwd, &format!("e-{i}"), "hi"));
            rows.push('\n');
        }
        fs::write(&file1, rows).unwrap();
        fs::write(
            &file2,
            format!("{}\n", user_line("sess-2", &cwd, "s2-e", "s2")),
        )
        .unwrap();
        route_seat(routes, (SEAT1, "gen-e1", "sess-1"), (&cwd, &file1));
        route_seat(routes, (SEAT2, "gen-e2", "sess-2"), (&cwd, &file2));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(routes));
        let (b1, b2) = (binding_for(SEAT1, "gen-e1"), binding_for(SEAT2, "gen-e2"));
        let long_req = "r".repeat(65_536);
        let (s2_first, p1) = open_interleaved_expect_s2_first(
            &mut hist,
            (&b1, StreamOwner(10), &long_req),
            (&b2, StreamOwner(11), "r-s2"),
        );
        assert!(s2_first && p1.complete && p1.decoded_items().len() == 128);
        let (m_open, _) = hist.metrics_snapshot();
        assert!(m_open.page_encode_bytes < 200_000 && m_open.worst_pump_bytes <= 400_000);
        verify_long_request_resume_and_reject(
            &mut hist,
            (&b1, &b2),
            (&file1, &cwd, &p1.cursor["epoch"]),
            &long_req,
        );
    }

    #[test]
    fn proof_bounded_work_bursts_unterminated_split_record_and_long_request_envelope() {
        let root = scratch("prf-unterm-and-env").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("transcripts");
        fs::create_dir_all(&dir).unwrap();
        verify_unterminated_spills(&routes, &dir);
        verify_long_request_envelope(&routes, &dir);
    }

    fn probe_seed_sibling(
        hist: &mut NativeHistory,
        (b2, o2, r2): (&Binding, StreamOwner, &str),
        already_ready: &mut bool,
    ) {
        let mut b2_budget = TurnBudget::fresh();
        if *already_ready {
            assert!(hist.changes(b2, o2, &mut b2_budget).is_some());
        } else {
            *already_ready = matches!(
                hist.page(b2, o2, (r2, None), &mut b2_budget),
                Paged::Ready(_)
            );
        }
    }

    fn drive_chunked_seed_resume(
        hist: &mut NativeHistory,
        (b1, o1, r1): (&Binding, StreamOwner, &str),
        from: &Value,
        (b2, o2, r2): (&Binding, StreamOwner, &str),
    ) -> (usize, bool, Page) {
        let (mut seed_turns, mut s2_during_seed, mut ready) = (0_usize, false, None);
        for _ in 0..128 {
            let (before, _) = hist.metrics_snapshot();
            let mut b1_budget = TurnBudget::fresh();
            let step = hist.page(b1, o1, (r1, Some(from)), &mut b1_budget);
            let (after, _) = hist.metrics_snapshot();
            let enc = after
                .page_encode_bytes
                .saturating_sub(before.page_encode_bytes);
            let rd = after.read_bytes.saturating_sub(before.read_bytes);
            let hs = after.hash_bytes.saturating_sub(before.hash_bytes);
            assert!(enc <= CHUNK_CAP && rd <= CHUNK_CAP && hs <= CHUNK_CAP);
            if enc > 0 && hs == 0 {
                seed_turns = seed_turns.saturating_add(1);
                probe_seed_sibling(hist, (b2, o2, r2), &mut s2_during_seed);
            }
            match step {
                Paged::Pending => {}
                Paged::Ready(p) => {
                    ready = Some(p);
                    break;
                }
                Paged::Unavailable => panic!("resume failed unexpectedly"),
            }
        }
        (seed_turns, s2_during_seed, ready.expect("resume stuck"))
    }

    fn setup_five_item_prior_delta(
        routes: &Routes,
        dir: &Path,
        big: &str,
    ) -> (NativeHistory, PathBuf, String, Value) {
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file1, file2) = (dir.join("seed1.jsonl"), dir.join("seed2.jsonl"));
        fs::write(
            &file1,
            format!("{}\n", user_line("sess-1", &cwd, "u-0", "seed-0")),
        )
        .unwrap();
        fs::write(
            &file2,
            format!("{}\n", user_line("sess-2", &cwd, "s2-0", "fast-s2")),
        )
        .unwrap();
        route_seat(routes, (SEAT1, "gen-s1", "sess-1"), (&cwd, &file1));
        route_seat(routes, (SEAT2, "gen-s2", "sess-2"), (&cwd, &file2));
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(routes));
        let b1 = binding_for(SEAT1, "gen-s1");
        let (p0, _) = drive_open_all(&mut hist, &b1, StreamOwner(1), "r-0", None);
        for i in 1..=5_usize {
            append_str(
                &file1,
                &format!("{}\n", user_line("sess-1", &cwd, &format!("u-{i}"), big)),
            );
            hist.inject_dirty_for_test(&b1);
            assert_eq!(
                drain_changes_bounded(&mut hist, &b1, StreamOwner(1), 16).len(),
                1
            );
        }
        hist.release(&b1, StreamOwner(1));
        (hist, file1, cwd, p0[0].cursor.clone())
    }

    fn verify_chunked_prior_delta_seeding(routes: &Routes, dir: &Path) {
        let big = "a".repeat(95_000);
        let (mut hist, file1, cwd, from_cur) = setup_five_item_prior_delta(routes, dir, &big);
        let (b1, b2) = (binding_for(SEAT1, "gen-s1"), binding_for(SEAT2, "gen-s2"));
        let (seed_turns, s2_hit, page_ok) = drive_chunked_seed_resume(
            &mut hist,
            (&b1, StreamOwner(2), "r-res-ok"),
            &from_cur,
            (&b2, StreamOwner(3), "r-s2-a"),
        );
        assert!(seed_turns >= 2 && s2_hit);
        assert_eq!(page_ok.cursor["epoch"], from_cur["epoch"]);
        assert_eq!(page_ok.decoded_items().len(), 5);

        hist.release(&b1, StreamOwner(2));
        hist.release(&b2, StreamOwner(3));
        append_str(
            &file1,
            &format!("{}\n", user_line("sess-1", &cwd, "u-6", &big)),
        );
        let (seed_turns_2, s2_hit_2, page_fb) = drive_chunked_seed_resume(
            &mut hist,
            (&b1, StreamOwner(4), "r-res-ovf"),
            &from_cur,
            (&b2, StreamOwner(5), "r-s2-b"),
        );
        assert!(seed_turns_2 >= 2 && s2_hit_2);
        assert_ne!(page_fb.cursor["epoch"], from_cur["epoch"]);
    }

    fn verify_ready_before_replace_and_reverse(routes: &Routes, creds: &Path, dir: &Path) {
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file, tmp) = (dir.join("rep.jsonl"), dir.join("rep.tmp"));
        fs::write(
            &file,
            format!("{}\n", user_line("sess-r", &cwd, "u-old-0", "old-0")),
        )
        .unwrap();
        route_seat(routes, (SEAT1, "gen-r", "sess-r"), (&cwd, &file));
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(
            Arc::clone(routes),
        )));
        let sock_dir = socket_dir("prf-rep-orders").unwrap();
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            creds,
            auth_seats(&[(SEAT1, "gen-r")]),
            shared_box(&hist),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui_a = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui_a, ("surface", SEAT1), creds);
        let snap_a = register_and_ack(&mut ep, &clock, &mut ui_a, "r-a", None);
        drop(ui_a);
        let _ = ep.turn_clock(&clock);
        append_str(
            &file,
            &format!("{}\n", user_line("sess-r", &cwd, "u-old-1", "old-1")),
        );

        let mut ui_b = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui_b, ("surface", SEAT1), creds);
        let snap_b = register_and_ack(&mut ep, &clock, &mut ui_b, "r-b", Some(&snap_a["cursor"]));
        assert_eq!(snap_b["cursor"]["epoch"], snap_a["cursor"]["epoch"]);
        assert_eq!(snap_b["items"][0]["text"], json!("old-1"));

        fs::write(
            &tmp,
            format!("{}\n", user_line("sess-r", &cwd, "u-new-0", "new-0")),
        )
        .unwrap();
        fs::rename(&tmp, &file).unwrap();
        assert!((0..32).any(|_| {
            let _ = ep.turn_clock(&clock);
            ui_b.drain().1.into_iter().any(|f| {
                f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
            })
        }));
    }

    #[test]
    fn proof_resume_revalidation_chunked_prior_delta_seeding_and_ready_before_replace() {
        let root = scratch("prf-seed-and-rep").unwrap();
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("transcripts");
        fs::create_dir_all(&dir).unwrap();
        verify_chunked_prior_delta_seeding(&routes, &dir);
        verify_ready_before_replace_and_reverse(&routes, &creds, &dir);
    }

    fn stage_native_focus(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        hist: &Arc<Mutex<NativeHistory>>,
        creds: &Path,
    ) -> ClientSock {
        let mut op = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut op, ("operator", SEAT1), creds);
        for _ in 0..80 {
            let _ = ep.turn_clock(clock);
            if hist.lock().unwrap().stream_and_watch_counts() == (2, 2) {
                break;
            }
        }
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (2, 2));
        op
    }

    fn assert_live_upsert_after_abort(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        (file, cwd, id, text): (&Path, &str, &str, &str),
    ) {
        append_str(file, &format!("{}\n", user_line("sess-1", cwd, id, text)));
        assert!((0..80).any(|_| {
            let _ = ep.turn_clock(clock);
            ui.drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!(text))
        }));
    }

    fn verify_timeout_and_client_release_retention(
        ep: &mut ConversationEndpoint,
        clock: &mut ManualClock,
        hist: &Arc<Mutex<NativeHistory>>,
        (file1, cwd, creds): (&Path, &str, &Path),
    ) {
        let mut ui2 = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui2, ("surface", SEAT1), creds);
        drop(register_and_ack(ep, clock, &mut ui2, "r-2", None));
        let mut op3 = stage_native_focus(ep, clock, hist, creds);
        clock
            .advance_ms(u64::try_from(FOCUS_MS).unwrap().saturating_add(1))
            .unwrap();
        let _ = ep.turn_clock(clock);
        assert!(op3.drain().1.contains(&json!({ "result": "TIMEOUT" })));
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (1, 1));
        assert_live_upsert_after_abort(ep, clock, &mut ui2, (file1, cwd, "u-c", "after-c"));

        let mut op4 = stage_native_focus(ep, clock, hist, creds);
        drop(ui2);
        let _ = ep.turn_clock(clock);
        assert!(op4.drain().1.contains(&json!({ "result": "DISCONNECTED" })));
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (1, 0));

        ep.set_authority(auth_seats(&[]));
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (0, 0));
    }

    fn abort_after_complete_focus_lead(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        hist: &Arc<Mutex<NativeHistory>>,
        creds: &Path,
        ui: &mut ClientSock,
    ) {
        ep.set_client_write_block(WriteBlock::BlockAlways);
        let op = stage_native_focus(ep, clock, hist, creds);
        let slot = Arc::new(Mutex::new(Some(op)));
        let op = Arc::clone(&slot);
        ep.set_delivery_seam(Some(Arc::new(move |point, kind, sent| {
            if kind == SeamKind::Focus
                && sent == 0
                && point == DeliverySeamPoint::AfterLockedValidation
            {
                drop(op.lock().unwrap().take());
            }
        })));
        ep.set_client_write_block(WriteBlock::Open);
        assert!((0..80).any(|_| {
            let _ = ep.turn_clock(clock);
            slot.lock().unwrap().is_none()
        }));
        let _ = ep.turn_clock(clock);
        ep.set_delivery_seam(None);
        let (open, frames) = ui.drain();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["kind"], json!("focus"));
        assert_eq!(ui.buf.len(), 0);
        assert!(open, "ready stream lost at full focus lead boundary");
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (1, 1));
    }

    #[test]
    fn proof_delivery_ack_and_focus_end_to_end_native_retention_eof_timeout_and_release() {
        let (root, sock_dir) = (
            scratch("prf-native-ret").unwrap(),
            socket_dir("prf-native-ret").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file1) = write_two_seat_fixture(&routes, &root.join("transcripts"), 1_024);
        let hist = Arc::new(Mutex::new(NativeHistory::new(Arc::clone(&routes))));
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            shared_box(&hist),
        )
        .unwrap();
        let mut clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui1 = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui1, ("surface", SEAT1), &creds);
        drop(register_and_ack(&mut ep, &clock, &mut ui1, "r-1", None));
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (1, 1));

        ep.set_client_write_block(WriteBlock::BlockAlways);
        let op1 = stage_native_focus(&mut ep, &clock, &hist, &creds);
        drop(op1);
        let _ = ep.turn_clock(&clock);
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (1, 1));
        ep.set_client_write_block(WriteBlock::Open);
        assert_live_upsert_after_abort(&mut ep, &clock, &mut ui1, (&file1, &cwd, "u-a", "after-a"));

        abort_after_complete_focus_lead(&mut ep, &clock, &hist, &creds, &mut ui1);
        assert_live_upsert_after_abort(&mut ep, &clock, &mut ui1, (&file1, &cwd, "u-b", "after-b"));

        ep.set_client_write_block(WriteBlock::BlockAlways);
        let op2 = stage_native_focus(&mut ep, &clock, &hist, &creds);
        let slot = Arc::new(Mutex::new(Some(op2)));
        let _events = arm_24_byte_partial_write_seam(&mut ep, &slot);
        ep.set_client_write_cap(Some(24));
        ep.set_client_write_block(WriteBlock::Open);
        assert!((0..80).any(|_| {
            let _ = ep.turn_clock(&clock);
            !ui1.pull()
        }));
        ep.set_delivery_seam(None);
        assert!(slot.lock().unwrap().is_none());
        assert_eq!(ui1.buf.len(), 24);
        assert!(!ui1.buf.contains(&b'\n'));
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (1, 0));
        drop(ui1);

        verify_timeout_and_client_release_retention(
            &mut ep,
            &mut clock,
            &hist,
            (&file1, &cwd, &creds),
        );
    }
}
