#[cfg(test)]
mod tests {
    use super::super::conversation_allocation_test::{measure_storage, opt_out};
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TURN_ENCODE_CAP, TURN_HASH_CAP, TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::conversation_turn_budget_test::tests::{PeerMeteredSource, TurnWorkMap};
    use super::super::conversation_wire::{Decoder, ReadyUpsert};
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const MAX_STAGED_BYTES: usize = 1_048_576;

    fn binding_for(seat: &str, gen_id: &str) -> Binding {
        Binding {
            instance: String::from("acme"),
            surface: String::from(CHAT),
            seat: seat.to_owned(),
            generation: gen_id.to_owned(),
        }
    }

    fn append_raw(path: &Path, text: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(text.as_bytes()).unwrap();
        f.flush().unwrap();
    }

    fn near_limit_500_row(cwd: &str, uuid: &str, tag: &str) -> String {
        let pad = "x".repeat(2_050);
        let blocks: Vec<Value> = (0..500_usize)
            .map(|i| json!({ "type": "text", "text": format!("{tag}{i}-{pad}") }))
            .collect();
        format!(
            "{}\n",
            json!({
                "sessionId": "s1",
                "cwd": cwd,
                "timestamp": "2026-12-14T10:00:00.000Z",
                "type": "user",
                "uuid": uuid,
                "message": { "role": "user", "content": blocks }
            })
        )
    }

    fn assert_seats_bounded(tag: &str, step: usize) {
        assert_eq!(
            observe::seat_bytes("_unscoped").total_encode(),
            0,
            "{tag} step {step}: unscoped encode bytes"
        );
        for (seat, rec) in observe::snapshot() {
            assert!(
                rec.total_encode() <= TURN_ENCODE_CAP,
                "{tag} step {step} seat {seat}: encode {} > {TURN_ENCODE_CAP} ({rec:?})",
                rec.total_encode()
            );
            assert!(
                rec.total_hash() <= TURN_HASH_CAP,
                "{tag} step {step} seat {seat}: hash {} > {TURN_HASH_CAP}",
                rec.total_hash()
            );
        }
    }

    struct EpFixture {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        hist: Arc<Mutex<NativeHistory>>,
        creds: PathBuf,
        cwd: String,
        f1: PathBuf,
    }

    fn open_ep_fixture(label: &str, s1_body: &str, s2_body: &str) -> EpFixture {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (f1, f2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        fs::write(&f1, s1_body.replace("__CWD__", &cwd)).unwrap();
        fs::write(&f2, s2_body.replace("__CWD__", &cwd)).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &f1.display().to_string()),
        );
        set_test_route(
            &routes,
            SEAT2,
            "gen-2",
            "s2",
            (&cwd, &cwd, &f2.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let turn: TurnWorkMap = Arc::new(Mutex::new(BTreeMap::new()));
        let ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth,
            Box::new(PeerMeteredSource {
                hist: Arc::clone(&hist),
                turn,
            }),
        )
        .unwrap();
        EpFixture {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock: ManualClock::new(TimestampMs::new(1_000)),
            hist,
            creds,
            cwd,
            f1,
        }
    }

    fn handle_snapshot_frame(
        f: &Value,
        ui: &mut ClientSock,
        items: &mut Vec<Value>,
    ) -> Option<Value> {
        if f["kind"] != json!("snapshot") {
            return None;
        }
        items.extend(f["items"].as_array()?.iter().cloned());
        if f["complete"] == json!(true) {
            return Some(f["cursor"].clone());
        }
        ui.send(&ui.frame(
            "register",
            &json!({ "requestId": f["requestId"], "cursor": f["cursor"] }),
        ));
        None
    }

    fn drain_snapshot_step(ui: &mut ClientSock, items: &mut Vec<Value>) -> Option<Value> {
        for f in ui.drain().1 {
            if let Some(cur) = handle_snapshot_frame(&f, ui, items) {
                return Some(cur);
            }
        }
        None
    }

