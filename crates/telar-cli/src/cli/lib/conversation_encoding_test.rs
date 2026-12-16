#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_delivery::WriteBlock;
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_compact::{CompactHistoryItem, StringInterner};
    use super::super::conversation_history_index::{HistoryMetrics, PageEnd};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_inbound_frame::RequestId;
    use super::super::conversation_page_writer::{
        EnvelopeBuilder, EnvelopeStep, FrameSink, PageBuildStep, PageBuilder,
    };
    use super::super::conversation_turn_budget_test::tests::{PeerMeteredSource, TurnWorkMap};
    use super::super::conversation_wire::ReadyUpsert;
    use super::super::conversation_wire_frame::WireFrame;
    use core::task::Poll;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const TURN_CAP: usize = 262_144;

    fn append_line(path: &Path, line: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(line.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
        f.flush().unwrap();
    }

    fn drain_raw_lines(sock: &mut ClientSock) -> Vec<String> {
        let _ = sock.pull();
        let mut out = Vec::new();
        while let Some(pos) = sock.buf.iter().position(|b| *b == b'\n') {
            let mut raw: Vec<u8> = sock.buf.drain(..=pos).collect();
            let _ = raw.pop();
            out.push(String::from_utf8(raw).unwrap());
        }
        out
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

    fn setup_two_seats(routes: &Routes, dir: &Path, prefix: &str) -> (String, PathBuf, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (
            dir.join(format!("{prefix}-1.jsonl")),
            dir.join(format!("{prefix}-2.jsonl")),
        );
        fs::write(&f1, format!("{}\n", user_line("s1", &cwd, "u-0", "seed-0"))).unwrap();
        fs::write(&f2, format!("{}\n", user_line("s2", &cwd, "s2-0", "sib-0"))).unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &f1.display().to_string()),
        );
        set_test_route(
            routes,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd, &cwd, &f2.display().to_string()),
        );
        (cwd, f1, f2)
    }

    fn check_peer_lines(ui1: &mut ClientSock, raw_snaps: &mut Vec<String>) -> Option<Value> {
        let mut done = None;
        for line in drain_raw_lines(ui1) {
            let parsed: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(line, serde_json::to_string(&parsed).unwrap());
            let is_complete_snap =
                parsed["kind"] == json!("snapshot") && parsed["complete"] == json!(true);
            if parsed["kind"] == json!("snapshot") {
                raw_snaps.push(line);
            }
            if is_complete_snap || parsed["kind"] == json!("error") {
                done = Some(parsed);
            }
        }
        done
    }

    fn assert_obs_all_seats(tag: &str, step: usize) -> observe::ObservedTurnBytes {
        for (seat, obs) in observe::snapshot() {
            assert!(
                obs.read <= TURN_CAP,
                "{tag} turn {step}: {seat} observed read {} > {TURN_CAP}",
                obs.read
            );
            assert!(
                obs.total_hash() <= TURN_CAP,
                "{tag} turn {step}: {seat} observed hash {} > {TURN_CAP}",
                obs.total_hash()
            );
            assert!(
                obs.total_encode() <= TURN_CAP,
                "{tag} turn {step}: {seat} observed encode {} > {TURN_CAP}",
                obs.total_encode()
            );
        }
        observe::seat_bytes(SEAT1)
    }

    fn accum_obs(dst: &mut observe::ObservedTurnBytes, add: observe::ObservedTurnBytes) {
        dst.read = dst.read.saturating_add(add.read);
        dst.hash = dst.hash.saturating_add(add.hash);
        dst.encode = dst.encode.saturating_add(add.encode);
        dst.bridge_req = dst.bridge_req.saturating_add(add.bridge_req);
        dst.bridge_resp = dst.bridge_resp.saturating_add(add.bridge_resp);
        dst.js_digest = dst.js_digest.saturating_add(add.js_digest);
    }

    fn drive_encoded_resume(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        turn_work: &TurnWorkMap,
        (ui1, ui2): (&mut ClientSock, &mut ClientSock),
        (cwd, file2, tag): (&str, &Path, &str),
    ) -> (Value, Vec<String>, usize, observe::ObservedTurnBytes) {
        let (mut s2_hits, mut raw_snaps, mut done) = (0_usize, Vec::new(), None);
        let mut obs_tot = observe::ObservedTurnBytes::default();
        for step in 0..256_usize {
            append_line(
                file2,
                &user_line(
                    "s2",
                    cwd,
                    &format!("s2-{tag}-{step}"),
                    &format!("sib-{tag}-{step}"),
                ),
            );
            turn_work.lock().unwrap().clear();
            observe::reset();
            let _ = ep.turn_clock(clock);
            let w = turn_work
                .lock()
                .unwrap()
                .get(SEAT1)
                .copied()
                .unwrap_or_default();
            accum_obs(&mut obs_tot, assert_obs_all_seats(tag, step));
            assert!(w.read <= TURN_CAP && w.hash <= TURN_CAP && w.encode <= TURN_CAP);
            let hits = ui2
                .drain()
                .1
                .into_iter()
                .filter(|f| f["kind"] == json!("upsert"))
                .count();
            s2_hits = s2_hits.saturating_add(hits);
            if let Some(found) = check_peer_lines(ui1, &mut raw_snaps) {
                done = Some(found);
                break;
            }
        }
        (
            done.expect("resume did not terminate"),
            raw_snaps,
            s2_hits,
            obs_tot,
        )
    }

    fn wait_live_upserts(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        want: usize,
    ) {
        let mut got = 0_usize;
        for _ in 0..ClientSock::drain_turns(64, 2 * TURN_CAP) {
            let _ = ep.turn_clock(clock);
            let n = ui
                .drain()
                .1
                .into_iter()
                .filter(|f| f["kind"] == json!("upsert"))
                .count();
            got = got.saturating_add(n);
            if got >= want {
                break;
            }
        }
        assert_eq!(got, want);
    }

    struct EncHarness {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        turn_work: TurnWorkMap,
        creds: PathBuf,
        cwd: String,
        f1: PathBuf,
        f2: PathBuf,
        ui1_a: Option<ClientSock>,
        ui2: ClientSock,
        base_snap: Value,
    }

    fn open_enc_harness(label: &str, prefix: &str) -> EncHarness {
        open_with_history(label, prefix, NativeHistory::new)
    }

    fn open_with_history(
        label: &str,
        prefix: &str,
        history: fn(Routes) -> NativeHistory,
    ) -> EncHarness {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, f1, f2) = setup_two_seats(&routes, &root.join("tr"), prefix);
        let hist = Arc::new(Mutex::new(history(routes)));
        let (source, turn_work) = PeerMeteredSource::new(hist);
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep = ConversationEndpoint::open(&sock_dir, &creds, auth, Box::new(source)).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let (mut ui1_a, mut ui2) = (
            ClientSock::connect(ep.socket()),
            ClientSock::connect(ep.socket()),
        );
        handshake(&mut ep, &clock, &mut ui1_a, ("surface", SEAT1), &creds);
        handshake(&mut ep, &clock, &mut ui2, ("surface", SEAT2), &creds);
        let base_snap = register_and_ack(&mut ep, &clock, &mut ui1_a, "r-0", None);
        drop(register_and_ack(&mut ep, &clock, &mut ui2, "r-s2", None));
        EncHarness {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock,
            turn_work,
            creds,
            cwd,
            f1,
            f2,
            ui1_a: Some(ui1_a),
            ui2,
            base_snap,
        }
    }

    #[test]
    fn proof_bounded_work_bursts_encoding_tab_pair_and_oracle() {
        let mut h = open_enc_harness("prf-f3-tab-pair", "tab");
        let ascii = "a".repeat(120_000);
        let tabs = "\t".repeat(100_000);
        let escapes = "quote\"slash\\ctrl\x00\x08\x0c\r\n\x1futf8-é🚀中";
        append_line(&h.f1, &user_line("s1", &h.cwd, "u-1", &ascii));
        append_line(&h.f1, &user_line("s1", &h.cwd, "u-2", &tabs));
        append_line(&h.f1, &user_line("s1", &h.cwd, "u-3", escapes));
        wait_live_upserts(&mut h.ep, &h.clock, h.ui1_a.as_mut().unwrap(), 3);
        drop(h.ui1_a.take());
        let _ = h.ep.turn_clock(&h.clock);

        let mut ui1_b = ClientSock::connect(h.ep.socket());
        handshake(
            &mut h.ep,
            &h.clock,
            &mut ui1_b,
            ("surface", SEAT1),
            &h.creds,
        );
        ui1_b.send(&ui1_b.frame(
            "register",
            &json!({ "requestId": "r-tab", "cursor": h.base_snap["cursor"] }),
        ));
        let (done, raw_snaps, s2_hits, obs_tot) = drive_encoded_resume(
            &mut h.ep,
            &h.clock,
            &h.turn_work,
            (&mut ui1_b, &mut h.ui2),
            (&h.cwd, &h.f2, "tab"),
        );
        assert_eq!(done["kind"], json!("snapshot"));
        assert_eq!(done["cursor"]["epoch"], h.base_snap["cursor"]["epoch"]);
        assert_eq!(done["items"].as_array().unwrap().len(), 3);
        assert_eq!(done["items"][0]["text"], json!(ascii));
        assert_eq!(done["items"][1]["text"], json!(tabs));
        assert_eq!(done["items"][2]["text"], json!(escapes));
        assert_ne!(raw_snaps.len(), 0);
        assert!(obs_tot.encode > 0 && obs_tot.bridge_req > 0 && obs_tot.js_digest > 0);
        assert!(
            s2_hits > 0,
            "sibling SEAT2 must advance during tab-pair encoding"
        );
    }

    fn reconnect_and_drive(
        h: &mut EncHarness,
        req: &str,
        cursor: Option<&Value>,
        tag: &str,
    ) -> (Value, usize, observe::ObservedTurnBytes) {
        let mut ui = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui, ("surface", SEAT1), &h.creds);
        let body = cursor.map_or_else(
            || json!({ "requestId": req }),
            |c| json!({ "requestId": req, "cursor": c }),
        );
        ui.send(&ui.frame("register", &body));
        let (done, _, hits, obs_tot) = drive_encoded_resume(
            &mut h.ep,
            &h.clock,
            &h.turn_work,
            (&mut ui, &mut h.ui2),
            (&h.cwd, &h.f2, tag),
        );
        drop(ui);
        let _ = h.ep.turn_clock(&h.clock);
        (done, hits, obs_tot)
    }

    fn scan_overflow_frames(ui: &mut ClientSock, saw_partial: &mut bool) -> Option<Value> {
        let mut done = None;
        for f in ui.drain().1 {
            if f["kind"] != json!("snapshot") {
                continue;
            }
            if f["complete"] == json!(true) {
                done = Some(f);
            } else {
                *saw_partial = true;
            }
        }
        done
    }

    fn drive_overflow_with_phase_sibling_hits(
        h: &mut EncHarness,
        base_cursor: &Value,
    ) -> (Value, usize, usize) {
        let mut ui = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui, ("surface", SEAT1), &h.creds);
        ui.send(&ui.frame(
            "register",
            &json!({ "requestId": "r-ovf", "cursor": base_cursor }),
        ));
        let (mut saw_partial, mut s2_before, mut s2_recovery) = (false, 0_usize, 0_usize);
        let mut done = None;
        for step in 0..256_usize {
            append_line(
                &h.f2,
                &user_line(
                    "s2",
                    &h.cwd,
                    &format!("s2-ovf-{step}"),
                    &format!("o-{step}"),
                ),
            );
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let _ = assert_obs_all_seats("ovf-phases", step);
            let hits = h
                .ui2
                .drain()
                .1
                .into_iter()
                .filter(|f| f["kind"] == json!("upsert"))
                .count();
            if saw_partial {
                s2_recovery = s2_recovery.saturating_add(hits);
            } else {
                s2_before = s2_before.saturating_add(hits);
            }
            done = scan_overflow_frames(&mut ui, &mut saw_partial);
            if done.is_some() {
                break;
            }
        }
        drop(ui);
        let _ = h.ep.turn_clock(&h.clock);
        (
            done.expect("overflow fallback never completed"),
            s2_before,
            s2_recovery,
        )
    }

    #[test]
    fn proof_bounded_work_bursts_encoding_oversized_first_and_overflow_fallback() {
        let mut h = open_enc_harness("prf-f3-first-ovf", "first");
        let first_300k = "b".repeat(300_000);
        append_line(&h.f1, &user_line("s1", &h.cwd, "u-big-1", &first_300k));
        wait_live_upserts(&mut h.ep, &h.clock, h.ui1_a.as_mut().unwrap(), 1);
        drop(h.ui1_a.take());
        let _ = h.ep.turn_clock(&h.clock);

        let base_cursor = h.base_snap["cursor"].clone();
        let (done_300k, s2_a, obs_300k) =
            reconnect_and_drive(&mut h, "r-300k", Some(&base_cursor), "300k");
        assert_eq!(done_300k["kind"], json!("snapshot"));
        assert_eq!(done_300k["cursor"]["epoch"], base_cursor["epoch"]);
        assert_eq!(done_300k["items"][0]["text"], json!(first_300k));
        assert!(s2_a > 0);
        assert!(
            obs_300k.js_digest <= 750_000,
            "300k record digested multiple times: {}",
            obs_300k.js_digest
        );
        assert!(
            obs_300k.bridge_req <= 450_000,
            "300k record sent across bridge multiple times: {}",
            obs_300k.bridge_req
        );

        for i in 0..3_usize {
            let payload = "d".repeat(120_000);
            append_line(
                &h.f1,
                &user_line("s1", &h.cwd, &format!("u-ovf-{i}"), &payload),
            );
        }
        let (done_ovf, s2_ovf, s2_rec) =
            drive_overflow_with_phase_sibling_hits(&mut h, &base_cursor);
        assert_eq!(done_ovf["kind"], json!("snapshot"));
        assert_ne!(done_ovf["cursor"]["epoch"], base_cursor["epoch"]);
        assert!(
            s2_ovf > 0 && s2_rec > 0,
            "sibling must advance in BOTH overflow ({s2_ovf}) and recovery ({s2_rec})"
        );
    }

    #[test]
    fn proof_impossible_item_returns_correlated_error_before_any_partial_page() {
        let mut h = open_enc_harness("prf-imp", "first");
        drop(h.ui1_a.take());
        let _ = h.ep.turn_clock(&h.clock);
        append_line(
            &h.f1,
            &user_line("s1", &h.cwd, "u-imp", &"z".repeat(530_000)),
        );
        let (err_frame, s2_c, _) = reconnect_and_drive(&mut h, "r-imp", None, "imp");
        assert_eq!(err_frame["kind"], json!("error"));
        assert_eq!(err_frame["code"], json!("CAPABILITY_UNAVAILABLE"));
        assert_eq!(err_frame["requestId"], json!("r-imp"));
        assert!(s2_c > 0);
    }

    #[test]
    fn proof_frame_sink_counts_actual_utf8_output_across_short_turns() {
        let binding = Binding {
            instance: String::from("inst-1"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        let mut eb = EnvelopeBuilder::new(&binding, &RequestId::from_str("request"), "epoch");
        let EnvelopeStep::Ready(env) =
            eb.step(&mut TurnBudget::fresh(), &mut HistoryMetrics::default())
        else {
            panic!("envelope")
        };
        let values = [json!({"text":"🌿".repeat(130_000)}), json!({"text":"end"})];
        let parts = values
            .iter()
            .map(|item| WireFrame::from_raw(serde_json::to_vec(item).unwrap()));
        let mut sink = FrameSink::new(&env, 2, PageEnd::Complete, parts).unwrap();
        let mut written = 0_usize;
        for (turn, cap) in [191_011, TURN_CAP, TURN_CAP].into_iter().enumerate() {
            observe::reset();
            let mut budget = TurnBudget::with_caps(0, 0, cap);
            let mut metrics = HistoryMetrics::default();
            let result = sink.step(&env, &mut budget, &mut metrics, 0);
            let observed = observe::seat_bytes("_unscoped").encode;
            assert_eq!(observed, cap.checked_sub(budget.encode_rem()).unwrap());
            assert_eq!(observed, metrics.page_assembly_bytes);
            assert!(observed > 0 && observed <= cap);
            written = written.saturating_add(observed);
            if let Poll::Ready(page) = result {
                assert_eq!(turn, 2);
                assert_eq!(page.encoded_len().unwrap(), written);
                assert_eq!(page.decoded_items(), values);
                return;
            }
        }
        panic!("frame did not drain");
    }

    fn build_exact_262k_pair(
        binding: &Binding,
        req: &str,
        epoch: &str,
        start_idx: usize,
    ) -> Vec<Value> {
        let mut eb = EnvelopeBuilder::new(binding, &RequestId::from_str(req), epoch);
        let (mut b, mut m) = (TurnBudget::fresh(), HistoryMetrics::default());
        let EnvelopeStep::Ready(env) = eb.step(&mut b, &mut m) else {
            panic!("envelope did not complete in fresh budget");
        };
        let mut out = Vec::with_capacity(start_idx.saturating_add(2));
        for i in 0..start_idx {
            out.push(json!({
                "id": format!("pre-{i}"), "order": i, "revision": i, "role": "user", "text": "p"
            }));
        }
        let item0 = json!({
            "id": format!("i-{start_idx}"),
            "order": start_idx,
            "revision": start_idx,
            "role": "user",
            "text": "x".repeat(130_000)
        });
        let item0_len = serde_json::to_string(&item0).unwrap().len();
        let next_idx = start_idx.saturating_add(1);
        let item1_base = json!({
            "id": format!("i-{next_idx}"),
            "order": next_idx,
            "revision": next_idx,
            "role": "user",
            "text": ""
        });
        let pad = TURN_CAP
            .saturating_sub(env.static_len())
            .saturating_sub(item0_len)
            .saturating_sub(serde_json::to_string(&item1_base).unwrap().len());
        let item1 = json!({
            "id": format!("i-{next_idx}"),
            "order": next_idx,
            "revision": next_idx,
            "role": "user",
            "text": "y".repeat(pad)
        });
        assert_eq!(
            env.static_len()
                .saturating_add(item0_len)
                .saturating_add(serde_json::to_string(&item1).unwrap().len()),
            TURN_CAP
        );
        out.push(item0);
        out.push(item1);
        out
    }

    fn verify_open_exact_262k_at_offset(binding: &Binding, target_offset: usize) {
        let start_idx = target_offset.saturating_sub(2);
        let raw_items = build_exact_262k_pair(binding, "r-exact", "e-1", start_idx);
        let mut interner = StringInterner::default();
        let mut items: Vec<Arc<CompactHistoryItem>> = raw_items
            .iter()
            .map(|v| Arc::new(CompactHistoryItem::from_value(v, &mut interner).unwrap()))
            .collect();
        let remaining = items.iter().skip(start_idx).map(|i| i.text.len()).sum();
        let mut pb = PageBuilder::new(
            binding,
            &RequestId::from_str("r-exact"),
            "e-1",
            start_idx,
            remaining,
        );
        let (mut turns, mut page) = (0_usize, None);
        for _ in 0..8 {
            turns = turns.saturating_add(1);
            observe::reset();
            let (mut turn_b, mut turn_m) = (TurnBudget::fresh(), HistoryMetrics::default());
            let step = pb.step(&mut items, &mut turn_b, &mut turn_m);
            let obs = observe::seat_bytes("_unscoped");
            assert!(
                obs.encode <= TURN_CAP,
                "open offset {target_offset} turn {turns}: overflowed cap {} > {TURN_CAP}",
                obs.encode
            );
            if let PageBuildStep::Ready { page: p, .. } = step {
                page = Some(p);
                break;
            }
        }
        assert!(
            turns >= 2,
            "open offset {target_offset} must yield on comma + var_len"
        );
        let p = page.unwrap();
        assert!(p.complete);
        assert_eq!(p.cursor["offset"], json!(target_offset));
        assert_eq!(p.decoded_items().len(), 2);
    }

    fn append_exact_262k_resume_pair(
        h: &EncHarness,
        req_id: &str,
        epoch_str: &str,
        (base_off, target_offset): (usize, usize),
    ) {
        let binding = Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        let mut eb = EnvelopeBuilder::new(&binding, &RequestId::from_str(req_id), epoch_str);
        let (mut b, mut m) = (TurnBudget::fresh(), HistoryMetrics::default());
        let EnvelopeStep::Ready(env) = eb.step(&mut b, &mut m) else {
            panic!("resume envelope did not complete");
        };
        let item0 = json!({
            "id": format!("user:u:u-ex0-{target_offset}:0"),
            "order": base_off,
            "revision": base_off,
            "role": "user",
            "text": "x".repeat(130_000)
        });
        let item0_len = serde_json::to_string(&item0).unwrap().len();
        let ord1 = base_off.saturating_add(1);
        let item1_base = json!({
            "id": format!("user:u:u-ex1-{target_offset}:0"),
            "order": ord1,
            "revision": ord1,
            "role": "user",
            "text": ""
        });
        let pad = TURN_CAP
            .saturating_sub(env.static_len())
            .saturating_sub(item0_len)
            .saturating_sub(serde_json::to_string(&item1_base).unwrap().len());
        append_line(
            &h.f1,
            &user_line(
                "s1",
                &h.cwd,
                &format!("u-ex0-{target_offset}"),
                &"x".repeat(130_000),
            ),
        );
        append_line(
            &h.f1,
            &user_line(
                "s1",
                &h.cwd,
                &format!("u-ex1-{target_offset}"),
                &"y".repeat(pad),
            ),
        );
    }

    fn verify_resume_exact_262k_at_offset(target_offset: usize) {
        let mut h = open_enc_harness(&format!("prf-r3-res-off-{target_offset}"), "roff");
        let pre_extra = target_offset.saturating_sub(3);
        for i in 1..=pre_extra {
            append_line(
                &h.f1,
                &user_line("s1", &h.cwd, &format!("u-pre-{i}"), &format!("p-{i}")),
            );
        }
        if pre_extra > 0 {
            wait_live_upserts(&mut h.ep, &h.clock, h.ui1_a.as_mut().unwrap(), pre_extra);
        }
        let base_off = target_offset.saturating_sub(2);
        let base_cursor = json!({ "epoch": h.base_snap["cursor"]["epoch"], "offset": base_off });
        drop(h.ui1_a.take());
        let _ = h.ep.turn_clock(&h.clock);

        let req_id = format!("r-res-{target_offset}");
        let epoch_str = base_cursor["epoch"].as_str().unwrap();
        append_exact_262k_resume_pair(&h, &req_id, epoch_str, (base_off, target_offset));
        let mut ui = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui, ("surface", SEAT1), &h.creds);
        ui.send(&ui.frame(
            "register",
            &json!({ "requestId": req_id, "cursor": base_cursor }),
        ));
        let (mut encode_turns, mut done) = (0_usize, None);
        for step in 0..128_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            if assert_obs_all_seats(&format!("res-off-{target_offset}"), step).encode > 0 {
                encode_turns = encode_turns.saturating_add(1);
            }
            if let Some(f) = ui
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                done = Some(f);
                break;
            }
        }
        let snap = done.expect("resume exact boundary did not complete");
        assert_eq!(snap["cursor"]["epoch"], base_cursor["epoch"]);
        assert_eq!(snap["cursor"]["offset"], json!(target_offset));
        assert_eq!(snap["items"].as_array().unwrap().len(), 2);
        assert!(encode_turns >= 2);
    }

    #[test]
    fn proof_exact_framing_boundary_commas_and_multi_page_offsets_9_and_10() {
        let binding = Binding {
            instance: String::from("inst-1"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        verify_open_exact_262k_at_offset(&binding, 9);
        verify_open_exact_262k_at_offset(&binding, 10);
        verify_resume_exact_262k_at_offset(9);
        verify_resume_exact_262k_at_offset(10);
        verify_multi_page_offsets_9_and_10_and_resume();
    }

    fn collect_open_pages(h: &mut EncHarness, ui: &mut ClientSock) -> Vec<Value> {
        let mut pages = Vec::new();
        for step in 0..256_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let _ = assert_obs_all_seats("mp-open", step);
            pages.extend(
                ui.drain()
                    .1
                    .into_iter()
                    .filter(|f| f["kind"] == json!("snapshot")),
            );
            if pages.last().is_some_and(|p| p["complete"] == json!(true)) {
                break;
            }
        }
        pages
    }

    fn verify_multi_page_offsets_9_and_10_and_resume() {
        let mut h = open_enc_harness("prf-r2-off-9-10", "off");
        for i in 1..10_usize {
            append_line(
                &h.f1,
                &user_line("s1", &h.cwd, &format!("u-mp-{i}"), &"m".repeat(62_000)),
            );
        }
        wait_live_upserts(&mut h.ep, &h.clock, h.ui1_a.as_mut().unwrap(), 9);
        drop(h.ui1_a.take());
        let _ = h.ep.turn_clock(&h.clock);

        let mut ui = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui, ("surface", SEAT1), &h.creds);
        ui.send(&ui.frame("register", &json!({ "requestId": "r-mp" })));
        let pages = collect_open_pages(&mut h, &mut ui);
        assert_eq!(pages.len(), 2, "must emit 2 pages across offsets 9 -> 10");
        assert_eq!(pages[0]["complete"], json!(false));
        assert_eq!(pages[0]["cursor"]["offset"], json!(9));
        let final_snap = pages[1].clone();
        assert_eq!(final_snap["complete"], json!(true));
        assert_eq!(final_snap["cursor"]["offset"], json!(10));
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-mp", "cursor": final_snap["cursor"] }),
        ));
        let _ = h.ep.turn_clock(&h.clock);
        drop(ui);
        let _ = h.ep.turn_clock(&h.clock);

        for i in 0..3_usize {
            append_line(
                &h.f1,
                &user_line("s1", &h.cwd, &format!("u-res-{i}"), &format!("delta-{i}")),
            );
        }
        let (res_done, _, _) =
            reconnect_and_drive(&mut h, "r-res-10", Some(&final_snap["cursor"]), "res-10");
        assert_eq!(res_done["cursor"]["offset"], json!(13));
        assert_eq!(res_done["items"].as_array().unwrap().len(), 3);
    }

    fn verify_530k_live_gap_with_sibling(h: &mut EncHarness) {
        append_line(
            &h.f1,
            &user_line("s1", &h.cwd, "u-live-530k", &"q".repeat(530_000)),
        );
        let ui1 = h.ui1_a.as_mut().unwrap();
        let (mut saw_gap, mut s2_hits) = (false, 0_usize);
        for step in 0..64_usize {
            append_line(
                &h.f2,
                &user_line("s2", &h.cwd, &format!("s2-g-{step}"), &format!("g-{step}")),
            );
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let _ = assert_obs_all_seats("live-530k", step);
            let hits = h
                .ui2
                .drain()
                .1
                .into_iter()
                .filter(|f| f["kind"] == json!("upsert"))
                .count();
            s2_hits = s2_hits.saturating_add(hits);
            if ui1.drain().1.into_iter().any(|f| {
                f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
            }) {
                saw_gap = true;
                break;
            }
        }
        assert!(
            saw_gap,
            "530k live upsert must fail with CAPABILITY_UNAVAILABLE"
        );
        assert!(
            s2_hits > 0,
            "sibling must keep advancing through 530k live gap"
        );
    }

    fn multi_block_user_row(session: &str, cwd: &str, uuid: &str, texts: &[String]) -> String {
        let blocks: Vec<Value> = texts
            .iter()
            .map(|t| json!({ "type": "text", "text": t }))
            .collect();
        json!({
            "type": "user",
            "sessionId": session,
            "cwd": cwd,
            "uuid": uuid,
            "message": { "role": "user", "content": blocks }
        })
        .to_string()
    }

    fn drain_upsert_texts(sock: &mut ClientSock) -> Vec<String> {
        sock.drain()
            .1
            .into_iter()
            .filter(|f| f["kind"] == json!("upsert"))
            .filter_map(|f| f["item"]["text"].as_str().map(ToOwned::to_owned))
            .collect()
    }

    fn hold_deferred_frame(ep: &mut ConversationEndpoint, block: WriteBlock) -> usize {
        let peer = ep
            .peers
            .values_mut()
            .find(|peer| peer.stage.client().is_some_and(|c| c.binding.seat == SEAT1))
            .unwrap();
        let held = match peer.stage.client().unwrap().ready_upsert.as_ref() {
            Some(ReadyUpsert::Validated(frame)) => frame.len(),
            _ => 0,
        };
        peer.set_write_block(block);
        held
    }

    fn drive_live_cap_collisions(
        h: &mut EncHarness,
        want_len: usize,
        block: WriteBlock,
    ) -> (Vec<String>, bool, bool, usize) {
        let mut all_texts = Vec::new();
        let (mut hit_item_cap, mut hit_byte_defer, mut s2_hits) = (false, false, 0_usize);
        let mut held_frame = 0_usize;
        for step in 0..128_usize {
            append_line(
                &h.f2,
                &user_line(
                    "s2",
                    &h.cwd,
                    &format!("s2-lc-{step}"),
                    &format!("lc-{step}"),
                ),
            );
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let obs = assert_obs_all_seats("live-caps", step);
            assert!(obs.upserts_queued <= 16 && obs.upsert_bytes_queued <= 524_288);
            hit_item_cap |= obs.upserts_queued == 16;
            if held_frame > 0 {
                assert_eq!(obs.upserts_queued, 1);
                assert_eq!(obs.encode, obs.write_scratch);
                assert!(block == WriteBlock::Open || obs.encode == 0);
                assert_eq!(obs.upsert_bytes_queued, held_frame);
                assert_eq!(hold_deferred_frame(&mut h.ep, WriteBlock::Open), 0);
                held_frame = 0;
                hit_byte_defer = true;
            }
            if obs.upserts_queued == 1 && obs.upsert_bytes_queued > 440_000 {
                assert!(obs.encode > 200_000);
                held_frame = hold_deferred_frame(&mut h.ep, block);
                assert!(
                    held_frame > 85_000
                        && obs.upsert_bytes_queued.saturating_add(held_frame) > 524_288
                );
            }
            s2_hits = s2_hits.saturating_add(drain_upsert_texts(&mut h.ui2).len());
            all_texts.extend(drain_upsert_texts(h.ui1_a.as_mut().unwrap()));
            if all_texts.len() >= want_len {
                break;
            }
        }
        (all_texts, hit_item_cap, hit_byte_defer, s2_hits)
    }

    #[test]
    fn proof_live_upsert_turn_item_and_byte_caps_and_530k_gap() {
        check_live_caps(WriteBlock::Open);
    }

    #[test]
    fn proof_live_upsert_turn_deferral_without_write_scratch() {
        check_live_caps(WriteBlock::BlockAlways);
    }

    fn check_live_caps(block: WriteBlock) {
        let mut h = open_with_history(
            "prf-r3-live-caps",
            "live",
            NativeHistory::new_with_manual_watch,
        );
        let mut want_texts: Vec<String> = (0..16_usize).map(|i| format!("s-{i}")).collect();
        want_texts.extend(["a".repeat(7_000), "\"".repeat(246_000), "c".repeat(90_000)]);
        append_line(
            &h.f1,
            &multi_block_user_row("s1", &h.cwd, "u-live-19", &want_texts),
        );
        let (all_texts, hit_item_cap, hit_byte_defer, s2_hits) =
            drive_live_cap_collisions(&mut h, want_texts.len(), block);
        assert!(
            hit_item_cap,
            "must hit exact 16-item live queue cap collision"
        );
        assert!(
            hit_byte_defer,
            "must hit exact 512 KiB live byte-cap deferral"
        );
        assert!(s2_hits > 0, "sibling SEAT2 must advance during live caps");
        assert_eq!(all_texts, want_texts);
        verify_530k_live_gap_with_sibling(&mut h);
    }
}
