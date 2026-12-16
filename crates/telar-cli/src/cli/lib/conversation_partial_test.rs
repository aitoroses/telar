#[cfg(test)]
mod tests {
    use super::super::conversation_budget::observe;
    use super::super::conversation_delivery::WriteBlock;
    use super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_turn_budget_test::tests::{PeerMeteredSource, TurnWorkMap};
    use super::super::home::files_for_dir;
    use serde_json::{Value, json};
    use std::fs::{self, OpenOptions};
    use std::io::{Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const TURN_CAP: usize = 262_144;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum QueueMode {
        BlockedUpsert,
        Direct,
    }

    fn append_raw(path: &Path, data: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(data.as_bytes()).unwrap();
        f.flush().unwrap();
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

    fn write_prefix_rows(
        routes: &Routes,
        dir: &Path,
        name: &str,
        rows: usize,
    ) -> (String, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join(name);
        let mut content = String::new();
        for i in 0..rows {
            content.push_str(&user_line("sess-1", &cwd, &format!("p-{i}"), "prefix-row"));
            content.push('\n');
        }
        fs::write(&file, content).unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "sess-1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        (cwd, file)
    }

    fn write_300k_prefix(routes: &Routes, dir: &Path, name: &str) -> (String, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join(name);
        let mut content = String::new();
        let mut idx = 0_usize;
        while content.len() < 305_000 {
            content.push_str(&user_line(
                "sess-1",
                &cwd,
                &format!("p-{idx}"),
                "prefix-row",
            ));
            content.push('\n');
            idx = idx.saturating_add(1);
        }
        fs::write(&file, content).unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "sess-1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        assert!(fs::metadata(&file).unwrap().len() >= 300_222);
        (cwd, file)
    }

    fn rewrite_unfinished_in_place(cwd: &str, file: &Path, committed: u64) -> String {
        let power = files_for_dir(Path::new(cwd)).unwrap();
        let rel = file.file_name().unwrap().to_str().unwrap();
        let before_stamp = power.regular_stamp(rel).unwrap();
        let new_text = format!("NEW_REWRITTEN_TAIL_{}", "y".repeat(280_000));
        let new_line = format!("{}\n", user_line("sess-1", cwd, "u-partial", &new_text));
        let mut f = OpenOptions::new().write(true).open(file).unwrap();
        let _ = f.seek(SeekFrom::Start(committed)).unwrap();
        f.write_all(new_line.as_bytes()).unwrap();
        let total = committed.saturating_add(u64::try_from(new_line.len()).unwrap());
        f.set_len(total).unwrap();
        f.flush().unwrap();
        drop(f);
        let after_stamp = power.regular_stamp(rel).unwrap();
        assert_eq!(after_stamp.id(), before_stamp.id());
        assert_ne!(after_stamp, before_stamp);
        new_text
    }

    fn establish_blocked_spill_and_rewrite(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        hist: &Arc<Mutex<NativeHistory>>,
        (cwd, file): (&str, &Path),
        mode: QueueMode,
    ) -> (u64, String) {
        if mode == QueueMode::BlockedUpsert {
            ep.set_client_write_block(WriteBlock::BlockAlways);
            let row = user_line("sess-1", cwd, "u-blk", "queued-before-spill");
            append_raw(file, &format!("{row}\n"));
            for _ in 0..16 {
                let _ = ep.turn_clock(clock);
            }
        }
        let committed = fs::metadata(file).unwrap().len();
        let (before, _) = hist.lock().unwrap().metrics_snapshot();
        let old_text = format!("OLD_STALE_SPILL_{}", "x".repeat(550_000));
        append_raw(file, &user_line("sess-1", cwd, "u-partial", &old_text));
        let mut spilled = false;
        for _ in 0..16 {
            let _ = ep.turn_clock(clock);
            let history = hist.lock().unwrap();
            let (now, _) = history.metrics_snapshot();
            if now.read_bytes >= before.read_bytes.saturating_add(TURN_CAP)
                && history.retained_js_bytes() > 0
            {
                spilled = true;
                break;
            }
        }
        assert!(
            spilled,
            "unfinished record must have a live stage after 256 KiB of input"
        );
        let new_text = rewrite_unfinished_in_place(cwd, file, committed);
        (committed, new_text)
    }

    fn collect_upserts(ui: &mut ClientSock, dst: &mut Vec<String>) {
        let items = ui
            .drain()
            .1
            .into_iter()
            .filter(|f| f["kind"] == json!("upsert"))
            .filter_map(|f| f["item"]["text"].as_str().map(ToOwned::to_owned));
        dst.extend(items);
    }

    fn drain_rewritten_upserts(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        turn_work: &TurnWorkMap,
        ui: &mut ClientSock,
        max_turns: usize,
    ) -> (Vec<String>, usize, usize, usize) {
        let mut texts = Vec::new();
        let mut total_hash = 0_usize;
        let mut max_read = 0_usize;
        let mut max_hash = 0_usize;
        let mut max_encode = 0_usize;
        for _ in 0..max_turns {
            turn_work.lock().unwrap().clear();
            observe::reset();
            let _ = ep.turn_clock(clock);
            let w = turn_work
                .lock()
                .unwrap()
                .get(SEAT1)
                .copied()
                .unwrap_or_default();
            let obs = observe::seat_bytes(SEAT1);
            max_read = max_read.max(w.read).max(obs.read);
            max_hash = max_hash.max(w.hash).max(obs.total_hash());
            max_encode = max_encode.max(obs.total_encode());
            total_hash = total_hash.saturating_add(obs.hash);
            collect_upserts(ui, &mut texts);
            if texts.iter().any(|t| t.starts_with("NEW_REWRITTEN_TAIL_")) {
                break;
            }
        }
        assert!(
            max_encode <= TURN_CAP,
            "independent observed encode exceeded cap: {max_encode} > {TURN_CAP}"
        );
        (texts, total_hash, max_read, max_hash)
    }

    #[test]
    fn proof_observation_free_and_catchup_partial_record_rewrite_send_first() {
        let (root, sock_dir) = (
            scratch("prf-f2-send-first").unwrap(),
            socket_dir("prf-f2-send-first").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file) = write_prefix_rows(&routes, &root.join("tr"), "send.jsonl", 32);
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let (source, turn_work) = PeerMeteredSource::new(Arc::clone(&hist));
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui, ("surface", SEAT1), &creds);
        drop(register_and_ack(&mut ep, &clock, &mut ui, "r-1", None));

        let (committed, expected) = establish_blocked_spill_and_rewrite(
            &mut ep,
            &clock,
            &hist,
            (&cwd, &file),
            QueueMode::BlockedUpsert,
        );
        ep.set_client_write_block(WriteBlock::Open);
        let (texts, total_hash, max_read, max_hash) =
            drain_rewritten_upserts(&mut ep, &clock, &turn_work, &mut ui, 48);
        assert!(
            texts.iter().all(|t| !t.contains("OLD_STALE_SPILL_")),
            "stale partial bytes leaked to endpoint"
        );
        assert!(
            texts.iter().any(|t| t == &expected),
            "rewritten record never arrived cleanly; got {} items",
            texts.len()
        );
        assert!(
            max_read <= TURN_CAP && max_hash <= TURN_CAP,
            "turn work exceeded cap: read={max_read} hash={max_hash}"
        );
        let committed_usize = usize::try_from(committed).unwrap();
        let tail_len =
            usize::try_from(fs::metadata(&file).unwrap().len()).unwrap() - committed_usize;
        assert!(
            total_hash <= committed_usize + tail_len + 1_024,
            "committed prefix hashed more than once: {total_hash} vs {}",
            committed_usize + tail_len
        );
    }

    fn verify_append_and_corrupt_controls(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        (cwd, file): (&str, &Path),
    ) {
        append_raw(
            file,
            &format!("{}\n", user_line("sess-1", cwd, "u-ctrl", "append-ok")),
        );
        assert!((0..24).any(|_| {
            let _ = ep.turn_clock(clock);
            ui.drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!("append-ok"))
        }));

        let mut corrupt = OpenOptions::new().write(true).open(file).unwrap();
        let _ = corrupt.seek(SeekFrom::Start(0)).unwrap();
        corrupt.write_all(b"Z").unwrap();
        corrupt.flush().unwrap();
        append_raw(
            file,
            &format!("{}\n", user_line("sess-1", cwd, "u-after-corrupt", "bad")),
        );
        assert!((0..24).any(|_| {
            let _ = ep.turn_clock(clock);
            ui.drain().1.into_iter().any(|f| {
                f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
            })
        }));
    }

