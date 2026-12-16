#[cfg(test)]
mod tests {
    use super::super::super::conversation_allocation_test as allocation_counter;
    use super::super::super::conversation_history_test::tests::{ClientSock, handshake};
    use super::super::super::conversation_host::ConversationDriver;
    use super::super::tests::{
        EndpointFixture, SEAT1, append_str, open_fixture, poll_kind_opt_out, seat1_binding,
    };
    use serde_json::{Value, json};
    use std::fs;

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
