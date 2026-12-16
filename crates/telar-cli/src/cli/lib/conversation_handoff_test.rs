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
pub(in super::super) struct FrameLease {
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
        update(|s| s.validated += 1);
    }
    pub(in super::super) fn queued(mut self, peer: &mut Peer) {
        let frame = peer.out.back_mut().unwrap();
        let same = self.addr == frame.bytes.as_ptr().addr();
        assert_eq!(frame.bytes.len(), self.len + 1);
        assert_eq!(frame.bytes.last(), Some(&b'\n'));
        if !same {
            live_ledger::set_total(OwnerTag::Outbound, retained() + frame.bytes.len());
            live_ledger::set_total(OwnerTag::Outbound, retained() - self.len);
        } else {
            live_ledger::set_total(OwnerTag::Outbound, retained() + 1);
        }
        self.addr = frame.bytes.as_ptr().addr();
        self.len = frame.bytes.len();
        update(|s| {
            s.queued += 1;
            s.moved += usize::from(!same);
            s.max_out = s.max_out.max(retained());
        });
        frame.lease = Some(self);
    }
    pub(in super::super) fn written(&self, bytes: &[u8], n: usize) {
        assert_eq!(self.addr, bytes.as_ptr().addr());
        assert_eq!(self.len, bytes.len());
        update(|s| s.written += n);
    }
}
impl Drop for FrameLease {
    fn drop(&mut self) {
        if live_ledger::is_active() {
            live_ledger::set_total(
                OwnerTag::Outbound,
                retained().checked_sub(self.len).unwrap(),
            );
            update(|s| s.released += 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::conversation_endpoint::ConversationEndpoint;
    use super::super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::super::conversation_history_test::tests::{
        ClientSock, SharedHistory, auth_seats, handshake, install_acp_routes,
    };
    use super::super::super::conversation_host::ConversationDriver;
    use super::super::super::conversation_live_ledger::tests::near_limit_500_row;
    use super::super::WriteBlock;
    use super::{MEASURE, STATS, Stats, live_ledger, retained};
    use serde_json::json;
    use std::fs;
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
    fn run(discard: bool) {
        let root = scratch("frame-move").unwrap();
        let sock_dir = socket_dir("frame-move").unwrap();
        let (routes, creds) = install_acp_routes(&root);
        let cwd = root.display().to_string();
        let path = root.join("s1.jsonl");
        fs::write(&path, near_limit_500_row(&cwd, &"字".repeat(1_000), "a")).unwrap();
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
        let _ledger = live_ledger::start();
        STATS.set(Stats::default());
        MEASURE.set(true);
        let _active = Active;
        let mut ep = ConversationEndpoint::open(
            &sock_dir,
            &creds,
            auth_seats(&[(SEAT, "gen-1")]),
            Box::new(source),
        )
        .unwrap();
        let clock = ManualClock::new(TimestampMs::new(1_000));
        let mut ui = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut ui, ("surface", SEAT), &creds);
        ep.set_client_write_block(WriteBlock::BlockAlways);
        ui.send(&ui.frame("register", &json!({"requestId":"r-open"})));
        assert!(
            (0..1024).any(|_| {
                let _ = ep.turn_clock(&clock);
                STATS.get().queued > 0
            }),
            "no queued snapshot"
        );
        assert!(STATS.get().validated > 1);
        let first = retained();
        assert!(first > 500_000);
        assert_bounds();
        for _ in 0..32 {
            let _ = ep.turn_clock(&clock);
        }
        assert_bounds();
        assert_eq!(retained(), first);
        if discard {
            drop(ui);
            let _ = ep.turn_clock(&clock);
            assert_eq!(retained(), 0);
            assert_eq!(STATS.get().released, 1);
            return;
        }
        ep.set_client_write_block(WriteBlock::Open);
        ep.set_client_write_cap(Some(8192));
        let _ = ep.turn_clock(&clock);
        assert!(STATS.get().written > 0);
        let mut n = 0;
        for _ in 0..2048 {
            let _ = ep.turn_clock(&clock);
            for frame in ui.drain().1 {
                assert_eq!(frame["kind"], json!("snapshot"));
                let values = frame["items"].as_array().unwrap();
                n += values.len();
                if frame["complete"] == json!(true) {
                    assert_eq!(n, 500);
                    assert_eq!(retained(), 0);
                    assert!(STATS.get().queued >= 5);
                    assert_eq!(STATS.get().queued, STATS.get().released);
                    assert_bounds();
                    return;
                }
            }
        }
        panic!("no final frame");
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
        run(false);
    }
    #[test]
    fn live_peak_ledger_endpoint_discard() {
        run(true);
    }
}
