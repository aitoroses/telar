#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::panic::{AssertUnwindSafe, RefUnwindSafe, UnwindSafe, catch_unwind};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_js::{
        DEFAULT_MEMORY_BYTES, JsError, JsFilesBridge, JsHostPowers, JsPlugin, Limits, ModuleSource,
        RuntimeAllocator, VerifiedModule, eval_config_module,
    };

    const SIMPLE_MODULE: &str = r#"export const declare = { type: "declare", v: 1, name: "simple", capabilities: [], opens: [], fills: ["input:p.go"], wraps: [] };
export function call(frame) { return { type: "answer", id: frame.id, value: { ok: true } }; }"#;

    fn verified(source: &str) -> VerifiedModule {
        let bytes = source.as_bytes();
        let hash = Sha256Hex::new(sha256_bytes_hex(bytes)).unwrap();
        VerifiedModule::from_bytes(bytes, &hash).unwrap()
    }

    fn deadline_after(ms: u64) -> impl Fn() -> bool + Send + Sync + 'static {
        let start = Instant::now();
        let limit = Duration::from_millis(ms);
        move || start.elapsed() >= limit
    }

    fn expire_at_check(
        target: usize,
    ) -> (Arc<AtomicUsize>, impl Fn() -> bool + Send + Sync + 'static) {
        let checks = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&checks);
        let pred = move || counter.fetch_add(1, Ordering::SeqCst) >= target;
        (checks, pred)
    }

    #[test]
    fn js_plugin_satisfies_send_and_unwind_safety_bounds() {
        const fn assert_bounds<T: Send + UnwindSafe + RefUnwindSafe>() {}
        assert_bounds::<JsPlugin>();

        let plugin =
            JsPlugin::load(&verified(SIMPLE_MODULE), Limits::standard(), || false).unwrap();
        let mut plugin = thread::spawn(move || {
            let mut moved = plugin;
            assert!(moved.declare_line().unwrap().contains(r#""name":"simple""#));
            moved
        })
        .join()
        .unwrap();

        let ref_ok = catch_unwind(|| format!("{plugin:?}")).unwrap();
        assert!(ref_ok.contains("JsPlugin"), "{ref_ok}");

        let checks = AtomicUsize::new(0);
        let unwind_pred = move || {
            assert_ne!(
                checks.fetch_add(1, Ordering::SeqCst),
                2,
                "simulated host predicate unwind"
            );
            false
        };
        let caught = catch_unwind(AssertUnwindSafe(|| {
            let _res = plugin.call_line(
                r#"{"type":"call","id":"s-0","point":"input:p.go"}"#,
                unwind_pred,
            );
        }));
        assert!(caught.is_err());

        let mut plugin = catch_unwind(|| {
            let mut moved = plugin;
            let ok = moved
                .call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, || {
                    false
                })
                .unwrap();
            assert!(ok.contains(r#""ok":true"#), "{ok}");
            moved
        })
        .unwrap();
        assert!(
            plugin
                .declare_line()
                .unwrap()
                .contains(r#""name":"simple""#)
        );
    }

    #[test]
    fn verified_module_refuses_hash_mismatch_and_invalid_utf8_before_js_runs() {
        let bad_js = b"for (;;) {} syntax error @@@";
        let wrong = Sha256Hex::new("0".repeat(64)).unwrap();
        let err = VerifiedModule::from_bytes(bad_js, &wrong).unwrap_err();
        assert!(matches!(err, JsError::HashMismatch { .. }), "{err}");

        let raw = [0xff_u8, 0xfe_u8];
        let hash = Sha256Hex::new(sha256_bytes_hex(&raw)).unwrap();
        let err = VerifiedModule::from_bytes(&raw, &hash).unwrap_err();
        assert!(matches!(err, JsError::InvalidUtf8 { .. }), "{err}");
    }

    #[test]
    fn post_completion_deadline_rejects_load() {
        let (checks, pred) = expire_at_check(2);
        assert_eq!(
            JsPlugin::load(&verified(SIMPLE_MODULE), Limits::standard(), pred).unwrap_err(),
            JsError::TimedOut
        );
        assert_eq!(checks.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn post_completion_deadline_rejects_declare() {
        let armed = Arc::new(AtomicBool::new(false));
        let armed_flag = Arc::clone(&armed);
        let checks = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&checks);
        let mut plugin = JsPlugin::load(&verified(SIMPLE_MODULE), Limits::standard(), move || {
            armed_flag.load(Ordering::SeqCst) && counter.fetch_add(1, Ordering::SeqCst) >= 1
        })
        .unwrap();
        armed.store(true, Ordering::SeqCst);
        assert_eq!(plugin.declare_line().unwrap_err(), JsError::TimedOut);
        assert_eq!(checks.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn post_completion_deadline_rejects_call() {
        let mut plugin =
            JsPlugin::load(&verified(SIMPLE_MODULE), Limits::standard(), || false).unwrap();
        let (checks, pred) = expire_at_check(2);
        assert_eq!(
            plugin
                .call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, pred)
                .unwrap_err(),
            JsError::TimedOut
        );
        assert_eq!(checks.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn shared_startup_deadline_cuts_declare_without_entering_guest_code() {
        let module = verified(
            r#"let touched = 0;
export const declare = {
  toJSON() {
    touched += 1;
    return { type: "declare", v: 1, name: "shared", capabilities: [], opens: [], fills: ["input:p.go"], wraps: [] };
  }
};
export function call(frame) {
  return { type: "answer", id: frame.id, value: { touched } };
}"#,
        );
        let expired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&expired);
        let mut plugin = JsPlugin::load(&module, Limits::standard(), move || {
            flag.load(Ordering::SeqCst)
        })
        .unwrap();

        expired.store(true, Ordering::SeqCst);
        assert_eq!(plugin.declare_line().unwrap_err(), JsError::TimedOut);

        let reply = plugin
            .call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, || {
                false
            })
            .unwrap();
        assert!(reply.contains(r#""touched":0"#), "{reply}");

        expired.store(false, Ordering::SeqCst);
        let decl = plugin.declare_line().unwrap();
        assert!(decl.contains(r#""name":"shared""#), "{decl}");
    }

    #[test]
    fn declare_refuses_non_empty_non_array_and_spoofed_capabilities() {
        let bad_cases = [
            (
                "direct non-empty",
                r#"export const declare = { type: "declare", v: 1, name: "bad", capabilities: ["files"], opens: [], fills: [], wraps: [] }; export function call(f) { return f; }"#,
            ),
            (
                "toJSON spoofed",
                r#"export const declare = { toJSON() { return { type: "declare", v: 1, name: "bad", capabilities: ["network"], opens: [], fills: [], wraps: [] }; } }; export function call(f) { return f; }"#,
            ),
            (
                "non-array string",
                r#"export const declare = { type: "declare", v: 1, name: "bad", capabilities: "files" }; export function call(f) { return f; }"#,
            ),
            (
                "null capabilities",
                r#"export const declare = { type: "declare", v: 1, name: "bad", capabilities: null }; export function call(f) { return f; }"#,
            ),
            (
                "non-object declare",
                "export const declare = []; export function call(f) { return f; }",
            ),
        ];
        for (label, src) in bad_cases {
            let mut plugin = JsPlugin::load(&verified(src), Limits::standard(), || false).unwrap();
            let err = plugin.declare_line().unwrap_err();
            assert!(
                matches!(err, JsError::InvalidDeclare { .. }),
                "{label}: expected InvalidDeclare, got {err:?}"
            );
        }

        let absent = verified(
            r#"export const declare = { type: "declare", v: 1, name: "ok" }; export function call(f) { return f; }"#,
        );
        let mut p_absent = JsPlugin::load(&absent, Limits::standard(), || false).unwrap();
        assert!(p_absent.declare_line().unwrap().contains(r#""name":"ok""#));

        let mut p_empty =
            JsPlugin::load(&verified(SIMPLE_MODULE), Limits::standard(), || false).unwrap();
        assert!(
            p_empty
                .declare_line()
                .unwrap()
                .contains(r#""capabilities":[]"#)
        );
    }

    #[test]
    fn interrupt_cuts_looping_initializer_and_declare() {
        let init_loop = verified(
            "for (;;) {} export const declare = {}; export function call(f) { return f; }",
        );
        assert_eq!(
            JsPlugin::load(&init_loop, Limits::standard(), deadline_after(40)).unwrap_err(),
            JsError::TimedOut
        );

        let declare_loop = verified(
            "export const declare = { toJSON() { for (;;) {} } }; export function call(f) { return f; }",
        );
        let mut decl_plugin =
            JsPlugin::load(&declare_loop, Limits::standard(), deadline_after(40)).unwrap();
        assert_eq!(decl_plugin.declare_line().unwrap_err(), JsError::TimedOut);
    }

    #[test]
    fn rejected_pending_and_importing_initializers_fail_load() {
        let cases = [
            (
                "sync throw",
                "throw new Error('boom'); export const declare = {}; export function call(f) { return f; }",
            ),
            (
                "pending await",
                "await new Promise(() => {}); export const declare = {}; export function call(f) { return f; }",
            ),
            (
                "rejected await",
                "await Promise.reject(new Error('async boom')); export const declare = {}; export function call(f) { return f; }",
            ),
            (
                "pending job",
                "Promise.resolve().then(() => {}); export const declare = {}; export function call(f) { return f; }",
            ),
            (
                "static import without loader",
                "import x from './other.js'; export const declare = { x }; export function call(f) { return f; }",
            ),
        ];
        for (label, src) in cases {
            let err = JsPlugin::load(&verified(src), Limits::standard(), || false).unwrap_err();
            assert!(
                matches!(err, JsError::Runtime { .. }),
                "{label}: expected Runtime error, got {err:?}"
            );
        }
    }

    #[test]
    fn call_deadline_resets_after_timeout_on_same_plugin() {
        let call_loop = verified(
            r#"export const declare = { type: "declare", v: 1, name: "looper", fills: ["input:p.go"] };
export function call(frame) {
  if (frame.args && frame.args.spin) { for (;;) {} }
  return { type: "answer", id: frame.id, value: { ok: true } };
}"#,
        );
        let startup_ticks = Arc::new(AtomicUsize::new(0));
        let ticks_clone = Arc::clone(&startup_ticks);
        let mut plugin = JsPlugin::load(&call_loop, Limits::standard(), move || {
            ticks_clone.fetch_add(1, Ordering::SeqCst) > 10_000
        })
        .unwrap();
        let before = startup_ticks.load(Ordering::SeqCst);

        let expired_first = Arc::new(AtomicBool::new(false));
        let first_flag = Arc::clone(&expired_first);
        let first_deadline = deadline_after(40);
        let err = plugin
            .call_line(
                r#"{"type":"call","id":"s-1","point":"input:p.go","args":{"spin":true}}"#,
                move || {
                    let done = first_deadline();
                    if done {
                        first_flag.store(true, Ordering::SeqCst);
                    }
                    done
                },
            )
            .unwrap_err();
        assert_eq!(err, JsError::TimedOut);
        assert!(expired_first.load(Ordering::SeqCst));

        let ok = plugin
            .call_line(
                r#"{"type":"call","id":"s-2","point":"input:p.go","args":{"spin":false}}"#,
                deadline_after(500),
            )
            .unwrap();
        assert!(ok.contains(r#""ok":true"#), "{ok}");
        assert_eq!(startup_ticks.load(Ordering::SeqCst), before);
    }

    #[test]
    fn zero_grant_context_blocks_non_ecmascript_and_host_globals() {
        let probes = [
            ("InternalError", "new InternalError('x')"),
            ("InternalError ref", "InternalError"),
            ("DOMException", "new DOMException('x')"),
            ("DOMException ref", "DOMException"),
            ("queueMicrotask", "queueMicrotask(() => {})"),
            ("Date.now", "Date.now()"),
            ("new Date", "new Date()"),
            ("performance", "performance.now()"),
            ("require", "require('fs')"),
            ("fs", "fs.readFileSync('/etc/passwd')"),
            ("process", "process.exit(1)"),
            ("fetch", "fetch('https://example.invalid')"),
        ];
        for (label, expr) in probes {
            let src = format!(
                r#"export const declare = {{ type: "declare", v: 1, name: "probe", capabilities: [], opens: [], fills: ["input:p.run"], wraps: [] }};
export function call(frame) {{ const x = {expr}; return {{ type: "answer", id: frame.id, value: {{ x }} }}; }}"#
            );
            let mut plugin = JsPlugin::load(&verified(&src), Limits::standard(), || false).unwrap();
            let err = plugin
                .call_line(
                    r#"{"type":"call","id":"s-1","point":"input:p.run","args":{}}"#,
                    || false,
                )
                .unwrap_err();
            let JsError::Runtime { message } = err else {
                panic!("{label}: expected Runtime error, got {err:?}");
            };
            assert!(
                message.contains("ReferenceError"),
                "{label}: expected ReferenceError, got {message}"
            );
        }
    }

    #[test]
    fn global_this_omits_non_ecmascript_properties() {
        let enum_src = r#"export const declare = { type: "declare", v: 1, name: "g", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(f) { return { type: "answer", id: f.id, value: { globals: Object.getOwnPropertyNames(globalThis).sort() } }; }"#;
        let mut p = JsPlugin::load(&verified(enum_src), Limits::standard(), || false).unwrap();
        let out = p
            .call_line(
                r#"{"type":"call","id":"g-1","point":"input:p.run"}"#,
                || false,
            )
            .unwrap();
        for forbidden in [
            "Date",
            "DOMException",
            "InternalError",
            "Performance",
            "performance",
            "queueMicrotask",
        ] {
            assert!(
                !out.contains(&format!(r#""{forbidden}""#)),
                "globalThis unexpectedly exposed {forbidden}: {out}"
            );
        }
    }

    #[test]
    fn stack_overflow_and_missing_exports_return_typed_errors() {
        let recurse = verified(
            r#"export const declare = { type: "declare", v: 1, name: "rec", fills: [] };
export function call() { function f(n) { return f(n + 1) + 1; } return f(0); }"#,
        );
        let mut plugin = JsPlugin::load(&recurse, Limits::standard(), || false).unwrap();
        let err = plugin
            .call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, || {
                false
            })
            .unwrap_err();
        assert!(matches!(err, JsError::Runtime { .. }), "{err}");

        let no_declare = verified("export function call(f) { return f; }");
        let mut p1 = JsPlugin::load(&no_declare, Limits::standard(), || false).unwrap();
        assert_eq!(
            p1.declare_line().unwrap_err(),
            JsError::MissingExport { name: "declare" }
        );

        let no_call = verified(r#"export const declare = { type: "declare", v: 1, name: "x" };"#);
        let mut p2 = JsPlugin::load(&no_call, Limits::standard(), || false).unwrap();
        assert_eq!(
            p2.call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, || {
                false
            })
            .unwrap_err(),
            JsError::MissingExport { name: "call" }
        );

        let undef_reply = verified(
            r#"export const declare = { type: "declare", v: 1, name: "u" };
export function call() { return undefined; }"#,
        );
        let mut p3 = JsPlugin::load(&undef_reply, Limits::standard(), || false).unwrap();
        assert!(matches!(
            p3.call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, || {
                false
            })
            .unwrap_err(),
            JsError::InvalidReply { .. }
        ));
    }

    #[test]
    fn eval_config_module_records_loaded_imports_and_respects_deadlines() {
        let modules = vec![
            ModuleSource {
                path: String::from("telar.config.ts"),
                source: String::from(
                    r#"import { inst } from "github:acme/inst@v1";
import { name } from "./project.ts";
export default inst.config({ name });"#,
                ),
            },
            ModuleSource {
                path: String::from("github:acme/inst@v1"),
                source: String::from("export const inst = { config: (c) => c };"),
            },
            ModuleSource {
                path: String::from("./project.ts"),
                source: String::from("export const name = 'demo';"),
            },
        ];
        let evaluated =
            eval_config_module("telar.config.ts", &modules, Limits::standard(), || false).unwrap();
        assert_eq!(
            evaluated.value.get("name").and_then(|v| v.as_str()),
            Some("demo")
        );
        assert_eq!(
            evaluated.loaded_imports,
            vec![
                String::from("github:acme/inst@v1"),
                String::from("./project.ts")
            ]
        );

        let hanging = vec![ModuleSource {
            path: String::from("telar.config.ts"),
            source: String::from("for (;;) {} export default {};"),
        }];
        let mut ticks: u32 = 0;
        let timed_out =
            eval_config_module("telar.config.ts", &hanging, Limits::standard(), move || {
                ticks = ticks.saturating_add(1);
                ticks > 1
            })
            .unwrap_err();
        assert_eq!(timed_out, JsError::TimedOut);
    }

    const STREAM_ITEM_BYTES: usize = 256 * 1024;
    const STREAM_PACK_COUNT: usize = DEFAULT_MEMORY_BYTES
        .div_ceil(STREAM_ITEM_BYTES)
        .saturating_add(16);

    const STREAM_PACK_MODULE_TEMPLATE: &str = r#"
const payload = "x".repeat(__ITEM_BYTES__);
const cache = new WeakMap();
function* makePack(count) {
  for (let i = 0; i < count; i += 1) {
    const key = {};
    const cycle = { key };
    cycle.self = cycle;
    cache.set(key, { cycle, spec: payload });
    yield { id: `s-${i}`, payload: cache.get(key).spec };
  }
}
let stream;
export const declare = { type: "declare", v: 1, name: "pack", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  if (frame.point !== "install:test") {
    return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
  }
  const args = frame.args || {};
  if (args.next === true) {
    const step = stream.next();
    if (step.done) {
      stream = undefined;
      return { type: "answer", id: frame.id, value: { done: true } };
    }
    return { type: "answer", id: frame.id, value: { done: false, test: step.value } };
  }
  if (args.stream === true) {
    stream = makePack(args.count)[Symbol.iterator]();
    const step = stream.next();
    return { type: "answer", id: frame.id, value: { done: false, test: step.value } };
  }
  return { type: "answer", id: frame.id, value: Array.from(makePack(args.count)) };
}
"#;

    #[test]
    fn standard_memory_limit_is_64_mib() {
        assert_eq!(Limits::standard().memory_bytes, 64 * 1024 * 1024);
        let alloc = verified(
            r#"export const declare = { type: "declare", v: 1, name: "alloc", capabilities: [], opens: [], fills: ["input:p.go"], wraps: [] };
export function call(frame) {
  const buf = new Uint8Array(frame.args.bytes);
  return { type: "answer", id: frame.id, value: { len: buf.byteLength } };
}"#,
        );
        let mut plugin = JsPlugin::load(&alloc, Limits::standard(), || false).unwrap();
        let above_old_limit: usize = 40 * 1024 * 1024;
        let ok = plugin
            .call_line(
                &format!(
                    r#"{{"type":"call","id":"a-1","point":"input:p.go","args":{{"bytes":{above_old_limit}}}}}"#
                ),
                || false,
            )
            .unwrap();
        assert!(ok.contains(&format!(r#""len":{above_old_limit}"#)), "{ok}");

        let above_new_limit = DEFAULT_MEMORY_BYTES.saturating_add(1);
        let err = plugin
            .call_line(
                &format!(
                    r#"{{"type":"call","id":"a-2","point":"input:p.go","args":{{"bytes":{above_new_limit}}}}}"#
                ),
                || false,
            )
            .unwrap_err();
        let JsError::Runtime { message } = err else {
            panic!("expected Runtime OOM error, got {err:?}");
        };
        assert!(message.contains("out of memory"), "{message}");
    }

    #[test]
    fn streamed_pack_exceeding_memory_limit_stays_flat_while_single_shot_ooms() {
        let source =
            STREAM_PACK_MODULE_TEMPLATE.replace("__ITEM_BYTES__", &STREAM_ITEM_BYTES.to_string());
        let module = verified(&source);
        let mut single = JsPlugin::load(&module, Limits::standard(), || false).unwrap();
        let err = single
            .call_line(
                &format!(
                    r#"{{"type":"call","id":"one","point":"install:test","args":{{"count":{STREAM_PACK_COUNT}}}}}"#
                ),
                || false,
            )
            .unwrap_err();
        let JsError::Runtime { message } = err else {
            panic!("expected Runtime OOM error, got {err:?}");
        };
        assert!(message.contains("out of memory"), "{message}");

        let mut streamed = JsPlugin::load(&module, Limits::standard(), || false).unwrap();
        let (count, total_bytes, early_peak, late_peak) =
            pull_streamed_pack(&mut streamed, STREAM_PACK_COUNT);
        assert_eq!(count, STREAM_PACK_COUNT);
        assert!(
            total_bytes > DEFAULT_MEMORY_BYTES,
            "total_bytes={total_bytes} must exceed DEFAULT_MEMORY_BYTES={DEFAULT_MEMORY_BYTES}"
        );
        assert!(
            late_peak < DEFAULT_MEMORY_BYTES / 4,
            "late_peak={late_peak} exceeded quarter of budget"
        );
        let drift = late_peak.abs_diff(early_peak);
        assert!(
            drift < 512 * 1024,
            "heap grew between early ({early_peak}) and late ({late_peak}) pulls"
        );
    }

    fn pull_streamed_pack(plugin: &mut JsPlugin, target: usize) -> (usize, usize, usize, usize) {
        let mut reply = plugin
            .call_line(
                &format!(
                    r#"{{"type":"call","id":"s-0","point":"install:test","args":{{"count":{target},"stream":true}}}}"#
                ),
                || false,
            )
            .unwrap();
        let (mut count, mut total_bytes, mut early_peak, mut late_peak) =
            (0usize, 0usize, 0usize, 0usize);
        while !reply.contains(r#""done":true"#) {
            count = count.saturating_add(1);
            total_bytes = total_bytes.saturating_add(reply.len());
            plugin.run_gc();
            let used = plugin.memory_usage_bytes();
            if (10..=20).contains(&count) {
                early_peak = early_peak.max(used);
            }
            if count >= target.saturating_sub(20) {
                late_peak = late_peak.max(used);
            }
            reply = plugin
                .call_line(
                    r#"{"type":"call","id":"s-n","point":"install:test","args":{"next":true}}"#,
                    || false,
                )
                .unwrap();
        }
        (count, total_bytes, early_peak, late_peak)
    }

    struct EchoFilesBridge;

    impl JsFilesBridge for EchoFilesBridge {
        fn run_files(&self, request_json: &str) -> String {
            format!(r#"{{"ok":true,"content":{request_json:?}}}"#)
        }
    }

    #[test]
    fn files_bridge_installs_only_when_capability_is_allowed_and_declared() {
        let with_cap = verified(
            r#"export const declare = { type: "declare", v: 1, name: "f", capabilities: ["files"], opens: [], fills: [], wraps: [] };
export function call(frame) {
  return { type: "answer", id: frame.id, value: JSON.parse(__telar_files(JSON.stringify(frame.args))) };
}"#,
        );
        let host = JsHostPowers {
            allowed_capabilities: BTreeSet::from([String::from("files")]),
            process_bridge: None,
            files_bridge: Some(Arc::new(EchoFilesBridge)),
            network_bridge: None,
            read_bridge: None,
        };
        let mut plugin =
            JsPlugin::load_with_host(&with_cap, &[], host, Limits::standard(), || false).unwrap();
        assert!(plugin.declare_line().unwrap().contains(r#""files""#));
        let reply = plugin
            .call_line(
                r#"{"type":"call","id":"1","point":"p","args":{"op":"read","root":"w","path":"a"}}"#,
                || false,
            )
            .unwrap();
        assert!(reply.contains(r#""ok":true"#), "{reply}");

        let without_cap = verified(
            r#"export const declare = { type: "declare", v: 1, name: "f", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  return { type: "answer", id: frame.id, value: { hasFiles: typeof globalThis.__telar_files } };
}"#,
        );
        let host2 = JsHostPowers {
            allowed_capabilities: BTreeSet::from([String::from("files")]),
            process_bridge: None,
            files_bridge: Some(Arc::new(EchoFilesBridge)),
            network_bridge: None,
            read_bridge: None,
        };
        let mut plugin2 =
            JsPlugin::load_with_host(&without_cap, &[], host2, Limits::standard(), || false)
                .unwrap();
        plugin2.declare_line().unwrap();
        let reply2 = plugin2
            .call_line(r#"{"type":"call","id":"2","point":"p","args":{}}"#, || {
                false
            })
            .unwrap();
        assert!(reply2.contains(r#""hasFiles":"undefined""#), "{reply2}");
    }

    fn bounded_plugin_source() -> VerifiedModule {
        verified(
            r#"export const declare = { type: "declare", v: 1, name: "b", capabilities: [], opens: [], fills: [], wraps: [] };
class CustomBox { constructor() { this.x = 1; } }
export function call(frame) {
  const m = frame.args.mode;
  if (m === "ok") return { type: "answer", id: frame.id, value: { s: "😀\"\t\\\u0001\u001f", n: [1, true, null] } };
  if (m === "big") return { type: "answer", id: frame.id, value: { s: "x".repeat(50000) } };
  if (m === "big_key") return { type: "answer", id: frame.id, value: { ["k".repeat(50000)]: 1 } };
  if (m === "lone") return { type: "answer", id: frame.id, value: { s: "\ud800" } };
  if (m === "nan") return { type: "answer", id: frame.id, value: { n: Number.NaN } };
  if (m === "proxy") return { type: "answer", id: frame.id, value: new Proxy({}, {}) };
  if (m === "class_inst") return { type: "answer", id: frame.id, value: new CustomBox() };
  if (m === "date_inst") return { type: "answer", id: frame.id, value: new Date(0) };
  if (m === "deep") {
    let cur = { end: 1 };
    for (let i = 0; i < 70; i += 1) cur = { next: cur };
    return { type: "answer", id: frame.id, value: cur };
  }
  if (m === "partial_throw") {
    return { type: "answer", id: frame.id, value: { a: "x".repeat(180), get b() { throw new Error("e".repeat(4000)); } } };
  }
  throw new Error("boom-" + "z".repeat(4000));
}"#,
        )
    }

    #[test]
    fn call_line_bounded_enforces_cap_depth_surrogates_and_plain_objects() {
        let src = bounded_plugin_source();
        let mut plugin = JsPlugin::load(&src, Limits::standard(), || false).unwrap();
        plugin.declare_line().unwrap();

        let (ok_bytes, ok_res) = plugin.call_line_bounded(
            r#"{"type":"call","id":"1","point":"p","args":{"mode":"ok"}}"#,
            512,
            || false,
        );
        let ok_line = ok_res.unwrap();
        assert_eq!(ok_bytes, ok_line.len());
        assert!(
            ok_line.contains(r#""s":"😀\"\t\\\u0001\u001f""#),
            "{ok_line}"
        );

        for mode in [
            "big",
            "big_key",
            "lone",
            "nan",
            "proxy",
            "class_inst",
            "date_inst",
            "deep",
            "partial_throw",
            "throw",
        ] {
            let req =
                format!(r#"{{"type":"call","id":"x","point":"p","args":{{"mode":"{mode}"}}}}"#);
            let (err_bytes, res) = plugin.call_line_bounded(&req, 256, || false);
            let err = res.unwrap_err();
            let prod = plugin.last_bounded_production();
            assert!(err_bytes <= 256, "{mode}: encoded {err_bytes} > 256");
            assert_eq!(
                err_bytes,
                prod.total_produced(),
                "{mode}: mismatch {prod:?}"
            );
            assert!(
                prod.total_produced() <= 256,
                "{mode}: total_produced {} > 256 ({prod:?})",
                prod.total_produced()
            );
            assert!(err.to_string().len() <= 512, "{mode}: error not truncated");
        }
    }

    #[test]
    fn rust_allocator_enforces_memory_limit_and_stack_limit() {
        let src = verified(
            r#"export const declare = { type: "declare", v: 1, name: "lim", capabilities: [], opens: [], fills: ["input:p.go"], wraps: [] };
export function call(frame) {
  if (frame.args.mode === "alloc") {
    const buf = new Uint8Array(frame.args.bytes);
    return { type: "answer", id: frame.id, value: { len: buf.byteLength } };
  }
  function f(n) { return f(n + 1) + 1; }
  return { type: "answer", id: frame.id, value: f(0) };
}"#,
        );
        let limits = Limits {
            memory_bytes: 2 * 1024 * 1024,
            max_stack_bytes: 256 * 1024,
        };
        let mut plugin =
            JsPlugin::load_with_allocator(&src, limits, RuntimeAllocator::Rust, || false).unwrap();
        let ok = plugin
            .call_line(
                r#"{"type":"call","id":"a-1","point":"input:p.go","args":{"mode":"alloc","bytes":65536}}"#,
                || false,
            )
            .unwrap();
        assert!(ok.contains(r#""len":65536"#), "{ok}");
        let oom = plugin
            .call_line(
                r#"{"type":"call","id":"a-2","point":"input:p.go","args":{"mode":"alloc","bytes":4194304}}"#,
                || false,
            )
            .unwrap_err();
        let JsError::Runtime { message } = oom else {
            panic!("expected Runtime OOM under RustAllocator, got {oom:?}");
        };
        assert!(message.contains("out of memory"), "{message}");

        let stack = plugin
            .call_line(
                r#"{"type":"call","id":"a-3","point":"input:p.go","args":{"mode":"stack"}}"#,
                || false,
            )
            .unwrap_err();
        assert!(
            matches!(stack, JsError::Runtime { .. }),
            "expected Runtime stack error under RustAllocator, got {stack:?}"
        );
    }
}
