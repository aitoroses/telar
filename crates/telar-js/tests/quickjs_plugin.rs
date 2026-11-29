#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_js::{JsError, JsPlugin, Limits, VerifiedModule};

    const SCORE_BUNDLE: &[u8] = include_bytes!("../../../examples/score/score.js");

    fn verified(source: &str) -> VerifiedModule {
        let bytes = source.as_bytes();
        let hash = Sha256Hex::new(sha256_bytes_hex(bytes)).unwrap();
        VerifiedModule::from_bytes(bytes, &hash).unwrap()
    }

    fn deadline_after(ms: u64) -> impl FnMut() -> bool + Send + 'static {
        let start = Instant::now();
        let limit = Duration::from_millis(ms);
        move || start.elapsed() >= limit
    }

    #[test]
    fn verified_module_refuses_hash_mismatch_before_js_runs() {
        let bad_js = b"for (;;) {} syntax error @@@";
        let wrong = Sha256Hex::new("0".repeat(64)).unwrap();
        let err = VerifiedModule::from_bytes(bad_js, &wrong).unwrap_err();
        assert!(matches!(err, JsError::HashMismatch { .. }), "{err}");
    }

    #[test]
    fn score_effect_bundle_loads_and_answers_in_clock_free_quickjs() {
        let hash = Sha256Hex::new(sha256_bytes_hex(SCORE_BUNDLE)).unwrap();
        let module = VerifiedModule::from_bytes(SCORE_BUNDLE, &hash).unwrap();
        let plugin = JsPlugin::load(&module, Limits::standard(), || false).unwrap();

        let decl = plugin.declare_line(|| false).unwrap();
        assert!(decl.contains(r#""name":"score""#), "{decl}");
        assert!(decl.contains(r#""check:score.majority""#), "{decl}");
        assert!(decl.contains(r#""hook:score.send""#), "{decl}");

        let pass_reply = plugin
            .call_line(
                r#"{"type":"call","id":"s-1","point":"check:score.majority","args":{"scores":[6,8,3],"threshold":5}}"#,
                || false,
            )
            .unwrap();
        assert!(pass_reply.contains(r#""holds":true"#), "{pass_reply}");

        let fail_reply = plugin
            .call_line(
                r#"{"type":"call","id":"s-2","point":"check:score.majority","args":{"scores":[2,3,8],"threshold":5}}"#,
                || false,
            )
            .unwrap();
        assert!(fail_reply.contains(r#""holds":false"#), "{fail_reply}");

        let deny_reply = plugin
            .call_line(
                r#"{"type":"call","id":"h-1","point":"hook:score.send","args":{"rendered":"FORBIDDEN"}}"#,
                || false,
            )
            .unwrap();
        assert!(deny_reply.contains(r#""allow":false"#), "{deny_reply}");
    }

    #[test]
    fn zero_grant_context_blocks_clock_fs_process_and_network_globals() {
        let probes = [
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
            let module = verified(&src);
            let plugin = JsPlugin::load(&module, Limits::standard(), || false).unwrap();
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
        let decl_plugin = JsPlugin::load(&declare_loop, Limits::standard(), || false).unwrap();
        assert_eq!(
            decl_plugin.declare_line(deadline_after(40)).unwrap_err(),
            JsError::TimedOut
        );
    }

    #[test]
    fn interrupt_cuts_looping_call_and_resets_per_call() {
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

        let ok1 = plugin
            .call_line(
                r#"{"type":"call","id":"s-1","point":"input:p.go","args":{"spin":false}}"#,
                deadline_after(500),
            )
            .unwrap();
        assert!(ok1.contains(r#""ok":true"#), "{ok1}");
        assert_eq!(
            startup_ticks.load(Ordering::SeqCst),
            before,
            "call_line must replace startup interrupt handler"
        );

        let err = plugin
            .call_line(
                r#"{"type":"call","id":"s-2","point":"input:p.go","args":{"spin":true}}"#,
                deadline_after(40),
            )
            .unwrap_err();
        assert_eq!(err, JsError::TimedOut);

        let ok2 = plugin
            .call_line(
                r#"{"type":"call","id":"s-3","point":"input:p.go","args":{"spin":false}}"#,
                deadline_after(500),
            )
            .unwrap();
        assert!(ok2.contains(r#""ok":true"#), "{ok2}");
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
            p1.declare_line(|| false).unwrap_err(),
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