    fn collect_snapshot_tracked(
        fx: &mut EpFixture,
        ui: &mut ClientSock,
        tag: &str,
    ) -> (Vec<Value>, Value, usize) {
        let mut items = Vec::new();
        let mut peak_rust = 0_usize;
        for step in 0..800_usize {
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            assert_seats_bounded(tag, step);
            peak_rust = peak_rust.max(fx.hist.lock().unwrap().reducer_retained_bytes_for_test());
            if let Some(cur) = opt_out(|| drain_snapshot_step(ui, &mut items)) {
                return (items, cur, peak_rust);
            }
        }
        panic!(
            "{tag}: snapshot never completed (got {} items)",
            items.len()
        );
    }

    fn drain_upsert_frames(ui: &mut ClientSock, out: &mut Vec<Value>, tag: &str) {
        for f in ui.drain().1 {
            assert_ne!(f["kind"], json!("error"), "{tag}: unexpected error {f}");
            if f["kind"] == json!("upsert") {
                out.push(f["item"].clone());
            }
        }
    }

    fn collect_upserts_tracked(
        fx: &mut EpFixture,
        ui: &mut ClientSock,
        want: usize,
        tag: &str,
    ) -> (Vec<Value>, usize) {
        let mut out = Vec::new();
        let mut peak_rust = 0_usize;
        for step in 0..1_200_usize {
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            assert_seats_bounded(tag, step);
            peak_rust = peak_rust.max(fx.hist.lock().unwrap().reducer_retained_bytes_for_test());
            opt_out(|| drain_upsert_frames(ui, &mut out, tag));
            if out.len() >= want {
                return (out, peak_rust);
            }
        }
        panic!("{tag}: got {}/{want} upserts", out.len());
    }

    fn assert_500_near_limit(items: &[Value], uuid: &str, tag: &str, rev: u64) {
        let pad = "x".repeat(2_050);
        assert_eq!(items.len(), 500);
        for (i, item) in items.iter().enumerate() {
            assert_eq!(item["id"], json!(format!("user:u:{uuid}:{i}")));
            assert_eq!(item["order"], json!(i));
            assert_eq!(item["revision"], json!(rev));
            assert_eq!(item["text"], json!(format!("{tag}{i}-{pad}")));
        }
    }

    fn assert_stage_and_rust_peaks(tag: &str, peak_rust: usize) {
        let (live, peak_js) = observe::stage_retained_snapshot();
        assert_eq!(live, 0, "{tag}: live js retained {live}");
        assert!(peak_js <= MAX_STAGED_BYTES, "{tag}: js peak {peak_js}");
        assert!(
            peak_rust <= MAX_STAGED_BYTES,
            "{tag}: rust peak {peak_rust}"
        );
        let (commit_peak, index_peak, stream_peak) = observe::rust_history_peaks();
        assert!(
            commit_peak <= 1_400_000,
            "{tag}: commit peak {commit_peak} > 1400000"
        );
        assert!(
            index_peak <= 100_000,
            "{tag}: index peak {index_peak} > 100000"
        );
        assert!(
            stream_peak <= 1_400_000,
            "{tag}: stream peak {stream_peak} > 1400000"
        );
    }

    fn padded_block_row(cwd: &str, uuid: &str, tag: &str, count: usize, target: usize) -> String {
        let mut blocks: Vec<String> = (0..count).map(|i| format!("{tag}{i}-")).collect();
        let make = |bs: &[String]| {
            let content: Vec<Value> = bs
                .iter()
                .map(|t| json!({ "type": "text", "text": t }))
                .collect();
            format!(
                "{}\n",
                json!({
                    "sessionId": "s1",
                    "cwd": cwd,
                    "timestamp": "2026-12-14T10:00:00.000Z",
                    "type": "user",
                    "uuid": uuid,
                    "message": { "role": "user", "content": content }
                })
            )
        };
        let pad = target.checked_sub(make(&blocks).len()).unwrap();
        let per = pad.checked_div(count).unwrap();
        let rem = pad.checked_rem(count).unwrap();
        for (i, b) in blocks.iter_mut().enumerate() {
            b.push_str(&"x".repeat(per.saturating_add(usize::from(i < rem))));
        }
        let row = make(&blocks);
        assert_eq!(row.len(), target);
        row
    }

