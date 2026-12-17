#[cfg(test)]
pub(super) mod tests {
    use super::super::super::conversation_allocation_test as allocation_counter;
    use super::super::super::conversation_history_test::tests::{
        ClientSock, PullStatus, handshake, user_line,
    };
    use super::super::super::conversation_host::ConversationDriver;
    use super::super::super::conversation_inbound_frame::{RequestId, build_error_frame};
    use super::super::super::conversation_wire::MAX_LINE;
    use super::super::tests::{
        EndpointFixture, SEAT1, append_str, open_fixture_rust_alloc, seat1_binding,
    };
    use serde_json::{Value, json};
    use std::fs;

    pub(in super::super) const SIMULTANEOUS_CEILING_BYTES: usize = 1_400_000;

    #[derive(Clone, Copy)]
    enum PeerTarget {
        SamePeer,
        SecondPeer,
    }

    pub(in super::super) fn open_tiny_fixture(label: &str) -> EndpointFixture {
        let fx = open_fixture_rust_alloc(label, "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "hello")),
        )
        .unwrap();
        fx
    }

    pub(in super::super) fn connect_client(fx: &mut EndpointFixture) -> ClientSock {
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui
    }

    fn build_register_raw_req(ui: &ClientSock, req_json_body: &str) -> Vec<u8> {
        let mut base = ui.frame("register", &json!({}));
        assert_eq!(base.pop(), Some('}'));
        format!("{base},\"requestId\":\"{req_json_body}\"}}\n").into_bytes()
    }

    fn send_one_piece(fx: &mut EndpointFixture, ui: &mut ClientSock, piece: &[u8]) {
        let mut off = 0_usize;
        for _ in 0..2_000 {
            let rem = piece.get(off..).unwrap_or_default();
            if !rem.is_empty() {
                allocation_counter::opt_out(|| ui.send_raw_nonblocking(rem, &mut off));
            }
            let _ = fx.ep.turn_clock(&fx.clock);
            if off >= piece.len() {
                break;
            }
        }
        assert_eq!(off, piece.len(), "failed to send piece");
    }

    fn send_pieces(fx: &mut EndpointFixture, ui: &mut ClientSock, pieces: &[&[u8]]) {
        for piece in pieces {
            send_one_piece(fx, ui, piece);
        }
    }

    fn send_all(fx: &mut EndpointFixture, ui: &mut ClientSock, raw: &[u8]) {
        send_one_piece(fx, ui, raw);
    }

    pub(in super::super) fn drain_frames_opt_out(ui: &mut ClientSock) -> Vec<Value> {
        let mut frames = Vec::new();
        allocation_counter::opt_out(|| frames = ui.drain().1);
        frames
    }

    fn take_snapshot_frame(f: &Value, items: &mut Vec<Value>) -> Option<(Value, String)> {
        assert_ne!(f["kind"], json!("error"), "unexpected error: {f}");
        if f["kind"] != json!("snapshot") {
            return None;
        }
        items.extend(f["items"].as_array()?.iter().cloned());
        if f["complete"] != json!(true) {
            return None;
        }
        assert_eq!(items.len(), 1);
        Some((f["cursor"].clone(), f["requestId"].as_str()?.to_owned()))
    }

    fn poll_snapshot_once(ui: &mut ClientSock, items: &mut Vec<Value>) -> Option<(Value, String)> {
        allocation_counter::opt_out(|| {
            ui.drain()
                .1
                .iter()
                .find_map(|f| take_snapshot_frame(f, items))
        })
    }

