#[cfg(test)]
mod tests {
    use super::super::conversation_allocation_test as allocation_counter;
    use super::super::conversation_history_test::tests::{ClientSock, handshake, user_line};
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_reopen_r1_test::tests::{
        EndpointFixture, SEAT1, append_str, open_fixture, seat1_binding,
    };
    use serde_json::{Value, json};
    use std::fs;
    use telar_powers::files::{LinePiece, Lines};

    fn assistant_row(cwd: &str, uuid: &str, msg_id: &str, content: &str) -> String {
        format!(
            "{}\n",
            json!({
                "type": "assistant",
                "sessionId": "s1",
                "cwd": cwd,
                "uuid": uuid,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "message": {
                    "role": "assistant",
                    "id": msg_id,
                    "model": "claude-opus-4-5",
                    "content": content,
                }
            })
        )
    }

    fn send_all_chunks(fx: &mut EndpointFixture, ui: &mut ClientSock, raw: &[u8]) {
        let mut off = 0_usize;
        for _ in 0..800 {
            let rem = raw.get(off..).unwrap_or_default();
            if !rem.is_empty() {
                allocation_counter::opt_out(|| ui.send_raw_nonblocking(rem, &mut off));
            }
            let _ = fx.ep.turn_clock(&fx.clock);
            if off >= raw.len() {
                break;
            }
        }
        assert_eq!(off, raw.len(), "failed to send full frame");
    }

    fn drain_frames_opt_out(ui: &mut ClientSock) -> Vec<Value> {
        let mut frames = Vec::new();
        allocation_counter::opt_out(|| frames = ui.drain().1);
        frames
    }

    fn take_snapshot_frame(ui: &mut ClientSock, items: &mut Vec<Value>) -> Option<(Value, String)> {
        for f in drain_frames_opt_out(ui) {
            assert_ne!(f["kind"], json!("error"), "unexpected error: {f}");
            if f["kind"] != json!("snapshot") {
                continue;
            }
            items.extend(f["items"].as_array()?.iter().cloned());
            if f["complete"] == json!(true) {
                let req_id = f["requestId"].as_str().unwrap_or_default().to_owned();
                return Some((f["cursor"].clone(), req_id));
            }
        }
        None
    }

