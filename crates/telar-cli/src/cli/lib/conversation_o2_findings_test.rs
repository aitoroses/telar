#[cfg(test)]
mod tests {
    use super::super::super::conversation_allocation_test as allocation_counter;
    use super::super::super::conversation_history_test::tests::{
        ClientSock, PullStatus, handshake, user_line,
    };
    use super::super::super::conversation_host::ConversationDriver;
    use super::super::super::conversation_inbound_frame::{
        PendingClientLine, RequestId, build_error_frame,
    };
    use super::super::super::conversation_lifecycle::{DeliverySeamPoint, SeamKind, Stage};
    use super::super::super::conversation_wire::MAX_LINE;
    use super::super::super::conversation_wire_frame::WireFrame;
    use super::super::tests::{
        EndpointFixture, SEAT1, append_str, open_fixture_rust_alloc, seat1_binding,
    };
    use core::hint::black_box;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use serde_json::{Value, json};
    use std::fs;
    use std::io::{self, Write};
    use std::sync::Arc;
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_js::{JsPlugin, Limits, RuntimeAllocator, VerifiedModule};

    const SIMULTANEOUS_CEILING_BYTES: usize = 1_400_000;

    #[derive(Clone, Copy)]
    enum PeerTarget {
        SamePeer,
        SecondPeer,
    }

    #[derive(Clone, Copy)]
    enum TransientMode {
        Clean,
        InjectCopy(usize),
    }

    struct SeamStats {
        hits: AtomicUsize,
        live_before: AtomicUsize,
        live_during: AtomicUsize,
        live_after: AtomicUsize,
    }

    impl SeamStats {
        const fn new() -> Self {
            Self {
                hits: AtomicUsize::new(0),
                live_before: AtomicUsize::new(0),
                live_during: AtomicUsize::new(0),
                live_after: AtomicUsize::new(0),
            }
        }
    }

    struct AckTrace {
        baseline_bytes: usize,
        after_register_bytes: usize,
        pre_lf_buffered: usize,
        pre_lf_bytes: usize,
        post_accept_bytes: usize,
        post_live_bytes: usize,
        final_bytes: usize,
        peak_bytes: usize,
        peak_phase: &'static str,
        between_turns_max: usize,
        seam_live_before: usize,
        seam_live_during: usize,
        seam_live_after: usize,
        js_between_turns_max_delta: usize,
    }

    struct BoundarySamples {
        js_base: usize,
        between_turns_max: usize,
        js_max_delta: usize,
    }

    impl BoundarySamples {
        fn new(fx: &EndpointFixture) -> Self {
            Self {
                js_base: fx.ep.decoder.memory_usage_bytes(),
                between_turns_max: 0,
                js_max_delta: 0,
            }
        }

        fn sample(&mut self, fx: &EndpointFixture) -> usize {
            let now = allocation_counter::current_snapshot().total();
            self.between_turns_max = self.between_turns_max.max(now);
            let js_delta = fx
                .ep
                .decoder
                .memory_usage_bytes()
                .saturating_sub(self.js_base);
            self.js_max_delta = self.js_max_delta.max(js_delta);
            now
        }
    }

    fn open_tiny_fixture(label: &str) -> EndpointFixture {
        let fx = open_fixture_rust_alloc(label, "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "hello")),
        )
        .unwrap();
        fx
    }