    pub(in super::super) fn drain_snapshot_cursor(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
    ) -> (Value, String) {
        let mut items = Vec::new();
        for _ in 0..2_000 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(done) = poll_snapshot_once(ui, &mut items) {
                return done;
            }
        }
        panic!("snapshot did not complete");
    }

    fn parse_next_line_error(ui: &mut ClientSock) -> Option<(Value, usize)> {
        let _ = ui.pull();
        while let Some(line) = ui.next_line() {
            let line_no_lf = line.len().saturating_sub(1);
            let val: Value = serde_json::from_slice(&line).unwrap();
            if val["kind"] == json!("error") {
                return Some((val, line_no_lf));
            }
        }
        None
    }

    fn drain_error_with_raw_len(fx: &mut EndpointFixture, ui: &mut ClientSock) -> (Value, usize) {
        for _ in 0..2_000 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(hit) = allocation_counter::opt_out(|| parse_next_line_error(ui)) {
                return hit;
            }
        }
        panic!("expected error frame did not arrive");
    }

    fn collect_upserts_once(ui: &mut ClientSock, upserts: &mut Vec<Value>) {
        for f in drain_frames_opt_out(ui) {
            assert_ne!(f["kind"], json!("error"), "unexpected live error: {f}");
            if f["kind"] == json!("upsert") {
                upserts.push(f["item"]["text"].clone());
            }
        }
    }

    fn finish_original_ack_and_live(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        original_id: &str,
        cursor: &Value,
    ) {
        let before = fx.ep.counters().ack_accepted;
        let ack_wire = format!(
            "{}\n",
            ui.frame(
                "ack",
                &json!({ "requestId": original_id, "cursor": cursor })
            )
        );
        send_all(fx, ui, ack_wire.as_bytes());
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if fx.ep.counters().ack_accepted > before {
                break;
            }
        }
        assert_eq!(fx.ep.counters().ack_accepted, before.saturating_add(1));
        append_str(
            &fx.f1,
            &format!("{}\n", user_line("s1", &fx.cwd, "u-live", "after-ack")),
        );
        fx.hist
            .lock()
            .unwrap()
            .inject_dirty_for_test(&seat1_binding());
        let mut upserts = Vec::new();
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            collect_upserts_once(ui, &mut upserts);
            if !upserts.is_empty() {
                break;
            }
        }
        assert_eq!(upserts, vec![json!("after-ack")]);
    }

    fn split_at_offsets<'a>(raw: &'a [u8], cuts: &[usize]) -> Vec<&'a [u8]> {
        let mut out = Vec::new();
        let mut prev = 0_usize;
        for &cut in cuts {
            let clamped = cut.min(raw.len());
            if clamped > prev {
                out.push(&raw[prev..clamped]);
                prev = clamped;
            }
        }
        if prev < raw.len() {
            out.push(&raw[prev..]);
        }
        out
    }

    fn find_subslice(haystack: &[u8], needle: &[u8]) -> usize {
        haystack
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("needle not found")
    }

    fn wait_peer_eof(fx: &mut EndpointFixture, ui: &mut ClientSock) -> bool {
        let mut raw = Vec::new();
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if ui.pull_eof_checked(&mut raw) == PullStatus::Eof {
                return true;
            }
        }
        false
    }

    #[test]
    fn o2_f1_endpoint_refuses_unexpected_root_keys_and_closes_peer() {
        for key in ["constructor", "toString", "valueOf", "extra", "__proto__"] {
            let mut fx = open_tiny_fixture(&format!("o2-f1-{key}"));
            let mut ui = connect_client(&mut fx);
            let mut base = ui.frame("register", &json!({ "requestId": "€" }));
            assert_eq!(base.pop(), Some('}'));
            let wire = format!("{base},\"{key}\":1}}\n").into_bytes();
            let key_pos = find_subslice(&wire, key.as_bytes());
            let mid = key_pos.saturating_add(key.len() / 2);
            let pieces = split_at_offsets(&wire, &[mid]);
            send_pieces(&mut fx, &mut ui, &pieces);
            let (err, _) = drain_error_with_raw_len(&mut fx, &mut ui);
            assert_eq!(err["code"], json!("INVALID_FRAME"), "key={key}");
            assert!(err.get("requestId").is_none(), "key={key} echoed req");
            assert!(
                wait_peer_eof(&mut fx, &mut ui),
                "key={key} did not close malformed peer"
            );
        }
    }

    struct DivergenceRow {
        tag: &'static str,
        first_wire: String,
        first_decoded: String,
        second_wire: String,
        second_decoded: String,
        split_marker: &'static [u8],
    }

    fn verify_divergence_row(label: &str, row: &DivergenceRow, target: PeerTarget) {
        let mut fx = open_tiny_fixture(label);
        let mut ui1 = connect_client(&mut fx);
        let first_frame = build_register_raw_req(&ui1, &row.first_wire);
        send_all(&mut fx, &mut ui1, &first_frame);
        let (cursor, got_first) = drain_snapshot_cursor(&mut fx, &mut ui1);
        assert_eq!(got_first, row.first_decoded, "{label}");

        let mut ui2 = match target {
            PeerTarget::SamePeer => None,
            PeerTarget::SecondPeer => Some(connect_client(&mut fx)),
        };
        let sender = ui2.as_mut().unwrap_or(&mut ui1);
        let second_frame = build_register_raw_req(sender, &row.second_wire);
        let marker_at = find_subslice(&second_frame, row.split_marker);
        let cuts: Vec<usize> = (1..=row.split_marker.len())
            .map(|d| marker_at.saturating_add(d))
            .collect();
        let pieces = split_at_offsets(&second_frame, &cuts);
        send_pieces(&mut fx, sender, &pieces);
        let (err, _) = drain_error_with_raw_len(&mut fx, sender);
        assert_eq!(err["code"], json!("CONFLICT"), "{label}");
        assert_eq!(
            err["requestId"].as_str(),
            Some(row.second_decoded.as_str()),
            "exact second requestId lost for {label}"
        );
        drop(ui2);
        finish_original_ack_and_live(&mut fx, &mut ui1, &row.first_decoded, &cursor);
    }

    fn divergence_rows(pad: &str) -> Vec<DivergenceRow> {
        vec![
            DivergenceRow {
                tag: "raw-raw",
                first_wire: format!("{pad}€-tail"),
                first_decoded: format!("{pad}€-tail"),
                second_wire: format!("{pad}₭-tail"),
                second_decoded: format!("{pad}₭-tail"),
                split_marker: "₭".as_bytes(),
            },
            DivergenceRow {
                tag: "raw-esc",
                first_wire: format!("{pad}€"),
                first_decoded: format!("{pad}€"),
                second_wire: format!("{pad}\\u20ad"),
                second_decoded: format!("{pad}₭"),
                split_marker: br"\u20ad",
            },
            DivergenceRow {
                tag: "esc-raw",
                first_wire: format!("{pad}\\u20ac"),
                first_decoded: format!("{pad}€"),
                second_wire: format!("{pad}₭"),
                second_decoded: format!("{pad}₭"),
                split_marker: "₭".as_bytes(),
            },
            DivergenceRow {
                tag: "esc-esc",
                first_wire: format!("{pad}\\u20ac"),
                first_decoded: format!("{pad}€"),
                second_wire: format!("{pad}\\u20ad"),
                second_decoded: format!("{pad}₭"),
                split_marker: br"\u20ad",
            },
            DivergenceRow {
                tag: "ascii",
                first_wire: format!("{pad}a"),
                first_decoded: format!("{pad}a"),
                second_wire: format!("{pad}b"),
                second_decoded: format!("{pad}b"),
                split_marker: b"b",
            },
        ]
    }

    fn target_for_row(pad_len: usize, tag: &str) -> PeerTarget {
        if pad_len == 16_384 && tag == "raw-raw" {
            PeerTarget::SamePeer
        } else {
            PeerTarget::SecondPeer
        }
    }

    #[test]
    fn o2_f2_utf8_prefix_divergence_while_awaiting_ack_keeps_exact_second_id() {
        for pad_len in [0_usize, 16_383, 16_384, 16_385] {
            let pad = "p".repeat(pad_len);
            for row in divergence_rows(&pad) {
                let label = format!("f2-{pad_len}-{}", row.tag);
                verify_divergence_row(&label, &row, target_for_row(pad_len, row.tag));
            }
        }
    }

    fn run_retained_400k_conflict(
        label: &str,
        conflict_len: usize,
        target: PeerTarget,
    ) -> (Value, usize, allocation_counter::Report) {
        let mut fx = open_tiny_fixture(label);
        let mut ui1 = connect_client(&mut fx);
        let retained_id = "a".repeat(400_000);
        let first_wire = format!(
            "{}\n",
            ui1.frame("register", &json!({ "requestId": retained_id }))
        );
        let conflict_id = "b".repeat(conflict_len);
        let mut ui2 = match target {
            PeerTarget::SamePeer => None,
            PeerTarget::SecondPeer => Some(connect_client(&mut fx)),
        };
        let (mut second_wire, mut cursor) = (Vec::new(), Value::Null);
        let (mut err, mut reply_len) = (Value::Null, 0_usize);
        let report = allocation_counter::measure_storage(|| {
            allocation_counter::set_phase("register");
            send_all(&mut fx, &mut ui1, first_wire.as_bytes());
            let (cur, got_first) = drain_snapshot_cursor(&mut fx, &mut ui1);
            assert_eq!(got_first.len(), 400_000);
            allocation_counter::opt_out(|| drop(got_first));
            cursor = cur;
            allocation_counter::set_phase("conflict");
            let sender = ui2.as_mut().unwrap_or(&mut ui1);
            allocation_counter::opt_out(|| {
                second_wire = format!(
                    "{}\n",
                    sender.frame("register", &json!({ "requestId": conflict_id }))
                )
                .into_bytes();
            });
            send_all(&mut fx, sender, &second_wire);
            (err, reply_len) = drain_error_with_raw_len(&mut fx, sender);
            allocation_counter::opt_out(|| drop(ui2.take()));
            for _ in 0..16 {
                let _ = fx.ep.turn_clock(&fx.clock);
            }
        });
        finish_original_ack_and_live(&mut fx, &mut ui1, &retained_id, &cursor);
        (err, reply_len, report)
    }

    #[test]
    fn o2_f3_retained_400k_conflict_keeps_exact_id_and_boundary_controls() {
        let probe_req = RequestId::from_str("x");
        let fixed_overhead = build_error_frame(&seat1_binding(), "CONFLICT", Some(&probe_req))
            .len()
            .saturating_sub(1);
        for (len, target) in [
            (849_999_usize, PeerTarget::SecondPeer),
            (850_000, PeerTarget::SecondPeer),
            (850_001, PeerTarget::SecondPeer),
            (850_000, PeerTarget::SamePeer),
        ] {
            let (err, reply_len, report) =
                run_retained_400k_conflict(&format!("f3-{len}"), len, target);
            assert_eq!(err["code"], json!("CONFLICT"), "len={len}");
            let got = err["requestId"].as_str().expect("missing requestId");
            assert_eq!(got.len(), len, "len={len}");
            assert!(got.bytes().all(|b| b == b'b'), "content mismatch len={len}");
            assert_eq!(reply_len, len.saturating_add(fixed_overhead));
            assert!(reply_len <= MAX_LINE);
            assert!(
                report.peak.total.total() <= SIMULTANEOUS_CEILING_BYTES,
                "len={len} Rust peak {} > {SIMULTANEOUS_CEILING_BYTES} (phase={})",
                report.peak.total.total(),
                report.peak_phase
            );
        }
        let max_fit = MAX_LINE.saturating_sub(fixed_overhead);
        let (fit_err, fit_len, _) =
            run_retained_400k_conflict("f3-just-fit", max_fit, PeerTarget::SecondPeer);
        assert_eq!(fit_err["code"], json!("CONFLICT"));
        assert_eq!(fit_len, MAX_LINE);
        assert_eq!(fit_err["requestId"].as_str().map(str::len), Some(max_fit));

        let (over_err, over_len, _) = run_retained_400k_conflict(
            "f3-over-limit",
            max_fit.saturating_add(1),
            PeerTarget::SecondPeer,
        );
        assert_eq!(over_err["code"], json!("CONFLICT"));
        assert!(over_len < MAX_LINE);
        assert!(over_err.get("requestId").is_none());
    }
}
