#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_index::HistoryMetrics;
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_page_writer::{
        EnvelopeBuilder, EnvelopeStep, PageBuildStep, PageBuilder,
    };
    use super::super::conversation_turn_budget_test::tests::{PeerMeteredSource, TurnWorkMap};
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
        for _ in 0..64 {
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
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, f1, f2) = setup_two_seats(&routes, &root.join("tr"), prefix);
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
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
    fn proof_bounded_work_bursts_encoding_oversized_first_impossible_and_overflow_fallback() {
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

    fn build_exact_262k_items(binding: &Binding) -> Vec<Value> {
        let mut eb = EnvelopeBuilder::new(binding, "r-exact", "e-1");
        let (mut b, mut m) = (TurnBudget::fresh(), HistoryMetrics::default());
        let EnvelopeStep::Ready(env) = eb.step(&mut b, &mut m) else {
            panic!("envelope did not complete in fresh budget");
        };
        let item0 = json!({
            "id": "i-0", "order": 0, "revision": 0, "role": "user", "text": "x".repeat(130_000)
        });
        let item0_len = serde_json::to_string(&item0).unwrap().len();
        let item1_base = json!({
            "id": "i-1", "order": 1, "revision": 1, "role": "user", "text": ""
        });
        let pad = TURN_CAP
            .saturating_sub(env.static_len())
            .saturating_sub(item0_len)
            .saturating_sub(serde_json::to_string(&item1_base).unwrap().len());
        let item1 = json!({
            "id": "i-1", "order": 1, "revision": 1, "role": "user", "text": "y".repeat(pad)
        });
        assert_eq!(
            env.static_len()
                .saturating_add(item0_len)
                .saturating_add(serde_json::to_string(&item1).unwrap().len()),
            TURN_CAP
        );
        vec![item0, item1]
    }

    #[test]
    fn proof_exact_framing_boundary_commas_and_multi_page_offsets_9_and_10() {
        let binding = Binding {
            instance: String::from("inst-1"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from(SEAT1),
            generation: String::from("gen-1"),
        };
        let items = build_exact_262k_items(&binding);
        let mut pb = PageBuilder::new(&binding, "r-exact", "e-1", 0);
        let (mut turns, mut page) = (0_usize, None);
        for _ in 0..8 {
            turns = turns.saturating_add(1);
            observe::reset();
            let (mut turn_b, mut turn_m) = (TurnBudget::fresh(), HistoryMetrics::default());
            let step = pb.step(&items, &mut turn_b, &mut turn_m);
            let obs = observe::seat_bytes("_unscoped");
            assert!(
                obs.encode <= TURN_CAP,
                "turn {turns}: comma/framing overflowed cap: {} > {TURN_CAP}",
                obs.encode
            );
            if let PageBuildStep::Ready { page: p, .. } = step {
                page = Some(p);
                break;
            }
        }
        assert!(turns >= 2, "262,144 body + comma + var framing must yield");
        assert!(page.unwrap().complete);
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

    fn drain_remaining_live_texts(h: &mut EncHarness, all_texts: &mut Vec<String>) {
        let ui1 = h.ui1_a.as_mut().unwrap();
        for step in 0..32_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            let _ = assert_obs_all_seats("live-drain-rest", step);
            let items = ui1
                .drain()
                .1
                .into_iter()
                .filter(|f| f["kind"] == json!("upsert"))
                .filter_map(|f| f["item"]["text"].as_str().map(ToOwned::to_owned));
            all_texts.extend(items);
            if all_texts.len() >= 17 {
                break;
            }
        }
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

    #[test]
    fn proof_live_upsert_turn_item_and_byte_caps_and_530k_gap() {
        let mut h = open_enc_harness("prf-r2-live-caps", "live");
        let big = "k".repeat(300_000);
        append_line(&h.f1, &user_line("s1", &h.cwd, "u-live-big", &big));
        let mut started_big = false;
        for step in 0..32_usize {
            observe::reset();
            let _ = h.ep.turn_clock(&h.clock);
            if assert_obs_all_seats("live-big-start", step).encode > 0 {
                assert_eq!(h.ui1_a.as_mut().unwrap().drain().1.len(), 0);
                started_big = true;
                break;
            }
        }
        assert!(
            started_big,
            "300k live upsert must start encoding on Turn 1"
        );
        for i in 0..16_usize {
            append_line(
                &h.f1,
                &user_line("s1", &h.cwd, &format!("u-live-s-{i}"), &format!("s-{i}")),
            );
        }
        observe::reset();
        let _ = h.ep.turn_clock(&h.clock);
        assert!(assert_obs_all_seats("live-drain-turn2", 0).encode > 0);
        let turn2_upserts: Vec<(usize, Value)> = drain_raw_lines(h.ui1_a.as_mut().unwrap())
            .into_iter()
            .filter_map(|l| {
                let len = l.len();
                let v: Value = serde_json::from_str(&l).ok()?;
                (v["kind"] == json!("upsert")).then_some((len, v))
            })
            .collect();
        let turn2_bytes: usize = turn2_upserts.iter().map(|(l, _)| *l).sum();
        assert!(turn2_upserts.len() <= 16 && turn2_bytes <= 524_288);
        let mut all_texts: Vec<String> = turn2_upserts
            .into_iter()
            .filter_map(|(_, v)| v["item"]["text"].as_str().map(ToOwned::to_owned))
            .collect();
        drain_remaining_live_texts(&mut h, &mut all_texts);
        assert_eq!(all_texts.len(), 17);
        assert_eq!(all_texts[0], big);
        for i in 0..16_usize {
            assert_eq!(all_texts[i + 1], format!("s-{i}"));
        }
        verify_530k_live_gap_with_sibling(&mut h);
    }
}
