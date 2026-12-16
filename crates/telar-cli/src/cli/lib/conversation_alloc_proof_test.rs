#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TURN_ENCODE_CAP, TURN_HASH_CAP, observe};
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_stage::{
        DoneHeaderCheck, ReduceLimits, parse_done_header,
    };
    use super::super::conversation_history_test::tests::{
        ClientSock, SharedHistory, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_live_ledger::live_ledger::{self, CopyMode};
    use core::slice;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const WARMUP_SEAT: &str = "s-warmup";
    const ALLOC_CEILING: usize = 1_400_000;
    const JS_STAGE_CEILING: usize = 1_048_576;

    #[derive(Debug)]
    struct AllocReport {
        runtime_init_bytes: usize,
        payload_bytes: usize,
        shared_anchor_bytes: usize,
        alloc_peak_bytes: usize,
        alloc_net_bytes: i64,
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

    struct DriveAcc {
        items: Vec<Value>,
        cursor: Option<Value>,
        sib_done: bool,
        turn_encode_max: usize,
        turn_hash_max: usize,
    }

    fn append_str(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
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
        let mut msg = json!({
            "role": "assistant",
            "model": "claude-opus-4-5",
            "content": blocks,
        });
        if let (Some(id), Some(obj)) = (msg_id, msg.as_object_mut()) {
            obj.insert(String::from("id"), json!(id));
        }
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "uuid": uuid,
                "sessionId": sess,
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "message": msg,
            })
        )
    }

    fn anchor_3k() -> String {
        "字".repeat(1_000)
    }

    fn small_first_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| {
                let n = if i < 170 { 10 } else { 3_040 };
                format!("{tag}-{i:03}-{}", "x".repeat(n))
            })
            .collect();
        blocks_row(cwd, "s1", uuid, None, &texts)
    }

    fn uniform_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| format!("{tag}-{i:03}-{}", "x".repeat(2_020)))
            .collect();
        blocks_row(cwd, "s1", uuid, None, &texts)
    }

    fn large_first_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| {
                let n = if i == 0 { 450_000 } else { 1_122 };
                format!("{tag}-{i:03}-{}", "x".repeat(n))
            })
            .collect();
        blocks_row(cwd, "s1", uuid, None, &texts)
    }

    fn client_got_complete(sock: &mut ClientSock) -> bool {
        let mut done = false;
        allocation_counter::opt_out(|| {
            done = sock
                .drain()
                .1
                .iter()
                .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
        });
        done
    }

    fn run_warmup_seat(ep: &mut ConversationEndpoint, clock: &ManualClock, creds: &Path) -> usize {
        let mut warm = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut warm, ("surface", WARMUP_SEAT), creds);
        let init_info = allocation_counter::measure(|| {
            allocation_counter::opt_out(|| {
                warm.send(&warm.frame("register", &json!({ "requestId": "r-w" })));
            });
            let mut n = 0_usize;
            while n < 64 && !client_got_complete(&mut warm) {
                let _ = ep.turn_clock(clock);
                n = n.saturating_add(1);
            }
            drop(warm);
            let _ = ep.turn_clock(clock);
        });
        usize::try_from(init_info.bytes_max).unwrap_or(usize::MAX)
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
        let info = allocation_counter::measure(|| {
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
            alloc_net_bytes: info.bytes_current,
            js_stage_peak: observe::stage_retained_snapshot().1,
            turn_encode_max: acc.turn_encode_max,
            turn_hash_max: acc.turn_hash_max,
            sibling_delivered: acc.sib_done,
        };
        (acc.items, acc.cursor.unwrap(), report)
    }

    fn assert_report_bounded(tag: &str, r: &AllocReport) {
        assert!(r.runtime_init_bytes > 0, "{tag}: warmup init not measured");
        assert!(r.sibling_delivered, "{tag}: ready sibling did not progress");
        assert!(r.turn_encode_max <= TURN_ENCODE_CAP);
        assert!(r.turn_hash_max <= TURN_HASH_CAP);
        assert!(r.shared_anchor_bytes <= 3_000);
        assert!(
            r.js_stage_peak <= JS_STAGE_CEILING,
            "{tag}: js_stage_peak {} > {JS_STAGE_CEILING} ({r:?})",
            r.js_stage_peak
        );
        let cap_overhead = r.alloc_peak_bytes.saturating_sub(r.payload_bytes);
        assert!(
            r.alloc_peak_bytes <= ALLOC_CEILING,
            "{tag}: global alloc peak {} > {ALLOC_CEILING} (payload={}, shared_anchor={}, cap_and_overhead={}, net={}, init={}, js={}, enc_max={}, hash_max={})",
            r.alloc_peak_bytes,
            r.payload_bytes,
            r.shared_anchor_bytes,
            cap_overhead,
            r.alloc_net_bytes,
            r.runtime_init_bytes,
            r.js_stage_peak,
            r.turn_encode_max,
            r.turn_hash_max
        );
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

    fn assert_attributed_transient_bounded(tag: &str, r: &AllocReport, max_transient: usize) {
        assert!(r.runtime_init_bytes > 0, "{tag}: warmup init not measured");
        assert!(r.sibling_delivered, "{tag}: ready sibling did not progress");
        assert!(r.turn_encode_max <= TURN_ENCODE_CAP);
        assert!(r.turn_hash_max <= TURN_HASH_CAP);
        assert!(r.shared_anchor_bytes <= 3_000);
        assert!(
            r.js_stage_peak <= JS_STAGE_CEILING,
            "{tag}: js_stage_peak {} > {JS_STAGE_CEILING} ({r:?})",
            r.js_stage_peak
        );
        let resident_net = usize::try_from(r.alloc_net_bytes.max(0)).unwrap_or(0);
        let resident_floor = r.payload_bytes.saturating_add(resident_net);
        let transient = r.alloc_peak_bytes.saturating_sub(resident_floor);
        assert!(
            transient <= max_transient,
            "{tag}: transient alloc above payload+index {transient} > {max_transient} (peak={}, payload={}, net_index={}, shared_anchor={}, init={}, js={})",
            r.alloc_peak_bytes,
            r.payload_bytes,
            resident_net,
            r.shared_anchor_bytes,
            r.runtime_init_bytes,
            r.js_stage_peak
        );
    }

    fn open_inline_repeated_rows(
        cwd: &str,
        anchor: &str,
        base_block: usize,
        repl: usize,
    ) -> String {
        let texts: Vec<String> = (0..500_usize)
            .map(|i| format!("a-{i:03}-{}", "x".repeat(base_block)))
            .collect();
        let mut raw = blocks_row(cwd, "s1", anchor, None, &texts);
        raw.push_str(&blocks_row(
            cwd,
            "s1",
            anchor,
            None,
            &[format!("r0-{}", "x".repeat(repl))],
        ));
        for len in 15_000..=15_003_usize {
            raw.push_str(&blocks_row(
                cwd,
                "s1",
                "u-rep-open",
                None,
                &["x".repeat(len)],
            ));
        }
        raw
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
        assert_attributed_transient_bounded("open-inline-repeated-1.31m", &report, 200_000);
    }

    #[test]
    fn live_peak_ledger_alloc_resume_500k_single_item_through_drain() {
        let mut fx = open_warm_endpoint("alloc-resume-500k", "");
        let mut ui1 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1,
            ("surface", SEAT1),
            &fx.creds,
        );
        let (_, cur0, _) = drive_open_measured(&mut fx, &mut ui1, None, ("r-0", None), (0, 0));
        drop(ui1);
        let _ = fx.ep.turn_clock(&fx.clock);
        let r0 = blocks_row(&fx.cwd, "s1", "u-r", Some("m-r"), &["a".repeat(280_000)]);
        let expected = "b".repeat(500_000);
        let r1 = blocks_row(
            &fx.cwd,
            "s1",
            "u-r",
            Some("m-r"),
            slice::from_ref(&expected),
        );
        append_str(&fx.f1, &format!("{r0}{r1}"));
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        fx.ep.set_client_write_cap(Some(32_768));
        let (items, cur1, report) = drive_open_measured(
            &mut fx,
            &mut ui2,
            None,
            ("r-res", Some(&cur0)),
            (500_000, 0),
        );
        assert_eq!(cur1["epoch"], cur0["epoch"]);
        assert_eq!(cur1["offset"], json!(2));
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["text"], json!(expected));
        assert_report_bounded("resume-500k", &report);
    }

    fn assert_underreported_inline_zero_copy() {
        let fake_done = json!({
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
        });
        assert!(
            info.bytes_max < 4_096,
            "underreported inline reply allocated {} bytes before refusal",
            info.bytes_max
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
        live_ledger::set_inject_transient_copy(CopyMode::InjectTransient);
        let (_, _, dup_report) = drive_open_measured(
            &mut fx_dup,
            &mut ui_d,
            None,
            ("r-dup", None),
            (1_013_000, 3_000),
        );
        live_ledger::set_inject_transient_copy(CopyMode::Clean);
        assert!(
            dup_report.alloc_peak_bytes > ALLOC_CEILING,
            "deliberate transient duplicate must breach {ALLOC_CEILING} ({dup_report:?})"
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

    fn drive_live_upserts_measured(
        fx: &mut AllocEndpoint,
        ui1: &mut ClientSock,
        ui2: &mut ClientSock,
        want_s1: usize,
        payload_bytes: usize,
    ) -> (Vec<Value>, AllocReport) {
        observe::reset_stage_retained();
        let mut acc = DriveAcc {
            items: Vec::new(),
            cursor: None,
            sib_done: false,
            turn_encode_max: 0,
            turn_hash_max: 0,
        };
        let info = allocation_counter::measure(|| {
            allocation_counter::opt_out(|| {
                ui2.send(&ui2.frame("register", &json!({ "requestId": "r-sib-live" })));
            });
            let mut n = 0_usize;
            while n < 1_200 && !(acc.items.len() >= want_s1 && acc.sib_done) {
                observe::reset();
                let _ = fx.ep.turn_clock(&fx.clock);
                poll_live_clients_opt_out(ui1, ui2, &mut acc);
                n = n.saturating_add(1);
            }
        });
        let report = AllocReport {
            runtime_init_bytes: fx.runtime_init_bytes,
            payload_bytes,
            shared_anchor_bytes: 0,
            alloc_peak_bytes: usize::try_from(info.bytes_max).unwrap_or(usize::MAX),
            alloc_net_bytes: info.bytes_current,
            js_stage_peak: observe::stage_retained_snapshot().1,
            turn_encode_max: acc.turn_encode_max,
            turn_hash_max: acc.turn_hash_max,
            sibling_delivered: acc.sib_done,
        };
        (acc.items, report)
    }

    fn five_repeated_live_rows(cwd: &str) -> String {
        (0..5_usize)
            .map(|r| {
                blocks_row(
                    cwd,
                    "s1",
                    "u-live-rep",
                    Some("m-live-rep"),
                    &[format!("v{r}-{}", "R".repeat(49_900))],
                )
            })
            .collect()
    }

    #[test]
    fn live_peak_ledger_alloc_live_large_first_slow_client() {
        let mut fx = open_warm_endpoint("alloc-live-large", "");
        let seed = blocks_row(
            &fx.cwd,
            "s1",
            "u-seed",
            Some("m-seed"),
            &[String::from("seed")],
        );
        fs::write(&fx.f1, &seed).unwrap();
        let (mut ui1, mut ui2) = (
            ClientSock::connect(fx.ep.socket()),
            ClientSock::connect(fx.ep.socket()),
        );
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
        let (open_items, open_cur, _) =
            drive_open_measured(&mut fx, &mut ui1, None, ("r-open", None), (4, 0));
        assert_eq!(open_items.len(), 1);
        ui1.send(&ui1.frame("ack", &json!({ "requestId": "r-open", "cursor": open_cur })));
        let _ = fx.ep.turn_clock(&fx.clock);
        fx.ep.set_client_write_cap(Some(16_384));
        append_str(&fx.f1, &large_first_500_row(&fx.cwd, &anchor_3k(), "a"));
        let b1 = Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        fx.hist.lock().unwrap().inject_dirty_for_test(&b1);
        let (upserts, report) =
            drive_live_upserts_measured(&mut fx, &mut ui1, &mut ui2, 500, 1_012_878);
        assert_eq!(upserts.len(), 500);
        for (i, item) in upserts.iter().enumerate() {
            let n = if i == 0 { 450_000 } else { 1122 };
            assert_eq!(item["text"], format!("a-{i:03}-{}", "x".repeat(n)));
        }
        assert!(fx.ep.peers.values().all(|p| p.out_empty()));
        assert_report_bounded("live-large-first", &report);
    }

    #[test]
    fn live_peak_ledger_alloc_live_repeated_revisions_and_slow_client() {
        let mut fx = open_warm_endpoint("alloc-live-rep", "");
        let seed = blocks_row(
            &fx.cwd,
            "s1",
            "u-seed",
            Some("m-seed"),
            &[String::from("seed")],
        );
        fs::write(&fx.f1, &seed).unwrap();
        let (mut ui1, mut ui2) = (
            ClientSock::connect(fx.ep.socket()),
            ClientSock::connect(fx.ep.socket()),
        );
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
        let (open_items, open_cur, _) =
            drive_open_measured(&mut fx, &mut ui1, None, ("r-open", None), (4, 0));
        assert_eq!(open_items.len(), 1);
        ui1.send(&ui1.frame("ack", &json!({ "requestId": "r-open", "cursor": open_cur })));
        let _ = fx.ep.turn_clock(&fx.clock);
        fx.ep.set_client_write_cap(Some(16_384));
        append_str(&fx.f1, &five_repeated_live_rows(&fx.cwd));
        let b1 = Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        fx.hist.lock().unwrap().inject_dirty_for_test(&b1);
        let (upserts, report) =
            drive_live_upserts_measured(&mut fx, &mut ui1, &mut ui2, 5, 250_000);
        assert_eq!(upserts.len(), 5);
        for (i, item) in upserts.iter().enumerate() {
            assert_eq!(item["text"], format!("v{i}-{}", "R".repeat(49_900)));
        }
        assert!(fx.ep.peers.values().all(|p| p.out_empty()));
        assert_report_bounded("live-repeated-slow-client", &report);
    }

    #[test]
    fn live_peak_ledger_alloc_open_two_uniform_revisions() {
        let mut fx = open_warm_endpoint("alloc-open-two-rev", "");
        let anchor = anchor_3k();
        let body = uniform_500_row(&fx.cwd, &anchor, "a") + &uniform_500_row(&fx.cwd, &anchor, "b");
        fs::write(&fx.f1, body).unwrap();
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let (items, _, report) =
            drive_open_measured(&mut fx, &mut ui, None, ("r-open", None), (1_013_000, 3000));
        assert_eq!(items.len(), 500);
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item["text"], format!("b-{i:03}-{}", "x".repeat(2020)));
        }
        assert_report_bounded("open-two-uniform", &report);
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
        let mut pb = PageBuilder::new(&b, "r-long", "e-1", 0, total_text);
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
                PageBuildStep::Impossible => panic!("long list page build impossible"),
            }
        }
        assert!(done);
        assert_eq!(total_items, 4_000);
        assert!((1..=2).contains(&pages), "unexpected page count {pages}");
        assert!(turns <= 16, "long list took too many turns: {turns}");
        assert!(metrics.page_encode_bytes <= 600_000);
    }
}