    fn verify_near_limit_reconn(fx: &mut EpFixture, uuid: &str) {
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-reconn" })));
        let (reconn, _, _) =
            assert_range_storage(|| collect_snapshot_tracked(fx, &mut ui2, "r3-f1-reconn"));
        assert_500_near_limit(&reconn, uuid, "b", 1);
    }

    fn assert_stream_retained_bounded(fx: &EpFixture, tag: &str) {
        let retained = fx.hist.lock().unwrap().metrics_snapshot().1;
        assert!(
            retained <= 1_400_000,
            "{tag}: retained {retained} > 1400000"
        );
    }

    #[test]
    fn history_bridge_wire_r3_near_limit_500_block_row_open_rev_reconnect() {
        let uuid = "字".repeat(1_000);
        let row1 = near_limit_500_row("__CWD__", &uuid, "a");
        assert!(row1.len() > 1_040_000 && row1.len() <= MAX_STAGED_BYTES);
        let s2 = format!("{}\n", user_line("s2", "__CWD__", "s2-0", "ok"));
        let _tracking = observe::track_rust_peaks();
        observe::reset_rust_alloc_peaks();
        let mut fx = open_ep_fixture("r3-f1", &row1, &s2);
        observe::reset_stage_retained();
        observe::reset_rust_history_peaks();
        let mut ui1 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui1.send(&ui1.frame("register", &json!({ "requestId": "r-open" })));
        let (open_items, cur, peak_rust_open) =
            assert_range_storage(|| collect_snapshot_tracked(&mut fx, &mut ui1, "r3-f1-open"));
        assert_500_near_limit(&open_items, &uuid, "a", 0);
        assert_stage_and_rust_peaks("r3-f1-open", peak_rust_open);
        assert_stream_retained_bounded(&fx, "r3-f1-open");
        ui1.send(&ui1.frame("ack", &json!({ "requestId": "r-open", "cursor": cur })));
        let _ = fx.ep.turn_clock(&fx.clock);
        let state_before = projection_bytes(&fx);
        observe::reset_stage_retained();
        observe::reset_rust_history_peaks();
        append_raw(&fx.f1, &near_limit_500_row(&fx.cwd, &uuid, "b"));
        let (rev_items, peak_rust_rev) =
            assert_range_storage(|| collect_upserts_tracked(&mut fx, &mut ui1, 500, "r3-f1-rev"));
        assert_500_near_limit(&rev_items, &uuid, "b", 1);
        assert_stage_and_rust_peaks("r3-f1-rev", peak_rust_rev);
        assert_stream_retained_bounded(&fx, "r3-f1-rev");
        let rev_state = projection_bytes(&fx).saturating_sub(state_before);
        assert!(rev_state < 1_300_000, "rev state {rev_state} expanded keys");
        drop(ui1);
        let _ = fx.ep.turn_clock(&fx.clock);
        verify_near_limit_reconn(&mut fx, &uuid);
        assert_allocation_sites_compact();
    }

