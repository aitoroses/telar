#[cfg(test)]
mod tests {
    use super::super::conversation_allocation_test as allocation_counter;
    use super::super::conversation_history_index::json_u64;
    use super::super::conversation_history_test::tests::{ClientSock, handshake, user_line};
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_reopen_r1_test::tests::{
        EndpointFixture, SEAT1, append_str, open_fixture, seat1_binding,
    };
    use serde_json::{Value, json};
    use std::fs;
    use telar_powers::files::Lines;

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

    fn take_snapshot_batch(ui: &mut ClientSock, items: &mut Vec<Value>) -> Option<Value> {
        for f in drain_frames_opt_out(ui) {
            assert_ne!(f["kind"], json!("error"), "unexpected error: {f}");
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

    fn drain_complete_snapshot(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
    ) -> (Vec<Value>, Value) {
        let mut items = Vec::new();
        for _ in 0..800 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(cursor) = take_snapshot_batch(ui, &mut items) {
                return (items, cursor);
            }
        }
        panic!("snapshot did not complete");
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

    fn drive_escaped_ack_flow(
        fx: &mut EndpointFixture,
        mut ui: ClientSock,
        reg_line: &str,
        live_row: &str,
    ) -> (Value, allocation_counter::Report) {
        let mut got_live = Value::Null;
        let report = allocation_counter::measure_storage(|| {
            send_all_chunks(fx, &mut ui, reg_line.as_bytes());
            let (items, cursor) = drain_complete_snapshot(fx, &mut ui);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0]["text"], json!("hello"));

            let mut ack_line = Vec::new();
            allocation_counter::opt_out(|| {
                ack_line = build_escaped_ack_line(&ui, 128_000, 272_000, &cursor);
            });
            assert!(ack_line.len() > 1_000_000 && ack_line.len() <= 1_048_576);
            send_all_chunks(fx, &mut ui, &ack_line);
            for _ in 0..64 {
                let _ = fx.ep.turn_clock(&fx.clock);
            }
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
        (got_live, report)
    }

    #[test]
    fn reopen_r2_f0_matching_escaped_ack_bounded_through_ready_and_live_lf() {
        let mut fx = open_fixture("r2-f0-esc-ack", "");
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
        let req = "r".repeat(400_000);
        let reg_line = format!("{}\n", ui.frame("register", &json!({ "requestId": req })));
        let live_row = format!("{}\n", user_line("s1", &fx.cwd, "u-live", "after-ack"));
        let (got_live, report) = drive_escaped_ack_flow(&mut fx, ui, &reg_line, &live_row);
        assert_eq!(got_live["item"]["text"], json!("after-ack"));
        assert!(
            report.peak.total.total() <= 1_400_000,
            "matching escaped ACK peak {} > 1,400,000 ({:?})",
            report.peak.total.total(),
            report.peak
        );
    }

    fn spaced_cursor_frame(
        ui: &ClientSock,
        kind: &str,
        req: &str,
        cursor: &Value,
        spaces: usize,
    ) -> String {
        let mut base = ui.frame(kind, &json!({ "requestId": req }));
        assert_eq!(base.pop(), Some('}'));
        let epoch = serde_json::to_string(cursor["epoch"].as_str().unwrap()).unwrap();
        let offset = json_u64(&cursor["offset"]).unwrap();
        format!(
            "{base},\"cursor\":{{{}\"epoch\":{epoch},\"offset\":{offset}}}}}",
            " ".repeat(spaces)
        )
    }

    fn verify_spaced_reconnect(fx: &mut EndpointFixture, cursor: &Value) {
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui2.send(&spaced_cursor_frame(&ui2, "register", "r-2", cursor, 4_096));
        let (resumed_items, resumed_cursor) = drain_complete_snapshot(fx, &mut ui2);
        assert_eq!(resumed_cursor["epoch"], cursor["epoch"]);
        assert_eq!(resumed_items.len(), 1);
        assert_eq!(resumed_items[0]["text"], json!("live-ok"));
    }

    #[test]
    fn reopen_r2_f1_spaced_cursor_in_ack_and_reconnect_matches_compact() {
        let mut fx = open_fixture("r2-f1-spaced-cur", "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "init")),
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
        ui.send(&ui.frame("register", &json!({ "requestId": "r-1" })));
        let (items, cursor) = drain_complete_snapshot(&mut fx, &mut ui);
        assert_eq!(items.len(), 1);

        ui.send(&spaced_cursor_frame(&ui, "ack", "r-1", &cursor, 4_096));
        for _ in 0..16 {
            let _ = fx.ep.turn_clock(&fx.clock);
            for f in ui.drain().1 {
                assert_ne!(f["kind"], json!("error"), "spaced ACK rejected: {f}");
            }
        }
        append_str(
            &fx.f1,
            &format!("{}\n", user_line("s1", &fx.cwd, "u-1", "live-ok")),
        );
        fx.hist
            .lock()
            .unwrap()
            .inject_dirty_for_test(&seat1_binding());
        let up = wait_live_upsert(&mut fx, &mut ui, "live-ok");
        assert_eq!(up["item"]["text"], json!("live-ok"));
        drop(ui);
        for _ in 0..16 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        verify_spaced_reconnect(&mut fx, &cursor);
    }

    fn run_alias_batch_probe(label: &str, req_id: &str) -> allocation_counter::Report {
        let mut fx = open_fixture(label, "");
        let mut rows = String::new();
        for i in 0..52_usize {
            let mid = format!("{i:04}{}", "m".repeat(4_076));
            let body = if i == 0 {
                "x".repeat(30_000)
            } else {
                String::from("x")
            };
            rows.push_str(&assistant_row(&fx.cwd, &format!("u{i}"), &mid, &body));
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
        let reg_line = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": req_id }))
        );
        let mut count = 0_usize;
        let report = allocation_counter::measure_storage(|| {
            send_all_chunks(&mut fx, &mut ui, reg_line.as_bytes());
            let (items, _cursor) = drain_complete_snapshot(&mut fx, &mut ui);
            count = items.len();
            allocation_counter::opt_out(|| drop(ui));
            for _ in 0..16 {
                let _ = fx.ep.turn_clock(&fx.clock);
            }
        });
        assert_eq!(count, 52);
        report
    }

    #[test]
    fn reopen_r2_f2_alias_preflight_with_200k_request_id_bounded() {
        let short_rep = run_alias_batch_probe("r2-f2-short", "r");
        assert!(
            short_rep.peak.total.total() <= 1_400_000,
            "short req alias batch peak {} > 1,400,000",
            short_rep.peak.total.total()
        );
        let req_200k = "r".repeat(200_000);
        let report_200k = run_alias_batch_probe("r2-f2-200k", &req_200k);
        assert!(
            report_200k.peak.total.total() <= 1_400_000,
            "200k req alias batch peak {} > 1,400,000 ({:?})",
            report_200k.peak.total.total(),
            report_200k.peak
        );
    }

    fn measure_fragmented_lines(
        bytes: &[u8],
        chunk_size: usize,
    ) -> (usize, allocation_counter::Report) {
        let mut got_len = 0_usize;
        let report = allocation_counter::measure_storage(|| {
            let mut lines = Lines::default();
            for frag in bytes.chunks(chunk_size) {
                lines.feed(frag, 1_000);
            }
            let chunks = lines.next_line_chunks(1_048_576, 1_000).unwrap().unwrap();
            got_len = chunks.iter().map(Vec::len).sum();
        });
        (got_len, report)
    }

    #[test]
    fn reopen_r2_f3_small_socket_reads_coalesce_within_budget() {
        let mut reg = format!(
            "{{\"format\":\"telar.conversation/1\",\"kind\":\"register\",\"instance\":\"acme\",\"surface\":\"acme/surface/chat/1\",\"seat\":\"s-000001\",\"generation\":\"gen-1\",\"requestId\":\"{}\"}}\n",
            "r".repeat(400_000)
        );
        while reg.len() < 400_156 {
            reg.insert(1, ' ');
        }
        let bytes = reg.into_bytes();
        let expected_len = bytes.len().saturating_sub(1);
        for chunk_size in [16_usize, 4_096_usize] {
            let (got_len, report) = measure_fragmented_lines(&bytes, chunk_size);
            assert_eq!(got_len, expected_len);
            assert!(
                report.peak.total.working <= 600_000,
                "chunk_size={chunk_size} peak working {} > 600,000 ({:?})",
                report.peak.total.working,
                report.peak
            );
        }
    }
}
