#[cfg(test)]
mod tests {
    use super::super::super::conversation_allocation_test as allocation_counter;
    use super::super::super::conversation_history_test::tests::{ClientSock, user_line};
    use super::super::super::conversation_host::ConversationDriver;
    use super::super::super::conversation_inbound_frame::PendingClientLine;
    use super::super::super::conversation_lifecycle::{DeliverySeamPoint, SeamKind, Stage};
    use super::super::super::conversation_wire_frame::WireFrame;
    use super::super::o2_findings::tests::{
        SIMULTANEOUS_CEILING_BYTES, connect_client, drain_frames_opt_out, drain_snapshot_cursor,
        open_tiny_fixture,
    };
    use super::super::tests::{EndpointFixture, append_str, seat1_binding};
    use core::hint::black_box;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use serde_json::{Value, json};
    use std::io::{self, Write};
    use std::sync::Arc;
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_js::{JsPlugin, Limits, RuntimeAllocator, VerifiedModule};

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

    const FOREIGN_ID_BYTES: usize = 1_020_000;

    fn drain_refusal(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        samples: &mut BoundarySamples,
    ) -> usize {
        allocation_counter::set_phase("foreign_lf_and_refuse");
        pump_bytes_sampled(fx, ui, b"\n", samples);
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let _ = samples.sample(fx);
            let echoed = drain_frames_opt_out(ui)
                .iter()
                .find(|f| f["code"] == json!("REFUSED"))
                .map(|f| {
                    let id = f["requestId"].as_str().unwrap_or_default();
                    assert!(id.bytes().all(|b| b == b'b'));
                    id.len()
                });
            if let Some(len) = echoed {
                return len;
            }
        }
        panic!("foreign ACK was not refused");
    }

    fn accept_correct_ack_after_refusal(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        cursor: &Value,
        samples: &mut BoundarySamples,
    ) {
        allocation_counter::set_phase("correct_ack_after_refusal");
        let line =
            allocation_counter::opt_out(|| build_escaped_ack_line(ui, 0, (400_000, b'r'), cursor));
        pump_bytes_sampled(fx, ui, &line, samples);
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let _ = samples.sample(fx);
            if fx.ep.counters().ack_accepted == 1 {
                break;
            }
        }
        assert_eq!(fx.ep.counters().ack_accepted, 1);
        allocation_counter::opt_out(|| drop(line));
    }

    fn run_foreign_ack_trace(label: &str) -> AckTrace {
        let mut fx = open_tiny_fixture(label);
        let mut ui = connect_client(&mut fx);
        let mut samples = BoundarySamples::new(&fx);
        let reg_line = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": "r".repeat(400_000) }))
        );
        let (mut pre_lf_buffered, mut pre_lf_bytes) = (0_usize, 0_usize);
        let (mut baseline_bytes, mut after_register_bytes) = (0_usize, 0_usize);
        let report = allocation_counter::measure_storage(|| {
            allocation_counter::set_phase("baseline");
            baseline_bytes = samples.sample(&fx);
            let (cursor, after_reg) =
                drive_register_for_ack(&mut fx, &mut ui, 400_000, &reg_line, &mut samples);
            after_register_bytes = after_reg;
            let ack_line = allocation_counter::opt_out(|| {
                build_escaped_ack_line(&ui, 0, (FOREIGN_ID_BYTES, b'b'), &cursor)
            });
            let before_lf = ack_line
                .get(..ack_line.len().saturating_sub(1))
                .unwrap_or_default();
            (pre_lf_buffered, pre_lf_bytes) =
                drive_pre_lf(&mut fx, &mut ui, before_lf, &mut samples);
            let echoed = drain_refusal(&mut fx, &mut ui, &mut samples);
            assert_eq!(echoed, FOREIGN_ID_BYTES);
            accept_correct_ack_after_refusal(&mut fx, &mut ui, &cursor, &mut samples);
            allocation_counter::opt_out(|| drop((ui, ack_line, cursor)));
            drive_teardown(&mut fx, &mut samples);
        });
        AckTrace {
            baseline_bytes,
            after_register_bytes,
            pre_lf_buffered,
            pre_lf_bytes,
            post_accept_bytes: 0,
            post_live_bytes: 0,
            final_bytes: report.final_snapshot.total(),
            peak_bytes: report.peak.total.total(),
            peak_phase: report.peak_phase,
            between_turns_max: samples.between_turns_max,
            seam_live_before: 0,
            seam_live_during: 0,
            seam_live_after: 0,
            js_between_turns_max_delta: samples.js_max_delta,
        }
    }

    #[test]
    fn o2_f4_foreign_ack_ceiling() {
        let foreign = run_foreign_ack_trace("f4-foreign");
        log_ack_trace("foreign", &foreign);
        assert!(
            foreign.peak_bytes <= SIMULTANEOUS_CEILING_BYTES,
            "foreign ACK combined peak {} > {SIMULTANEOUS_CEILING_BYTES} (phase={}, pre_lf={})",
            foreign.peak_bytes,
            foreign.peak_phase,
            foreign.pre_lf_bytes,
        );
        assert!(foreign.final_bytes < 16_384);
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