    fn connect_client(fx: &mut EndpointFixture) -> ClientSock {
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

    fn drain_frames_opt_out(ui: &mut ClientSock) -> Vec<Value> {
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

    fn drain_snapshot_cursor(fx: &mut EndpointFixture, ui: &mut ClientSock) -> (Value, String) {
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

    fn build_escaped_ack_line(
        ui: &ClientSock,
        escaped_count: usize,
        (literal_count, fill): (usize, u8),
        cursor: &Value,
    ) -> Vec<u8> {
        let mut base = ui.frame("ack", &json!({ "cursor": cursor }));
        assert_eq!(base.pop(), Some('}'));
        let cap = base
            .len()
            .saturating_add(escaped_count.saturating_mul(6))
            .saturating_add(literal_count)
            .saturating_add(32);
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(base.as_bytes());
        out.extend_from_slice(br#","requestId":""#);
        for _ in 0..escaped_count {
            out.extend_from_slice(br"\u0072");
        }
        out.resize(out.len().saturating_add(literal_count), fill);
        out.extend_from_slice(b"\"}\n");
        out
    }

    fn client_prefix_progress(fx: &EndpointFixture) -> (usize, usize) {
        fx.ep
            .peers
            .values()
            .find(|p| matches!(p.stage, Stage::Client(_)))
            .map_or((0, 0), |p| {
                let raw_buf = p.lines.buffered();
                let consumed = p
                    .wire
                    .inbound
                    .as_ref()
                    .map_or(0, PendingClientLine::wire_bytes);
                (raw_buf, consumed.saturating_add(raw_buf))
            })
    }

    fn pump_bytes_sampled(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        bytes: &[u8],
        samples: &mut BoundarySamples,
    ) {
        let mut off = 0_usize;
        for _ in 0..2_000 {
            let rem = bytes.get(off..).unwrap_or_default();
            if !rem.is_empty() {
                allocation_counter::opt_out(|| ui.send_raw_nonblocking(rem, &mut off));
            }
            let _ = fx.ep.turn_clock(&fx.clock);
            let _ = samples.sample(fx);
            if off >= bytes.len() {
                break;
            }
        }
        assert_eq!(off, bytes.len());
    }

    fn install_ack_seam(fx: &mut EndpointFixture, transient: TransientMode) -> Arc<SeamStats> {
        let stats = Arc::new(SeamStats::new());
        let hook_stats = Arc::clone(&stats);
        fx.ep
            .set_delivery_seam(Some(Arc::new(move |point, kind, _| {
                if point != DeliverySeamPoint::AfterPreflight || kind != SeamKind::RegisterAck {
                    return;
                }
                let before = allocation_counter::current_snapshot().total();
                let during = match transient {
                    TransientMode::Clean => before,
                    TransientMode::InjectCopy(copy_bytes) => {
                        let copy = vec![0x55_u8; copy_bytes];
                        allocation_counter::identify_payload_slice(&copy);
                        black_box(&copy);
                        let peak = allocation_counter::current_snapshot().total();
                        drop(copy);
                        peak
                    }
                };
                let after = allocation_counter::current_snapshot().total();
                hook_stats.live_before.store(before, Ordering::SeqCst);
                hook_stats.live_during.store(during, Ordering::SeqCst);
                hook_stats.live_after.store(after, Ordering::SeqCst);
                hook_stats.hits.fetch_add(1, Ordering::SeqCst);
            })));
        stats
    }

    fn drive_register_for_ack(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        req_len: usize,
        reg_line: &str,
        samples: &mut BoundarySamples,
    ) -> (Value, usize) {
        allocation_counter::set_phase("register");
        pump_bytes_sampled(fx, ui, reg_line.as_bytes(), samples);
        let (cursor, got_req) = drain_snapshot_cursor(fx, ui);
        assert_eq!(got_req.len(), req_len);
        allocation_counter::opt_out(|| drop(got_req));
        (cursor, samples.sample(fx))
    }

    fn drive_pre_lf(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        before_lf: &[u8],
        samples: &mut BoundarySamples,
    ) -> (usize, usize) {
        allocation_counter::set_phase("ack_pre_lf");
        pump_bytes_sampled(fx, ui, before_lf, samples);
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let _ = samples.sample(fx);
            let (raw_buf, accounted) = client_prefix_progress(fx);
            if raw_buf == 0 && accounted == before_lf.len() {
                break;
            }
        }
        let (raw_buf, accounted) = client_prefix_progress(fx);
        assert_eq!(raw_buf, 0, "raw prefix still buffered before LF");
        assert_eq!(accounted, before_lf.len(), "prefix bytes not accounted");
        assert_eq!(fx.ep.counters().ack_accepted, 0);
        (accounted, allocation_counter::current_snapshot().total())
    }

    fn drive_lf_accept_and_live(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        live_row: &str,
        samples: &mut BoundarySamples,
    ) -> (usize, usize) {
        allocation_counter::set_phase("ack_lf_and_accept");
        pump_bytes_sampled(fx, ui, b"\n", samples);
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let _ = samples.sample(fx);
            if fx.ep.counters().ack_accepted == 1 {
                break;
            }
        }
        assert_eq!(fx.ep.counters().ack_accepted, 1);
        let post_accept = allocation_counter::current_snapshot().total();
        allocation_counter::set_phase("live_upsert");
        allocation_counter::opt_out(|| {
            append_str(&fx.f1, live_row);
            fx.hist
                .lock()
                .unwrap()
                .inject_dirty_for_test(&seat1_binding());
        });
        let mut got_live = false;
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let _ = samples.sample(fx);
            if drain_frames_opt_out(ui)
                .iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!("after-ack"))
            {
                got_live = true;
                break;
            }
        }
        assert!(got_live);
        (post_accept, allocation_counter::current_snapshot().total())
    }

