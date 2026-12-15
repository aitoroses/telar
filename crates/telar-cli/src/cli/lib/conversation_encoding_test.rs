#[cfg(test)]
mod tests {
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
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

    fn drive_encoded_resume(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        turn_work: &TurnWorkMap,
        (ui1, ui2): (&mut ClientSock, &mut ClientSock),
        (cwd, file2, tag): (&str, &Path, &str),
    ) -> (Value, Vec<String>, usize) {
        let mut s2_hits = 0_usize;
        let mut raw_snaps = Vec::new();
        let mut done = None;
        let mut max_read = 0_usize;
        let mut max_hash = 0_usize;
        for step in 0..192_usize {
            let text = format!("sib-{tag}-{step}");
            append_line(
                file2,
                &user_line("s2", cwd, &format!("s2-{tag}-{step}"), &text),
            );
            turn_work.lock().unwrap().clear();
            let _ = ep.turn_clock(clock);
            let w = turn_work
                .lock()
                .unwrap()
                .get(SEAT1)
                .copied()
                .unwrap_or_default();
            assert!(
                w.encode <= TURN_CAP,
                "{tag} turn {step}: SEAT1 encode {} > {TURN_CAP}",
                w.encode
            );
            max_read = max_read.max(w.read);
            max_hash = max_hash.max(w.hash);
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
        assert!(
            max_read <= TURN_CAP && max_hash <= TURN_CAP,
            "{tag}: SEAT1 max read/hash ({max_read},{max_hash}) > {TURN_CAP}"
        );
        (done.expect("resume did not terminate"), raw_snaps, s2_hits)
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
        let (done, raw_snaps, s2_hits) = drive_encoded_resume(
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
    ) -> (Value, usize) {
        let mut ui = ClientSock::connect(h.ep.socket());
        handshake(&mut h.ep, &h.clock, &mut ui, ("surface", SEAT1), &h.creds);
        let body = cursor.map_or_else(
            || json!({ "requestId": req }),
            |c| json!({ "requestId": req, "cursor": c }),
        );
        ui.send(&ui.frame("register", &body));
        let (done, _, hits) = drive_encoded_resume(
            &mut h.ep,
            &h.clock,
            &h.turn_work,
            (&mut ui, &mut h.ui2),
            (&h.cwd, &h.f2, tag),
        );
        drop(ui);
        let _ = h.ep.turn_clock(&h.clock);
        (done, hits)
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
        let (done_300k, s2_a) = reconnect_and_drive(&mut h, "r-300k", Some(&base_cursor), "300k");
        assert_eq!(done_300k["kind"], json!("snapshot"));
        assert_eq!(done_300k["cursor"]["epoch"], base_cursor["epoch"]);
        assert_eq!(done_300k["items"][0]["text"], json!(first_300k));
        assert!(s2_a > 0);

        for i in 0..3_usize {
            let payload = "d".repeat(120_000);
            append_line(
                &h.f1,
                &user_line("s1", &h.cwd, &format!("u-ovf-{i}"), &payload),
            );
        }
        let (done_ovf, s2_b) = reconnect_and_drive(&mut h, "r-ovf", Some(&base_cursor), "ovf");
        assert_eq!(done_ovf["kind"], json!("snapshot"));
        assert_ne!(done_ovf["cursor"]["epoch"], base_cursor["epoch"]);
        assert!(s2_b > 0);

        append_line(
            &h.f1,
            &user_line("s1", &h.cwd, "u-imp", &"z".repeat(530_000)),
        );
        let (err_frame, s2_c) = reconnect_and_drive(&mut h, "r-imp", None, "imp");
        assert_eq!(err_frame["kind"], json!("error"));
        assert_eq!(err_frame["code"], json!("CAPABILITY_UNAVAILABLE"));
        assert_eq!(err_frame["requestId"], json!("r-imp"));
        assert!(s2_c > 0);
    }
}
