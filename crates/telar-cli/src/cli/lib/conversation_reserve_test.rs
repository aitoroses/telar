#[cfg(test)]
mod tests {
    use super::super::conversation_auth::Binding;
    use super::super::conversation_budget::{SettleMode, TURN_ENCODE_CAP, TurnBudget, observe};
    use super::super::conversation_endpoint::{Paged, SnapshotSource};
    use super::super::conversation_history::{NativeHistory, set_test_route};
    use super::super::conversation_history_test::tests::{install_acp_routes, user_line};
    use super::super::conversation_lifecycle::StreamOwner;
    use super::super::js_transport::JsTransport;
    use serde_json::json;
    use std::fs;
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_js::{JsPlugin, Limits, VerifiedModule};
    use telar_powers::process::CallDeadline;
    use telar_scenario::plugin::{PluginError, StdioFrame};
    use telar_scratch::scratch;

    fn load_throwing_transport() -> JsTransport {
        let src = r#"
export const declare = { type: "declare", v: 1, name: "throw-test", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const m = frame.args && frame.args.mode;
  if (m === "throw") throw new Error("e".repeat(4000));
  if (m === "partial_throw") {
    return {
      type: "answer",
      id: frame.id,
      value: { a: "x".repeat(120), get z() { throw new Error("p".repeat(500)); } }
    };
  }
  if (m === "escaped") {
    return { type: "answer", id: frame.id, value: { s: "\u0001".repeat(200) } };
  }
  return { type: "answer", id: frame.id, value: { ok: true } };
}
"#;
        let hash = Sha256Hex::new(sha256_bytes_hex(src.as_bytes())).unwrap();
        let module = VerifiedModule::from_bytes(src.as_bytes(), &hash).unwrap();
        JsTransport::open(&module, CallDeadline::default_call()).unwrap()
    }

    fn sixty_byte_throw_frame() -> StdioFrame {
        StdioFrame::Call {
            id: String::from("1"),
            point: String::from("p"),
            args: Some(json!({ "mode": "throw" })),
            wrap: None,
        }
    }

    #[test]
    fn reserve_before_produce_throwing_transport_256_and_262084_and_credit() {
        let frame = sixty_byte_throw_frame();
        for max_resp in [256_usize, 262_084] {
            let mut transport = load_throwing_transport();
            let mut budget = TurnBudget::fresh();
            let req_cap = 60_usize;
            let res = budget
                .reserve_encode(req_cap.saturating_add(max_resp))
                .unwrap();
            let err = transport
                .exchange_bounded(&frame, (req_cap, max_resp), CallDeadline::default_call())
                .unwrap_err();
            let (req_b, resp_b) = transport.last_wire_bytes();
            assert_eq!(req_b, 60);
            assert!(resp_b <= max_resp, "resp_b {resp_b} > {max_resp}");
            let PluginError::InvalidAnswer { message } = err else {
                panic!("expected InvalidAnswer");
            };
            let msg_len = message.len();
            assert!(msg_len <= max_resp, "msg_len {msg_len} > {max_resp}");
            let wire = req_b.saturating_add(resp_b);
            assert!(wire <= TURN_ENCODE_CAP);
            let mode = if transport.is_tainted() {
                SettleMode::Conservative
            } else {
                SettleMode::Exact
            };
            budget.settle_encode(res, wire, mode);
            let expected_rem = TURN_ENCODE_CAP.saturating_sub(req_cap.saturating_add(max_resp));
            assert_eq!(budget.encode_rem(), expected_rem);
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

    #[test]
    fn reserve_before_produce_discarded_encode_mutation_control() {
        let mut transport = load_throwing_transport();
        let frame = sixty_byte_throw_frame();
        let cap = 256_usize;
        let err = transport
            .exchange_bounded(&frame, (60, cap), CallDeadline::default_call())
            .unwrap_err();
        let PluginError::InvalidAnswer { message } = err else {
            panic!("expected InvalidAnswer");
        };
        assert!(message.len() <= cap);
        let mutated_with_prefix = format!("JavaScript runtime error: {message}");
        assert!(
            mutated_with_prefix.len() > cap,
            "simulated post-cap prefix mutation must exceed cap and fail invariant"
        );
    }
}