    fn drive_cancelled_300k_register(fx: &mut EpFixture) {
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let wire = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": "c".repeat(300_000) }))
        );
        let bytes = wire.as_bytes();
        let (mut off, mut staged_bytes, mut staged) = (0_usize, 0_usize, false);
        for step in 0..256_usize {
            if off < bytes.len() {
                let end = off.saturating_add(4_096).min(bytes.len());
                ui.send_raw_nonblocking(&bytes[off..end], &mut off);
            }
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            assert_seats_bounded("r3-f2-partial", step);
            staged_bytes = staged_bytes.saturating_add(observe::seat_bytes(SEAT1).encode);
            if staged_bytes > 200_000 && off < bytes.len() {
                staged = true;
                break;
            }
        }
        assert!(staged, "300k register must stage non-final chunk");
        drop(ui);
        let mut saw_drop = false;
        for step in 0..16_usize {
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            assert_seats_bounded("r3-f2-cancel", step);
            if observe::seat_bytes(SEAT1).encode > 0 {
                assert!(step > 0, "reaping must not mint a second turn budget");
                saw_drop = true;
                break;
            }
        }
        assert!(saw_drop, "cancelled validation must run budgeted dropBuf");
    }

    #[test]
    fn history_bridge_turn_budget_r3_300k_register_and_cancelled_validation() {
        let seed = format!("{}\n", user_line("s1", "__CWD__", "u0", "seed"));
        let mut fx = open_ep_fixture(
            "r3-f2",
            &seed,
            &format!("{}\n", user_line("s2", "__CWD__", "s2-0", "ok")),
        );
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        let req300 = "r".repeat(300_000);
        let wire = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": req300 }))
        );
        let bytes = wire.as_bytes();
        let mut off = 0_usize;
        let mut got_snap = false;
        for step in 0..ClientSock::drain_turns(128, bytes.len().saturating_mul(2)) {
            if off < bytes.len() {
                let end = off.saturating_add(4_096).min(bytes.len());
                ui.send_raw_nonblocking(&bytes[off..end], &mut off);
            }
            observe::reset();
            let _ = fx.ep.turn_clock(&fx.clock);
            assert_seats_bounded("r3-f2-reg300", step);
            if ui.drain().1.iter().any(|f| f["kind"] == json!("snapshot")) {
                got_snap = true;
                break;
            }
        }
        assert!(
            got_snap,
            "300k register must complete within per-turn encode budget"
        );
        drop(ui);
        let _ = fx.ep.turn_clock(&fx.clock);
        drive_cancelled_300k_register(&mut fx);
    }

    type PendingUpsert = Arc<Mutex<Option<(Value, Value)>>>;

    struct FocusChurnSource {
        s1_pending: PendingUpsert,
        s2_pending: PendingUpsert,
    }

    impl SnapshotSource for FocusChurnSource {
        fn page(
            &mut self,
            binding: &Binding,
            _: StreamOwner,
            _: (&str, Option<&Value>),
            _: &mut TurnBudget,
        ) -> Paged {
            let item = json!({
                "id": format!("user:u:{}:0", binding.seat),
                "order": 0,
                "revision": 0,
                "role": "user",
                "text": "seed"
            });
            Paged::Ready(super::super::conversation_endpoint::Page {
                items: vec![item],
                cursor: json!({ "epoch": "ep-focus", "offset": 1 }),
                complete: true,
                encoded_line: None,
                lease: None,
            })
        }

        fn changes(
            &mut self,
            binding: &Binding,
            _: StreamOwner,
            _: &mut TurnBudget,
        ) -> Option<super::super::conversation_endpoint::Upserts> {
            let slot = if binding.seat == SEAT1 {
                &self.s1_pending
            } else {
                &self.s2_pending
            };
            Some(
                slot.lock()
                    .unwrap()
                    .take()
                    .into_iter()
                    .map(|(c, v)| (c, v.into()))
                    .collect(),
            )
        }

        fn has_pending_work(&self, binding: &Binding, _: StreamOwner) -> bool {
            let slot = if binding.seat == SEAT1 {
                &self.s1_pending
            } else {
                &self.s2_pending
            };
            slot.lock().unwrap().is_some()
        }
    }

    fn connect_and_ack_ep(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
        seat: &str,
        req: &str,
    ) -> ClientSock {
        let mut ui = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui, ("surface", seat), creds);
        ui.send(&ui.frame("register", &json!({ "requestId": req })));
        let mut cur = None;
        for step in 0..32_usize {
            observe::reset();
            let _ = ep.turn_clock(clock);
            assert_seats_bounded(req, step);
            if let Some(f) = ui
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                cur = Some(f["cursor"].clone());
                break;
            }
        }
        let cursor = cur.expect("snapshot must arrive");
        ui.send(&ui.frame("ack", &json!({ "requestId": req, "cursor": cursor })));
        let _ = ep.turn_clock(clock);
        ui
    }

    fn absorb_focus_frames(
        ui: &mut ClientSock,
        lead: &mut Option<Value>,
        snap: &mut Option<Value>,
    ) {
        for f in ui.drain().1 {
            if f["kind"] == json!("focus") {
                *lead = Some(f);
            } else if f["kind"] == json!("snapshot") && f["complete"] == json!(true) {
                *snap = Some(f);
            }
        }
    }

    fn await_focus_lead_and_snap(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
    ) -> (Value, Value) {
        let (mut lead, mut snap) = (None, None);
        for step in 0..32_usize {
            observe::reset();
            let _ = ep.turn_clock(clock);
            assert_seats_bounded("r3-f4-focus", step);
            absorb_focus_frames(ui, &mut lead, &mut snap);
            if let (Some(l), Some(s)) = (&lead, &snap) {
                return (l.clone(), s.clone());
            }
        }
        panic!("focus lead and snapshot must arrive");
    }

    fn staged_upsert(ep: &ConversationEndpoint) -> (u64, u64, String) {
        for (owner, p) in &ep.peers {
            if let Some(c) = p.stage.client()
                && c.binding.seat == SEAT1
                && let Some((id, prefix)) =
                    c.ready_upsert.as_ref().and_then(ReadyUpsert::staged_prefix)
            {
                assert_eq!(*owner, p.wire.owner_id);
                assert_ne!(prefix, "");
                return (*owner, id, prefix);
            }
        }
        panic!("no staged upsert before focus promotion");
    }

    fn run_one_focus_cycle(
        (ep, clock, creds): (&mut ConversationEndpoint, &ManualClock, &Path),
        ui: &mut ClientSock,
        s1_pending: &PendingUpsert,
        (cycle, big_text): (usize, &str),
    ) -> (u64, u64) {
        let rev = u64::try_from(cycle).unwrap_or(0).saturating_add(1);
        *s1_pending.lock().unwrap() = Some((
            json!({ "epoch": "ep-focus", "offset": rev.saturating_add(1) }),
            json!({
                "id": "user:u:big:0",
                "order": 1,
                "revision": rev,
                "role": "user",
                "text": format!("{cycle}-{big_text}")
            }),
        ));
        observe::reset();
        let _ = ep.turn_clock(clock);
        assert_seats_bounded("r3-f4-upsert", cycle);
        observe::reset();
        let mut op = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut op, ("operator", SEAT1), creds);
        let (lead, snap) = await_focus_lead_and_snap(ep, clock, ui);
        let (owner, id, prefix) = staged_upsert(ep);
        assert_eq!(ep.decoder.inspect_prefix(id), 1);
        assert_eq!(
            ep.decoder.prefix_len(id),
            i32::try_from(prefix.len()).unwrap()
        );
        assert!(ep.decoder.prefix_matches(id, &prefix));
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": snap["cursor"] }),
        ));
        observe::reset();
        let _ = ep.turn_clock(clock);
        assert_seats_bounded("r3-f4-ack", cycle);
        assert_eq!(ep.decoder.pending_owner(id), Some((owner, SEAT1)));
        assert_eq!(ep.decoder.inspect_prefix(id), 2);
        assert!(ep.decoder.prefix_matches(id, &prefix));
        assert_eq!(op.drain().1, vec![json!({ "result": "FOCUSED" })]);
        (owner, id)
    }

    fn verify_focus_retry(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        (owner, id): (u64, u64),
        cycle: usize,
    ) {
        assert_eq!(ep.decoder.pending_owner(id), Some((owner, SEAT1)));
        assert_eq!(ep.decoder.inspect_prefix(id), 2);
        ep.decoder.allow_retry(id);
        observe::reset();
        let _ = ep.turn_clock(clock);
        assert_seats_bounded("r3-f4-retry", cycle);
        assert_eq!(ep.decoder.pending_owner(id), None);
        assert_eq!(ep.decoder.inspect_prefix(id), 0);
        assert_eq!(observe::seat_bytes(SEAT1).encode, 12);
        assert_eq!(observe::seat_bytes(SEAT2).encode, 0);
        assert_eq!(ep.peers[&owner].budget.encode_rem(), TURN_ENCODE_CAP - 12);
    }

    fn verify_sibling_update(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        sib: &mut ClientSock,
        s2_pending: &PendingUpsert,
        cycle: usize,
    ) {
        let text = format!("sib-{cycle}");
        *s2_pending.lock().unwrap() = Some((
            json!({ "epoch": "ep-focus", "offset": cycle.saturating_add(2) }),
            json!({ "id": format!("user:u:s2-{cycle}:0"), "order": 1, "revision": 1, "role": "user", "text": text }),
        ));
        for step in 0..16_usize {
            observe::reset();
            let _ = ep.turn_clock(clock);
            assert_seats_bounded("r3-f4-sib", step);
            if sib
                .drain()
                .1
                .iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!(text))
            {
                return;
            }
        }
        panic!("sibling must advance on cycle {cycle}");
    }

    fn verify_retired_focus(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        cur_ui: ClientSock,
        (owner, id): (u64, u64),
    ) {
        drop(cur_ui);
        observe::reset();
        let _ = ep.turn_clock(clock);
        assert_seats_bounded("r3-f4-reap", 66);
        assert!(!ep.peers.contains_key(&owner));
        assert_eq!(ep.decoder.pending_owner(id), Some((owner, SEAT1)));
        assert_eq!(ep.decoder.inspect_prefix(id), 2);
        ep.decoder.allow_retry(id);
        observe::reset();
        let _ = ep.turn_clock(clock);
        assert_seats_bounded("r3-f4-retired", 66);
        assert_eq!(ep.decoder.pending_owner(id), None);
        assert_eq!(ep.decoder.inspect_prefix(id), 0);
        assert_eq!(observe::seat_bytes(SEAT1).encode, 12);
        assert_eq!(observe::seat_bytes(SEAT2).encode, 0);
    }

    #[test]
    fn history_bridge_cleanup_r3_focus_promotion_65_cycles_and_sibling() {
        let (root, sock_dir) = (scratch("r3-f4").unwrap(), socket_dir("r3-f4").unwrap());
        let (_, creds) = install_acp_routes(&root);
        let s1_pending: PendingUpsert = Arc::new(Mutex::new(None));
        let s2_pending: PendingUpsert = Arc::new(Mutex::new(None));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth,
            Box::new(FocusChurnSource {
                s1_pending: Arc::clone(&s1_pending),
                s2_pending: Arc::clone(&s2_pending),
            }),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        ep.decoder = Decoder::with_lost_drop_before_delete();
        let mut sib = connect_and_ack_ep(&mut ep, &clock, &creds, SEAT2, "r-sib");
        let mut cur_ui = connect_and_ack_ep(&mut ep, &clock, &creds, SEAT1, "r-s1-0");
        let big_text = "m".repeat(320_000);
        let mut sib_updates = 0_usize;
        for cycle in 0..66_usize {
            let staged = run_one_focus_cycle(
                (&mut ep, &clock, &creds),
                &mut cur_ui,
                &s1_pending,
                (cycle, &big_text),
            );
            if cycle % 11 == 0 {
                verify_sibling_update(&mut ep, &clock, &mut sib, &s2_pending, cycle);
                sib_updates = sib_updates.saturating_add(1);
            }
            verify_focus_retry(&mut ep, &clock, staged, cycle);
        }
        assert_eq!(sib_updates, 6);
        let (owner, id) = run_one_focus_cycle(
            (&mut ep, &clock, &creds),
            &mut cur_ui,
            &s1_pending,
            (66, &big_text),
        );
        verify_retired_focus(&mut ep, &clock, cur_ui, (owner, id));
        let _fresh = connect_and_ack_ep(&mut ep, &clock, &creds, SEAT1, "r-fresh-after-66");
    }

    fn verify_shorter_replacement_no_watch() {
        let root = scratch("r3-f6-short").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let dir = root.join("tr");
        fs::create_dir_all(&dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file, tmp) = (dir.join("s1.jsonl"), dir.join("s1.tmp"));
        let two_rows = format!(
            "{}\n{}\n",
            user_line("s1", &cwd, "u-a", "first-longer-row"),
            user_line("s1", &cwd, "u-b", "second-longer-row")
        );
        fs::write(&file, &two_rows).unwrap();
        set_test_route(
            &routes,
            SEAT1,
            "gen-1",
            "s1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = binding_for(SEAT1, "gen-1");
        let mut opened = false;
        for _ in 0..16 {
            if matches!(
                hist.page(&b, StreamOwner(1), ("r-0", None), &mut TurnBudget::fresh()),
                Paged::Ready(_)
            ) {
                opened = true;
                break;
            }
        }
        assert!(opened);
        let short_row = format!("{}\n", user_line("s1", &cwd, "u-short", "short"));
        assert!(short_row.len() < two_rows.len());
        fs::write(&tmp, &short_row).unwrap();
        fs::rename(&tmp, &file).unwrap();
        assert!(hist.has_pending_work(&b, StreamOwner(1)));
        assert!(
            hist.changes(&b, StreamOwner(1), &mut TurnBudget::fresh())
                .is_none()
        );
    }

    #[test]
    fn history_bridge_wire_r3_shrunk_socket_buf_and_shorter_replacement_no_watch() {
        let big = format!(
            "{}\n",
            user_line("s1", "__CWD__", "u-big-sock", &"p".repeat(300_000))
        );
        let mut fx = open_ep_fixture(
            "r3-f6",
            &big,
            &format!("{}\n", user_line("s2", "__CWD__", "s2-0", "ok")),
        );
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        for peer in fx.ep.peers.values() {
            peer.io.set_fixture_send_capacity(4_096).unwrap();
        }
        ui.send(&ui.frame("register", &json!({ "requestId": "r-4k-buf" })));
        let (items, _, _) = collect_snapshot_tracked(&mut fx, &mut ui, "r3-f6-4k");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["text"], json!("p".repeat(300_000)));
        verify_shorter_replacement_no_watch();
    }

    fn verify_boundary_reconn(fx: &mut EpFixture, label: &str, expected: &[Value]) {
        let mut ui2 = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui2,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui2.send(&ui2.frame("register", &json!({ "requestId": "r-reconn" })));
        let (reconn, _, _) = collect_snapshot_tracked(fx, &mut ui2, label);
        assert_eq!(reconn, expected);
    }

    fn verify_boundary_row_cycle(label: &str, count: usize, open_len: usize, rev_len: usize) {
        let _tracking = observe::track_rust_peaks();
        let uuid = "字".repeat(1_000);
        let s2 = format!("{}\n", user_line("s2", "__CWD__", "s2-0", "ok"));
        let mut fx = open_ep_fixture(label, "", &s2);
        let row1 = padded_block_row(&fx.cwd, &uuid, "a", count, open_len);
        fs::write(&fx.f1, &row1).unwrap();
        observe::reset_stage_retained();
        observe::reset_rust_history_peaks();
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui.send(&ui.frame("register", &json!({ "requestId": "r-open" })));
        let (open_items, cur, peak_open) = collect_snapshot_tracked(&mut fx, &mut ui, label);
        assert_eq!(open_items.len(), count);
        assert_eq!(open_items[0]["id"], json!(format!("user:u:{uuid}:0")));
        assert_eq!(open_items[0]["revision"], json!(0));
        assert_stage_and_rust_peaks(label, peak_open);
        ui.send(&ui.frame("ack", &json!({ "requestId": "r-open", "cursor": cur })));
        let _ = fx.ep.turn_clock(&fx.clock);
        observe::reset_stage_retained();
        observe::reset_rust_history_peaks();
        let row2 = padded_block_row(&fx.cwd, &uuid, "b", count, rev_len);
        append_raw(&fx.f1, &row2);
        let (rev_items, peak_rev) = collect_upserts_tracked(&mut fx, &mut ui, count, label);
        assert_eq!(rev_items.len(), count);
        assert_eq!(rev_items[0]["id"], json!(format!("user:u:{uuid}:0")));
        assert_eq!(rev_items[0]["revision"], json!(1));
        assert_stage_and_rust_peaks(label, peak_rev);
        drop(ui);
        let _ = fx.ep.turn_clock(&fx.clock);
        verify_boundary_reconn(&mut fx, label, &rev_items);
    }

    fn projection_bytes(fx: &EpFixture) -> usize {
        fx.hist
            .lock()
            .unwrap()
            .metrics_snapshot()
            .0
            .proj_state_bytes
    }

    fn assert_range_storage<T>(flow: impl FnOnce() -> T) -> T {
        let mut result = None;
        let report = measure_storage(|| result = Some(flow()));
        let peak = report.peak;
        assert!(
            peak.working.working > 0 && peak.working.working <= 1_400_000,
            "{peak:?}"
        );
        assert!(peak.index.shared_index <= 100_000, "{peak:?}");
        result.unwrap()
    }
    fn assert_allocation_sites_compact() {
        let (pull, commit, queue) = observe::rust_alloc_peaks();
        assert_eq!((pull, commit), (0, 0));
        assert!(
            queue > 0 && queue <= 1_400_000,
            "range queue held {queue} bytes"
        );
    }

    #[test]
    fn history_bridge_wire_r4_lf_boundary_1048576_1048546() {
        verify_boundary_row_cycle("r4-lf-500", 500, 1_048_576, 1_048_546);
    }

    #[test]
    fn history_bridge_wire_r4_lf_boundary_two_block_rows() {
        verify_boundary_row_cycle("r4-lf-2blk", 2, 1_043_191, 1_043_191);
    }

    struct LostAckSetup {
        _root: Scratch,
        _sock: Scratch,
        creds: PathBuf,
        ep: ConversationEndpoint,
        s1_pending: PendingUpsert,
        s2_pending: PendingUpsert,
    }

    fn setup_lost_ack_ep(label: &str, decoder: Decoder) -> LostAckSetup {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (_, creds) = install_acp_routes(&root);
        let s1_pending: PendingUpsert = Arc::new(Mutex::new(None));
        let s2_pending: PendingUpsert = Arc::new(Mutex::new(None));
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth,
            Box::new(FocusChurnSource {
                s1_pending: Arc::clone(&s1_pending),
                s2_pending: Arc::clone(&s2_pending),
            }),
        )
        .unwrap();
        ep.decoder = decoder;
        LostAckSetup {
            _root: root,
            _sock: sock_dir,
            creds,
            ep,
            s1_pending,
            s2_pending,
        }
    }

    #[test]
    fn focus_ack_prefix_lost_ack_after_delete_reap_and_sibling_progress() {
        let mut st = setup_lost_ack_ep("focus-ack-lost", Decoder::with_lost_drop_after_delete());
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut sib = connect_and_ack_ep(&mut st.ep, &clock, &st.creds, SEAT2, "r-sib");
        let mut ui = connect_and_ack_ep(&mut st.ep, &clock, &st.creds, SEAT1, "r-s1");
        *st.s1_pending.lock().unwrap() = Some((
            json!({ "epoch": "ep-focus", "offset": 2 }),
            json!({
                "id": "user:u:utf8:0",
                "order": 1,
                "revision": 1,
                "role": "user",
                "text": "é".repeat(160_000)
            }),
        ));
        let _ = st.ep.turn_clock(&clock);
        let mut op = ClientSock::connect(st.ep.socket());
        handshake(&mut st.ep, &clock, &mut op, ("operator", SEAT1), &st.creds);
        let (lead, snap) = await_focus_lead_and_snap(&mut st.ep, &clock, &mut ui);
        let (owner, id, prefix) = staged_upsert(&st.ep);
        assert!(st.ep.decoder.prefix_matches(id, &prefix) && st.ep.decoder.prefix_len(id) > 0);
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": lead["requestId"], "cursor": snap["cursor"] }),
        ));
        let _ = st.ep.turn_clock(&clock);
        assert_eq!(st.ep.decoder.inspect_prefix(id), 0);
        assert_eq!(st.ep.decoder.pending_owner(id), Some((owner, SEAT1)));
        assert_eq!(op.drain().1, vec![json!({ "result": "FOCUSED" })]);
        verify_sibling_update(&mut st.ep, &clock, &mut sib, &st.s2_pending, 1);
        drop(ui);
        let _ = st.ep.turn_clock(&clock);
        assert_eq!(st.ep.decoder.pending_owner(id), Some((owner, SEAT1)));
        st.ep.decoder.allow_retry(id);
        let _ = st.ep.turn_clock(&clock);
        assert_eq!(st.ep.decoder.pending_owner(id), None);
        assert_eq!(st.ep.decoder.buf_count(), 0);
        let _fresh = connect_and_ack_ep(&mut st.ep, &clock, &st.creds, SEAT1, "r-fresh-after-lost");
    }

    #[test]
    fn focus_ack_prefix_66_cycles_lost_drop_before_delete_and_sibling() {
        history_bridge_cleanup_r3_focus_promotion_65_cycles_and_sibling();
    }
}
