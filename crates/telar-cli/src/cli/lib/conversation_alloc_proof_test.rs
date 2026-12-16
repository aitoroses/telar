#[cfg(test)]
#[path = "conversation_alloc_proof_rows.rs"]
mod rows;
#[cfg(test)]
mod tests {
    use super::super::conversation_allocation_test as allocation_counter;
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TURN_ENCODE_CAP, TURN_HASH_CAP, observe};
    use super::super::conversation_delivery::Peer;
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_stage::{
        DoneHeaderCheck, ReduceLimits, parse_done_header, parse_done_header_mut,
    };
    use super::super::conversation_history_test::tests::{
        ClientSock, SharedHistory, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_inbound_frame::RequestId;
    use super::super::conversation_live_ledger::live_ledger::{self, CopyMode};
    use core::slice;
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{self, Write};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    use super::rows::{
        WARMUP_SEAT, anchor_3k, append_str, blocks_row, five_repeated_live_rows,
        large_first_500_row, open_inline_repeated_rows, run_warmup_seat, small_first_500_row,
        uniform_500_row,
    };
    const ALLOC_CEILING: usize = 1_400_000;
    const INDEX_CONTROL_CEILING: usize = 100_000;
    const JS_STAGE_CEILING: usize = 1_048_576;

    #[derive(Debug)]
    struct AllocReport {
        runtime_init_bytes: usize,
        payload_bytes: usize,
        shared_anchor_bytes: usize,
        alloc_peak_bytes: usize,
        peak: allocation_counter::Peak,
        js_stage_peak: usize,
        turn_encode_max: usize,
        turn_hash_max: usize,
        sibling_delivered: bool,
    }

    struct AllocEndpoint {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        hist: Arc<Mutex<NativeHistory>>,
        creds: PathBuf,
        cwd: String,
        f1: PathBuf,
        runtime_init_bytes: usize,
    }

    #[derive(Default)]
    struct DriveAcc {
        items: Vec<Value>,
        cursor: Option<Value>,
        sib_done: bool,
        turn_encode_max: usize,
        turn_hash_max: usize,
    }

    fn setup_seat_files(dir: &Path, s1_body: &str) -> (String, PathBuf, PathBuf, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2, fw) = (
            dir.join("s1.jsonl"),
            dir.join("s2.jsonl"),
            dir.join("warm.jsonl"),
        );
        fs::write(&f1, s1_body.replace("__CWD__", &cwd)).unwrap();
        fs::write(
            &f2,
            format!("{}\n", user_line("s2", &cwd, "u-s2", "sib-ok")),
        )
        .unwrap();
        fs::write(&fw, format!("{}\n", user_line("sw", &cwd, "u-w", "warm"))).unwrap();
        (cwd, f1, f2, fw)
    }

    fn open_warm_endpoint(label: &str, s1_body: &str) -> AllocEndpoint {
        assert!(!live_ledger::is_active());
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, f1, f2, fw) = setup_seat_files(&root.join("tr"), s1_body);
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
        set_test_route(
            &routes,
            WARMUP_SEAT,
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
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2"), (WARMUP_SEAT, "gen-w")]);
        let mut ep = ConversationEndpoint::open(&sock_dir, &creds, auth, shared).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let runtime_init_bytes = run_warmup_seat(&mut ep, &clock, &creds);
        AllocEndpoint {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock,
            hist,
            creds,
            cwd,
            f1,
            runtime_init_bytes,
        }
    }

    fn drain_client_step(ui: &mut ClientSock, acc: &mut DriveAcc) {
        for f in ui.drain().1 {
            assert_ne!(f["kind"], json!("error"), "unexpected endpoint error {f}");
            if f["kind"] != json!("snapshot") {
                continue;
            }
            acc.items
                .extend(f["items"].as_array().unwrap().iter().cloned());
            if f["complete"] == json!(true) {
                acc.cursor = Some(f["cursor"].clone());
            }
        }
    }

    fn check_turn_bounds(turn_encode_max: &mut usize, turn_hash_max: &mut usize) {
        for (_, rec) in observe::snapshot() {
            let enc = rec.total_encode();
            let hash = rec.total_hash();
            assert!(enc <= TURN_ENCODE_CAP, "encode {enc} > {TURN_ENCODE_CAP}");
            assert!(hash <= TURN_HASH_CAP, "hash {hash} > {TURN_HASH_CAP}");
            *turn_encode_max = (*turn_encode_max).max(enc);
            *turn_hash_max = (*turn_hash_max).max(hash);
        }
    }

    fn send_register_opt_out(
        ui1: &mut ClientSock,
        ui2: Option<&mut ClientSock>,
        req_from: (&str, Option<&Value>),
    ) {
        allocation_counter::opt_out(|| {
            let mut body = json!({ "requestId": req_from.0 });
            if let Some(cur) = req_from.1 {
                body["cursor"] = cur.clone();
            }
            ui1.send(&ui1.frame("register", &body));
            if let Some(s) = ui2 {
                s.send(&s.frame("register", &json!({ "requestId": "r-sib" })));
            }
        });
    }

    fn poll_open_clients_opt_out(
        ui1: &mut ClientSock,
        ui2: Option<&mut ClientSock>,
        acc: &mut DriveAcc,
    ) {
        allocation_counter::opt_out(|| {
            check_turn_bounds(&mut acc.turn_encode_max, &mut acc.turn_hash_max);
            drain_client_step(ui1, acc);
            if let Some(s) = ui2
                && !acc.sib_done
            {
                acc.sib_done = s
                    .drain()
                    .1
                    .iter()
                    .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            }
        });
    }

    fn drive_open_measured(
        fx: &mut AllocEndpoint,
        ui1: &mut ClientSock,
        mut ui2: Option<&mut ClientSock>,
        req_from: (&str, Option<&Value>),
        (payload_bytes, shared_anchor_bytes): (usize, usize),
    ) -> (Vec<Value>, Value, AllocReport) {
        observe::reset_stage_retained();
        let mut acc = DriveAcc {
            items: Vec::new(),
            cursor: None,
            sib_done: ui2.is_none(),
            turn_encode_max: 0,
            turn_hash_max: 0,
        };
        let info = allocation_counter::measure_storage(|| {
            send_register_opt_out(ui1, ui2.as_deref_mut(), req_from);
            let mut n = 0_usize;
            while n < 1_200 && !(acc.cursor.is_some() && acc.sib_done) {
                observe::reset();
                let _ = fx.ep.turn_clock(&fx.clock);
                poll_open_clients_opt_out(ui1, ui2.as_deref_mut(), &mut acc);
                n = n.saturating_add(1);
            }
        });
        assert!(
            acc.cursor.is_some(),
            "snapshot did not complete ({})",
            acc.items.len()
        );
        let report = AllocReport {
            runtime_init_bytes: fx.runtime_init_bytes,
            payload_bytes,
            shared_anchor_bytes,
            alloc_peak_bytes: usize::try_from(info.bytes_max).unwrap_or(usize::MAX),
            peak: info.peak,
            js_stage_peak: observe::stage_retained_snapshot().1,
            turn_encode_max: acc.turn_encode_max,
            turn_hash_max: acc.turn_hash_max,
            sibling_delivered: acc.sib_done,
        };
        (acc.items, acc.cursor.unwrap(), report)
    }

    fn assert_report_bounded(tag: &str, r: &AllocReport) {
        let (at, idx_max) = (r.peak.total, r.peak.index.shared_index);
        drop(writeln!(
            io::stdout(),
            "alloc_proof flow={tag} peak={} working={} unique={} shared={} capacity={} scratch={} overhead={} index_max={} payload={} reducer={} turn_encode={} turn_hash={}",
            at.total(),
            at.working,
            at.unique_payload,
            at.shared_index,
            at.capacity,
            at.scratch,
            at.overhead,
            idx_max,
            r.payload_bytes,
            r.js_stage_peak,
            r.turn_encode_max,
            r.turn_hash_max
        ));
        assert_eq!(at.working, at.working_sum(), "{tag}: total mismatch");
        assert_eq!(r.peak.working.working, r.peak.working.working_sum());
        assert_eq!(r.peak.index.working, r.peak.index.working_sum());
        assert!(r.runtime_init_bytes > 0 && r.sibling_delivered);
        assert!(r.turn_encode_max <= TURN_ENCODE_CAP && r.turn_hash_max <= TURN_HASH_CAP);
        assert!(r.shared_anchor_bytes <= 3_000 && r.js_stage_peak <= JS_STAGE_CEILING);
        assert!(
            idx_max <= INDEX_CONTROL_CEILING,
            "{tag}: index_max {idx_max}"
        );
        assert!(
            at.total() <= ALLOC_CEILING && r.alloc_peak_bytes <= ALLOC_CEILING,
            "{tag}: global alloc peak {} / {} > {ALLOC_CEILING} ({r:?})",
            at.total(),
            r.alloc_peak_bytes
        );
    }

    #[test]
    fn alloc_open_cold_alias_comparisons_resume_across_pages() {
        check_cold(64);
    }

    #[test]
    fn alloc_open_cold_alias_128() {
        check_cold(128);
    }

    #[test]
    fn alloc_open_cold_alias_256() {
        check_cold(256);
    }

    fn check_cold(count: usize) {
        let mut fx = open_warm_endpoint("cold-alias-merge", "");
        let mut rows = String::new();
        for n in 0..count {
            let slot = u8::try_from(n)
                .unwrap()
                .reverse_bits()
                .checked_shr(8_u32.checked_sub(count.ilog2()).unwrap())
                .unwrap();
            let source = blocks_row(
                &fx.cwd,
                "s1",
                &format!("u{slot:03}"),
                None,
                &[format!("body-{n:03}")],
            );
            let mut row: Value = serde_json::from_str(&source).unwrap();
            let extra = 32_768_usize.checked_sub(source.len()).unwrap();
            let pad = extra.checked_sub(r#","padding":"""#.len()).unwrap();
            row["padding"] = json!("x".repeat(pad));
            let complete = format!("{row}\n");
            assert_eq!(complete.len(), 32_768);
            rows.push_str(&complete);
        }
        fs::write(&fx.f1, rows).unwrap();
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let (items, _, _) = drive_open_measured(&mut fx, &mut ui, None, ("r-cold", None), (512, 0));
        assert_eq!(items.len(), count);
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item["text"], format!("body-{i:03}"));
        }
    }

    #[test]
    fn live_peak_ledger_alloc_open_small_first_500_block_and_sibling() {
        let mut fx = open_warm_endpoint("alloc-small-first", "");
        let row = small_first_500_row(&fx.cwd, &anchor_3k(), "a");
        fs::write(&fx.f1, &row).unwrap();
        let mut ui1 = ClientSock::connect(fx.ep.socket());
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1,
            ("surface", SEAT1),
            &fx.creds,
        );
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT2),
            &fx.creds,
        );
        fx.ep.set_client_write_cap(Some(16_384));
        let (items, _, report) = drive_open_measured(
            &mut fx,
            &mut ui1,
            Some(&mut ui2),
            ("r-open", None),
            (1_007_900, 3_000),
        );
        assert_eq!(items.len(), 500);
        assert_report_bounded("small-first-500-open", &report);
    }

    #[test]
    fn live_peak_ledger_alloc_open_uniform_and_large_first_500_block() {
        for (label, large_first) in [("alloc-uniform", false), ("alloc-large-first", true)] {
            let mut fx = open_warm_endpoint(label, "");
            let row = if large_first {
                large_first_500_row(&fx.cwd, &anchor_3k(), "a")
            } else {
                uniform_500_row(&fx.cwd, &anchor_3k(), "a")
            };
            fs::write(&fx.f1, &row).unwrap();
            let mut ui1 = ClientSock::connect(fx.ep.socket());
            handshake(
                &mut fx.ep,
                &fx.clock,
                &mut ui1,
                ("surface", SEAT1),
                &fx.creds,
            );
            fx.ep.set_client_write_cap(Some(32_768));
            let (items, _, report) = drive_open_measured(
                &mut fx,
                &mut ui1,
                None,
                ("r-open", None),
                (1_013_000, 3_000),
            );
            assert_eq!(items.len(), 500);
            assert_report_bounded(label, &report);
        }
    }

    #[test]
    fn live_peak_ledger_alloc_open_two_uniform_revisions() {
        let anchor = anchor_3k();
        let mut fx = open_warm_endpoint("alloc-open-two-uniform", "");
        let two_rows = format!(
            "{}{}",
            uniform_500_row(&fx.cwd, &anchor, "a"),
            uniform_500_row(&fx.cwd, &anchor, "b")
        );
        fs::write(&fx.f1, &two_rows).unwrap();
        let mut ui1 = ClientSock::connect(fx.ep.socket());
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1,
            ("surface", SEAT1),
            &fx.creds,
        );
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT2),
            &fx.creds,
        );
        fx.ep.set_client_write_cap(Some(16_384));
        let (items, _, report) = drive_open_measured(
            &mut fx,
            &mut ui1,
            Some(&mut ui2),
            ("r-open-two", None),
            (1_013_000, 3_000),
        );
        assert_eq!(items.len(), 500);
        assert!(items[0]["text"].as_str().unwrap().starts_with("b-000-"));
        assert!(items[499]["text"].as_str().unwrap().starts_with("b-499-"));
        assert_report_bounded("open-two-uniform", &report);
    }

    #[test]
    fn live_peak_ledger_alloc_open_inline_repeated_revisions() {
        let anchor = anchor_3k();
        let mut fx_cap = open_warm_endpoint("alloc-open-inline-cap", "");
        let raw_cap = open_inline_repeated_rows(&fx_cap.cwd, &anchor, 1_600, 220_000);
        fs::write(&fx_cap.f1, &raw_cap).unwrap();
        let mut ui_cap = ClientSock::connect(fx_cap.ep.socket());
        handshake(
            &mut fx_cap.ep,
            &fx_cap.clock,
            &mut ui_cap,
            ("surface", SEAT1),
            &fx_cap.creds,
        );
        let (items_cap, _, report_cap) = drive_open_measured(
            &mut fx_cap,
            &mut ui_cap,
            None,
            ("r-open-cap", None),
            (1_036_397, 3_000),
        );
        assert_eq!(items_cap.len(), 501);
        assert_eq!(items_cap[500]["text"].as_str().unwrap().len(), 15_003);
        assert_report_bounded("open-inline-repeated-1m", &report_cap);

        let mut fx = open_warm_endpoint("alloc-open-inline", "");
        let raw = open_inline_repeated_rows(&fx.cwd, &anchor, 2_020, 290_000);
        fs::write(&fx.f1, &raw).unwrap();
        let mut ui1 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1,
            ("surface", SEAT1),
            &fx.creds,
        );
        let (items, _, report) = drive_open_measured(
            &mut fx,
            &mut ui1,
            None,
            ("r-open", None),
            (1_315_977, 3_000),
        );
        assert_eq!(items.len(), 501);
        assert_eq!(items[500]["text"].as_str().unwrap().len(), 15_003);
        assert_report_bounded("open-inline-repeated-1.31m", &report);
    }

    fn pump_open_until_cursor(fx: &mut AllocEndpoint, ui: &mut ClientSock, acc: &mut DriveAcc) {
        for _ in 0..1_200 {
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            poll_open_clients_opt_out(ui, None, acc);
            if acc.cursor.is_some() {
                break;
            }
        }
    }

    fn make_report(
        fx: &AllocEndpoint,
        info: &allocation_counter::Report,
        payload_bytes: usize,
        (enc, hash, sib): (usize, usize, bool),
    ) -> AllocReport {
        AllocReport {
            runtime_init_bytes: fx.runtime_init_bytes,
            payload_bytes,
            shared_anchor_bytes: 0,
            alloc_peak_bytes: usize::try_from(info.bytes_max).unwrap_or(usize::MAX),
            peak: info.peak,
            js_stage_peak: observe::stage_retained_snapshot().1,
            turn_encode_max: enc,
            turn_hash_max: hash,
            sibling_delivered: sib,
        }
    }

    fn run_resume_500k_timeline(
        fx: &mut AllocEndpoint,
        (ui1, ui2): (ClientSock, &mut ClientSock),
        append_payload: &str,
        acc: &mut DriveAcc,
    ) -> (Value, allocation_counter::Report) {
        let mut ui1 = ui1;
        let mut cur0 = None;
        let info = allocation_counter::measure_storage(|| {
            send_register_opt_out(&mut ui1, None, ("r-0", None));
            pump_open_until_cursor(fx, &mut ui1, acc);
            cur0 = acc.cursor.take();
            acc.items.clear();
            allocation_counter::opt_out(|| {
                drop(ui1);
                append_str(&fx.f1, append_payload);
            });
            let _ = fx.ep.turn_clock(&fx.clock);
            fx.ep.set_client_write_cap(Some(32_768));
            send_register_opt_out(ui2, None, ("r-res", cur0.as_ref()));
            pump_open_until_cursor(fx, ui2, acc);
        });
        (cur0.expect("initial open cursor"), info)
    }

    fn connect_handshaken(fx: &mut AllocEndpoint, seat: &str) -> ClientSock {
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(&mut fx.ep, &fx.clock, &mut ui, ("surface", seat), &fx.creds);
        ui
    }

    #[test]
    fn live_peak_ledger_alloc_resume_500k_single_item_through_drain() {
        let mut fx = open_warm_endpoint("alloc-resume-500k", "");
        let ui1 = connect_handshaken(&mut fx, SEAT1);
        let mut ui2 = connect_handshaken(&mut fx, SEAT1);
        let expected = "b".repeat(500_000);
        let r0 = blocks_row(&fx.cwd, "s1", "u-r", Some("m-r"), &["a".repeat(280_000)]);
        let r1 = blocks_row(
            &fx.cwd,
            "s1",
            "u-r",
            Some("m-r"),
            slice::from_ref(&expected),
        );
        observe::reset_stage_retained();
        let mut acc = DriveAcc {
            sib_done: true,
            ..DriveAcc::default()
        };
        let (cur0, info) =
            run_resume_500k_timeline(&mut fx, (ui1, &mut ui2), &format!("{r0}{r1}"), &mut acc);
        let cur1 = acc.cursor.expect("resume cursor");
        assert_eq!(
            (&cur1["epoch"], &cur1["offset"]),
            (&cur0["epoch"], &json!(2))
        );
        assert_eq!(
            (acc.items.len(), &acc.items[0]["text"]),
            (1, &json!(expected))
        );
        let r = make_report(
            &fx,
            &info,
            500_000,
            (acc.turn_encode_max, acc.turn_hash_max, true),
        );
        assert_report_bounded("resume-500k", &r);
    }

    fn assert_underreported_inline_zero_copy() {
        let mut fake_done = json!({
            "phase": "reduce", "done": true, "line": 1, "nextOrder": 1,
            "seenDelta": [], "aliasDelta": {}, "itemDelta": {},
            "changeCount": 1, "incomingBytes": 1, "changeBytes": 1,
            "changes": [{
                "id": "user:u:u-big:0", "order": 0, "revision": 0,
                "role": "user", "text": "z".repeat(200_000)
            }]
        });
        let info = allocation_counter::measure(|| {
            assert!(matches!(
                parse_done_header(&fake_done, (0, 0, 1), ReduceLimits::bounded(256, 1_024)),
                DoneHeaderCheck::CapacityExceeded
            ));
            assert!(matches!(
                parse_done_header_mut(&mut fake_done, (0, 0, 1), ReduceLimits::bounded(256, 1_024)),
                DoneHeaderCheck::CapacityExceeded
            ));
        });
        assert!(
            info.bytes_max < 4_096,
            "underreported inline reply allocated {} bytes before refusal",
            info.bytes_max
        );
        let mut ok_done = json!({
            "phase": "reduce", "done": true, "line": 1, "nextOrder": 1,
            "seenDelta": [], "aliasDelta": {}, "itemDelta": {},
            "changeCount": 1, "incomingBytes": 2, "changeBytes": 128,
            "changes": [{
                "id": "user:u:u-ok:0", "order": 0, "revision": 0,
                "role": "user", "text": "ok"
            }]
        });
        match parse_done_header_mut(&mut ok_done, (0, 0, 1), ReduceLimits::bounded(256, 1_024)) {
            DoneHeaderCheck::Ok(h) => {
                assert_eq!(h.next_line, 1);
                assert_eq!(h.next_order, 1);
                assert_eq!(h.change_count, 1);
                assert_eq!(h.incoming_bytes, 2);
                assert_eq!(h.inline_changes.len(), 1);
            }
            DoneHeaderCheck::CapacityExceeded | DoneHeaderCheck::Invalid => {
                panic!("valid small done header rejected");
            }
        }
    }

    #[test]
    fn live_peak_ledger_alloc_parse_done_header_understated_refused() {
        assert_underreported_inline_zero_copy();
    }

    #[test]
    fn live_peak_ledger_alloc_inline_duplicate_is_charged() {
        assert_transient_duplicate_control_breaches();
    }

    #[test]
    fn live_peak_ledger_alloc_forced_move_preserves_borrowed_fragment() {
        let moved_info = allocation_counter::measure(|| {
            let old = "a".repeat(520_000);
            let frag = old.get(..260_000).unwrap();
            let mut replacement = String::with_capacity(1_040_000);
            replacement.push_str(frag);
            replacement.push_str(&"b".repeat(520_000));
            assert_eq!(replacement.len(), 780_000);
            assert!(old.as_ptr() != replacement.as_ptr());
        });
        assert!(
            moved_info.bytes_max >= 1_500_000,
            "forced move must observe old + replacement simultaneously: {}",
            moved_info.bytes_max
        );
        let chunk_x = "x".repeat(260_000);
        let chunk_y = "y".repeat(260_000);
        let stable_info = allocation_counter::measure(|| {
            let mut buf = String::with_capacity(520_000);
            let addr = buf.as_ptr();
            buf.push_str(&chunk_x);
            buf.push_str(&chunk_y);
            assert_eq!(buf.as_ptr(), addr);
            assert_eq!(buf.len(), 520_000);
        });
        assert!(
            stable_info.bytes_max < 600_000,
            "stable pre-reserved slot moved unexpectedly: {}",
            stable_info.bytes_max
        );
    }

    fn assert_transient_duplicate_control_breaches() {
        let mut fx_dup = open_warm_endpoint("alloc-dup-control", "");
        fs::write(&fx_dup.f1, uniform_500_row(&fx_dup.cwd, &anchor_3k(), "d")).unwrap();
        let mut ui_d = ClientSock::connect(fx_dup.ep.socket());
        handshake(
            &mut fx_dup.ep,
            &fx_dup.clock,
            &mut ui_d,
            ("surface", SEAT1),
            &fx_dup.creds,
        );
        live_ledger::record_dup_copy_bytes(0);
        live_ledger::set_inject_transient_copy(CopyMode::InjectTransient);
        let (_, _, dup_report) = drive_open_measured(
            &mut fx_dup,
            &mut ui_d,
            None,
            ("r-dup", None),
            (1_013_000, 3_000),
        );
        live_ledger::set_inject_transient_copy(CopyMode::Clean);
        let dup_own = live_ledger::last_dup_copy_bytes();
        assert!(
            dup_own > 900_000 && dup_own < ALLOC_CEILING,
            "real duplicate payload ({dup_own}) must stay below {ALLOC_CEILING} on its own"
        );
        assert!(
            dup_report.peak.total.total() > ALLOC_CEILING,
            "real duplicate overlapping retained/outbound storage must breach {ALLOC_CEILING} (dup_own={dup_own}, {dup_report:?})"
        );
    }

    #[test]
    fn live_peak_ledger_alloc_two_520k_moving_growth_and_controls() {
        let mut fx = open_warm_endpoint("alloc-moving-growth", "");
        let two = blocks_row(
            &fx.cwd,
            "s1",
            "u-two-520",
            None,
            &["a".repeat(520_000), "b".repeat(520_000)],
        );
        fs::write(&fx.f1, &two).unwrap();
        let mut ui1 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1,
            ("surface", SEAT1),
            &fx.creds,
        );
        let (items, _, report) =
            drive_open_measured(&mut fx, &mut ui1, None, ("r-two", None), (1_040_000, 0));
        assert_eq!(items.len(), 2);
        assert_report_bounded("two-520k-moving-growth", &report);
        assert_underreported_inline_zero_copy();
        assert_transient_duplicate_control_breaches();
    }

    fn drain_live_upserts_step(ui: &mut ClientSock, upserts: &mut Vec<Value>) {
        for f in ui.drain().1 {
            assert_ne!(f["kind"], json!("error"), "unexpected live error {f}");
            if f["kind"] == json!("upsert") {
                upserts.push(f["item"].clone());
            }
        }
    }

    fn poll_live_clients_opt_out(ui1: &mut ClientSock, ui2: &mut ClientSock, acc: &mut DriveAcc) {
        allocation_counter::opt_out(|| {
            check_turn_bounds(&mut acc.turn_encode_max, &mut acc.turn_hash_max);
            drain_live_upserts_step(ui1, &mut acc.items);
            if !acc.sib_done {
                acc.sib_done = ui2
                    .drain()
                    .1
                    .iter()
                    .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            }
        });
    }

    fn run_live_flow_timeline(
        fx: &mut AllocEndpoint,
        (ui1, ui2): (&mut ClientSock, &mut ClientSock),
        live_raw: &str,
        count: usize,
        (open_acc, acc): (&mut DriveAcc, &mut DriveAcc),
    ) -> allocation_counter::Report {
        let b1 = Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        allocation_counter::measure_storage(|| {
            send_register_opt_out(ui1, None, ("r-open", None));
            pump_open_until_cursor(fx, ui1, open_acc);
            let open_cur = open_acc.cursor.clone().expect("open cursor");
            allocation_counter::opt_out(|| {
                ui1.send(&ui1.frame("ack", &json!({ "requestId": "r-open", "cursor": open_cur })));
            });
            let _ = fx.ep.turn_clock(&fx.clock);
            fx.ep.set_client_write_cap(Some(16_384));
            allocation_counter::opt_out(|| {
                append_str(&fx.f1, live_raw);
                fx.hist.lock().unwrap().inject_dirty_for_test(&b1);
                ui2.send(&ui2.frame("register", &json!({ "requestId": "r-sib-live" })));
            });
            let mut n = 0_usize;
            while n < 1_200 && !(acc.items.len() >= count && acc.sib_done) {
                observe::reset();
                let _ = fx.ep.turn_clock(&fx.clock);
                poll_live_clients_opt_out(ui1, ui2, acc);
                n = n.saturating_add(1);
            }
        })
    }

    fn live_flow(
        label: &str,
        build: impl FnOnce(&str) -> String,
        count: usize,
        payload: usize,
    ) -> (Vec<Value>, AllocReport) {
        let mut fx = open_warm_endpoint(label, "");
        let seed = blocks_row(
            &fx.cwd,
            "s1",
            "u-seed",
            Some("m-seed"),
            &[String::from("seed")],
        );
        fs::write(&fx.f1, &seed).unwrap();
        let mut ui1 = connect_handshaken(&mut fx, SEAT1);
        let mut ui2 = connect_handshaken(&mut fx, SEAT2);
        let live_raw = build(&fx.cwd);
        observe::reset_stage_retained();
        let mut open_acc = DriveAcc {
            sib_done: true,
            ..DriveAcc::default()
        };
        let mut acc = DriveAcc::default();
        let info = run_live_flow_timeline(
            &mut fx,
            (&mut ui1, &mut ui2),
            &live_raw,
            count,
            (&mut open_acc, &mut acc),
        );
        assert_eq!(open_acc.items.len(), 1);
        assert!(fx.ep.peers.values().all(Peer::out_empty));
        let enc = acc.turn_encode_max.max(open_acc.turn_encode_max);
        let hash = acc.turn_hash_max.max(open_acc.turn_hash_max);
        (
            acc.items,
            make_report(&fx, &info, payload, (enc, hash, acc.sib_done)),
        )
    }

    fn assert_live_blocks(
        label: &str,
        build: impl FnOnce(&str, &str, &str) -> String,
        payload: usize,
        width: impl Fn(usize) -> usize,
    ) {
        let (upserts, report) = live_flow(label, |cwd| build(cwd, &anchor_3k(), "a"), 500, payload);
        assert_eq!(upserts.len(), 500);
        for (i, item) in upserts.iter().enumerate() {
            assert_eq!(item["text"], format!("a-{i:03}-{}", "x".repeat(width(i))));
            assert_eq!(item["order"], json!(i.saturating_add(1)));
        }
        assert_report_bounded(label, &report);
    }

    #[test]
    fn live_peak_ledger_alloc_live_large_first_slow_client() {
        assert_live_blocks("live-large-first", large_first_500_row, 1_012_878, |i| {
            if i == 0 { 450_000 } else { 1122 }
        });
    }

    #[test]
    fn live_peak_ledger_alloc_live_uniform_slow_client() {
        assert_live_blocks("live-uniform", uniform_500_row, 1_013_000, |_| 2020);
    }

    #[test]
    fn live_peak_ledger_alloc_live_small_first_slow_client() {
        assert_live_blocks("live-small-first", small_first_500_row, 1_007_900, |i| {
            if i < 170 { 10 } else { 3040 }
        });
    }

    #[test]
    fn live_peak_ledger_alloc_live_repeated_revisions_and_slow_client() {
        let (upserts, report) = live_flow("alloc-live-rep", five_repeated_live_rows, 5, 249_515);
        assert_eq!(upserts.len(), 5);
        for (i, item) in upserts.iter().enumerate() {
            assert_eq!(item["revision"], json!(i.saturating_add(1)));
            assert_eq!(item["text"], format!("v{i}-{}", "R".repeat(49_900)));
        }

        assert_report_bounded("live-repeated-slow-client", &report);
    }

    fn run_ledger_open_check(label: &str, build: impl FnOnce(&str) -> String, expect_items: usize) {
        let mut fx = open_warm_endpoint(label, "");
        fs::write(&fx.f1, build(&fx.cwd)).unwrap();
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let _ledger = live_ledger::start();
        ui.send(&ui.frame("register", &json!({ "requestId": "r-l" })));
        let mut acc = DriveAcc {
            items: Vec::new(),
            cursor: None,
            sib_done: true,
            turn_encode_max: 0,
            turn_hash_max: 0,
        };
        let mut n = 0_usize;
        while n < 1_200 && acc.cursor.is_none() {
            let _ = fx.ep.turn_clock(&fx.clock);
            drain_client_step(&mut ui, &mut acc);
            n = n.saturating_add(1);
        }
        assert!(acc.cursor.is_some());
        assert_eq!(acc.items.len(), expect_items);
        let peak = live_ledger::snapshot().combined;
        assert!(peak <= ALLOC_CEILING, "{label}: live_ledger peak {peak}");
    }

    #[test]
    fn live_peak_ledger_r4_open_inline_and_small_first_ledger_bound() {
        let anchor = anchor_3k();
        run_ledger_open_check(
            "ledger-r4-small-first",
            |cwd| small_first_500_row(cwd, &anchor, "a"),
            500,
        );
        run_ledger_open_check(
            "ledger-r4-open-inline",
            |cwd| open_inline_repeated_rows(cwd, &anchor, 2_020, 290_000),
            501,
        );
    }

    #[test]
    fn live_peak_ledger_long_list_page_builder_linear_work() {
        use super::super::conversation_history_compact::{CompactHistoryItem, StringInterner};
        use super::super::conversation_history_index::HistoryMetrics;
        use super::super::conversation_page_writer::{PageBuildStep, PageBuilder};
        let mut interner = StringInterner::default();
        let mut items = Vec::with_capacity(4_000);
        let mut total_text = 0_usize;
        for i in 0_u64..4_000 {
            let v = json!({
                "id": format!("i-{i}"),
                "order": i,
                "revision": 1,
                "role": "assistant",
                "text": "abcdefghij"
            });
            let c = CompactHistoryItem::from_value(&v, &mut interner).unwrap();
            total_text = total_text.saturating_add(c.text.len());
            items.push(Arc::new(c));
        }
        let b = Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        let mut pb = PageBuilder::new(&b, &RequestId::from_str("r-long"), "e-1", 0, total_text);
        let mut metrics = HistoryMetrics::default();
        let (mut turns, mut pages, mut total_items) = (0_usize, 0_usize, 0_usize);
        let mut done = false;
        while turns < 100 && !done {
            let mut budget = super::super::conversation_budget::TurnBudget::default();
            turns = turns.saturating_add(1);
            match pb.step(&mut items, &mut budget, &mut metrics) {
                PageBuildStep::Pending => {}
                PageBuildStep::Ready { page, next_index } => {
                    pages = pages.saturating_add(1);
                    total_items = next_index;
                    done = page.complete;
                }
                PageBuildStep::Impossible | PageBuildStep::StampChanged(_) => {
                    panic!("long list page build impossible")
                }
            }
        }
        assert!(done);
        assert_eq!(total_items, 4_000);
        assert!((1..=2).contains(&pages), "unexpected page count {pages}");
        assert!(turns <= 16, "long list took too many turns: {turns}");
        assert!(metrics.page_encode_bytes <= 600_000);
    }
}
