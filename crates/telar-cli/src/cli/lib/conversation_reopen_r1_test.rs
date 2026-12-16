#[cfg(test)]
mod tests {
    use super::super::attach_transcript::Transcript;
    use super::super::conversation_allocation_test as allocation_counter;
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_endpoint::{ConversationEndpoint, Page, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_compact::{
        AnchorPrefix, CompactHistoryItem, CompactItemId, CompactRole,
    };
    use super::super::conversation_history_index::HistoryMetrics;
    use super::super::conversation_history_test::tests::{
        ClientSock, SharedHistory, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_item_encoder::{ItemEncodeStep, ItemFrameEncoder};
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_source_view::{
        JsonTokenCursor, SOURCE_PAGE_BYTES, SourceCache, SourceErr, SourceView,
    };
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const WARMUP: &str = "s-warmup";
    const CHAT: &str = "acme/surface/chat/1";

    type RegisterResult = (Vec<Value>, Option<Value>, Option<Value>);

    struct EndpointFixture {
        _root: Scratch,
        _sock: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        hist: Arc<Mutex<NativeHistory>>,
        creds: PathBuf,
        cwd: String,
        f1: PathBuf,
    }

    fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn assistant_row(
        cwd: &str,
        sess: &str,
        uuid: Option<&str>,
        msg_id: Option<&str>,
        content: &str,
    ) -> String {
        let mut msg = json!({
            "role": "assistant",
            "model": "claude-opus-4-5",
            "content": content,
        });
        if let (Some(id), Some(obj)) = (msg_id, msg.as_object_mut()) {
            obj.insert(String::from("id"), json!(id));
        }
        let mut root = json!({
            "type": "assistant",
            "sessionId": sess,
            "cwd": cwd,
            "timestamp": "2026-12-14T10:00:00.000Z",
            "message": msg,
        });
        if let (Some(u), Some(obj)) = (uuid, root.as_object_mut()) {
            obj.insert(String::from("uuid"), json!(u));
        }
        format!("{root}\n")
    }

    fn open_fixture(label: &str, initial: &str) -> EndpointFixture {
        let (root, sock) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let f1 = dir.join("s1.jsonl");
        let fw = dir.join("warm.jsonl");
        fs::write(&f1, initial.replace("__CWD__", &cwd)).unwrap();
        fs::write(&fw, format!("{}\n", user_line("sw", &cwd, "u-w", "warm"))).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &f1.display().to_string()),
        );
        set_test_route(
            &routes,
            WARMUP,
            "gen-w",
            "sw",
            (&cwd, &cwd, &fw.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let shared = Box::new(SharedHistory {
            inner: Arc::clone(&hist),
            hold_gen: None,
            held: Arc::new(Mutex::new(Vec::new())),
        });
        let auth = auth_seats(&[(SEAT1, "gen-1"), (WARMUP, "gen-w")]);
        let mut ep = ConversationEndpoint::open(&sock, &creds, auth, shared).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        warmup(&mut ep, &clock, &creds);
        EndpointFixture {
            _root: root,
            _sock: sock,
            ep,
            clock,
            hist,
            creds,
            cwd,
            f1,
        }
    }

    fn warmup(ep: &mut ConversationEndpoint, clock: &ManualClock, creds: &Path) {
        let mut warm = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut warm, ("surface", WARMUP), creds);
        warm.send(&warm.frame("register", &json!({ "requestId": "r-w" })));
        for _ in 0..64 {
            let _ = ep.turn_clock(clock);
            if warm
                .drain()
                .1
                .iter()
                .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                break;
            }
        }
        drop(warm);
        let _ = ep.turn_clock(clock);
    }

    enum FrameHit {
        Pending,
        Done(Value),
        Error(Value),
    }

    fn poll_register_step(ui: &mut ClientSock, items: &mut Vec<Value>) -> FrameHit {
        for f in ui.drain().1 {
            if f["kind"] == json!("error") {
                return FrameHit::Error(f);
            }
            if f["kind"] != json!("snapshot") {
                continue;
            }
            items.extend(f["items"].as_array().unwrap().iter().cloned());
            if f["complete"] == json!(true) {
                return FrameHit::Done(f["cursor"].clone());
            }
        }
        FrameHit::Pending
    }

