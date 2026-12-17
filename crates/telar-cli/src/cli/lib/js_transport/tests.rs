use super::*;
use core::time::Duration;
use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};

fn module(source: &str) -> VerifiedModule {
    let hash = Sha256Hex::new(sha256_bytes_hex(source.as_bytes())).unwrap();
    VerifiedModule::from_bytes(source.as_bytes(), &hash).unwrap()
}

#[test]
fn startup_and_declare_share_the_timeout() {
    for source in [
        "for (;;) {} export const declare = {}; export function call(f) { return f; }",
        "export const declare = { toJSON() { for (;;) {} } }; export function call(f) { return f; }",
    ] {
        let module = module(source);
        let deadline = CallDeadline::start(Duration::from_millis(20));
        assert!(matches!(
            JsTransport::open(&module, deadline),
            Err(PluginError::Process(ProcessError::TimedOut {
                timeout_ms: 20,
                ..
            }))
        ));
    }
}

#[test]
fn call_uses_its_own_timeout() {
    let module = module(
        r#"export const declare = { type: "declare", v: 1, name: "score", capabilities: [], opens: [], fills: ["input:score.run"], wraps: [] };
        export function call() { for (;;) {} }"#,
    );
    let mut transport = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
    let call =
        decode_wire_frame(r#"{"type":"call","id":"one","point":"input:score.run"}"#).unwrap();
    let deadline = CallDeadline::start(Duration::from_millis(20));
    assert!(matches!(
        transport.exchange(&call, deadline),
        Err(PluginError::Process(ProcessError::TimedOut {
            timeout_ms: 20,
            ..
        }))
    ));
}

struct FixedReadBridge(&'static str);

impl JsReadBridge for FixedReadBridge {
    fn read(&self, _request_json: &str) -> String {
        self.0.to_owned()
    }
}

#[test]
fn js_pool_reuses_vm_and_rebinds_host_globals() {
    let module = module(
        r#"let calls = 0;
        export const declare = { type: "declare", v: 1, name: "probe", capabilities: ["read"], opens: [], fills: ["probe:run"], wraps: [] };
        export function call(f) {
          calls += 1;
          const readType = typeof globalThis.__telar_read;
          const readVal = readType === "function" ? globalThis.__telar_read("{}") : null;
          return { type: "answer", id: f.id, value: { calls, readType, readVal } };
        }"#,
    );
    let first = JsTransport::open(&module, CallDeadline::default_call()).unwrap();
    let factory = JsFactory::new(module, first);
    let pool = factory.pool();
    let call = decode_wire_frame(r#"{"type":"call","id":"c1","point":"probe:run"}"#).unwrap();

    let mut first_run = pool
        .acquire_powers(
            HostBridges {
                read: Some(Arc::new(FixedReadBridge("first"))),
                ..HostBridges::default()
            },
            CallDeadline::default_call(),
        )
        .unwrap();
    let reply1 = first_run
        .exchange(&call, CallDeadline::default_call())
        .unwrap();
    pool.release(first_run);
    assert_eq!(
        reply1,
        StdioFrame::Answer {
            id: String::from("c1"),
            value: serde_json::json!({ "calls": 1, "readType": "function", "readVal": "first" }),
        }
    );

    let mut second_run = factory.open(CallDeadline::default_call()).unwrap();
    let reply2 = second_run
        .exchange(&call, CallDeadline::default_call())
        .unwrap();
    second_run.shutdown().unwrap();
    assert_eq!(
        reply2,
        StdioFrame::Answer {
            id: String::from("c1"),
            value: serde_json::json!({ "calls": 2, "readType": "undefined", "readVal": null }),
        }
    );
}

#[test]
fn lazy_js_factory_defers_vm_boot_until_first_open() {
    let broken =
        module("for (;;) {} export const declare = {}; export function call(f) { return f; }");
    let lazy = JsFactory::lazy(broken, None);
    assert!(lazy.pool().idle.lock().unwrap().is_empty());
    let deadline = CallDeadline::start(Duration::from_millis(20));
    assert!(matches!(
        lazy.open(deadline),
        Err(PluginError::Process(ProcessError::TimedOut {
            timeout_ms: 20,
            ..
        }))
    ));
}

#[test]
fn js_pool_discards_vm_tainted_by_input_extension() {
    let module = module(
        r#"let mode = "clean";
        export const declare = { type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["input:probe.set", "hook:probe.read"], wraps: [] };
        export function call(f) {
          if (f.point === "input:probe.set") { mode = "dirty"; return { type: "answer", id: f.id, value: { mode } }; }
          return { type: "answer", id: f.id, value: { mode } };
        }"#,
    );
    let factory = JsFactory::lazy(module, None);
    let set_call =
        decode_wire_frame(r#"{"type":"call","id":"s1","point":"input:probe.set"}"#).unwrap();
    let read_call =
        decode_wire_frame(r#"{"type":"call","id":"r1","point":"hook:probe.read"}"#).unwrap();

    let mut first = factory.open(CallDeadline::default_call()).unwrap();
    assert_eq!(
        first
            .exchange(&set_call, CallDeadline::default_call())
            .unwrap(),
        StdioFrame::Answer {
            id: String::from("s1"),
            value: serde_json::json!({ "mode": "dirty" }),
        }
    );
    assert_eq!(
        first
            .exchange(&read_call, CallDeadline::default_call())
            .unwrap(),
        StdioFrame::Answer {
            id: String::from("r1"),
            value: serde_json::json!({ "mode": "dirty" }),
        }
    );
    first.shutdown().unwrap();
    assert!(factory.pool().idle.lock().unwrap().is_empty());

    let mut second = factory.open(CallDeadline::default_call()).unwrap();
    assert_eq!(
        second
            .exchange(&read_call, CallDeadline::default_call())
            .unwrap(),
        StdioFrame::Answer {
            id: String::from("r1"),
            value: serde_json::json!({ "mode": "clean" }),
        }
    );
    second.shutdown().unwrap();
    assert_eq!(factory.pool().idle.lock().unwrap().len(), 1);
}

#[test]
fn js_pool_discards_vm_after_call_error() {
    let module = module(
        r#"let mode = "clean";
        export const declare = { type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["hook:probe.fail", "hook:probe.read"], wraps: [] };
        export function call(f) {
          if (f.point === "hook:probe.fail") { mode = "half-mutated"; throw new Error("boom"); }
          return { type: "answer", id: f.id, value: { mode } };
        }"#,
    );
    let factory = JsFactory::lazy(module, None);
    let fail_call =
        decode_wire_frame(r#"{"type":"call","id":"f1","point":"hook:probe.fail"}"#).unwrap();
    let read_call =
        decode_wire_frame(r#"{"type":"call","id":"r1","point":"hook:probe.read"}"#).unwrap();

    let mut first = factory.open(CallDeadline::default_call()).unwrap();
    assert!(
        first
            .exchange(&fail_call, CallDeadline::default_call())
            .is_err()
    );
    first.shutdown().unwrap();
    assert!(factory.pool().idle.lock().unwrap().is_empty());

    let mut second = factory.open(CallDeadline::default_call()).unwrap();
    assert_eq!(
        second
            .exchange(&read_call, CallDeadline::default_call())
            .unwrap(),
        StdioFrame::Answer {
            id: String::from("r1"),
            value: serde_json::json!({ "mode": "clean" }),
        }
    );
    second.shutdown().unwrap();
}