    fn drain_snapshot_with_req(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
    ) -> (Vec<Value>, Value, String) {
        let mut items = Vec::new();
        for _ in 0..800 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some((cursor, req_id)) = take_snapshot_frame(ui, &mut items) {
                return (items, cursor, req_id);
            }
        }
        panic!("snapshot did not complete");
    }

    fn take_error_frame(ui: &mut ClientSock) -> Option<Value> {
        for f in drain_frames_opt_out(ui) {
            if f["kind"] == json!("error") {
                return Some(f);
            }
            assert_ne!(f["kind"], json!("snapshot"), "expected error, got {f}");
        }
        None
    }

    fn drain_first_error(fx: &mut EndpointFixture, ui: &mut ClientSock) -> Value {
        for _ in 0..800 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(err) = take_error_frame(ui) {
                return err;
            }
        }
        panic!("expected error frame did not arrive");
    }

    fn wait_live_upsert(fx: &mut EndpointFixture, ui: &mut ClientSock, want_text: &str) -> Value {
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let frames = drain_frames_opt_out(ui);
            assert!(frames.iter().all(|f| f["kind"] != json!("error")));
            if let Some(hit) = frames
                .into_iter()
                .find(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!(want_text))
            {
                return hit;
            }
        }
        panic!("live upsert {want_text} did not arrive");
    }

    fn build_register_raw_req(ui: &ClientSock, req_json_body: &str) -> Vec<u8> {
        let mut base = ui.frame("register", &json!({}));
        assert_eq!(base.pop(), Some('}'));
        format!("{base},\"requestId\":\"{req_json_body}\"}}\n").into_bytes()
    }

    fn assert_unicode_register_echo(label: &str, raw_body: &str, expected: &str, frag_len: usize) {
        let mut fx = open_fixture(label, "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "hello")),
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
        let wire = build_register_raw_req(&ui, raw_body);
        let mut off = 0_usize;
        for _ in 0..2000 {
            if off < wire.len() {
                let end = off.saturating_add(frag_len).min(wire.len());
                ui.send_raw_nonblocking(&wire[off..end], &mut off);
            }
            let _ = fx.ep.turn_clock(&fx.clock);
            if off >= wire.len() {
                break;
            }
        }
        let (items, cursor, got_req) = drain_snapshot_with_req(&mut fx, &mut ui);
        assert_eq!(items.len(), 1);
        assert_eq!(got_req, expected, "requestId mismatch for {label}");
        ui.send(&ui.frame("ack", &json!({ "requestId": expected, "cursor": cursor })));
        for _ in 0..32 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        append_str(
            &fx.f1,
            &format!("{}\n", user_line("s1", &fx.cwd, "u-1", "after-uni")),
        );
        fx.hist
            .lock()
            .unwrap()
            .inject_dirty_for_test(&seat1_binding());
        let up = wait_live_upsert(&mut fx, &mut ui, "after-uni");
        assert_eq!(up["item"]["text"], json!("after-uni"));
    }

    #[test]
    fn reopen_r3_f0_unicode_request_id_at_16k_boundary() {
        let a_euro_expected = format!("{}€€", "a".repeat(16_383));
        let a_euro_escaped = format!("{}\\u20ac\\u20ac", "a".repeat(16_383));
        assert_unicode_register_echo("r3-f0-a-raw", &a_euro_expected, &a_euro_expected, 65_536);
        assert_unicode_register_echo("r3-f0-a-esc", &a_euro_escaped, &a_euro_expected, 65_536);
        assert_unicode_register_echo("r3-f0-a-frag", &a_euro_expected, &a_euro_expected, 1_000);

        let euros_expected = "€".repeat(6_000);
        let euros_escaped = "\\u20ac".repeat(6_000);
        assert_unicode_register_echo("r3-f0-e-raw", &euros_expected, &euros_expected, 65_536);
        assert_unicode_register_echo("r3-f0-e-esc", &euros_escaped, &euros_expected, 65_536);
        assert_unicode_register_echo("r3-f0-e-frag", &euros_expected, &euros_expected, 777);
    }

    fn assert_oversized_refusal(label: &str, req_len: usize) {
        let mut fx = open_fixture(label, "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "hello")),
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
        let req = "r".repeat(req_len);
        let wire = format!("{}\n", ui.frame("register", &json!({ "requestId": req })));
        let mut err = Value::Null;
        let report = allocation_counter::measure_storage(|| {
            send_all_chunks(&mut fx, &mut ui, wire.as_bytes());
            err = drain_first_error(&mut fx, &mut ui);
            allocation_counter::opt_out(|| drop(ui));
            for _ in 0..16 {
                let _ = fx.ep.turn_clock(&fx.clock);
            }
        });
        assert_eq!(err["code"], json!("CAPABILITY_UNAVAILABLE"));
        let got_req = err["requestId"].as_str();
        assert_eq!(
            got_req.map(str::len),
            Some(req_len),
            "len={req_len} lost correlated requestId"
        );
        assert!(
            got_req == Some(req.as_str()),
            "len={req_len} content mismatch"
        );
        assert!(
            report.peak.total.total() <= 1_400_000,
            "len={req_len} peak {} > 1,400,000 ({:?})",
            report.peak.total.total(),
            report.peak
        );
    }

    #[test]
    fn reopen_r3_f1_oversized_request_id_correlated_refusal_around_850k() {
        assert_oversized_refusal("r3-f1-850000", 850_000);
        assert_oversized_refusal("r3-f1-850001", 850_001);
        assert_oversized_refusal("r3-f1-950000", 950_000);
    }

    #[test]
    fn reopen_r3_f2_lines_small_utf8_credit_progress() {
        let mut lines = Lines::default();
        let mut first_page = Vec::from("€".as_bytes());
        first_page.resize(8_192, b'a');
        let mut second_page = vec![b'b'; 16];
        second_page.push(b'\n');
        lines.feed(&first_page, 1_000);
        lines.feed(&second_page, 1_000);
        for credit in [1_usize, 2_usize] {
            let piece = lines.take_utf8_piece(credit, 1_000);
            assert_eq!(
                piece,
                LinePiece::NeedCredit,
                "credit={credit} must return NeedCredit without spinning"
            );
            assert_eq!(
                lines.buffered(),
                first_page.len().saturating_add(second_page.len())
            );
        }
        let mut out = Vec::new();
        let mut finished = false;
        for _ in 0..100 {
            match lines.take_utf8_piece(1_024, 1_000) {
                LinePiece::Partial(c) => out.extend_from_slice(&c),
                LinePiece::Final(c) => {
                    out.extend_from_slice(&c);
                    finished = true;
                    break;
                }
                LinePiece::Empty | LinePiece::NeedCredit | LinePiece::InvalidUtf8 => {
                    panic!("unexpected piece after full credit")
                }
            }
        }
        assert!(finished);
        assert_eq!(out.len(), first_page.len().saturating_add(16));
        assert!(out.starts_with("€".as_bytes()));

        let mut inc = Lines::default();
        inc.feed(&[0xF0, 0x9F], 1_000);
        for credit in [1_usize, 2_usize, 3_usize] {
            assert!(matches!(
                inc.take_utf8_piece(credit, 1_000),
                LinePiece::Empty
            ));
        }
        inc.feed(&[0x98, 0x80, b'\n'], 1_000);
        assert_eq!(inc.take_utf8_piece(3, 1_000), LinePiece::NeedCredit);
        let final_piece = inc.take_utf8_piece(4, 1_000);
        assert!(matches!(final_piece, LinePiece::Final(ref b) if b == "😀".as_bytes()));
    }

    fn build_escaped_ack_line(
        ui: &ClientSock,
        escaped_count: usize,
        literal_count: usize,
        cursor: &Value,
    ) -> Vec<u8> {
        let mut base = ui.frame("ack", &json!({ "cursor": cursor }));
        assert_eq!(base.pop(), Some('}'));
        let mut out = Vec::with_capacity(
            base.len()
                .saturating_add(escaped_count.saturating_mul(6))
                .saturating_add(literal_count)
                .saturating_add(32),
        );
        out.extend_from_slice(base.as_bytes());
        out.extend_from_slice(br#","requestId":""#);
        for _ in 0..escaped_count {
            out.extend_from_slice(br"\u0072");
        }
        out.resize(out.len().saturating_add(literal_count), b'r');
        out.extend_from_slice(b"\"}\n");
        out
    }

    fn send_bytes_tracking_combined(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        bytes: &[u8],
        js_base: usize,
        max_combined: &mut usize,
    ) {
        let mut off = 0_usize;
        for _ in 0..800 {
            let rem = bytes.get(off..).unwrap_or_default();
            if !rem.is_empty() {
                allocation_counter::opt_out(|| ui.send_raw_nonblocking(rem, &mut off));
            }
            let _ = fx.ep.turn_clock(&fx.clock);
            let js_delta = fx.ep.decoder.memory_usage_bytes().saturating_sub(js_base);
            let rust_now = allocation_counter::current_snapshot().total();
            *max_combined = (*max_combined).max(rust_now.saturating_add(js_delta));
            if off >= bytes.len() {
                break;
            }
        }
        assert_eq!(off, bytes.len());
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let js_delta = fx.ep.decoder.memory_usage_bytes().saturating_sub(js_base);
            let rust_now = allocation_counter::current_snapshot().total();
            *max_combined = (*max_combined).max(rust_now.saturating_add(js_delta));
        }
    }

    fn drive_combined_ack(
        fx: &mut EndpointFixture,
        mut ui: ClientSock,
        reg_line: &str,
        live_row: &str,
        js_base: usize,
    ) -> (Value, usize, allocation_counter::Report) {
        let mut max_combined = 0_usize;
        let mut got_live = Value::Null;
        let report = allocation_counter::measure_storage(|| {
            send_all_chunks(fx, &mut ui, reg_line.as_bytes());
            let (items, cursor, _) = drain_snapshot_with_req(fx, &mut ui);
            assert_eq!(items.len(), 1);
            let mut ack_line = Vec::new();
            allocation_counter::opt_out(|| {
                ack_line = build_escaped_ack_line(&ui, 128_000, 272_000, &cursor);
            });
            let before_lf = ack_line
                .get(..ack_line.len().saturating_sub(1))
                .unwrap_or_default();
            send_bytes_tracking_combined(fx, &mut ui, before_lf, js_base, &mut max_combined);
            send_bytes_tracking_combined(fx, &mut ui, b"\n", js_base, &mut max_combined);
            allocation_counter::opt_out(|| {
                append_str(&fx.f1, live_row);
                fx.hist
                    .lock()
                    .unwrap()
                    .inject_dirty_for_test(&seat1_binding());
            });
            got_live = wait_live_upsert(fx, &mut ui, "after-ack");
            allocation_counter::opt_out(|| drop(ui));
            for _ in 0..16 {
                let _ = fx.ep.turn_clock(&fx.clock);
            }
        });
        (got_live, max_combined, report)
    }

    #[test]
    fn reopen_r3_f3_combined_rust_and_quickjs_ack_memory_before_lf() {
        let mut fx = open_fixture("r3-f3-combined", "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "hello")),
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
        let js_base = fx.ep.decoder.memory_usage_bytes();
        let req = "r".repeat(400_000);
        let reg_line = format!("{}\n", ui.frame("register", &json!({ "requestId": req })));
        let live_row = format!("{}\n", user_line("s1", &fx.cwd, "u-live", "after-ack"));
        let (got_live, max_combined, report) =
            drive_combined_ack(&mut fx, ui, &reg_line, &live_row, js_base);
        assert_eq!(got_live["item"]["text"], json!("after-ack"));
        assert!(
            max_combined <= 1_400_000,
            "combined Rust+QuickJS peak {} > 1,400,000 (rust peak {:?})",
            max_combined,
            report.peak
        );
    }

    fn write_alias_batch_rows(fx: &EndpointFixture) -> Vec<String> {
        let mut rows = String::new();
        let mut expected_ids = Vec::with_capacity(52);
        for i in 0..52_usize {
            let mid = format!("{i:04}{}", "m".repeat(4_076));
            expected_ids.push(format!("assistant:m:{mid}:0"));
            let body = if i == 0 {
                "x".repeat(30_000)
            } else {
                String::from("x")
            };
            rows.push_str(&assistant_row(&fx.cwd, &format!("u{i}"), &mid, &body));
        }
        fs::write(&fx.f1, rows).unwrap();
        expected_ids
    }

    fn run_alias_batch_probe(label: &str, req_len: usize) -> allocation_counter::Report {
        let mut fx = open_fixture(label, "");
        let expected_ids = write_alias_batch_rows(&fx);
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let mut sib = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut sib,
            ("surface", "s-warmup"),
            &fx.creds,
        );
        let req = "r".repeat(req_len);
        let reg_line = format!("{}\n", ui.frame("register", &json!({ "requestId": req })));
        let sib_line = sib.frame("register", &json!({ "requestId": "r-sib" }));
        let (mut got_ids, mut got_req, mut sib_done) = (Vec::new(), String::new(), false);
        let report = allocation_counter::measure_storage(|| {
            allocation_counter::opt_out(|| sib.send(&sib_line));
            send_all_chunks(&mut fx, &mut ui, reg_line.as_bytes());
            let (items, _cursor, req_echo) = drain_snapshot_with_req(&mut fx, &mut ui);
            got_req = req_echo;
            allocation_counter::opt_out(|| {
                sib_done = sib
                    .drain()
                    .1
                    .iter()
                    .any(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
                got_ids = items
                    .iter()
                    .map(|it| it["id"].as_str().unwrap_or_default().to_owned())
                    .collect();
                drop(ui);
                drop(sib);
            });
            for _ in 0..16 {
                let _ = fx.ep.turn_clock(&fx.clock);
            }
        });
        assert!(sib_done, "{label} sibling must complete during alias batch");
        assert_eq!(got_req, req);
        assert_eq!(got_ids, expected_ids);
        report
    }

    #[test]
    fn reopen_r3_f4_alias_batch_bounded_with_200k_480k_488k_request_ids() {
        for (label, len) in [
            ("r3-f4-200k", 200_000_usize),
            ("r3-f4-480k", 480_000_usize),
            ("r3-f4-488k", 488_000_usize),
        ] {
            let report = run_alias_batch_probe(label, len);
            assert!(
                report.peak.total.total() <= 1_400_000,
                "{label} peak {} > 1,400,000 ({:?})",
                report.peak.total.total(),
                report.peak
            );
        }
    }

    fn verify_unknown_epoch_fresh_snapshot(label: &str, epoch_len: usize) {
        let mut fx = open_fixture(label, "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "hello")),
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
        let epoch = "e".repeat(epoch_len);
        ui.send(&ui.frame(
            "register",
            &json!({ "requestId": "r-ep", "cursor": { "epoch": epoch, "offset": 0 } }),
        ));
        let (items, cursor, req) = drain_snapshot_with_req(&mut fx, &mut ui);
        assert_eq!(req, "r-ep");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["text"], json!("hello"));
        ui.send(&ui.frame("ack", &json!({ "requestId": "r-ep", "cursor": cursor })));
        for _ in 0..32 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        append_str(
            &fx.f1,
            &format!("{}\n", user_line("s1", &fx.cwd, "u-1", "live-ep")),
        );
        fx.hist
            .lock()
            .unwrap()
            .inject_dirty_for_test(&seat1_binding());
        let up = wait_live_upsert(&mut fx, &mut ui, "live-ep");
        assert_eq!(up["item"]["text"], json!("live-ep"));
    }

    #[test]
    fn reopen_r3_f7_unknown_4096_and_4097_epoch_returns_fresh_snapshot() {
        verify_unknown_epoch_fresh_snapshot("r3-f7-4096", 4_096);
        verify_unknown_epoch_fresh_snapshot("r3-f7-4097", 4_097);
    }
}
