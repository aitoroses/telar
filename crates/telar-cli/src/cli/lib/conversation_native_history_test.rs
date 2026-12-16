#[cfg(test)]
pub(super) mod tests {
    use super::super::conversation_auth::{
        Binding, Credentials, Purpose, Transcript, hex as write_hex,
    };
    use super::super::conversation_budget::TurnBudget;
    use super::super::conversation_delivery::WriteBlock;
    use super::super::conversation_endpoint::{
        ConversationEndpoint, Paged, SnapshotSource, Upserts, WitnessStatus,
    };
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_test::tests::{
        ClientSock, PullStatus, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::{
        DeliverySeamPoint, Permissions, SeamKind, StreamOwner,
    };
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{Scratch, scratch, socket_dir};

    const CHAT: &str = "acme/surface/chat/1";
    const SEAT1: &str = "s-000001";

    type FocusCallLog = Arc<Mutex<Vec<(StreamOwner, String)>>>;
    type SeamEventLog = Arc<Mutex<Vec<(DeliverySeamPoint, usize)>>>;
    type OpSlot = Arc<Mutex<Option<ClientSock>>>;

    struct RecordingNativeSource {
        hist: Arc<Mutex<NativeHistory>>,
        focus_calls: FocusCallLog,
        resume_pending_hits: Arc<Mutex<usize>>,
    }

    impl SnapshotSource for RecordingNativeSource {
        fn page(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: (&str, Option<&Value>),
            budget: &mut TurnBudget,
        ) -> Paged {
            let out = self
                .hist
                .lock()
                .unwrap()
                .page(binding, owner, request, budget);
            if request.1.is_some() && matches!(out, Paged::Pending) {
                let mut hits = self.resume_pending_hits.lock().unwrap();
                *hits = hits.saturating_add(1);
            }
            out
        }

        fn page_req(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: (
                &super::super::conversation_inbound_frame::RequestId,
                Option<&Value>,
            ),
            budget: &mut TurnBudget,
        ) -> Paged {
            let out = self
                .hist
                .lock()
                .unwrap()
                .page_req(binding, owner, request, budget);
            if request.1.is_some() && matches!(out, Paged::Pending) {
                let mut hits = self.resume_pending_hits.lock().unwrap();
                *hits = hits.saturating_add(1);
            }
            out
        }

        fn focus(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: &str,
            budget: &mut TurnBudget,
        ) -> Paged {
            self.focus_calls
                .lock()
                .unwrap()
                .push((owner, request.to_owned()));
            self.hist
                .lock()
                .unwrap()
                .focus(binding, owner, request, budget)
        }

        fn next(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            from: &Value,
            budget: &mut TurnBudget,
        ) -> Paged {
            self.hist.lock().unwrap().next(binding, owner, from, budget)
        }

        fn prepare_focus_commit(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: &str,
            budget: &mut TurnBudget,
        ) -> WitnessStatus {
            self.hist
                .lock()
                .unwrap()
                .prepare_focus_commit(binding, owner, request, budget)
        }

        fn commit_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) -> bool {
            self.hist
                .lock()
                .unwrap()
                .commit_focus(binding, owner, request)
        }

        fn abort_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) {
            self.hist
                .lock()
                .unwrap()
                .abort_focus(binding, owner, request);
        }

        fn cleanup_displaced(&mut self) {
            self.hist.lock().unwrap().cleanup_displaced();
        }

        fn changes(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            budget: &mut TurnBudget,
        ) -> Option<Upserts> {
            self.hist.lock().unwrap().changes(binding, owner, budget)
        }

        fn has_pending_work(&self, binding: &Binding, owner: StreamOwner) -> bool {
            self.hist.lock().unwrap().has_pending_work(binding, owner)
        }

        fn revalidate_before_send(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            focus_req: Option<&str>,
            budget: &mut TurnBudget,
        ) -> WitnessStatus {
            self.hist
                .lock()
                .unwrap()
                .revalidate_before_send(binding, owner, focus_req, budget)
        }

        fn release(&mut self, binding: &Binding, owner: StreamOwner) {
            self.hist.lock().unwrap().release(binding, owner);
        }

        fn release_budgeted(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            budget: &mut TurnBudget,
        ) {
            self.hist
                .lock()
                .unwrap()
                .release_budgeted(binding, owner, budget);
        }

