#[cfg(test)]
pub(super) mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{TurnBudget, observe};
    use super::super::conversation_endpoint::{
        ConversationEndpoint, Paged, SnapshotSource, Upserts, WitnessStatus,
    };
    use super::super::conversation_history::{NativeHistory, Routes, set_test_route};
    use super::super::conversation_history_index::HistoryMetrics;
    use super::super::conversation_history_test::tests::{
        ClientSock, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::StreamOwner;
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{scratch, socket_dir};

    const SEAT1: &str = "s-000001";
    const SEAT2: &str = "s-000002";
    const TURN_CAP: usize = 262_144;

    pub(in super::super) type TurnWorkMap = Arc<Mutex<BTreeMap<String, SeatTurnWork>>>;

    #[derive(Debug, Clone, Copy, Default)]
    pub(in super::super) struct SeatTurnWork {
        pub(in super::super) read: usize,
        pub(in super::super) hash: usize,
        pub(in super::super) encode: usize,
        pub(in super::super) proj_calls: usize,
    }

    pub(in super::super) struct PeerMeteredSource {
        pub(in super::super) hist: Arc<Mutex<NativeHistory>>,
        pub(in super::super) turn: TurnWorkMap,
    }

    impl PeerMeteredSource {
        pub(in super::super) fn new(hist: Arc<Mutex<NativeHistory>>) -> (Self, TurnWorkMap) {
            let turn = Arc::new(Mutex::new(BTreeMap::new()));
            (
                Self {
                    hist,
                    turn: Arc::clone(&turn),
                },
                turn,
            )
        }

        fn record<R>(&self, seat: &str, f: impl FnOnce(&mut NativeHistory) -> R) -> R {
            let mut h = self.hist.lock().unwrap();
            let (before, _) = h.metrics_snapshot();
            let out = f(&mut h);
            let (after, _) = h.metrics_snapshot();
            drop(h);
            add_delta(&self.turn, seat, before, after);
            out
        }
    }

    fn add_delta(turn: &TurnWorkMap, seat: &str, before: HistoryMetrics, after: HistoryMetrics) {
        let d_read = after.read_bytes.saturating_sub(before.read_bytes);
        let d_hash = after.hash_bytes.saturating_sub(before.hash_bytes);
        let d_enc = after
            .page_encode_bytes
            .saturating_sub(before.page_encode_bytes);
        let d_proj = after.proj_calls.saturating_sub(before.proj_calls);
        let mut map = turn.lock().unwrap();
        let entry = map.entry(seat.to_owned()).or_default();
        entry.read = entry.read.saturating_add(d_read);
        entry.hash = entry.hash.saturating_add(d_hash);
        entry.encode = entry.encode.saturating_add(d_enc);
        entry.proj_calls = entry.proj_calls.saturating_add(d_proj);
        drop(map);
    }

    impl SnapshotSource for PeerMeteredSource {
        fn page(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: (&str, Option<&Value>),
            budget: &mut TurnBudget,
        ) -> Paged {
            self.record(&binding.seat, |h| h.page(binding, owner, request, budget))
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
            self.record(&binding.seat, |h| {
                h.page_req(binding, owner, request, budget)
            })
        }

        fn focus(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: &str,
            budget: &mut TurnBudget,
        ) -> Paged {
            self.record(&binding.seat, |h| h.focus(binding, owner, request, budget))
        }

        fn next(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            from: &Value,
            budget: &mut TurnBudget,
        ) -> Paged {
            self.record(&binding.seat, |h| h.next(binding, owner, from, budget))
        }

        fn prepare_focus_commit(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: &str,
            budget: &mut TurnBudget,
        ) -> WitnessStatus {
            self.record(&binding.seat, |h| {
                h.prepare_focus_commit(binding, owner, request, budget)
            })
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
            self.record(&binding.seat, |h| h.changes(binding, owner, budget))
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
            self.record(&binding.seat, |h| {
                h.revalidate_before_send(binding, owner, focus_req, budget)
            })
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
            self.record(&binding.seat, |h| {
                h.release_budgeted(binding, owner, budget);
            });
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

    fn register_and_ack_all(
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

    fn write_detached_512k_fixture(routes: &Routes, dir: &Path) -> (String, usize, PathBuf) {
        fs::create_dir_all(dir).unwrap();
        let cwd = dir.canonicalize().unwrap().display().to_string();
        let (file1, file2) = (dir.join("s1.jsonl"), dir.join("s2.jsonl"));
        let mut body = String::new();
        let mut idx = 0_usize;
        while body.len() < 540_000 {
            body.push_str(&user_line(
                "sess-1",
                &cwd,
                &format!("u-{idx}"),
                "committed-prefix-row-body",
            ));
            body.push('\n');
            idx = idx.saturating_add(1);
        }
        let committed_len = body.len();
        assert!(committed_len > 524_288);
        fs::write(&file1, body).unwrap();
        fs::write(
            &file2,
            format!("{}\n", user_line("sess-2", &cwd, "s2-0", "s2-init")),
        )
        .unwrap();
        set_test_route(
            routes,
            SEAT1,
            "gen-1",
            "sess-1",
            (&cwd, &cwd, &file1.display().to_string()),
        );
        set_test_route(
            routes,
            SEAT2,
            "gen-2",
            "sess-2",
            (&cwd, &cwd, &file2.display().to_string()),
        );
        (cwd, committed_len, file2)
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

    fn assert_turn_within_cap(turn_work: &TurnWorkMap, step: usize) -> SeatTurnWork {
        let s1 = {
            let map = turn_work.lock().unwrap();
            map.get(SEAT1).copied().unwrap_or_default()
        };
        assert!(
            s1.read <= TURN_CAP,
            "turn {step}: SEAT1 read {} > {TURN_CAP}",
            s1.read
        );
        assert!(
            s1.hash <= TURN_CAP,
            "turn {step}: SEAT1 hash {} > {TURN_CAP}",
            s1.hash
        );
        assert!(
            s1.encode <= TURN_CAP,
            "turn {step}: SEAT1 encode {} > {TURN_CAP}",
            s1.encode
        );
        s1
    }

    fn assert_observed_turn_within_cap(step: usize) -> observe::ObservedTurnBytes {
        let snap = observe::snapshot();
        for (seat, obs) in &snap {
            assert!(
                obs.read <= TURN_CAP,
                "turn {step}: {seat} observed read {} > {TURN_CAP}",
                obs.read
            );
            assert!(
                obs.total_hash() <= TURN_CAP,
                "turn {step}: {seat} observed hash {} > {TURN_CAP}",
                obs.total_hash()
            );
            assert!(
                obs.total_encode() <= TURN_CAP,
                "turn {step}: {seat} observed encode {} > {TURN_CAP}",
                obs.total_encode()
            );
        }
        observe::seat_bytes(SEAT1)
    }

    struct ResumeDriveOut {
        completed: Value,
        s1_totals: SeatTurnWork,
        s1_obs: observe::ObservedTurnBytes,
        s2_obs_encode: usize,
        s2_before_done: Vec<String>,
    }

    fn drive_resume_with_sibling(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        turn_work: &TurnWorkMap,
        (ui1, ui2): (&mut ClientSock, &mut ClientSock),
        (cwd, file2): (&str, &Path),
    ) -> ResumeDriveOut {
        let mut s1_totals = SeatTurnWork::default();
        let mut s1_obs = observe::ObservedTurnBytes::default();
        let mut s2_obs_encode = 0_usize;
        let mut s2_before_done = Vec::new();
        let mut completed = None;
        for step in 0..128_usize {
            let text = format!("s2-{step}");
            append_line(
                file2,
                &user_line("sess-2", cwd, &format!("s2-live-{step}"), &text),
            );
            turn_work.lock().unwrap().clear();
            observe::reset();
            let _ = ep.turn_clock(clock);
            let s1 = assert_turn_within_cap(turn_work, step);
            let obs1 = assert_observed_turn_within_cap(step);
            s2_obs_encode = s2_obs_encode.saturating_add(observe::seat_bytes(SEAT2).encode);
            s1_obs.read = s1_obs.read.saturating_add(obs1.read);
            s1_obs.hash = s1_obs.hash.saturating_add(obs1.hash);
            s1_obs.bridge_req = s1_obs.bridge_req.saturating_add(obs1.bridge_req);
            s1_obs.encode = s1_obs.encode.saturating_add(obs1.encode);
            s1_totals.read = s1_totals.read.saturating_add(s1.read);
            s1_totals.hash = s1_totals.hash.saturating_add(s1.hash);
            s1_totals.proj_calls = s1_totals.proj_calls.saturating_add(s1.proj_calls);
            collect_upserts(ui2, &mut s2_before_done);
            let snap = ui1
                .drain()
                .1
                .into_iter()
                .find(|f| f["kind"] == json!("snapshot") && f["complete"] == json!(true));
            if let Some(s) = snap {
                completed = Some(s);
                break;
            }
        }
        ResumeDriveOut {
            completed: completed.expect("SEAT1 resume never completed"),
            s1_totals,
            s1_obs,
            s2_obs_encode,
            s2_before_done,
        }
    }

    struct DetachedFixture {
        ep: ConversationEndpoint,
        clock: ManualClock,
        turn_work: TurnWorkMap,
        creds: PathBuf,
        cwd: String,
        committed_len: usize,
        file2: PathBuf,
        ui2: ClientSock,
        snap1: Value,
    }

    fn open_detached_two_seat_endpoint(root: &Path, sock_dir: &Path) -> DetachedFixture {
        let (routes, creds) = install_acp_routes(root);
        let (cwd, committed_len, file2) =
            write_detached_512k_fixture(&routes, &root.join("transcripts"));
        let hist = Arc::new(Mutex::new(NativeHistory::new(routes)));
        let (source, turn_work) = PeerMeteredSource::new(hist);
        let auth = auth_seats(&[(SEAT1, "gen-1"), (SEAT2, "gen-2")]);
        let mut ep = ConversationEndpoint::open(sock_dir, &creds, auth, Box::new(source)).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let (mut ui1_a, mut ui2) = (
            ClientSock::connect(ep.socket()),
            ClientSock::connect(ep.socket()),
        );
        handshake(&mut ep, &clock, &mut ui1_a, ("surface", SEAT1), &creds);
        handshake(&mut ep, &clock, &mut ui2, ("surface", SEAT2), &creds);
        let snap1 = register_and_ack_all(&mut ep, &clock, &mut ui1_a, "r-init-1", None);
        drop(register_and_ack_all(
            &mut ep, &clock, &mut ui2, "r-init-2", None,
        ));
        drop(ui1_a);
        let _ = ep.turn_clock(&clock);
        DetachedFixture {
            ep,
            clock,
            turn_work,
            creds,
            cwd,
            committed_len,
            file2,
            ui2,
            snap1,
        }
    }

    #[test]
    fn proof_resume_revalidation_turn_budget_detached_512k_one_limit_and_sibling() {
        let (root, sock_dir) = (
            scratch("prf-f1-turn-budget").unwrap(),
            socket_dir("prf-f1-turn-budget").unwrap(),
        );
        let mut fx = open_detached_two_seat_endpoint(&root, &sock_dir);
        let mut ui1_b = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui1_b,
            ("surface", SEAT1),
            &fx.creds,
        );
        let acks_before = fx.ep.counters().ack_accepted;
        ui1_b.send(&ui1_b.frame(
            "register",
            &json!({ "requestId": "r-res-1", "cursor": fx.snap1["cursor"] }),
        ));
        let out = drive_resume_with_sibling(
            &mut fx.ep,
            &fx.clock,
            &fx.turn_work,
            (&mut ui1_b, &mut fx.ui2),
            (&fx.cwd, &fx.file2),
        );
        assert_eq!(out.completed["cursor"], fx.snap1["cursor"]);
        assert_eq!(out.completed["items"], json!([]));
        assert_eq!(out.s1_totals.read, fx.committed_len);
        assert_eq!(out.s1_totals.hash, fx.committed_len);
        assert_eq!(out.s1_totals.proj_calls, 0);
        assert_eq!(out.s1_obs.read, fx.committed_len);
        assert_eq!(out.s1_obs.hash, fx.committed_len);
        assert_eq!(out.s1_obs.bridge_req, 0);
        assert!(out.s1_obs.encode > 0 && out.s2_obs_encode > 0);
        assert_ne!(out.s2_before_done.len(), 0);
        ui1_b.send(&ui1_b.frame(
            "ack",
            &json!({ "requestId": "r-res-1", "cursor": out.completed["cursor"] }),
        ));
        let _ = fx.ep.turn_clock(&fx.clock);
        assert_eq!(fx.ep.counters().ack_accepted, acks_before.saturating_add(1));
    }
}