    #[test]
    fn proof_observation_free_and_catchup_partial_record_rewrite_tail_first_and_controls() {
        let (root, sock_dir) = (
            scratch("prf-f2-tail-first").unwrap(),
            socket_dir("prf-f2-tail-first").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file) = write_300k_prefix(&routes, &root.join("tr"), "tail.jsonl");
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let (source, turn_work) = PeerMeteredSource::new(Arc::clone(&hist));
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui, ("surface", SEAT1), &creds);
        drop(register_and_ack(&mut ep, &clock, &mut ui, "r-1", None));

        let (committed, expected) = establish_blocked_spill_and_rewrite(
            &mut ep,
            &clock,
            &hist,
            (&cwd, &file),
            QueueMode::Direct,
        );
        let (texts, total_hash, max_read, max_hash) =
            drain_rewritten_upserts(&mut ep, &clock, &turn_work, &mut ui, 48);
        assert!(texts.iter().all(|t| !t.contains("OLD_STALE_SPILL_")));
        assert_eq!(texts, vec![expected]);
        assert!(
            max_read <= TURN_CAP && max_hash <= TURN_CAP,
            "turn work exceeded cap: read={max_read} hash={max_hash}"
        );
        let committed_usize = usize::try_from(committed).unwrap();
        let tail_len =
            usize::try_from(fs::metadata(&file).unwrap().len()).unwrap() - committed_usize;
        assert!(
            total_hash <= committed_usize + tail_len + 1_024,
            "300k prefix hashed more than once: {total_hash} vs {}",
            committed_usize + tail_len
        );
        verify_append_and_corrupt_controls(&mut ep, &clock, &mut ui, (&cwd, &file));
    }

    fn drive_post_read_stamp_races(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        (cwd, file): (&str, &Path),
    ) -> (bool, bool) {
        let (mut saw_gap, mut saw_discarded_read) = (false, false);
        for step in 0..8_usize {
            let (file_clone, cwd_clone) = (file.to_path_buf(), cwd.to_owned());
            observe::set_post_read_hook(Some(Box::new(move || {
                append_raw(
                    &file_clone,
                    &format!(
                        "{}\n",
                        user_line("sess-1", &cwd_clone, &format!("u-race-{step}"), "race")
                    ),
                );
            })));
            observe::reset();
            let _ = ep.turn_clock(clock);
            let obs = observe::seat_bytes(SEAT1);
            assert!(
                obs.read <= TURN_CAP,
                "step {step}: read {} > {TURN_CAP}",
                obs.read
            );
            if obs.read == TURN_CAP {
                saw_discarded_read = true;
            }
            if ui.drain().1.into_iter().any(|f| {
                f["kind"] == json!("error") && f["code"] == json!("CAPABILITY_UNAVAILABLE")
            }) {
                saw_gap = true;
                break;
            }
        }
        observe::set_post_read_hook(None);
        (saw_discarded_read, saw_gap)
    }

    fn drain_split_replies(ui: &mut ClientSock, kinds: &mut Vec<String>) {
        for f in ui.drain().1 {
            let key = if f["kind"] == "error" { "code" } else { "kind" };
            kinds.push(f[key].as_str().unwrap().to_owned());
        }
    }

    fn split_append_witness(races: usize) -> Vec<String> {
        let (root, sock_dir) = (
            scratch("short-append").unwrap(),
            socket_dir("short-append").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file) = write_prefix_rows(&routes, &root.join("tr"), "verify.jsonl", 6);
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let (source, _) = PeerMeteredSource::new(Arc::clone(&hist));
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui, ("surface", SEAT1), &creds);
        drop(register_and_ack(&mut ep, &clock, &mut ui, "r-1", None));

        let first = user_line("sess-1", &cwd, "u-one", "one");
        let second = user_line("sess-1", &cwd, "u-two", "two");
        let (a, b) = first.split_at(first.len() / 2);
        let (c, d) = second.split_at(second.len() / 2);
        append_raw(&file, a);
        let mut writes = [b, "\n", c, d, "\n"].into_iter();
        let mut kinds = Vec::new();
        for _ in 0..races {
            let path = file.clone();
            let piece = writes.next().unwrap().to_owned();
            observe::set_post_read_hook(Some(Box::new(move || append_raw(&path, &piece))));
            let _ = ep.turn_clock(&clock);
            assert!(!observe::fire_post_read_hook());
            drain_split_replies(&mut ui, &mut kinds);
        }
        for piece in writes {
            append_raw(&file, piece);
        }
        for _ in 0..24 {
            let _ = ep.turn_clock(&clock);
            drain_split_replies(&mut ui, &mut kinds);
        }
        kinds
    }

    #[test]
    fn small_split_append_collides_with_prefix_verification() {
        assert_eq!(split_append_witness(0), ["upsert", "upsert"]);
        assert_eq!(split_append_witness(1), ["upsert", "upsert"]);
        assert_eq!(split_append_witness(3), ["CAPABILITY_UNAVAILABLE"]);
    }

    #[test]
    fn proof_discarded_read_charged_and_verify_retries_preserved() {
        let (root, sock_dir) = (
            scratch("prf-r2-discarded-read").unwrap(),
            socket_dir("prf-r2-discarded-read").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file) = write_300k_prefix(&routes, &root.join("tr"), "verify.jsonl");
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let (source, _) = PeerMeteredSource::new(Arc::clone(&hist));
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui, ("surface", SEAT1), &creds);
        drop(register_and_ack(&mut ep, &clock, &mut ui, "r-1", None));

        append_raw(
            &file,
            &format!("{}\n", user_line("sess-1", &cwd, "u-trig-0", "t0")),
        );
        let (saw_discarded_read, saw_gap) =
            drive_post_read_stamp_races(&mut ep, &clock, &mut ui, (&cwd, &file));
        assert!(saw_discarded_read);
        assert!(saw_gap);
    }
}