        fn service_cleanup(&mut self, active_owners: &BTreeSet<u64>) -> usize {
            self.hist.lock().unwrap().service_cleanup(active_owners)
        }

        fn prune_authority(
            &mut self,
            surfaces: &BTreeSet<String>,
            seats: &BTreeMap<String, String>,
        ) {
            self.hist.lock().unwrap().prune_authority(surfaces, seats);
        }
    }

    fn append_line(path: &Path, line: &str) {
        let mut f = OpenOptions::new().append(true).open(path).unwrap();
        f.write_all(line.as_bytes()).unwrap();
        f.write_all(b"\n").unwrap();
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

    fn write_prefix_at_least(
        routes: &Routes,
        dir: &Path,
        name: &str,
        min_bytes: usize,
    ) -> (String, PathBuf, u64) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join(name);
        let mut body = String::new();
        let mut idx = 0_u64;
        while body.len() < min_bytes {
            body.push_str(&user_line("sess-1", &cwd, &format!("u-{idx}"), "seed-row"));
            body.push('\n');
            idx = idx.saturating_add(1);
        }
        fs::write(&file, body).unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "sess-1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        (cwd, file, idx)
    }

    fn write_prefix_file(
        routes: &Routes,
        dir: &Path,
        name: &str,
        rows: usize,
    ) -> (String, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let file = dir.join(name);
        let mut body = String::new();
        for i in 0..rows {
            body.push_str(&user_line("sess-1", &cwd, &format!("u-{i}"), "seed-row"));
            body.push('\n');
        }
        fs::write(&file, body).unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "sess-1",
            (&cwd, &cwd, &file.display().to_string()),
        );
        (cwd, file)
    }

    pub(in super::super) fn arm_24_byte_partial_write_seam(
        ep: &mut ConversationEndpoint,
        op_slot: &OpSlot,
    ) -> SeamEventLog {
        let observed = Arc::new(Mutex::new(Vec::new()));
        let obs_hook = Arc::clone(&observed);
        let op_drop = Arc::clone(op_slot);
        ep.set_delivery_seam(Some(Arc::new(move |point, kind, sent| {
            if kind != SeamKind::Focus {
                return;
            }
            obs_hook.lock().unwrap().push((point, sent));
            if point == DeliverySeamPoint::AfterPreflight && sent == 24 {
                drop(op_drop.lock().unwrap().take());
            }
        })));
        observed
    }

    fn assert_eof_exact_prefix(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        expected_prefix: &[u8],
    ) {
        let mut eof = false;
        for _ in 0..16 {
            if !ui.pull() {
                eof = true;
                break;
            }
            let _ = ep.turn_clock(clock);
        }
        assert!(eof, "partial-write client socket must close at EOF");
        assert_eq!(ui.buf.as_slice(), expected_prefix);
        assert!(!ui.buf.contains(&b'\n'));
    }

    fn verify_surviving_reconnect(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        (creds, cwd, file): (&Path, &str, &Path),
    ) {
        ep.set_delivery_seam(None);
        ep.set_client_write_cap(None);
        let mut ui_next = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui_next, ("surface", SEAT1), creds);
        drop(register_and_ack(ep, clock, &mut ui_next, "r-survive", None));
        append_line(file, &user_line("sess-1", cwd, "u-after", "survived"));
        assert!((0..32).any(|_| {
            let _ = ep.turn_clock(clock);
            ui_next
                .drain()
                .1
                .into_iter()
                .any(|f| f["kind"] == json!("upsert") && f["item"]["text"] == json!("survived"))
        }));
    }

    fn stage_blocked_focus(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        hist: &Arc<Mutex<NativeHistory>>,
        creds: &Path,
    ) -> OpSlot {
        ep.set_client_write_block(WriteBlock::BlockAlways);
        let mut op = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut op, ("operator", SEAT1), creds);
        let op_slot = Arc::new(Mutex::new(Some(op)));
        for _ in 0..32 {
            let _ = ep.turn_clock(clock);
            if hist.lock().unwrap().stream_and_watch_counts() == (2, 2) {
                break;
            }
        }
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (2, 2));
        op_slot
    }

    fn expected_focus_line(req: &str) -> String {
        format!(
            "{}\n",
            json!({
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "kind": "focus",
                "requestId": req,
                "seat": SEAT1,
                "surface": CHAT
            })
        )
    }

    #[test]
    fn proof_delivery_ack_and_focus_native_history_partial_write_24_bytes_exact_eof() {
        let (root, sock_dir) = (
            scratch("prf-f4-partial-24").unwrap(),
            socket_dir("prf-f4-partial-24").unwrap(),
        );
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file) = write_prefix_file(&routes, &root.join("tr"), "p24.jsonl", 16);
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let focus_calls = Arc::new(Mutex::new(Vec::new()));
        let source = RecordingNativeSource {
            hist: Arc::clone(&hist),
            focus_calls: Arc::clone(&focus_calls),
            resume_pending_hits: Arc::new(Mutex::new(0)),
        };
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
        drop(register_and_ack(&mut ep, &clock, &mut ui, "r-init", None));
        drop(ui.drain());
        assert_eq!(ui.buf.len(), 0);

        let op_slot = stage_blocked_focus(&mut ep, &clock, &hist, &creds);
        let (owner, req) = focus_calls.lock().unwrap().first().cloned().unwrap();
        assert_eq!(owner, StreamOwner(1));
        let expected = expected_focus_line(&req);
        assert!(24 < expected.len());
        let observed = arm_24_byte_partial_write_seam(&mut ep, &op_slot);
        let written_before = ep.counters().bytes_written;
        let acks_before = ep.counters().ack_accepted;
        ep.set_client_write_cap(Some(24));
        ep.set_client_write_block(WriteBlock::Open);
        let _ = ep.turn_clock(&clock);
        let _ = ep.turn_clock(&clock);

        let events = observed.lock().unwrap().clone();
        assert!(events.contains(&(DeliverySeamPoint::AfterLockedValidation, 0)));
        assert!(events.contains(&(DeliverySeamPoint::AfterPreflight, 24)));
        assert_eq!(
            ep.counters().bytes_written.saturating_sub(written_before),
            24
        );
        assert_eq!(ep.counters().ack_accepted, acks_before);
        assert_eof_exact_prefix(&mut ep, &clock, &mut ui, &expected.as_bytes()[..24]);
        assert_eq!(hist.lock().unwrap().stream_and_watch_counts(), (1, 0));
        verify_surviving_reconnect(&mut ep, &clock, (&creds, &cwd, &file));
    }

    struct PausedResumeFixture {
        _root: Scratch,
        _sock_dir: Scratch,
        ep: ConversationEndpoint,
        clock: ManualClock,
        creds: PathBuf,
        file: PathBuf,
        tmp: PathBuf,
        cwd: String,
        ui: ClientSock,
        raw_out: Vec<u8>,
        prefix_rows: u64,
        snap: Value,
    }

    fn pause_resume_at_barrier(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
        cursor: &Value,
        pending_hits: &Arc<Mutex<usize>>,
    ) -> (ClientSock, Vec<u8>) {
        let mut ui = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui, ("surface", SEAT1), creds);
        let mut raw_out = Vec::new();
        ui.send(&ui.frame("register", &json!({ "requestId": "r-b", "cursor": cursor })));
        let _ = ep.turn_clock(clock);
        assert!(
            *pending_hits.lock().unwrap() >= 1,
            "staged resume must pause in Pending at the barrier"
        );
        let (eof, frames) = pull_raw_socket(&mut ui, &mut raw_out);
        assert!(!eof, "socket closed unexpectedly at barrier");
        assert!(
            frames.iter().all(|f| f["kind"] != json!("snapshot")),
            "snapshot must not emit before staged resume completes"
        );
        (ui, raw_out)
    }

    fn setup_paused_staged_resume(label: &str) -> PausedResumeFixture {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file, prefix_rows) =
            write_prefix_at_least(&routes, &root.join("tr"), "rep.jsonl", 305_000);
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let pending_hits = Arc::new(Mutex::new(0_usize));
        let source = RecordingNativeSource {
            hist,
            focus_calls: Arc::new(Mutex::new(Vec::new())),
            resume_pending_hits: Arc::clone(&pending_hits),
        };
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT1, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui_a = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui_a, ("surface", SEAT1), &creds);
        let snap = register_and_ack(&mut ep, &clock, &mut ui_a, "r-a", None);
        drop(ui_a);
        let _ = ep.turn_clock(&clock);
        append_line(
            &file,
            &user_line("sess-1", &cwd, "u-old-delta", "old-delta"),
        );
        let (ui, raw_out) =
            pause_resume_at_barrier(&mut ep, &clock, &creds, &snap["cursor"], &pending_hits);
        let tmp = root.join("tr").join("rep.tmp");
        PausedResumeFixture {
            _root: root,
            _sock_dir: sock_dir,
            ep,
            clock,
            creds,
            file,
            tmp,
            cwd,
            ui,
            raw_out,
            prefix_rows,
            snap,
        }
    }

    fn assert_fresh_snapshot_no_stale(frame: &Value, old_epoch: &Value) -> bool {
        if frame["kind"] != json!("snapshot") {
            return false;
        }
        assert_ne!(&frame["cursor"]["epoch"], old_epoch);
        let no_old = frame["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["text"] != json!("old-delta"));
        assert!(no_old, "stale old-delta bytes leaked after replacement");
        frame["complete"] == json!(true)
    }

    fn pull_raw_socket(ui: &mut ClientSock, raw_out: &mut Vec<u8>) -> (bool, Vec<Value>) {
        let status = ui.pull_eof_checked(raw_out);
        assert_ne!(status, PullStatus::Err, "socket read error is not EOF");
        let mut frames = Vec::new();
        while let Some(pos) = ui.buf.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = ui.buf.drain(..=pos).collect();
            let _ = line.pop();
            frames.push(serde_json::from_slice(&line).unwrap());
        }
        (status == PullStatus::Eof, frames)
    }

    fn expected_activity_idle_line() -> String {
        format!(
            "{}\n",
            json!({
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "kind": "activity",
                "seat": SEAT1,
                "state": "idle",
                "surface": CHAT
            })
        )
    }

    fn expected_upsert_line(epoch: &str, offset: u64, item: &Value) -> String {
        format!(
            "{}\n",
            json!({
                "cursor": { "epoch": epoch, "offset": offset },
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "item": item,
                "kind": "upsert",
                "seat": SEAT1,
                "surface": CHAT
            })
        )
    }

    fn await_upsert_raw(fx: &mut PausedResumeFixture) {
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let (_, frames) = pull_raw_socket(&mut fx.ui, &mut fx.raw_out);
            if frames.iter().any(|f| f["kind"] == json!("upsert")) {
                return;
            }
        }
        panic!("expected post-ACK live upsert never arrived");
    }

    fn drain_raw_to_eof(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        raw_out: &mut Vec<u8>,
    ) {
        let mut closed = false;
        for _ in 0..32 {
            let (eof, _) = pull_raw_socket(ui, raw_out);
            if eof {
                closed = true;
                break;
            }
            let _ = ep.turn_clock(clock);
        }
        assert!(closed, "client socket must reach EOF");
        assert!(
            ui.buf.is_empty(),
            "trailing partial bytes remained at EOF: {:?}",
            ui.buf
        );
    }

    fn expected_error_line(req: &str, code: &str) -> String {
        format!(
            "{}\n",
            json!({
                "code": code,
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "kind": "error",
                "requestId": req,
                "seat": SEAT1,
                "surface": CHAT
            })
        )
    }

    fn expected_snapshot_line(req: &str, cursor: &Value, items: &Value) -> String {
        format!(
            "{}\n",
            json!({
                "complete": true,
                "cursor": cursor,
                "format": "telar.conversation/1",
                "generation": "gen-1",
                "instance": "acme",
                "items": items,
                "kind": "snapshot",
                "requestId": req,
                "seat": SEAT1,
                "surface": CHAT
            })
        )
    }

    fn replace_transcript(fx: &PausedResumeFixture, id: &str, text: &str) {
        fs::write(
            &fx.tmp,
            format!("{}\n", user_line("sess-1", &fx.cwd, id, text)),
        )
        .unwrap();
        fs::rename(&fx.tmp, &fx.file).unwrap();
    }

    fn assert_order_1_wire(fx: &PausedResumeFixture, epoch_a: &str, delta_cur: &Value) {
        let delta_off = fx.prefix_rows.saturating_add(1);
        let delta_items = json!([{
            "id": "user:u:u-old-delta:0",
            "order": fx.prefix_rows,
            "revision": fx.prefix_rows,
            "role": "user",
            "text": "old-delta"
        }]);
        let live_item = json!({
            "id": "user:u:u-live-1:0",
            "order": delta_off,
            "revision": delta_off,
            "role": "user",
            "text": "post-ack-ok"
        });
        let expected = format!(
            "{}{}{}{}",
            expected_activity_idle_line(),
            expected_snapshot_line("r-b", delta_cur, &delta_items),
            expected_upsert_line(epoch_a, delta_off.saturating_add(1), &live_item),
            expected_error_line("r-b", "CAPABILITY_UNAVAILABLE"),
        );
        assert_eq!(fx.raw_out, expected.as_bytes());
    }

    fn verify_order_1_release_then_replace(mut fx: PausedResumeFixture) -> Vec<u8> {
        let epoch_a = fx.snap["cursor"]["epoch"].as_str().unwrap().to_owned();
        let delta_off = fx.prefix_rows.saturating_add(1);
        let delta_cur = json!({ "epoch": epoch_a, "offset": delta_off });
        assert_eq!(
            operator_focus_result(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        let old_snap = drain_complete_resume_snap(&mut fx);
        assert_eq!(old_snap["cursor"], delta_cur);
        assert_eq!(
            operator_focus_result(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        let acks_before = fx.ep.counters().ack_accepted;
        fx.ui.send(
            &fx.ui
                .frame("ack", &json!({ "requestId": "r-b", "cursor": delta_cur })),
        );
        let _ = fx.ep.turn_clock(&fx.clock);
        assert_eq!(fx.ep.counters().ack_accepted, acks_before.saturating_add(1));
        append_line(
            &fx.file,
            &user_line("sess-1", &fx.cwd, "u-live-1", "post-ack-ok"),
        );
        await_upsert_raw(&mut fx);
        replace_transcript(&fx, "u-new-1", "fresh-after");
        drain_raw_to_eof(&mut fx.ep, &fx.clock, &mut fx.ui, &mut fx.raw_out);
        assert_eq!(
            operator_focus_result(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        assert_order_1_wire(&fx, &epoch_a, &delta_cur);
        fx.raw_out
    }

    fn await_order_2_fresh_snapshot(fx: &mut PausedResumeFixture) -> Value {
        for _ in 0..128 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let old_ep = &fx.snap["cursor"]["epoch"];
            let (_, frames) = pull_raw_socket(&mut fx.ui, &mut fx.raw_out);
            if let Some(s) = frames
                .into_iter()
                .find(|f| assert_fresh_snapshot_no_stale(f, old_ep))
            {
                return s;
            }
        }
        panic!("order 2: fresh epoch snapshot never arrived");
    }

    fn assert_order_2_wire(fx: &PausedResumeFixture, epoch_b: &str, fresh_cur: &Value) {
        let fresh_items = json!([{
            "id": "user:u:u-new-2:0",
            "order": 0,
            "revision": 0,
            "role": "user",
            "text": "fresh-epoch-row"
        }]);
        let live_item = json!({
            "id": "user:u:u-live-2:0",
            "order": 1,
            "revision": 1,
            "role": "user",
            "text": "ready-2"
        });
        let expected = format!(
            "{}{}{}{}",
            expected_activity_idle_line(),
            expected_error_line("r-b", "REFUSED"),
            expected_snapshot_line("r-b", fresh_cur, &fresh_items),
            expected_upsert_line(epoch_b, 2, &live_item),
        );
        assert_eq!(fx.raw_out, expected.as_bytes());
    }

    fn verify_order_2_replace_at_barrier(mut fx: PausedResumeFixture) -> Vec<u8> {
        replace_transcript(&fx, "u-new-2", "fresh-epoch-row");
        let refused_before = fx.ep.counters().ack_refused;
        let stale_cursor = json!({
            "epoch": fx.snap["cursor"]["epoch"],
            "offset": fx.prefix_rows.saturating_add(1),
        });
        fx.ui.send(&fx.ui.frame(
            "ack",
            &json!({ "requestId": "r-b", "cursor": stale_cursor }),
        ));
        let fresh_snap = await_order_2_fresh_snapshot(&mut fx);
        assert!(fx.ep.counters().ack_refused > refused_before);
        assert_eq!(
            operator_focus_result(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        let epoch_b = fresh_snap["cursor"]["epoch"].as_str().unwrap().to_owned();
        let fresh_cur = json!({ "epoch": epoch_b, "offset": 1 });
        let acks_before = fx.ep.counters().ack_accepted;
        fx.ui.send(
            &fx.ui
                .frame("ack", &json!({ "requestId": "r-b", "cursor": fresh_cur })),
        );
        let _ = fx.ep.turn_clock(&fx.clock);
        assert_eq!(fx.ep.counters().ack_accepted, acks_before.saturating_add(1));
        append_line(
            &fx.file,
            &user_line("sess-1", &fx.cwd, "u-live-2", "ready-2"),
        );
        await_upsert_raw(&mut fx);
        fx.ep.set_authority(auth_seats(&[]));
        drain_raw_to_eof(&mut fx.ep, &fx.clock, &mut fx.ui, &mut fx.raw_out);
        assert_order_2_wire(&fx, &epoch_b, &fresh_cur);
        fx.raw_out
    }

    fn operator_focus_result(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
    ) -> Option<String> {
        let mut op = ClientSock::connect(ep.socket());
        let nonce = write_hex(&[13_u8; 32]);
        op.send(
            &json!({
                "auth": "telar.conversation-auth/1",
                "purpose": "operator",
                "surface": CHAT,
                "seat": SEAT1,
                "nonce": nonce
            })
            .to_string(),
        );
        let _ = ep.turn_clock(clock);
        let offer = op.drain().1.into_iter().next()?;
        let binding: Binding = serde_json::from_value(offer["binding"].clone()).ok()?;
        let t = Transcript {
            purpose: Purpose::Operator,
            binding: &binding,
            epoch: offer["epoch"].as_str()?,
            nonce: &nonce,
            challenge: offer["challenge"].as_str()?,
        };
        let key = Credentials::open(creds)
            .ok()?
            .key("acme", Purpose::Operator, "")
            .ok()?;
        let proof = key.prove("peer", &t)?;
        op.send(&json!({ "proof": proof }).to_string());
        for _ in 0..8 {
            let _ = ep.turn_clock(clock);
            let found = op.drain().1.into_iter().find_map(|f| {
                f.get("result")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned)
            });
            if found.is_some() {
                return found;
            }
        }
        None
    }

    fn drain_complete_resume_snap(fx: &mut PausedResumeFixture) -> Value {
        for _ in 0..128 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let (_, frames) = pull_raw_socket(&mut fx.ui, &mut fx.raw_out);
            if let Some(s) = frames
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                return s;
            }
        }
        panic!("order 3: resume snapshot never arrived");
    }

    fn verify_order_3_lf_replace_then_matching_ack(mut fx: PausedResumeFixture) {
        let epoch_a = fx.snap["cursor"]["epoch"].as_str().unwrap().to_owned();
        let delta_off = fx.prefix_rows.saturating_add(1);
        let delta_cur = json!({ "epoch": epoch_a, "offset": delta_off });
        let old_snap = drain_complete_resume_snap(&mut fx);
        assert_eq!(old_snap["cursor"], delta_cur);
        assert_eq!(
            operator_focus_result(&mut fx.ep, &fx.clock, &fx.creds).as_deref(),
            Some("NO_CLIENT")
        );
        fs::write(
            &fx.tmp,
            format!(
                "{}\n",
                user_line("sess-1", &fx.cwd, "u-new-3", "replaced-before-ack")
            ),
        )
        .unwrap();
        fs::rename(&fx.tmp, &fx.file).unwrap();

        let acks_before = fx.ep.counters().ack_accepted;
        fx.ui.send(
            &fx.ui
                .frame("ack", &json!({ "requestId": "r-b", "cursor": delta_cur })),
        );
        let focus_res = operator_focus_result(&mut fx.ep, &fx.clock, &fx.creds);
        drain_raw_to_eof(&mut fx.ep, &fx.clock, &mut fx.ui, &mut fx.raw_out);
        assert_eq!(fx.ep.counters().ack_accepted, acks_before);
        assert_eq!(focus_res.as_deref(), Some("NO_CLIENT"));
        let delta_items = json!([{
            "id": "user:u:u-old-delta:0",
            "order": fx.prefix_rows,
            "revision": fx.prefix_rows,
            "role": "user",
            "text": "old-delta"
        }]);
        let expected = format!(
            "{}{}{}",
            expected_activity_idle_line(),
            expected_snapshot_line("r-b", &delta_cur, &delta_items),
            expected_error_line("r-b", "CAPABILITY_UNAVAILABLE"),
        );
        assert_eq!(fx.raw_out, expected.as_bytes());
    }

    fn register_awaiting_ack(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
        req: &str,
    ) -> (ClientSock, Value) {
        let mut ui = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui, ("surface", SEAT1), creds);
        ui.send(&ui.frame("register", &json!({ "requestId": req })));
        for _ in 0..64 {
            let _ = ep.turn_clock(clock);
            if let Some(s) = ui
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true))
            {
                assert_eq!(ui.buf.as_slice(), b"");
                return (ui, s);
            }
        }
        panic!("snapshot never arrived");
    }

    fn run_ack_lock_order(label: &str, revoke_at: DeliverySeamPoint) {
        let (root, sock_dir) = (scratch(label).unwrap(), socket_dir(label).unwrap());
        let (routes, creds) = install_acp_routes(&root);
        let (cwd, file) = write_prefix_file(&routes, &root.join("tr"), "acklock.jsonl", 4);
        let source = RecordingNativeSource {
            hist: Arc::new(Mutex::new(NativeHistory::new(routes))),
            focus_calls: Arc::new(Mutex::new(Vec::new())),
            resume_pending_hits: Arc::new(Mutex::new(0)),
        };
        let auth = auth_seats(&[(SEAT1, "gen-1")]);
        let live = Arc::new(Mutex::new(Permissions::from_authority(auth.clone())));
        let mut ep = ConversationEndpoint::open(&sock_dir, &creds, auth, Box::new(source)).unwrap();
        ep.attach_live(Arc::clone(&live));
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let (mut ui, snap) = register_awaiting_ack(&mut ep, &clock, &creds, "r-lock");

        let fired = Arc::new(Mutex::new(false));
        let (fired_hook, live_hook) = (Arc::clone(&fired), Arc::clone(&live));
        ep.set_delivery_seam(Some(Arc::new(move |point, kind, _| {
            if kind == SeamKind::RegisterAck && point == revoke_at {
                *fired_hook.lock().unwrap() = true;
                live_hook
                    .lock()
                    .unwrap()
                    .seats
                    .insert(String::from(SEAT1), (String::from("gen-2"), 999));
            }
        })));
        let acks_before = ep.counters().ack_accepted;
        ui.send(&ui.frame(
            "ack",
            &json!({ "requestId": "r-lock", "cursor": snap["cursor"] }),
        ));
        let _ = ep.turn_clock(&clock);
        assert!(*fired.lock().unwrap());
        let want_acks = if revoke_at == DeliverySeamPoint::AfterPreflight {
            acks_before
        } else {
            acks_before.saturating_add(1)
        };
        assert_eq!(ep.counters().ack_accepted, want_acks);
        append_line(&file, &user_line("sess-1", &cwd, "u-after-rev", "nope"));
        let mut raw_after_ack = Vec::new();
        drain_raw_to_eof(&mut ep, &clock, &mut ui, &mut raw_after_ack);
        assert_eq!(raw_after_ack.as_slice(), b"");
        ep.set_authority(auth_seats(&[(SEAT1, "gen-2")]));
        assert_eq!(
            operator_focus_result(&mut ep, &clock, &creds).as_deref(),
            Some("NO_CLIENT")
        );
    }

    #[test]
    fn proof_catchup_ack_promotion_holds_live_guard_both_orders() {
        run_ack_lock_order("prf-r3-ack-before", DeliverySeamPoint::AfterPreflight);
        run_ack_lock_order("prf-r3-ack-after", DeliverySeamPoint::AfterLockedValidation);
    }

    #[test]
    fn proof_resume_revalidation_native_history_replacement_both_orders_at_endpoint() {
        let out1 =
            verify_order_1_release_then_replace(setup_paused_staged_resume("prf-f4-order-1"));
        let out2 = verify_order_2_replace_at_barrier(setup_paused_staged_resume("prf-f4-order-2"));
        assert!(String::from_utf8_lossy(&out1).contains("old-delta"));
        assert!(!String::from_utf8_lossy(&out2).contains("old-delta"));
        assert_ne!(out1, out2);
        verify_order_3_lf_replace_then_matching_ack(setup_paused_staged_resume("prf-f4-order-3"));
    }
}