    fn drive_register(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        req: &str,
        from: Option<&Value>,
    ) -> RegisterResult {
        let mut body = json!({ "requestId": req });
        if let Some(c) = from {
            body["cursor"] = c.clone();
        }
        ui.send(&ui.frame("register", &body));
        let mut items = Vec::new();
        for _ in 0..2_000 {
            let _ = fx.ep.turn_clock(&fx.clock);
            match poll_register_step(ui, &mut items) {
                FrameHit::Pending => {}
                FrameHit::Done(cur) => return (items, Some(cur), None),
                FrameHit::Error(err) => return (items, None, Some(err)),
            }
        }
        panic!("register did not settle");
    }

    fn poll_upserts_step(ui: &mut ClientSock, out: &mut Vec<Value>) -> Option<Value> {
        for f in ui.drain().1 {
            if f["kind"] == json!("error") {
                return Some(f);
            }
            if f["kind"] == json!("upsert") {
                out.push(f["item"].clone());
            }
        }
        None
    }

    fn drive_upserts(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        want: usize,
    ) -> (Vec<Value>, Option<Value>) {
        let mut out = Vec::new();
        for _ in 0..2_000 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(err) = poll_upserts_step(ui, &mut out) {
                return (out, Some(err));
            }
            if out.len() >= want {
                return (out, None);
            }
        }
        (out, None)
    }

    fn seat1_binding() -> Binding {
        Binding {
            instance: "acme".into(),
            surface: CHAT.into(),
            seat: SEAT1.into(),
            generation: "gen-1".into(),
        }
    }

    fn padded_cold_alias_row(cwd: &str, slot: usize, body: &str) -> String {
        let head = format!(
            "{{\"type\":\"assistant\",\"sessionId\":\"s1\",\"cwd\":{},\"uuid\":\"u{slot:03}\",\"timestamp\":\"2026-12-14T10:00:00.000Z\",\"padding\":\"",
            serde_json::to_string(cwd).unwrap()
        );
        let tail = format!(
            "\",\"message\":{{\"role\":\"assistant\",\"id\":\"m{slot:03}\",\"model\":\"claude-opus-4-5\",\"content\":{}}}}}\n",
            serde_json::to_string(body).unwrap()
        );
        let pad = SOURCE_PAGE_BYTES
            .checked_sub(head.len().saturating_add(tail.len()))
            .unwrap();
        let complete = format!("{head}{}{tail}", "x".repeat(pad));
        assert_eq!(complete.len(), SOURCE_PAGE_BYTES);
        complete
    }

    fn build_cold_prefix(cwd: &str, count: usize) -> String {
        let mut rows = String::new();
        for n in 0..count {
            let slot = u8::try_from(n).unwrap().reverse_bits();
            rows.push_str(&padded_cold_alias_row(
                cwd,
                usize::from(slot),
                &format!("body-{n:03}"),
            ));
        }
        rows
    }

    fn mid_cold_row(cwd: &str, uuid: &str, msg_id: &str, pad_ch: &str, text: &str) -> String {
        format!(
            "{{\"type\":\"assistant\",\"sessionId\":\"s1\",\"cwd\":{},\"uuid\":\"{uuid}\",\"timestamp\":\"2026-12-14T10:00:00.000Z\",\"padding\":\"{}\",\"message\":{{\"role\":\"assistant\",\"id\":\"{msg_id}\",\"model\":\"claude-opus-4-5\",\"content\":\"{text}\"}}}}\n",
            serde_json::to_string(cwd).unwrap(),
            pad_ch.repeat(9_000)
        )
    }

    fn collect_snapshot_native(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        req: &str,
        from: Option<&Value>,
    ) -> (Vec<Value>, Value) {
        let mut cur = None;
        let mut items = Vec::new();
        for _ in 0..4_096 {
            let mut tb = TurnBudget::fresh();
            let step = match &cur {
                None => hist.page(b, owner, (req, from), &mut tb),
                Some(c) => hist.next(b, owner, c, &mut tb),
            };
            let Paged::Ready(p) = step else {
                continue;
            };
            items.extend(p.decoded_items());
            if p.complete {
                return (items, p.cursor);
            }
            cur = Some(p.cursor);
        }
        panic!("native snapshot did not finish");
    }

    fn finish_native_pages(
        hist: &mut NativeHistory,
        b: &Binding,
        owner: StreamOwner,
        first: Page,
    ) -> (Vec<Value>, Value) {
        let mut items = first.decoded_items();
        let mut cur = first.cursor;
        let mut done = first.complete;
        while !done {
            let mut tb = TurnBudget::fresh();
            if let Paged::Ready(p) = hist.next(b, owner, &cur, &mut tb) {
                items.extend(p.decoded_items());
                cur = p.cursor;
                done = p.complete;
            }
        }
        (items, cur)
    }

    fn step_until_live_index_mutated(
        hist: &mut NativeHistory,
        b: &Binding,
        base_end: u64,
        base_seen: usize,
        base_med: usize,
    ) -> bool {
        let st = hist.stream_state_for_test(b).unwrap();
        if st.seen_len > base_seen || st.alias_med_len > base_med {
            return true;
        }
        for _ in 0..256 {
            let mut tb = TurnBudget::with_caps(4_096, 262_144, 262_144);
            drop(hist.changes(b, StreamOwner(1), &mut tb).unwrap());
            let st2 = hist.stream_state_for_test(b).unwrap();
            assert_eq!(st2.committed_end, base_end, "committed without yielding");
            if st2.seen_len > base_seen || st2.alias_med_len > base_med {
                return true;
            }
        }
        false
    }

    fn interrupt_live_cold_merge(
        hist: &mut NativeHistory,
        b: &Binding,
        path: &Path,
        cwd: &str,
        base_end: u64,
    ) -> Vec<Value> {
        let (mut saw_stage, mut interrupted, mut out) = (false, false, Vec::new());
        for _ in 0..512 {
            let cap = if saw_stage { 4_096 } else { 40_000 };
            let mut tb = TurnBudget::with_caps(cap, 262_144, 12_288);
            for (_, item) in hist.changes(b, StreamOwner(1), &mut tb).unwrap() {
                out.push(item.to_value_for_test());
            }
            saw_stage |= !hist.active_stage_ids_for_test().is_empty();
            let st = hist.stream_state_for_test(b).unwrap();
            let ready = saw_stage
                && st.committed_end == base_end
                && hist.active_stage_ids_for_test().is_empty();
            if ready {
                assert!(step_until_live_index_mutated(hist, b, base_end, 42, 126));
                append_str(
                    path,
                    &assistant_row(cwd, "s1", Some("u-after"), None, "after-append"),
                );
                hist.inject_dirty_for_test(b);
                interrupted = true;
                break;
            }
        }
        assert!(interrupted, "expected live cold merge yield");
        out
    }

    #[test]
    fn reopen_r1_f0_interrupted_cold_merge_does_not_leak_uncommitted_seen_keys() {
        let root = scratch("reopen-f0-cold-merge").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let path = dir.join("s1.jsonl");
        fs::write(&path, build_cold_prefix(&cwd, 42)).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &path.display().to_string()),
        );
        let b = seat1_binding();
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let (initial, _) = collect_snapshot_native(&mut hist, &b, StreamOwner(1), "r-open", None);
        assert_eq!(initial.len(), 42);
        let base_end = hist.stream_state_for_test(&b).unwrap().committed_end;

        append_str(
            &path,
            &mid_cold_row(&cwd, "u900", "m900", "x", "mid-uncommitted"),
        );
        hist.inject_dirty_for_test(&b);
        let mut seen_upserts = interrupt_live_cold_merge(&mut hist, &b, &path, &cwd, base_end);
        for _ in 0..2_048 {
            for (_, item) in hist
                .changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                .unwrap()
            {
                seen_upserts.push(item.to_value_for_test());
            }
            if seen_upserts.len() >= 2 {
                break;
            }
        }
        let texts: Vec<&str> = seen_upserts
            .iter()
            .map(|v| v["text"].as_str().unwrap())
            .collect();
        assert_eq!(texts, vec!["mid-uncommitted", "after-append"]);
    }

    fn maybe_rewrite_open_suffix(
        hist: &NativeHistory,
        b: &Binding,
        open_path: &Path,
        (base, replacement, base_end): (&str, &str, u64),
        interrupted: &mut bool,
    ) {
        let st = hist.stream_state_for_test(b).unwrap();
        if !*interrupted && st.alias_med_len > 126 && st.committed_end == base_end {
            fs::write(open_path, format!("{base}{replacement}")).unwrap();
            hist.inject_dirty_for_test(b);
            *interrupted = true;
        }
    }

    fn drive_open_with_suffix_rewrite(
        hist: &mut NativeHistory,
        b: &Binding,
        open_path: &Path,
        base: &str,
        replacement: &str,
    ) -> (Vec<Value>, Value) {
        let base_end = u64::try_from(base.len()).unwrap();
        let (mut interrupted, mut open_page) = (false, None);
        for _ in 0..512 {
            let mut tb = TurnBudget::with_caps(4_096, 262_144, 12_288);
            match hist.page(b, StreamOwner(1), ("r-open", None), &mut tb) {
                Paged::Ready(p) => {
                    open_page = Some(p);
                    break;
                }
                Paged::Pending => maybe_rewrite_open_suffix(
                    hist,
                    b,
                    open_path,
                    (base, replacement, base_end),
                    &mut interrupted,
                ),
                Paged::Unavailable => panic!("open failed after suffix rewrite"),
            }
        }
        assert!(interrupted, "open cold merge did not yield mid-commit");
        match open_page {
            Some(first) => finish_native_pages(hist, b, StreamOwner(1), first),
            None => collect_snapshot_native(hist, b, StreamOwner(1), "r-open", None),
        }
    }

    fn maybe_rewrite_resume_suffix(
        hist: &NativeHistory,
        b: &Binding,
        open_path: &Path,
        (committed_prefix, replacement): (&str, &str),
        interrupted: &mut bool,
    ) {
        let st = hist.stream_state_for_test(b).unwrap();
        if !*interrupted && st.alias_med_len > 129 {
            fs::write(open_path, format!("{committed_prefix}{replacement}")).unwrap();
            hist.inject_dirty_for_test(b);
            *interrupted = true;
        }
    }

    fn drive_resume_with_suffix_rewrite(
        hist: &mut NativeHistory,
        b: &Binding,
        open_path: &Path,
        cur: &Value,
        (committed_prefix, replacement): (&str, &str),
    ) -> (bool, Vec<Value>, Value) {
        let (mut interrupted, mut first_res) = (false, None);
        for _ in 0..1_024 {
            let mut tb = TurnBudget::with_caps(4_096, 262_144, 12_288);
            match hist.page(b, StreamOwner(2), ("r-res", Some(cur)), &mut tb) {
                Paged::Ready(p) => {
                    first_res = Some(p);
                    break;
                }
                Paged::Pending => maybe_rewrite_resume_suffix(
                    hist,
                    b,
                    open_path,
                    (committed_prefix, replacement),
                    &mut interrupted,
                ),
                Paged::Unavailable => panic!("resume failed after suffix rewrite"),
            }
        }
        let p0 = first_res.expect("resume page ready");
        assert_eq!(p0.cursor["epoch"], cur["epoch"]);
        let (items, cur2) = finish_native_pages(hist, b, StreamOwner(2), p0);
        (interrupted, items, cur2)
    }

    #[test]
    fn reopen_r1_f0_open_live_suffix_rewrite_and_reconnect_dirty_index_recovery() {
        let root = scratch("reopen-f0-matrix").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let open_path = dir.join("open.jsonl");
        let base = build_cold_prefix(&cwd, 42);
        let mid_a = mid_cold_row(&cwd, "u900", "m900", "x", "mid-a");
        let mid_b = mid_cold_row(&cwd, "u900", "m900", "y", "mid-b");
        fs::write(&open_path, format!("{base}{mid_a}")).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &open_path.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(Arc::clone(&routes));
        let b = seat1_binding();
        let (open_items, cur) =
            drive_open_with_suffix_rewrite(&mut hist, &b, &open_path, &base, &mid_b);
        assert_eq!(
            (open_items.len(), &open_items[42]["text"]),
            (43, &json!("mid-b"))
        );

        hist.release(&b, StreamOwner(1));
        let committed = fs::read_to_string(&open_path).unwrap();
        let extra_a = mid_cold_row(&cwd, "u901", "m901", "z", "res-a");
        let extra_b = mid_cold_row(&cwd, "u901", "m901", "w", "res-b");
        fs::write(&open_path, format!("{committed}{extra_a}")).unwrap();
        let (interrupted, res_items, cur2) = drive_resume_with_suffix_rewrite(
            &mut hist,
            &b,
            &open_path,
            &cur,
            (&committed, &extra_b),
        );
        let want = if interrupted { "res-b" } else { "res-a" };
        assert_eq!(
            (res_items.len(), &res_items[0]["text"], &cur2["offset"]),
            (1, &json!(want), &json!(44))
        );
    }

    fn check_alias_reconnect(fx: &mut EndpointFixture, label: &str, cur0: &Value, want_id: &Value) {
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        let (rec_items, rec_cur, rec_err) = drive_register(fx, &mut ui2, "r-rec", Some(cur0));
        assert!(rec_err.is_none(), "{label}: reconnect error {rec_err:?}");
        assert!(rec_cur.is_some());
        assert_eq!(
            (rec_items.len(), &rec_items[0]["id"], &rec_items[0]["text"]),
            (1, want_id, &json!("hello-v2"))
        );
    }

    fn verify_short_alias_roundtrip(label: &str, uuid: &str, msg_id: &str) {
        let mut fx = open_fixture(label, "");
        fs::write(
            &fx.f1,
            assistant_row(&fx.cwd, "s1", Some(uuid), Some(msg_id), ""),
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
        let (items, cur0, err) = drive_register(&mut fx, &mut ui, "r-0", None);
        assert!(err.is_none(), "{label}: open error {err:?}");
        assert_eq!(items.len(), 0);
        let cur0 = cur0.unwrap();
        ui.send(&ui.frame("ack", &json!({ "requestId": "r-0", "cursor": cur0 })));
        let _ = fx.ep.turn_clock(&fx.clock);
        let want_id = json!(format!("assistant:m:{msg_id}:0"));
        for text in ["hello", "hello-v2"] {
            append_str(
                &fx.f1,
                &assistant_row(&fx.cwd, "s1", Some(uuid), None, text),
            );
            fx.hist
                .lock()
                .unwrap()
                .inject_dirty_for_test(&seat1_binding());
            let (ups, e) = drive_upserts(&mut fx, &mut ui, 1);
            assert!(e.is_none(), "{label}: live error {e:?}");
            assert_eq!(
                (ups.len(), &ups[0]["id"], &ups[0]["text"]),
                (1, &want_id, &json!(text))
            );
        }
        drop(ui);
        let _ = fx.ep.turn_clock(&fx.clock);
        check_alias_reconnect(&mut fx, label, &cur0, &want_id);
    }

    #[test]
    fn reopen_r1_f1_short_inline_alias_retains_anchor_across_revision_and_reconnect() {
        verify_short_alias_roundtrip("tiny-below", "a", "b");
        verify_short_alias_roundtrip("above-tiny", "uuid-above-1", "msg-above-1");
    }

    fn poll_kind_opt_out(ui: &mut ClientSock, want_kind: &str) -> Option<Value> {
        let mut hit = None;
        allocation_counter::opt_out(|| {
            hit = ui.drain().1.into_iter().find(|f| {
                f["kind"] == json!(want_kind)
                    && (want_kind != "snapshot" || f["complete"] == json!(true))
            });
        });
        hit
    }

    fn write_more_opt_out(ui: &mut ClientSock, wire: &str, sent: &mut usize) {
        allocation_counter::opt_out(|| {
            if *sent < wire.len() {
                ui.send_raw_nonblocking(&wire.as_bytes()[*sent..], sent);
            }
        });
    }

    fn drive_ingress_loop(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        wire: &str,
        want_kind: &str,
    ) -> Option<Value> {
        let mut sent = 0_usize;
        for _ in 0..1_000 {
            write_more_opt_out(ui, wire, &mut sent);
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(hit) = poll_kind_opt_out(ui, want_kind) {
                return Some(hit);
            }
        }
        None
    }

    fn send_and_poll_ingress(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        wire: &str,
        want_kind: &str,
    ) -> (Value, allocation_counter::Report) {
        let mut found: Option<Value> = None;
        let info = allocation_counter::measure_storage(|| {
            found = drive_ingress_loop(fx, ui, wire, want_kind);
        });
        (found.expect("expected reply frame"), info)
    }

    #[test]
    fn reopen_r1_f2_legal_400k_register_and_oversized_correlation_bounded_from_ingress() {
        let mut fx = open_fixture("reopen-f2-400k", "");
        let row = assistant_row(&fx.cwd, "s1", Some("u-1"), Some("m-1"), "hello");
        fs::write(&fx.f1, &row).unwrap();
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let req_400k = "r".repeat(400_000);
        let wire_400k = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": req_400k }))
        );
        let (snap, info) = send_and_poll_ingress(&mut fx, &mut ui, &wire_400k, "snapshot");
        assert_eq!(snap["requestId"], json!(req_400k));
        assert_eq!(snap["items"][0]["text"], json!("hello"));
        assert!(info.bytes_max <= 1_400_000, "400k peak {}", info.bytes_max);

        let mut fx2 = open_fixture("reopen-f2-600k", "");
        fs::write(&fx2.f1, &row).unwrap();
        let mut ui2 = ClientSock::connect(fx2.ep.socket());
        handshake(
            &mut fx2.ep,
            &fx2.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx2.creds,
        );
        let before_calls = fx2.hist.lock().unwrap().proj_stats().0;
        let req_600k = "q".repeat(600_000);
        let wire_600k = format!(
            "{}\n",
            ui2.frame("register", &json!({ "requestId": req_600k }))
        );
        let (err, info2) = send_and_poll_ingress(&mut fx2, &mut ui2, &wire_600k, "error");
        assert_eq!(err["code"], json!("CAPABILITY_UNAVAILABLE"));
        assert_eq!(fx2.hist.lock().unwrap().proj_stats().0, before_calls);
        assert!(
            info2.bytes_max <= 1_400_000,
            "600k peak {}",
            info2.bytes_max
        );
    }

    fn encode_range_multi_turn(at: &Transcript, raw_start: u32, raw_len: u32) -> String {
        let stamp = at.stamp().unwrap();
        let mut cache = SourceCache::new(10);
        let mut metrics = HistoryMetrics::default();
        let meta = CompactHistoryItem {
            id: CompactItemId::Pooled {
                role: CompactRole::Assistant,
                prefix: AnchorPrefix::Uuid,
                anchor: Arc::from("u-esc"),
                slot: 0,
            },
            order: 0,
            revision: 0,
            role: CompactRole::Assistant,
            text: String::new(),
        };
        let mut enc =
            ItemFrameEncoder::new_from_range(&meta, (raw_start, raw_len), 1_048_576, None);
        for _ in 0..32 {
            let mut budget = TurnBudget::fresh();
            let mut view = SourceView::file(at, stamp, &mut cache, &mut budget, &mut metrics);
            match enc.step_from_source(&mut view) {
                ItemEncodeStep::Pending => {}
                ItemEncodeStep::Done(frame) => {
                    let v: Value = serde_json::from_str(&frame.to_string_for_test()).unwrap();
                    return v["text"].as_str().unwrap().to_owned();
                }
                ItemEncodeStep::SoftLimit
                | ItemEncodeStep::Overflow
                | ItemEncodeStep::StampChanged(_) => {
                    panic!("range encode failed unexpectedly");
                }
            }
        }
        panic!("range encode did not complete");
    }

    fn page_aligned_unicode_prefix(pages: usize, trim_end: usize) -> Vec<u8> {
        let mut raw =
            Vec::with_capacity(pages.saturating_mul(SOURCE_PAGE_BYTES).saturating_add(64));
        raw.push(b'"');
        for p in 0..pages {
            let next_p = p.saturating_add(1);
            let page_end = next_p.saturating_mul(SOURCE_PAGE_BYTES);
            let limit = if next_p == pages {
                page_end.saturating_sub(trim_end)
            } else {
                page_end
            };
            while raw.len().saturating_add(6) <= limit {
                raw.extend_from_slice(br"\u0041");
            }
            while raw.len() < limit {
                raw.push(b'A');
            }
        }
        raw
    }

    fn step_cursor_turn(
        cur: &mut JsonTokenCursor,
        view: &mut SourceView<'_>,
        decoded: &mut Vec<u8>,
    ) {
        loop {
            match cur.read_plain_ascii(view, 32_768) {
                Ok(s) if !s.is_empty() => {
                    decoded.extend_from_slice(s);
                    continue;
                }
                Ok(_) => {}
                Err(SourceErr::Budget) => break,
                Err(e) => panic!("plain err {e:?}"),
            }
            match cur.next_byte(view) {
                Ok(Some(b)) => decoded.push(b),
                Ok(None) | Err(SourceErr::Budget) => break,
                Err(e) => panic!("next err {e:?}"),
            }
        }
    }

    fn decode_cursor_multi_turn(at: &Transcript, raw: &[u8]) -> String {
        let mut cur = JsonTokenCursor::open(
            &mut SourceView::slice(
                raw,
                &mut TurnBudget::fresh(),
                &mut HistoryMetrics::default(),
            ),
            0,
        )
        .unwrap();
        let stamp = at.stamp().unwrap();
        let (mut cache, mut metrics, mut decoded) =
            (SourceCache::new(10), HistoryMetrics::default(), Vec::new());
        for _ in 0..8 {
            let mut budget = TurnBudget::fresh();
            let mut view = SourceView::file(at, stamp, &mut cache, &mut budget, &mut metrics);
            step_cursor_turn(&mut cur, &mut view, &mut decoded);
        }
        String::from_utf8(decoded).unwrap()
    }

    #[test]
    fn reopen_r1_f4_read_exhaustion_inside_json_escape_and_surrogate_pair() {
        let root = scratch("reopen-f4-escape").unwrap();
        let file = root.join("esc.jsonl");
        let mut raw = page_aligned_unicode_prefix(8, 1);
        assert_eq!(
            raw.len(),
            SOURCE_PAGE_BYTES.saturating_mul(8).saturating_sub(1)
        );
        raw.extend_from_slice(br"\nTAIL");
        raw.push(b'"');
        let expected: String = serde_json::from_slice(&raw).unwrap();
        fs::write(&file, &raw).unwrap();
        let at = Transcript::locate(root.to_str().unwrap(), file.to_str().unwrap()).unwrap();
        assert_eq!(decode_cursor_multi_turn(&at, &raw), expected);
        assert_eq!(
            encode_range_multi_turn(&at, 0, u32::try_from(raw.len()).unwrap()),
            expected
        );

        for split in 1..=11_usize {
            let mut sraw = page_aligned_unicode_prefix(8, split);
            assert_eq!(
                sraw.len(),
                SOURCE_PAGE_BYTES.saturating_mul(8).saturating_sub(split)
            );
            sraw.extend_from_slice(br"\uD83D\uDE00END");
            sraw.push(b'"');
            let exp: String = serde_json::from_slice(&sraw).unwrap();
            let sfile = root.join(format!("surr-{split}.jsonl"));
            fs::write(&sfile, &sraw).unwrap();
            let sat = Transcript::locate(root.to_str().unwrap(), sfile.to_str().unwrap()).unwrap();
            let sgot = encode_range_multi_turn(&sat, 0, u32::try_from(sraw.len()).unwrap());
            assert_eq!(sgot, exp, "surrogate pair corrupted at split {split}");
        }
    }

    #[test]
    fn reopen_r1_f6_reclassification_at_equal_working_updates_peak_attribution() {
        let report = allocation_counter::measure_storage(|| {
            let buf = vec![7_u8; 64_000];
            allocation_counter::identify_payload_slice(&buf);
            assert_eq!(buf.len(), 64_000);
        });
        assert_eq!(report.peak.total.working, report.peak.total.working_sum());
        assert_eq!(
            report.peak.working.working,
            report.peak.working.working_sum()
        );
        assert!(
            report.peak.total.unique_payload >= 64_000
                && report.peak.working.unique_payload >= 64_000,
            "reclassification at equal working size left peak breakdown stale: {:?}",
            report.peak
        );
    }

    fn blocks_row(
        cwd: &str,
        sess: &str,
        uuid: &str,
        msg_id: Option<&str>,
        texts: &[String],
    ) -> String {
        let blocks: Vec<Value> = texts
            .iter()
            .map(|t| json!({ "type": "text", "text": t }))
            .collect();
        let mut msg = json!({ "role": "assistant", "model": "claude-opus-4-5", "content": blocks });
        if let Some(id) = msg_id {
            msg["id"] = json!(id);
        }
        format!(
            "{}\n",
            json!({ "type": "assistant", "sessionId": sess, "cwd": cwd, "uuid": uuid, "timestamp": "2026-12-14T10:00:00.000Z", "message": msg })
        )
    }

    fn wait_seed_cursor(fx: &mut EndpointFixture, ui: &mut ClientSock) -> Value {
        for _ in 0..800 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(f) = poll_kind_opt_out(ui, "snapshot") {
                return f["cursor"].clone();
            }
        }
        panic!("seed snapshot did not complete");
    }

    fn saw_live_upsert_opt_out(ui: &mut ClientSock, want_text: &str) -> bool {
        let mut saw = false;
        allocation_counter::opt_out(|| {
            saw = ui
                .drain()
                .1
                .iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!(want_text));
        });
        saw
    }

    fn wait_live_and_peak(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        want_text: &str,
    ) -> allocation_counter::Snapshot {
        let mut peak = allocation_counter::Snapshot::default();
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let snap = allocation_counter::current_snapshot();
            if snap.shared_index > peak.shared_index {
                peak = snap;
            }
            if saw_live_upsert_opt_out(ui, want_text) {
                return peak;
            }
        }
        panic!("live upsert did not arrive");
    }

    fn run_seed_and_live_timeline(
        fx: &mut EndpointFixture,
        mut ui: ClientSock,
        live_row: &str,
    ) -> (
        allocation_counter::Snapshot,
        allocation_counter::Snapshot,
        allocation_counter::Report,
    ) {
        let mut live_snap = allocation_counter::Snapshot::default();
        let mut after_drop = allocation_counter::Snapshot::default();
        let info = allocation_counter::measure_storage(|| {
            allocation_counter::opt_out(|| {
                ui.send(&ui.frame("register", &json!({ "requestId": "r-seed" })));
            });
            let cur = wait_seed_cursor(fx, &mut ui);
            allocation_counter::opt_out(|| {
                ui.send(&ui.frame("ack", &json!({ "requestId": "r-seed", "cursor": cur })));
            });
            let _ = fx.ep.turn_clock(&fx.clock);
            allocation_counter::opt_out(|| {
                append_str(&fx.f1, live_row);
                fx.hist
                    .lock()
                    .unwrap()
                    .inject_dirty_for_test(&seat1_binding());
            });
            live_snap = wait_live_and_peak(fx, &mut ui, "live-body");
            allocation_counter::opt_out(|| drop(ui));
            for _ in 0..16 {
                let _ = fx.ep.turn_clock(&fx.clock);
            }
            after_drop = allocation_counter::current_snapshot();
        });
        (live_snap, after_drop, info)
    }

    #[test]
    fn reopen_r1_f6_live_phase_counts_retained_seed_index_pages_and_drops_on_release() {
        let mut fx = open_fixture("reopen-f6-seed-pages", "");
        let texts: Vec<String> = (0..500_usize).map(|i| format!("seed-{i:03}")).collect();
        fs::write(
            &fx.f1,
            blocks_row(&fx.cwd, "s1", "u-seed-500", Some("m-seed-500"), &texts),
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
        let live_row = blocks_row(
            &fx.cwd,
            "s1",
            "u-live-1",
            Some("m-live-1"),
            &[String::from("live-body")],
        );
        let (live_snap, after_drop, info) = run_seed_and_live_timeline(&mut fx, ui, &live_row);
        assert!(
            live_snap.shared_index >= 20_000,
            "live shared_index too small: {live_snap:?}"
        );
        assert!(info.peak.index.shared_index >= live_snap.shared_index);
        assert!(after_drop.shared_index < live_snap.shared_index);
        assert_eq!(info.peak.total.working, info.peak.total.working_sum());
        assert!(info.peak.total.total() <= 1_400_000);
    }
}
