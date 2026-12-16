use super::super::conversation_live_ledger::live_ledger::{self, OwnerTag};
use super::Peer;
use std::cell::Cell;

impl Peer {
    pub(in super::super) const fn set_write_cap(&mut self, cap: Option<usize>) {
        self.write_cap = cap;
    }

    pub(in super::super) const fn set_write_block(&mut self, block: super::WriteBlock) {
        self.write_block = block;
    }
}

#[derive(Default, Clone, Copy)]
struct Stats {
    validated: usize,
    queued: usize,
    written: usize,
    moved: usize,
    released: usize,
    max_out: usize,
}

thread_local! {
    static STATS: Cell<Stats> = Cell::default();
    static MEASURE: Cell<bool> = const {Cell::new(false)};
}
fn update(f: impl FnOnce(&mut Stats)) {
    let mut s = STATS.get();
    f(&mut s);
    STATS.set(s);
}
fn retained() -> usize {
    live_ledger::current_owner_bytes(OwnerTag::Outbound)
}
#[derive(Debug, PartialEq, Eq)]
pub struct FrameLease {
    addr: usize,
    len: usize,
}
impl Clone for FrameLease {
    fn clone(&self) -> Self {
        panic!("snapshot copied during measured delivery")
    }
}
impl FrameLease {
    pub(in super::super) fn start(line: &str) -> Option<Self> {
        if !MEASURE.get() {
            return None;
        }
        live_ledger::set_total(OwnerTag::Outbound, retained().saturating_add(line.len()));
        Some(Self {
            addr: line.as_ptr().addr(),
            len: line.len(),
        })
    }
    pub(in super::super) fn validating(&self, line: &str) {
        assert_eq!(self.addr, line.as_ptr().addr());
        assert_eq!(self.len, line.len());
        update(|s| s.validated = s.validated.saturating_add(1));
    }
    pub(in super::super) fn queued(mut self, peer: &mut Peer) {
        let frame = peer.out.back_mut().unwrap();
        let same = self.addr == frame.bytes.as_ptr().addr();
        assert_eq!(frame.bytes.len(), self.len.saturating_add(1));
        assert_eq!(frame.bytes.last(), Some(&b'\n'));
        if same {
            live_ledger::set_total(OwnerTag::Outbound, retained().saturating_add(1));
        } else {
            live_ledger::set_total(
                OwnerTag::Outbound,
                retained().saturating_add(frame.bytes.len()),
            );
            live_ledger::set_total(
                OwnerTag::Outbound,
                retained().checked_sub(self.len).unwrap(),
            );
        }
        self.addr = frame.bytes.as_ptr().addr();
        self.len = frame.bytes.len();
        update(|s| {
            s.queued = s.queued.saturating_add(1);
            s.moved = s.moved.saturating_add(usize::from(!same));
            s.max_out = s.max_out.max(retained());
        });
        frame.lease = Some(self);
    }
    pub(in super::super) fn written(&self, bytes: &[u8], n: usize) {
        assert_eq!(self.addr, bytes.as_ptr().addr());
        assert_eq!(self.len, bytes.len());
        update(|s| s.written = s.written.saturating_add(n));
    }
}
impl Drop for FrameLease {
    fn drop(&mut self) {
        if live_ledger::is_active() {
            live_ledger::set_total(
                OwnerTag::Outbound,
                retained().checked_sub(self.len).unwrap(),
            );
            update(|s| s.released = s.released.saturating_add(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::super::conversation_history_test::tests::{
        ClientSock, SharedHistory, auth_seats, handshake, install_acp_routes, user_line,
    };
    use super::super::super::conversation_host::ConversationDriver;
    use super::super::super::conversation_live_ledger::tests::near_limit_500_row;
    use super::super::WriteBlock;
    use super::{MEASURE, STATS, Stats, live_ledger, retained};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use std::sync::{Arc, Mutex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_scratch::{scratch, socket_dir};
    const SEAT: &str = "s-000001";
    struct Active;
    impl Drop for Active {
        fn drop(&mut self) {
            MEASURE.set(false);
        }
    }
    #[derive(PartialEq, Eq, Clone, Copy)]
    enum Delivery {
        Open,
        Stage,
        Discard,
        Resume,
    }
    fn run(mode: Delivery) {
        let root = scratch("frame-move").unwrap();
        let sock_dir = socket_dir("frame-move").unwrap();
        let (routes, creds) = install_acp_routes(&root);
        let cwd = root.display().to_string();
        let path = root.join("s1.jsonl");
        let initial = if matches!(mode, Delivery::Resume | Delivery::Stage) {
            String::new()
        } else {
            near_limit_500_row(&cwd, &"字".repeat(1_000), "a")
        };
        fs::write(&path, initial).unwrap();
        set_test_route(
            &routes,
            SEAT,
            "gen-1",
            "s-peak",
            (&cwd, &cwd, &path.display().to_string()),
        );
        let hist = Arc::new(Mutex::new(NativeHistory::new_with_manual_watch(routes)));
        let source = SharedHistory {
            inner: Arc::clone(&hist),
            hold_gen: None,
            held: Arc::default(),
        };

        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut register = json!({"requestId":"r-open"});
        if mode == Delivery::Resume {
            register["cursor"] = seed(&mut ep, &clock, &creds);
            let text = "a".repeat(510_000);
            fs::write(
                &path,
                format!("{}\n", user_line("s-peak", &cwd, "u-r", &text)),
            )
            .unwrap();
        }
        if mode == Delivery::Stage {
            drop(seed(&mut ep, &clock, &creds));
            fs::write(&path, near_limit_500_row(&cwd, &"字".repeat(1_000), "a")).unwrap();
            measure_stage(&mut ep, &clock, &creds, &register);
            return;
        }
        trace_delivery(ep, &clock, &creds, mode, &register);
    }

    fn trace_delivery(
        mut ep: ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
        mode: Delivery,
        register: &Value,
    ) {
        let _ledger = live_ledger::start();
        STATS.set(Stats::default());
        MEASURE.set(true);
        let _active = Active;
        let mut ui = ClientSock::connect(ep.socket());
        handshake(&mut ep, clock, &mut ui, ("surface", SEAT), creds);
        deliver(&mut ep, clock, ui, mode, register);
    }

    #[test]
    fn native_stage_allocation_includes_reads_spill_and_conversion() {
        run(Delivery::Stage);
    }

    fn measure_stage(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        creds: &Path,
        register: &Value,
    ) {
        use super::super::super::conversation_budget::observe;
        use super::super::super::conversation_history_compact::LIVE_SIMULTANEOUS_BUDGET;

        let mut ui = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui, ("surface", SEAT), creds);
        ui.send(&ui.frame("register", register));
        observe::reset_stage_retained();
        let usage = allocation_counter::measure(|| {
            let mut turns = 0_usize;
            while turns < 64 && observe::stage_retained_snapshot().1 < 1_000_000 {
                let _ = ep.turn_clock(clock);
                turns = turns.saturating_add(1);
            }
        });
        assert!(observe::stage_retained_snapshot().1 >= 1_000_000);
        let peak = usize::try_from(usage.bytes_max).unwrap();
        assert!(
            peak <= LIVE_SIMULTANEOUS_BUDGET,
            "read and stage peak {peak}"
        );
    }

    fn seed(ep: &mut ConversationEndpoint, clock: &ManualClock, creds: &Path) -> Value {
        let mut ui = ClientSock::connect(ep.socket());
        handshake(ep, clock, &mut ui, ("surface", SEAT), creds);
        ui.send(&ui.frame("register", &json!({"requestId":"seed"})));
        let snap = next_snapshot(ep, clock, &mut ui);
        assert_eq!(snap["complete"], json!(true));
        ui.send(&ui.frame("ack", &json!({"requestId":"seed","cursor":snap["cursor"]})));
        let _ = ep.turn_clock(clock);
        drop(ui);
        let _ = ep.turn_clock(clock);
        snap["cursor"].clone()
    }

    fn next_snapshot(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
    ) -> Value {
        for _ in 0..2048 {
            let _ = ep.turn_clock(clock);
            let frames = ui.drain().1;
            let mut snapshots = frames
                .into_iter()
                .filter(|v| v["kind"] != json!("activity"));
            if let Some(frame) = snapshots.next() {
                assert_eq!(frame["kind"], json!("snapshot"));
                assert_eq!(snapshots.next(), None);
                return frame;
            }
        }
        panic!("no snapshot frame");
    }

    fn deliver(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        mut ui: ClientSock,
        mode: Delivery,
        register: &Value,
    ) {
        ep.set_client_write_block(WriteBlock::BlockAlways);
        ui.send(&ui.frame("register", register));
        assert!(
            (0..1024).any(|_| {
                let _ = ep.turn_clock(clock);
                STATS.get().queued > 0
            }),
            "no queued snapshot"
        );
        assert!(STATS.get().validated > 1);
        let first = retained();
        assert!(first > 500_000);
        assert_bounds();
        for _ in 0..32 {
            let _ = ep.turn_clock(clock);
        }
        assert_bounds();
        assert_eq!(retained(), first);
        if mode == Delivery::Discard {
            drop(ui);
            let _ = ep.turn_clock(clock);
            assert_eq!(retained(), 0);
            assert_eq!(STATS.get().released, 1);
            return;
        }
        ep.set_client_write_block(WriteBlock::Open);
        ep.set_client_write_cap(Some(8192));
        let _ = ep.turn_clock(clock);
        assert!(STATS.get().written > 0);

        let snap = next_snapshot(ep, clock, &mut ui);
        if mode == Delivery::Resume {
            assert_eq!(snap["complete"], json!(true));
            assert_eq!(snap["cursor"]["epoch"], register["cursor"]["epoch"]);
            assert_eq!(snap["cursor"]["offset"], json!(1));
            assert_eq!(snap["items"][0]["text"].as_str().unwrap().len(), 510_000);
            assert_eq!(STATS.get().queued, 1);
        } else {
            drain_pages(ep, clock, &mut ui, snap);
        }
        assert_eq!(retained(), 0);
        assert_eq!(STATS.get().queued, STATS.get().released);
        assert_bounds();
    }
    #[test]
    fn live_peak_ledger_endpoint_complete_resume() {
        run(Delivery::Resume);
    }
    fn drain_pages(
        ep: &mut ConversationEndpoint,
        clock: &ManualClock,
        ui: &mut ClientSock,
        mut snap: Value,
    ) {
        assert_eq!(snap["complete"], json!(false));
        let mut n = 0_usize;
        loop {
            n = n.saturating_add(snap["items"].as_array().unwrap().len());
            if snap["complete"] == json!(true) {
                break;
            }
            snap = next_snapshot(ep, clock, ui);
        }
        assert_eq!(n, 500);
        assert!(STATS.get().queued >= 5);
    }
    fn assert_bounds() {
        let peak = live_ledger::snapshot().combined;
        assert!(
            peak <= 1_400_000,
            "delivery live peak {peak} exceeds 1400000"
        );
        assert_eq!(STATS.get().moved, 0);
        assert!(STATS.get().max_out <= 524_289);
    }
    #[test]
    fn live_peak_ledger_endpoint_partial_open() {
        run(Delivery::Open);
    }
    #[test]
    fn live_peak_ledger_endpoint_discard() {
        run(Delivery::Discard);
    }
}
