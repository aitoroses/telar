use core::cell::Cell;
use std::hint::black_box;
use telar_js::{BoundedProduction, JsError};
use telar_scenario::plugin::PluginError;

#[derive(Clone, Copy, Debug, Default)]
struct Sample {
    request: usize,
    production: BoundedProduction,
    handed_off: usize,
    allocated: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Probe {
    Off,
    Measure,
    Discard,
}

thread_local! {
    static PROBE: Cell<Probe> = const { Cell::new(Probe::Off) };
    static SAMPLE: Cell<Sample> = Cell::default();
}

pub(super) fn discard_if_injected(err: &JsError) {
    if PROBE.get() == Probe::Discard {
        drop(black_box(format!("{err}")));
    }
}

pub(super) fn measure_conversion(
    line: &str,
    production: BoundedProduction,
    convert: impl FnOnce() -> Result<String, PluginError>,
) -> Result<String, PluginError> {
    if PROBE.get() == Probe::Off {
        return convert();
    }
    let mut output = None;
    let allocations = super::conversation_allocation_test::measure(|| output = Some(convert()));
    let result = output.unwrap();
    let handed_off = if let Err(PluginError::InvalidAnswer { message }) = &result {
        message.len()
    } else {
        0
    };
    SAMPLE.set(Sample {
        request: line.len(),
        production,
        handed_off,
        allocated: allocations.bytes_total,
    });
    result
}

#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_bridge_progress_test::tests::open_test_world;
    use super::super::conversation_budget::{TURN_ENCODE_CAP, TurnBudget, observe};
    use super::super::conversation_endpoint::{ConversationEndpoint, Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_index::HistoryMetrics;
    use super::super::conversation_history_stage::{call_staged_bounded, exchange_with_credit};
    use super::super::conversation_history_test::tests::{ClientSock, auth_seats, handshake};
    use super::super::conversation_history_test::tests::{install_acp_routes, user_line};
    use super::super::conversation_host::ConversationDriver;
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::js_transport::JsTransport;
    use super::{PROBE, Probe, SAMPLE, Sample};
    use serde_json::Value;
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_core::world::{ManualClock, TimestampMs};
    use telar_js::{JsPlugin, Limits, VerifiedModule};
    use telar_powers::process::CallDeadline;
    use telar_scratch::scratch;
    use telar_scratch::socket_dir;

    fn load_throwing_transport() -> JsTransport {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "throw-test", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const m = frame.args && frame.args.mode;
  if (m === "err") throw new Error("e".repeat(300000));
  if (m === "min") throw new Error("short");
  return { type: "answer", id: frame.id, value: { ok: true } };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        JsTransport::open(&module, CallDeadline::default_call()).unwrap()
    }

    fn run_throw(max_resp: usize, probe: Probe, mode: &str) -> Sample {
        let (_root, _, _, mut world) = open_test_world("throwing-credit");
        world.transport = Some(load_throwing_transport());
        let mut budget = TurnBudget::fresh();
        let mut metrics = HistoryMetrics::default();
        observe::reset();
        let _guard = observe::SeatGuard::enter(Some("s-throw"));
        PROBE.set(probe);
        let result = exchange_with_credit(
            &mut world,
            ("p", 0, || json!({"mode":mode})),
            (60, max_resp),
            (&mut budget, &mut metrics),
        );
        PROBE.set(Probe::Off);
        assert!(result.is_none());
        let sample = SAMPLE.take();
        assert_eq!(sample.request, 60);
        let production = sample.production;
        assert_eq!(production.sink, 0);
        assert_eq!(sample.handed_off, production.total_produced());
        assert!(sample.handed_off > 0 && sample.handed_off <= max_resp);
        let observed = observe::seat_bytes("s-throw");
        assert_eq!(observed.bridge_req, 60);
        assert_eq!(observed.bridge_resp, sample.handed_off);
        assert_eq!(
            observed.total_encode(),
            60_usize.saturating_add(sample.handed_off)
        );
        assert_eq!(
            metrics.proj_wire_bytes,
            60_usize.saturating_add(sample.handed_off)
        );
        let remaining = TURN_ENCODE_CAP
            .checked_sub(60)
            .unwrap()
            .checked_sub(max_resp)
            .unwrap();
        assert_eq!(budget.encode_rem(), remaining);
        spend_remaining(&mut world, &mut budget, &mut metrics, remaining);
        sample
    }

    #[derive(Default)]
    struct Trace {
        thrown: Option<(u64, Sample, usize)>,
        released: Vec<(u64, usize)>,
        clean: bool,
    }

    struct ThrowingPeer {
        hist: NativeHistory,
        cap: usize,
        trace: Arc<Mutex<Trace>>,
    }

    impl SnapshotSource for ThrowingPeer {
        fn page(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            request: (&str, Option<&Value>),
            budget: &mut TurnBudget,
        ) -> Paged {
            if budget.encode_rem() != TURN_ENCODE_CAP {
                return Paged::Pending;
            }
            if self.hist.active_stage_ids_for_test().is_empty() {
                return self.hist.page(binding, owner, request, budget);
            }
            let world = self.hist.world_for_test_mut().unwrap();
            let original = world.transport.replace(load_throwing_transport());
            let mut metrics = HistoryMetrics::default();
            PROBE.set(Probe::Measure);
            let result = exchange_with_credit(
                world,
                ("p", 0, || json!({"mode":"err"})),
                (60, self.cap),
                (budget, &mut metrics),
            );
            PROBE.set(Probe::Off);
            world.transport = original;
            assert!(result.is_none());
            let mut trace = self.trace.lock().unwrap();
            assert!(trace.thrown.is_none());
            trace.thrown = Some((owner.0, SAMPLE.take(), budget.encode_rem()));
            Paged::Unavailable
        }

        fn release(&mut self, _: &Binding, _: StreamOwner) {
            panic!("unbudgeted owner release");
        }

        fn release_budgeted(
            &mut self,
            binding: &Binding,
            owner: StreamOwner,
            budget: &mut TurnBudget,
        ) {
            self.trace
                .lock()
                .unwrap()
                .released
                .push((owner.0, budget.encode_rem()));
            self.hist.release_budgeted(binding, owner, budget);
            assert_eq!(self.hist.active_stage_ids_for_test(), Vec::<String>::new());
            assert_eq!(
                self.hist.closing_stage_ids_for_test().is_empty(),
                self.cap == 256
            );
        }

        fn service_cleanup(&mut self, active: &BTreeSet<u64>) -> usize {
            let work = self.hist.service_cleanup(active);
            let mut trace = self.trace.lock().unwrap();
            if let Some((id, _, _)) = trace.thrown
                && !trace.released.is_empty()
                && !active.contains(&id)
            {
                trace.clean = self.hist.closing_stage_ids_for_test().is_empty();
            }
            work
        }
    }

    fn assert_throw_turn(trace: &Trace, cap: usize, produced: usize) {
        let (id, sample, balance) = trace.thrown.unwrap();
        assert_eq!(sample.request, 60);
        assert_eq!(sample.allocated, 0);
        assert_eq!(sample.handed_off, cap);
        assert_eq!(sample.production.total_produced(), cap);
        let paid = sample.request.checked_add(cap).unwrap();
        assert_eq!(balance, TURN_ENCODE_CAP.checked_sub(paid).unwrap());
        assert_eq!(trace.released, [(id, balance)]);
        assert!(produced >= paid && produced <= TURN_ENCODE_CAP);
        if balance == 0 {
            assert_eq!(produced, paid);
        } else {
            assert!(produced > paid);
        }
    }

    fn prepare_throw(root: &Path, seat: &str) -> (NativeHistory, PathBuf) {
        let (routes, creds) = install_acp_routes(root);
        let cwd = root.display().to_string();
        let path = root.join("throw.jsonl");
        let row = user_line("s1", &cwd, "u", &"中".repeat(70_000));
        fs::write(&path, format!("{row}\n")).unwrap();
        set_test_route(
            &routes,
            seat,
            "gen-1",
            "s1",
            (&cwd, &cwd, &path.display().to_string()),
        );
        (NativeHistory::new_with_manual_watch(routes), creds)
    }

    fn drive_throw(cap: usize) {
        let root = scratch("throw-control").unwrap();
        let sockets = socket_dir("throw-control").unwrap();
        let seat = "s-000001";
        let (hist, creds) = prepare_throw(&root, seat);
        let auth = auth_seats(&[(seat, "gen-1")]);
        let trace = Arc::new(Mutex::new(Trace::default()));
        let peer = ThrowingPeer {
            hist,
            cap,
            trace: Arc::clone(&trace),
        };
        let mut ep = ConversationEndpoint::open(&sockets, &creds, auth, Box::new(peer)).unwrap();
        let clock = ManualClock::new(TimestampMs::new(1000));
        let mut sock = ClientSock::connect(ep.socket());
        handshake(&mut ep, &clock, &mut sock, ("surface", seat), &creds);
        sock.send(&sock.frame("register", &json!({"requestId":"r-throw"})));
        let mut frames = Vec::new();
        let mut settled = false;
        for _ in 0..16 {
            observe::reset();
            let _ = ep.turn_clock(&clock);
            let bytes = observe::snapshot()
                .values()
                .map(|b| b.total_encode())
                .sum::<usize>();
            assert!(bytes <= TURN_ENCODE_CAP, "turn overrun {bytes}");
            let t = trace.lock().unwrap();
            if !settled && t.thrown.is_some() {
                assert_throw_turn(&t, cap, bytes);
                settled = true;
            }
            frames.extend(
                sock.drain()
                    .1
                    .into_iter()
                    .filter(|v| v["kind"] != "activity"),
            );
            if t.clean && ep.peers.is_empty() && !frames.is_empty() {
                break;
            }
        }
        assert!(settled);
        assert!(ep.peers.is_empty());
        let t = trace.lock().unwrap();
        assert!(t.clean);
        assert_eq!(t.released.len(), 1);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0]["kind"], "error");
        assert_eq!(frames[0]["code"], "CAPABILITY_UNAVAILABLE");
        assert_eq!(frames[0]["requestId"], "r-throw");
    }

    #[test]
    fn reserve_before_produce_throw_through_endpoint_release_control_and_reap() {
        for cap in [256, 262_084] {
            drive_throw(cap);
        }
    }

    fn spend_remaining(
        world: &mut super::super::runner_impl::InstallationWorld,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
        remaining: usize,
    ) {
        assert!(
            exchange_with_credit(
                world,
                ("p", 0, || panic!("overdraw made a request")),
                (1, remaining),
                (budget, metrics)
            )
            .is_none()
        );
        if remaining > 0 {
            world.transport = Some(load_throwing_transport());
            assert!(
                call_staged_bounded(
                    world,
                    ((&json!({}), "s1", "/cwd"), String::new(), &json!({})),
                    (1024, remaining.checked_sub(1024).unwrap()),
                    (budget, metrics)
                )
                .is_some()
            );
        }
        let total = observe::seat_bytes("s-throw").total_encode();
        assert!(total <= TURN_ENCODE_CAP);
        assert_eq!(total, metrics.proj_wire_bytes);
    }

    #[test]
    fn reserve_before_produce_throwing_transport_256_and_262084_and_credit() {
        for cap in [256, 262_084] {
            let got = run_throw(cap, Probe::Measure, "err");
            assert_eq!(got.handed_off, cap);
            let short = run_throw(cap, Probe::Measure, "min");
            assert!(short.handed_off < cap);
            assert_eq!(short.allocated, 0);
            assert_eq!(got.allocated, 0, "unexpected allocation in error handoff");
        }
    }

    #[test]
    fn reserve_before_produce_discarded_encode_mutation_control() {
        for cap in [256, 262_084] {
            let got = run_throw(cap, Probe::Discard, "err");
            assert_eq!(got.handed_off, cap);
            assert!(got.allocated > u64::try_from(cap).unwrap());
        }
    }

    #[test]
    fn reserve_before_produce_partial_throw_and_escaped_controls() {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "ctl", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const m = frame.args && frame.args.mode;
  if (m === "partial_throw") {
    return { type: "answer", id: frame.id, value: { a: "x".repeat(120), get z() { throw new Error("e".repeat(4000)); } } };
  }
  if (m === "escaped") {
    return { type: "answer", id: frame.id, value: { s: "\u0001".repeat(200) } };
  }
  return { type: "answer", id: frame.id, value: { ok: true } };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        let mut plugin = JsPlugin::load(&module, Limits::standard(), || false).unwrap();
        drop(plugin.declare_line().unwrap());
        for mode in ["partial_throw", "escaped"] {
            let req =
                format!(r#"{{"type":"call","id":"1","point":"p","args":{{"mode":"{mode}"}}}}"#);
            let (used, out) = plugin.call_line_bounded(&req, 256, || false);
            assert!(out.is_err());
            let prod = plugin.last_bounded_production();
            assert_eq!(used, prod.total_produced());
            assert!(prod.total_produced() <= 256);
        }
    }

    #[test]
    fn reserve_before_produce_oversized_first_item_complete_turn() {
        let root = scratch("reserve-oversized-first").unwrap();
        let (routes, _) = install_acp_routes(&root);
        let tdir = root.join("t");
        fs::create_dir_all(&tdir).unwrap();
        let cwd = tdir.display().to_string();
        let path = tdir.join("oversized.jsonl");
        let huge = user_line("s1", &cwd, "u-big", &"x".repeat(600_000));
        fs::write(&path, format!("{huge}\n")).unwrap();
        set_test_route(
            &routes,
            "s-big",
            "g1",
            "s1",
            (&cwd, &cwd, &path.display().to_string()),
        );
        let mut hist = NativeHistory::new_with_manual_watch(routes);
        let b = Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from("s-big"),
            generation: String::from("g1"),
        };
        let mut unavailable = false;
        for _ in 0..512 {
            let mut tb = TurnBudget::fresh();
            observe::reset();
            let _g = observe::SeatGuard::enter(Some("s-big"));
            let step = hist.page(&b, StreamOwner(1), ("r-1", None), &mut tb);
            let enc = observe::seat_bytes("s-big").total_encode();
            assert!(
                enc <= TURN_ENCODE_CAP,
                "turn encode {enc} > {TURN_ENCODE_CAP}"
            );
            if matches!(step, Paged::Unavailable) {
                unavailable = true;
                break;
            }
        }
        assert!(unavailable);
    }
}