    fn drive_teardown(fx: &mut EndpointFixture, samples: &mut BoundarySamples) {
        allocation_counter::set_phase("teardown");
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let _ = samples.sample(fx);
            if fx.ep.peers.is_empty() && !fx.ep.decoder.has_any_pending_drops() {
                break;
            }
        }
        assert!(fx.ep.peers.is_empty());
        assert!(!fx.ep.decoder.has_any_pending_drops());
        fx.ep.decoder.run_gc();
        if let Some(world) = fx.hist.lock().unwrap().world_for_test_mut()
            && let Some(tr) = world.transport.as_ref()
        {
            tr.run_gc();
        }
        let _ = samples.sample(fx);
    }

    fn run_ack_lifetime_trace(
        label: &str,
        (escaped_count, literal_count): (usize, usize),
        transient: TransientMode,
    ) -> AckTrace {
        let mut fx = open_tiny_fixture(label);
        let seam = install_ack_seam(&mut fx, transient);
        let mut ui = connect_client(&mut fx);
        let mut samples = BoundarySamples::new(&fx);
        let req_len = escaped_count.saturating_add(literal_count);
        let reg_line = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": "r".repeat(req_len) }))
        );
        let live_row = format!("{}\n", user_line("s1", &fx.cwd, "u-live", "after-ack"));
        let (mut baseline_bytes, mut after_register_bytes) = (0_usize, 0_usize);
        let (mut pre_lf_buffered, mut pre_lf_bytes) = (0_usize, 0_usize);
        let (mut post_accept_bytes, mut post_live_bytes) = (0_usize, 0_usize);
        let report = allocation_counter::measure_storage(|| {
            allocation_counter::set_phase("baseline");
            baseline_bytes = samples.sample(&fx);
            let (cursor, after_reg) =
                drive_register_for_ack(&mut fx, &mut ui, req_len, &reg_line, &mut samples);
            after_register_bytes = after_reg;
            let ack_line = allocation_counter::opt_out(|| {
                build_escaped_ack_line(&ui, escaped_count, (literal_count, b'r'), &cursor)
            });
            let before_lf = ack_line
                .get(..ack_line.len().saturating_sub(1))
                .unwrap_or_default();
            (pre_lf_buffered, pre_lf_bytes) =
                drive_pre_lf(&mut fx, &mut ui, before_lf, &mut samples);
            (post_accept_bytes, post_live_bytes) =
                drive_lf_accept_and_live(&mut fx, &mut ui, &live_row, &mut samples);
            allocation_counter::opt_out(|| drop((ui, ack_line, cursor)));
            drive_teardown(&mut fx, &mut samples);
        });
        assert_eq!(seam.hits.load(Ordering::SeqCst), 1);
        AckTrace {
            baseline_bytes,
            after_register_bytes,
            pre_lf_buffered,
            pre_lf_bytes,
            post_accept_bytes,
            post_live_bytes,
            final_bytes: report.final_snapshot.total(),
            peak_bytes: report.peak.total.total(),
            peak_phase: report.peak_phase,
            between_turns_max: samples.between_turns_max,
            seam_live_before: seam.live_before.load(Ordering::SeqCst),
            seam_live_during: seam.live_during.load(Ordering::SeqCst),
            seam_live_after: seam.live_after.load(Ordering::SeqCst),
            js_between_turns_max_delta: samples.js_max_delta,
        }
    }

    #[test]
    fn o2_f4_ledger_counts_moving_growth_and_zero_copy_ownership_transfer() {
        let grow_report = allocation_counter::measure_storage(|| {
            let mut buf = Vec::<u8>::with_capacity(64_000);
            buf.resize(64_000, 1);
            buf.reserve_exact(200_000);
            black_box(&buf);
        });
        assert!(grow_report.peak.total.total() >= 328_000);
        assert_eq!(grow_report.final_snapshot.total(), 0);

        let raw = vec![0x42_u8; 64_000];
        let transfer_report = allocation_counter::measure_storage(|| {
            let frame = WireFrame::from_raw(raw);
            let moved = frame;
            assert_eq!(moved.len(), 64_000);
            allocation_counter::opt_out(|| drop(moved));
        });
        assert!(
            transfer_report.peak.total.total() < 4_096,
            "ownership transfer duplicated payload: {}",
            transfer_report.peak.total.total()
        );
    }

    fn log_ack_trace(label: &str, t: &AckTrace) {
        let released = t.peak_bytes.saturating_sub(t.final_bytes);
        drop(writeln!(
            io::stderr(),
            "o2_f4[{label}] baseline={} after_register={} pre_lf_buffered={} pre_lf_bytes={} post_accept={} post_live={} peak={} peak_phase={} released={} residual={} between_turns_max={} js_between_turns_max_delta={}",
            t.baseline_bytes,
            t.after_register_bytes,
            t.pre_lf_buffered,
            t.pre_lf_bytes,
            t.post_accept_bytes,
            t.post_live_bytes,
            t.peak_bytes,
            t.peak_phase,
            released,
            t.final_bytes,
            t.between_turns_max,
            t.js_between_turns_max_delta,
        ));
    }

    fn assert_clean_ack_ceiling(clean: &AckTrace) {
        log_ack_trace("clean", clean);
        assert_eq!(clean.baseline_bytes, 0);
        assert!(clean.after_register_bytes >= 400_000);
        assert!(
            clean.peak_bytes <= SIMULTANEOUS_CEILING_BYTES,
            "combined Rust+QuickJS peak {} > {SIMULTANEOUS_CEILING_BYTES} (phase={}, pre_lf={}, post_accept={}, released={}, residual={})",
            clean.peak_bytes,
            clean.peak_phase,
            clean.pre_lf_bytes,
            clean.post_accept_bytes,
            clean.peak_bytes.saturating_sub(clean.final_bytes),
            clean.final_bytes,
        );
        assert!(clean.post_accept_bytes >= 400_000);
        assert!(clean.post_live_bytes >= 400_000);
        assert!(clean.final_bytes < 16_384);
        assert!(clean.peak_bytes.saturating_sub(clean.final_bytes) >= 400_000);
    }

    fn assert_transient_copy_control(clean: &AckTrace, injected: &AckTrace, copy_bytes: usize) {
        log_ack_trace("injected", injected);
        assert!(
            injected.seam_live_before.abs_diff(clean.seam_live_before) < 4_096,
            "seam baseline drifted: clean={} injected={}",
            clean.seam_live_before,
            injected.seam_live_before
        );
        assert_eq!(injected.seam_live_after, injected.seam_live_before);
        assert!(
            injected.seam_live_during >= injected.seam_live_before.saturating_add(copy_bytes),
            "overlap missed copy: before={} during={}",
            injected.seam_live_before,
            injected.seam_live_during
        );
        assert!(injected.peak_bytes >= injected.seam_live_during);
        assert!(injected.peak_bytes > SIMULTANEOUS_CEILING_BYTES);
        assert!(injected.peak_bytes >= clean.peak_bytes.saturating_add(300_000));
        assert!(
            injected.between_turns_max.abs_diff(clean.between_turns_max) < 4_096,
            "turn-boundary observer saw transient copy: clean={} injected={}",
            clean.between_turns_max,
            injected.between_turns_max
        );
        assert!(injected.between_turns_max < injected.peak_bytes.saturating_sub(300_000));
        assert!(injected.final_bytes.abs_diff(clean.final_bytes) < 64);
    }

    #[test]
    fn o2_f4_combined_ack_ceiling() {
        let clean = run_ack_lifetime_trace("f4-clean", (128_000, 272_000), TransientMode::Clean);
        assert_clean_ack_ceiling(&clean);
    }

    #[test]
    fn o2_f4_transient_copy_control() {
        let clean = run_ack_lifetime_trace("f4-ctrl", (128_000, 272_000), TransientMode::Clean);
        assert_clean_ack_ceiling(&clean);
        let copy_bytes = 1_000_000_usize;
        let injected = run_ack_lifetime_trace(
            "f4-probe",
            (128_000, 272_000),
            TransientMode::InjectCopy(copy_bytes),
        );
        assert_transient_copy_control(&clean, &injected, copy_bytes);
    }

    fn run_js_pulse_once(
        plugin: &mut JsPlugin,
        rust_live_bytes: usize,
        pulse: usize,
    ) -> (usize, usize, usize) {
        let req = format!(r#"{{"type":"call","id":"q","point":"p","args":{{"pulse":{pulse}}}}}"#);
        let mut post_call = 0_usize;
        let report = allocation_counter::measure_storage(|| {
            let held = vec![0x33_u8; rust_live_bytes];
            allocation_counter::identify_payload_slice(&held);
            black_box(&held);
            let out = plugin.call_line(&req, || false).unwrap();
            black_box(&out);
            drop(out);
            plugin.run_gc();
            post_call = allocation_counter::current_snapshot().total();
            drop(held);
        });
        (
            report.peak.total.total(),
            post_call,
            report.final_snapshot.total(),
        )
    }

    #[test]
    fn rust_allocator_js_pulse_reaches_combined_ledger() {
        let src = r#"export const declare = { type: "declare", v: 1, name: "pulse", fills: [] };
export function call(frame) {
  if (frame.args.pulse > 0) {
    const buf = new Uint8Array(frame.args.pulse);
    buf[0] = 7;
    buf[buf.length - 1] = 9;
    return { type: "answer", id: frame.id, value: buf[0] + buf[buf.length - 1] };
  }
  return { type: "answer", id: frame.id, value: 0 };
}"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let mut plugin = JsPlugin::load_with_allocator(
            &module,
            Limits::standard(),
            RuntimeAllocator::Rust,
            || false,
        )
        .unwrap();
        drop(
            plugin
                .call_line(
                    r#"{"type":"call","id":"w","point":"p","args":{"pulse":0}}"#,
                    || false,
                )
                .unwrap(),
        );
        plugin.run_gc();

        let (rust_live_bytes, js_pulse_bytes) = (250_000_usize, 600_000_usize);
        let (clean_peak, clean_post, clean_final) =
            run_js_pulse_once(&mut plugin, rust_live_bytes, 0);
        let (pulse_peak, pulse_post, pulse_final) =
            run_js_pulse_once(&mut plugin, rust_live_bytes, js_pulse_bytes);
        assert!(
            pulse_peak >= rust_live_bytes.saturating_add(js_pulse_bytes),
            "JS pulse missed overlap with live Rust bytes: pulse_peak={pulse_peak} clean_peak={clean_peak}"
        );
        assert!(
            pulse_peak >= clean_peak.saturating_add(js_pulse_bytes.saturating_sub(32_768)),
            "JS pulse delta too small: pulse_peak={pulse_peak} clean_peak={clean_peak}"
        );
        assert!(
            pulse_post.abs_diff(clean_post) < 4_096,
            "post-call live bytes drifted: clean_post={clean_post} pulse_post={pulse_post}"
        );
        assert!(
            pulse_final.abs_diff(clean_final) < 4_096,
            "final live bytes drifted: clean_final={clean_final} pulse_final={pulse_final}"
        );
    }
}
