#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_js::{JsError, JsPlugin, Limits, VerifiedModule};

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
        let plugin = JsPlugin::load(&module, Limits::standard(), move || {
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
        let decl_plugin =
            JsPlugin::load(&declare_loop, Limits::standard(), deadline_after(40)).unwrap();
        assert_eq!(decl_plugin.declare_line().unwrap_err(), JsError::TimedOut);
    }

    #[test]
    fn rejected_and_pending_initializers_fail_load_with_runtime_error() {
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
        let plugin = JsPlugin::load(&call_loop, Limits::standard(), move || {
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
    fn zero_grant_context_blocks_host_clock_fs_process_and_network_globals() {
        let probes = [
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
            let plugin = JsPlugin::load(&verified(&src), Limits::standard(), || false).unwrap();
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
    fn stack_overflow_and_missing_exports_return_typed_errors() {
        let recurse = verified(
            r#"export const declare = { type: "declare", v: 1, name: "rec", fills: [] };
export function call() { function f(n) { return f(n + 1) + 1; } return f(0); }"#,
        );
        let plugin = JsPlugin::load(&recurse, Limits::standard(), || false).unwrap();
        let err = plugin
            .call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, || {
                false
            })
            .unwrap_err();
        assert!(matches!(err, JsError::Runtime { .. }), "{err}");

        let no_declare = verified("export function call(f) { return f; }");
        let p1 = JsPlugin::load(&no_declare, Limits::standard(), || false).unwrap();
        assert_eq!(
            p1.declare_line().unwrap_err(),
            JsError::MissingExport { name: "declare" }
        );

        let no_call = verified(r#"export const declare = { type: "declare", v: 1, name: "x" };"#);
        let p2 = JsPlugin::load(&no_call, Limits::standard(), || false).unwrap();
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
        let p3 = JsPlugin::load(&undef_reply, Limits::standard(), || false).unwrap();
        assert!(matches!(
            p3.call_line(r#"{"type":"call","id":"s-1","point":"input:p.go"}"#, || {
                false
            })
            .unwrap_err(),
            JsError::InvalidReply { .. }
        ));
    }
}
