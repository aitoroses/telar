#[cfg(test)]
mod tests {
    use super::super::super::conversation_auth::Binding;
    use super::super::super::conversation_budget::TURN_ENCODE_CAP;
    use super::super::super::conversation_history_test::tests::{
        ClientSock, PullStatus, handshake, user_line,
    };
    use super::super::super::conversation_host::ConversationDriver;
    use super::super::super::conversation_lifecycle::Stage;
    use super::super::super::conversation_wire::{MAX_LINE, WireDirection};
    use super::super::super::sdk::sdk_js_modules;
    use super::super::tests::{EndpointFixture, SEAT1, append_str, open_fixture, seat1_binding};
    use serde_json::{Value, json};
    use std::fs;

    type NamedRow = (&'static str, String, Vec<usize>);
    type Row = (String, String, Vec<usize>);
    type Case<'a> = (&'a str, String, &'a [u8]);
    use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
    use telar_core::world::{Clock, TimestampMs};
    use telar_js::{JsPlugin, Limits, RuntimeAllocator, VerifiedModule};

    const SPEC_DECODE_ENTRY: &str = r#"
import { decodeConversationFrame } from "telar/spec";
export const declare = { type: "declare", v: 1, name: "diff-spec", fills: [] };
export function call(frame) {
  const { line, binding, direction } = frame.args;
  const res = decodeConversationFrame(line, { binding, direction });
  if (res.ok) {
    const f = res.frame;
    return {
      type: "answer",
      id: frame.id,
      value: {
        ok: true,
        kind: f.kind,
        requestId: typeof f.requestId === "string" ? f.requestId : null,
        cursor: f.cursor !== undefined ? f.cursor : null,
      },
    };
  }
  return {
    type: "answer",
    id: frame.id,
    value: { ok: false, code: res.code },
  };
}
"#;

    struct SpecOracle {
        plugin: JsPlugin,
    }

    #[derive(Debug, PartialEq, Eq)]
    enum OracleRes {
        Ok {
            kind: String,
            request_id: Option<String>,
            cursor: Option<Value>,
        },
        Err(String),
    }

    impl SpecOracle {
        fn load() -> Self {
            let hash = Sha256Hex::new(sha256_bytes_hex(SPEC_DECODE_ENTRY.as_bytes())).unwrap();
            let module = VerifiedModule::from_bytes(SPEC_DECODE_ENTRY.as_bytes(), &hash).unwrap();
            let modules = sdk_js_modules().unwrap();
            let plugin = JsPlugin::load_with_modules_and_allocator(
                &module,
                modules,
                Limits::standard(),
                RuntimeAllocator::Rust,
                || false,
            )
            .unwrap();
            Self { plugin }
        }

        fn decode(&mut self, line: &str, binding: &Binding, dir: WireDirection) -> OracleRes {
            let dir_str = match dir {
                WireDirection::ClientToHost => "client-to-host",
                WireDirection::HostToClient => "host-to-client",
            };
            let req = json!({
                "type": "call",
                "id": "d",
                "point": "p",
                "args": { "line": line, "binding": binding, "direction": dir_str }
            })
            .to_string();
            let reply = self.plugin.call_line(&req, || false).unwrap();
            let v: Value = serde_json::from_str(&reply).unwrap();
            let val = &v["value"];
            if val["ok"] == json!(true) {
                OracleRes::Ok {
                    kind: val["kind"].as_str().unwrap().to_owned(),
                    request_id: val["requestId"].as_str().map(ToOwned::to_owned),
                    cursor: Some(val["cursor"].clone()).filter(|c| !c.is_null()),
                }
            } else {
                OracleRes::Err(val["code"].as_str().unwrap().to_owned())
            }
        }
    }

    fn open_small_fx(label: &str) -> EndpointFixture {
        let fx = open_fixture(label, "");
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", "hello")),
        )
        .unwrap();
        fx
    }

    fn connect_ui(fx: &mut EndpointFixture) -> ClientSock {
        let mut ui = ClientSock::connect(fx.ep.socket());
        handshake(
            &mut fx.ep,
            &fx.clock,
            &mut ui,
            ("surface", SEAT1),
            &fx.creds,
        );
        ui
    }

    fn send_one_piece(fx: &mut EndpointFixture, ui: &mut ClientSock, piece: &[u8]) {
        let mut off = 0_usize;
        for _ in 0..2_000 {
            let rem = piece.get(off..).unwrap_or_default();
            if !rem.is_empty() {
                ui.send_raw_nonblocking(rem, &mut off);
            }
            let _ = fx.ep.turn_clock(&fx.clock);
            if off >= piece.len() {
                break;
            }
        }
        assert_eq!(off, piece.len(), "piece stalled");
    }

    fn send_cuts(fx: &mut EndpointFixture, ui: &mut ClientSock, raw: &[u8], cuts: &[usize]) {
        let mut prev = 0_usize;
        for &cut in cuts {
            let end = cut.min(raw.len());
            if end > prev {
                send_one_piece(fx, ui, &raw[prev..end]);
                prev = end;
            }
        }
        if prev < raw.len() {
            send_one_piece(fx, ui, &raw[prev..]);
        }
    }

    fn pump_find<T>(
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        rounds: usize,
        pick: impl Fn(&Value) -> Option<T>,
    ) -> Option<T> {
        for _ in 0..rounds {
            let _ = fx.ep.turn_clock(&fx.clock);
            if let Some(found) = ui.drain().1.iter().find_map(&pick) {
                return Some(found);
            }
        }
        None
    }

    fn drain_first_frame(fx: &mut EndpointFixture, ui: &mut ClientSock) -> Value {
        pump_find(fx, ui, 2_000, |f| {
            (f["kind"] != json!("activity")).then(|| f.clone())
        })
        .expect("expected reply frame did not arrive")
    }

    fn drain_error_frame(fx: &mut EndpointFixture, ui: &mut ClientSock) -> Value {
        pump_find(fx, ui, 2_000, |f| {
            (f["kind"] == json!("error")).then(|| f.clone())
        })
        .expect("expected error frame did not arrive")
    }

    fn drain_snapshot_done(fx: &mut EndpointFixture, ui: &mut ClientSock) -> (Value, String) {
        pump_find(fx, ui, 2_000, |f| {
            assert_ne!(f["kind"], json!("error"), "unexpected error: {f}");
            (f["kind"] == json!("snapshot") && f["complete"] == json!(true)).then(|| {
                (
                    f["cursor"].clone(),
                    f["requestId"].as_str().unwrap().to_owned(),
                )
            })
        })
        .expect("snapshot did not complete")
    }

    fn wait_eof(fx: &mut EndpointFixture, ui: &mut ClientSock) -> bool {
        let mut raw = Vec::new();
        for _ in 0..64 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if ui.pull_eof_checked(&mut raw) == PullStatus::Eof {
                return true;
            }
        }
        false
    }

    fn raw_head(b: &Binding) -> String {
        format!(
            r#""format":"telar.conversation/1","instance":"{}","surface":"{}","seat":"{}","generation":"{}""#,
            b.instance, b.surface, b.seat, b.generation
        )
    }

    fn find_bytes(haystack: &[u8], needle: &[u8]) -> usize {
        haystack
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("needle missing")
    }

    fn marker_cuts(raw: &[u8], needle: &[u8]) -> Vec<usize> {
        let pos = find_bytes(raw, needle);
        (1..=needle.len()).map(|d| pos.saturating_add(d)).collect()
    }

    fn assert_differential_row(
        oracle: &mut SpecOracle,
        b: &Binding,
        label: &str,
        line: &str,
        cuts: &[usize],
    ) {
        let spec = oracle.decode(line, b, WireDirection::ClientToHost);
        let mut fx = open_small_fx(label);
        let mut ui = connect_ui(&mut fx);
        let mut wire = line.as_bytes().to_vec();
        wire.push(b'\n');
        send_cuts(&mut fx, &mut ui, &wire, cuts);
        match spec {
            OracleRes::Ok {
                kind, request_id, ..
            } => {
                let got = drain_first_frame(&mut fx, &mut ui);
                if kind == "register" {
                    assert_eq!(got["kind"], json!("snapshot"), "{label}: got {got}");
                    assert_eq!(
                        got["requestId"].as_str(),
                        request_id.as_deref(),
                        "{label}: requestId mismatch"
                    );
                } else if kind == "ack" {
                    assert_eq!(got["kind"], json!("error"), "{label}: got {got}");
                    assert_eq!(got["code"], json!("REFUSED"), "{label}: got {got}");
                    assert_eq!(
                        got["requestId"].as_str(),
                        request_id.as_deref(),
                        "{label}: ack requestId mismatch"
                    );
                }
            }
            OracleRes::Err(code) => {
                let err = drain_error_frame(&mut fx, &mut ui);
                assert_eq!(err["code"], json!(code), "{label}: code mismatch ({err})");
                assert!(err.get("requestId").is_none(), "{label}: leaked requestId");
                assert!(wait_eof(&mut fx, &mut ui), "{label}: peer stayed open");
            }
        }
    }

    fn split_and_escape_rows(b: &Binding) -> Vec<NamedRow> {
        let h = raw_head(b);
        let multibyte = format!(r#"{{{h},"kind":"register","requestId":"é€₭😀"}}"#);
        let m_cuts: Vec<usize> = (1..multibyte.len()).collect();
        let escapes = format!(
            r#"{{{h},"kind":"register","requestId":"a\"\\\/\b\f\n\r\t\u0072\u20ac\u20ad\uD83D\uDE00z"}}"#
        );
        let e_cuts = marker_cuts(escapes.as_bytes(), br"\uD83D\uDE00");
        let pad16 = "p".repeat(16_383);
        let cross16 = format!(r#"{{{h},"kind":"register","requestId":"{pad16}\uD83D\uDE00"}}"#);
        let c16_cuts = marker_cuts(cross16.as_bytes(), br"\uD83D\uDE00");
        let pad_budget = "q".repeat(70_000);
        let cross_budget =
            format!(r#"{{{h},"kind":"register","requestId":"{pad_budget}\uD83D\uDE00"}}"#);
        let cb_cuts = marker_cuts(cross_budget.as_bytes(), br"\uD83D\uDE00");
        let reordered = format!(
            r#"{{"request\u0049d":"reordered-\u20ac","cursor":{{"offset":0,"epoch":"ep-0"}},"kind":"ack",{h}}}"#
        );
        let r_cuts = marker_cuts(reordered.as_bytes(), br"request\u0049d");
        let ws_ack = format!(
            "{{\t {h} , \"kind\" : \"ack\" , \"requestId\" :\t\"ws-id\" , \"cursor\" : {{ \t \"epoch\" : \"ep\" , \"offset\" : 0 }} }}"
        );
        let ws_cuts = marker_cuts(ws_ack.as_bytes(), b"\"cursor\"");
        vec![
            ("diff-multibyte-1b", multibyte, m_cuts),
            ("diff-escapes-surr", escapes, e_cuts),
            ("diff-16k-surr", cross16, c16_cuts),
            ("diff-budget-surr", cross_budget, cb_cuts),
            ("diff-reordered-esc-key", reordered, r_cuts),
            ("diff-ws-ack", ws_ack, ws_cuts),
        ]
    }

    fn own_key_rows(b: &Binding) -> Vec<Row> {
        let h = raw_head(b);
        let mut rows = Vec::new();
        for key in ["constructor", "toString", "valueOf", "__proto__", "extra"] {
            let line = format!(r#"{{{h},"kind":"register","requestId":"ok","{key}":1}}"#);
            let cuts = marker_cuts(line.as_bytes(), key.as_bytes());
            rows.push((format!("diff-root-key-{key}"), line, cuts));
            let cur_line = format!(
                r#"{{{h},"kind":"ack","requestId":"ok","cursor":{{"epoch":"e","offset":0,"{key}":1}}}}"#
            );
            let cur_cuts = marker_cuts(cur_line.as_bytes(), key.as_bytes());
            rows.push((format!("diff-cur-key-{key}"), cur_line, cur_cuts));
        }
        rows
    }

    fn lexical_rows(b: &Binding) -> Vec<Row> {
        let h = raw_head(b);
        let cases: [Case<'_>; 3] = [
            (
                "dup-raw",
                format!(r#"{{{h},"kind":"register","requestId":"a","requestId":"b"}}"#),
                b"requestId",
            ),
            (
                "dup-esc",
                format!(r#"{{{h},"kind":"register","requestId":"a","request\u0049d":"b"}}"#),
                br"request\u0049d",
            ),
            (
                "dup-cur",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":0,"offset":1}}}}"#
                ),
                b"offset",
            ),
        ];
        case_rows(cases)
    }

    fn number_rows(b: &Binding) -> Vec<Row> {
        let h = raw_head(b);
        let cases: [Case<'_>; 5] = [
            (
                "num-neg-zero",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":-0}}}}"#
                ),
                b"-0",
            ),
            (
                "num-lead-zero",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":01}}}}"#
                ),
                b"01",
            ),
            (
                "num-frac",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":1.0}}}}"#
                ),
                b"1.0",
            ),
            (
                "num-exp",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":1e2}}}}"#
                ),
                b"1e2",
            ),
            (
                "num-unsafe",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":9007199254740992}}}}"#
                ),
                b"9007199254740992",
            ),
        ];
        case_rows(cases)
    }

    fn surrogate_rows(b: &Binding) -> Vec<Row> {
        let h = raw_head(b);
        let cases: [Case<'_>; 4] = [
            (
                "raw-cr",
                format!("{{{h},\"kind\":\"register\",\"requestId\":\"a\rb\"}}"),
                b"\r",
            ),
            (
                "lone-hi",
                format!(r#"{{{h},"kind":"register","requestId":"\uD800"}}"#),
                br"\uD800",
            ),
            (
                "lone-lo",
                format!(r#"{{{h},"kind":"register","requestId":"\uDC00"}}"#),
                br"\uDC00",
            ),
            (
                "hi-non-lo",
                format!(r#"{{{h},"kind":"register","requestId":"\uD83D\u0041"}}"#),
                br"\uD83D",
            ),
        ];
        case_rows(cases)
    }

    fn case_rows<const N: usize>(cases: [Case<'_>; N]) -> Vec<Row> {
        cases
            .into_iter()
            .map(|(tag, line, needle)| {
                let cuts = marker_cuts(line.as_bytes(), needle);
                (format!("diff-{tag}"), line, cuts)
            })
            .collect()
    }

    fn parity_rows(b: &Binding) -> Vec<Row> {
        let h = raw_head(b);
        let deep = format!("{}0{}", "[".repeat(200), "]".repeat(200));
        let cases: [Case<'_>; 5] = [
            (
                "quoted-offset-abc",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":"abc"}}}}"#
                ),
                b"abc",
            ),
            (
                "quoted-offset-one",
                format!(
                    r#"{{{h},"kind":"ack","requestId":"a","cursor":{{"epoch":"e","offset":"1"}}}}"#
                ),
                b"offset",
            ),
            (
                "del-literal",
                format!("{{{h},\"kind\":\"submit\",\"requestId\":\"a\",\"text\":\"\u{7f}\"}}"),
                b"text",
            ),
            (
                "del-escaped",
                format!(r#"{{{h},"kind":"submit","requestId":"a","text":"\u007f"}}"#),
                br"\u007f",
            ),
            (
                "deep-version-2",
                format!(
                    r#"{{"format":"telar.conversation/2","instance":"{}","surface":"{}","seat":"{}","generation":"{}","kind":"ack","requestId":"a","extra":{deep}}}"#,
                    b.instance, b.surface, b.seat, b.generation
                ),
                b"extra",
            ),
        ];
        case_rows(cases)
    }

    fn precedence_rows(b: &Binding) -> Vec<Row> {
        let cases: [Case<'_>; 3] = [
            (
                "prec-ver-over-lone",
                format!(
                    r#"{{"format":"telar.conversation/2","instance":"{}","surface":"{}","seat":"{}","generation":"{}","kind":"snapshot","requestId":"\uD800"}}"#,
                    b.instance, b.surface, b.seat, b.generation
                ),
                br"\uD800",
            ),
            (
                "prec-dir-over-stale",
                format!(
                    r#"{{"format":"telar.conversation/1","instance":"other","surface":"{}","seat":"{}","generation":"{}","kind":"snapshot","requestId":""}}"#,
                    b.surface, b.seat, b.generation
                ),
                b"snapshot",
            ),
            (
                "prec-stale-over-body",
                format!(
                    r#"{{"format":"telar.conversation/1","instance":"{}","surface":"{}","seat":"{}","generation":"gen-old","kind":"register","requestId":"\uD800"}}"#,
                    b.instance, b.surface, b.seat
                ),
                b"gen-old",
            ),
        ];
        cases
            .into_iter()
            .map(|(tag, line, needle)| {
                let cuts = marker_cuts(line.as_bytes(), needle);
                (format!("diff-{tag}"), line, cuts)
            })
            .collect()
    }

    #[test]
    fn conversation_differential_chunk_escape_surrogate_and_own_key_matrix() {
        let mut oracle = SpecOracle::load();
        let b = seat1_binding();
        for (label, line, cuts) in split_and_escape_rows(&b) {
            assert_differential_row(&mut oracle, &b, label, &line, &cuts);
        }
        for (label, line, cuts) in own_key_rows(&b)
            .into_iter()
            .chain(lexical_rows(&b))
            .chain(number_rows(&b))
            .chain(surrogate_rows(&b))
            .chain(parity_rows(&b))
            .chain(precedence_rows(&b))
        {
            assert_differential_row(&mut oracle, &b, &label, &line, &cuts);
        }
        for (tag, bad_bytes) in [
            ("bad-ff", vec![b'{', 0xff, b'}', b'\n']),
            ("trunc-euro", vec![b'{', 0xe2, 0x82, b'\n']),
        ] {
            let mut fx = open_small_fx(&format!("diff-utf8-{tag}"));
            let mut ui = connect_ui(&mut fx);
            send_cuts(&mut fx, &mut ui, &bad_bytes, &[1, 2, 3]);
            let err = drain_error_frame(&mut fx, &mut ui);
            assert_eq!(err["code"], json!("INVALID_FRAME"));
            assert!(err.get("requestId").is_none());
            assert!(wait_eof(&mut fx, &mut ui));
        }
    }

    fn verify_unknown_epoch_ack_and_register(oracle: &mut SpecOracle, epoch_len: usize) {
        let b = seat1_binding();
        let big_epoch = "e".repeat(epoch_len);
        let mut fx = open_small_fx(&format!("diff-ep-{epoch_len}"));
        let mut ui = connect_ui(&mut fx);
        let reg_line = ui.frame(
            "register",
            &json!({ "requestId": "r-ep-reg", "cursor": { "epoch": big_epoch, "offset": 0 } }),
        );
        assert_eq!(
            oracle.decode(&reg_line, &b, WireDirection::ClientToHost),
            OracleRes::Ok {
                kind: String::from("register"),
                request_id: Some(String::from("r-ep-reg")),
                cursor: Some(json!({ "epoch": big_epoch, "offset": 0 })),
            }
        );
        let reg_wire = format!("{reg_line}\n");
        send_cuts(&mut fx, &mut ui, reg_wire.as_bytes(), &[128, 4_096, 8_192]);
        let (real_cur, got_reg) = drain_snapshot_done(&mut fx, &mut ui);
        assert_eq!(got_reg, "r-ep-reg");

        verify_epoch_ack(oracle, &mut fx, &mut ui, &big_epoch, &real_cur);
    }

    fn verify_epoch_ack(
        oracle: &mut SpecOracle,
        fx: &mut EndpointFixture,
        ui: &mut ClientSock,
        big_epoch: &str,
        real_cur: &Value,
    ) {
        let b = seat1_binding();
        let ack_line = ui.frame(
            "ack",
            &json!({ "requestId": "r-ep-ack", "cursor": { "epoch": big_epoch, "offset": 0 } }),
        );
        assert_eq!(
            oracle.decode(&ack_line, &b, WireDirection::ClientToHost),
            OracleRes::Ok {
                kind: String::from("ack"),
                request_id: Some(String::from("r-ep-ack")),
                cursor: Some(json!({ "epoch": big_epoch, "offset": 0 })),
            }
        );
        let ack_wire = format!("{ack_line}\n");
        send_cuts(fx, ui, ack_wire.as_bytes(), &[64, 4_097, 9_000]);
        let err = drain_error_frame(fx, ui);
        assert_eq!(err["code"], json!("REFUSED"));
        assert_eq!(err["requestId"], json!("r-ep-ack"));

        let good_ack = format!(
            "{}\n",
            ui.frame(
                "ack",
                &json!({ "requestId": "r-ep-reg", "cursor": real_cur })
            )
        );
        send_one_piece(fx, ui, good_ack.as_bytes());
        for _ in 0..200 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if fx.ep.counters().ack_accepted == 1 {
                break;
            }
        }
        assert_eq!(fx.ep.counters().ack_accepted, 1);
    }

    fn verify_divergence_pair(
        oracle: &mut SpecOracle,
        label: &str,
        (first_req, second_wire, second_decoded): (&str, &str, &str),
        needle: &[u8],
    ) {
        let b = seat1_binding();
        let mut fx = open_small_fx(label);
        let mut ui1 = connect_ui(&mut fx);
        let mut ui2 = connect_ui(&mut fx);
        let f1 = format!(
            "{}\n",
            ui1.frame("register", &json!({ "requestId": first_req }))
        );
        send_one_piece(&mut fx, &mut ui1, f1.as_bytes());
        drop(drain_snapshot_done(&mut fx, &mut ui1));

        let mut base = ui2.frame("register", &json!({}));
        assert_eq!(base.pop(), Some('}'));
        let line2 = format!("{base},\"requestId\":\"{second_wire}\"}}");
        assert_eq!(
            oracle.decode(&line2, &b, WireDirection::ClientToHost),
            OracleRes::Ok {
                kind: String::from("register"),
                request_id: Some(second_decoded.to_owned()),
                cursor: None,
            }
        );
        let mut wire2 = line2.into_bytes();
        wire2.push(b'\n');
        let cuts = marker_cuts(&wire2, needle);
        send_cuts(&mut fx, &mut ui2, &wire2, &cuts);
        let err = drain_error_frame(&mut fx, &mut ui2);
        assert_eq!(err["code"], json!("CONFLICT"), "{label}");
        assert_eq!(err["requestId"].as_str(), Some(second_decoded), "{label}");
    }

    #[test]
    fn conversation_differential_unknown_long_epoch_and_divergence_controls() {
        let mut oracle = SpecOracle::load();
        for epoch_len in [4_097_usize, 12_000, 50_000] {
            verify_unknown_epoch_ack_and_register(&mut oracle, epoch_len);
        }
        for pad_len in [0_usize, 16_383, 16_384, 16_385] {
            let p = "p".repeat(pad_len);
            verify_divergence_pair(
                &mut oracle,
                &format!("diff-euro-kip-{pad_len}"),
                (&format!("{p}€"), &format!("{p}\\u20ad"), &format!("{p}₭")),
                br"\u20ad",
            );
            verify_divergence_pair(
                &mut oracle,
                &format!("diff-shorter-{pad_len}"),
                (&format!("{p}xx"), &format!("{p}x"), &format!("{p}x")),
                b"x",
            );
            verify_divergence_pair(
                &mut oracle,
                &format!("diff-longer-{pad_len}"),
                (&format!("{p}x"), &format!("{p}xy"), &format!("{p}xy")),
                b"xy",
            );
        }
    }

    fn verify_max_and_over_line(oracle: &mut SpecOracle, b: &Binding) {
        let mut fx = open_small_fx("diff-max-line");
        let mut ui = connect_ui(&mut fx);
        let probe = ui.frame(
            "ack",
            &json!({ "requestId": "max-req", "cursor": { "epoch": "", "offset": 0 } }),
        );
        let pad_len = MAX_LINE.checked_sub(probe.len()).unwrap();
        let exact_line = ui.frame(
            "ack",
            &json!({ "requestId": "max-req", "cursor": { "epoch": "e".repeat(pad_len), "offset": 0 } }),
        );
        assert_eq!(exact_line.len(), MAX_LINE);
        assert_eq!(
            oracle.decode(&exact_line, b, WireDirection::ClientToHost),
            OracleRes::Ok {
                kind: String::from("ack"),
                request_id: Some(String::from("max-req")),
                cursor: Some(json!({ "epoch": "e".repeat(pad_len), "offset": 0 })),
            }
        );
        let exact_wire = format!("{exact_line}\n");
        send_cuts(
            &mut fx,
            &mut ui,
            exact_wire.as_bytes(),
            &[32_768, TURN_ENCODE_CAP, 524_288, MAX_LINE],
        );
        let err = drain_error_frame(&mut fx, &mut ui);
        assert_eq!(err["code"], json!("REFUSED"));
        assert_eq!(err["requestId"], json!("max-req"));

        let over_line = ui.frame(
            "ack",
            &json!({ "requestId": "max-req", "cursor": { "epoch": "e".repeat(pad_len.saturating_add(1)), "offset": 0 } }),
        );
        assert_eq!(over_line.len(), MAX_LINE.saturating_add(1));
        assert_eq!(
            oracle.decode(&over_line, b, WireDirection::ClientToHost),
            OracleRes::Err(String::from("INVALID_FRAME"))
        );
        send_one_piece(&mut fx, &mut ui, over_line.as_bytes());
        let over_err = drain_error_frame(&mut fx, &mut ui);
        assert_eq!(over_err["code"], json!("INVALID_FRAME"));
        assert!(over_err.get("requestId").is_none());
        assert!(wait_eof(&mut fx, &mut ui));
    }

    #[test]
    fn conversation_differential_conflict_sizes_max_line_and_over_limit() {
        let mut oracle = SpecOracle::load();
        let b = seat1_binding();
        let retained = "a".repeat(400_000);
        for len in [849_999_usize, 850_000, 850_001] {
            let other = "b".repeat(len);
            verify_divergence_pair(
                &mut oracle,
                &format!("diff-conf-{len}"),
                (&retained, &other, &other),
                b"bbbb",
            );
        }
        verify_max_and_over_line(&mut oracle, &b);
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum AckOrder {
        BeforeSnapshotDrain,
        AfterSnapshotDrain,
    }

    fn open_large_snap_fx(label: &str) -> (EndpointFixture, ClientSock) {
        let mut fx = open_fixture(label, "");
        let big = "x".repeat(200_000);
        fs::write(
            &fx.f1,
            format!("{}\n", user_line("s1", &fx.cwd, "u-0", &big)),
        )
        .unwrap();
        let ui = connect_ui(&mut fx);
        for peer in fx.ep.peers.values() {
            peer.io.set_fixture_send_capacity(4_096).unwrap();
        }
        (fx, ui)
    }

    fn wait_snapshot_in_flight(fx: &mut EndpointFixture) {
        for _ in 0..400 {
            let _ = fx.ep.turn_clock(&fx.clock);
            let pending = fx
                .ep
                .peers
                .values()
                .any(|p| matches!(p.stage, Stage::Client(_)) && p.out_len() > 0);
            if pending {
                return;
            }
        }
        panic!("snapshot never entered blocked send queue");
    }

    fn verify_live_delivery(fx: &mut EndpointFixture, ui: &mut ClientSock) {
        append_str(
            &fx.f1,
            &format!("{}\n", user_line("s1", &fx.cwd, "u-1", "live")),
        );
        fx.hist
            .lock()
            .unwrap()
            .inject_dirty_for_test(&seat1_binding());
        let mut got_live = false;
        for _ in 0..200 {
            let _ = fx.ep.turn_clock(&fx.clock);
            if ui.drain().1.iter().any(|f| f["kind"] == json!("upsert")) {
                got_live = true;
                break;
            }
        }
        assert!(got_live, "forward order did not deliver live upsert");
    }

    fn run_ack_order_case(label: &str, order: AckOrder) -> (u64, Option<Value>) {
        let (mut fx, mut ui) = open_large_snap_fx(label);
        let reg = format!(
            "{}\n",
            ui.frame("register", &json!({ "requestId": "ord-r" }))
        );
        send_one_piece(&mut fx, &mut ui, reg.as_bytes());
        wait_snapshot_in_flight(&mut fx);
        let mut ack_prefix = ui.frame("ack", &json!({ "requestId": "ord-r" }));
        assert_eq!(ack_prefix.pop(), Some('}'));
        if order == AckOrder::BeforeSnapshotDrain {
            send_one_piece(&mut fx, &mut ui, ack_prefix.as_bytes());
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        let (cursor, req) = drain_snapshot_done(&mut fx, &mut ui);
        assert_eq!(req, "ord-r");
        let tail = format!(",\"cursor\":{cursor}}}\n");
        if order == AckOrder::AfterSnapshotDrain {
            send_one_piece(&mut fx, &mut ui, ack_prefix.as_bytes());
        }
        send_one_piece(&mut fx, &mut ui, tail.as_bytes());
        let mut err = None;
        for _ in 0..200 {
            let _ = fx.ep.turn_clock(&fx.clock);
            err = ui
                .drain()
                .1
                .into_iter()
                .rfind(|f| f["kind"] == json!("error"))
                .or(err);
            if fx.ep.counters().ack_accepted > 0 || err.is_some() {
                break;
            }
        }
        if order == AckOrder::AfterSnapshotDrain {
            verify_live_delivery(&mut fx, &mut ui);
        }
        (fx.ep.counters().ack_accepted, err)
    }

    #[test]
    fn conversation_differential_ack_before_snapshot_ordering_and_partial_timeout() {
        let (rev_acc, rev_err) =
            run_ack_order_case("diff-order-rev", AckOrder::BeforeSnapshotDrain);
        assert_eq!(rev_acc, 0, "reverse order promoted prematurely");
        let rev_err = rev_err.expect("reverse order must answer REFUSED");
        assert_eq!(rev_err["code"], json!("REFUSED"));
        assert_eq!(rev_err["requestId"], json!("ord-r"));

        let (fwd_acc, fwd_err) = run_ack_order_case("diff-order-fwd", AckOrder::AfterSnapshotDrain);
        assert_eq!(fwd_acc, 1, "forward order failed to promote");
        assert!(
            fwd_err.is_none(),
            "forward order returned error: {fwd_err:?}"
        );

        let mut fx = open_small_fx("diff-partial-timeout");
        let mut ui = connect_ui(&mut fx);
        let partial = r#"{"format":"telar.conversation/1","kind":"ack","requestId":"timeout-id""#;
        send_one_piece(&mut fx, &mut ui, partial.as_bytes());
        for _ in 0..32 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        let drained = fx.ep.peers.values().any(|p| {
            matches!(p.stage, Stage::Client(_))
                && p.lines.buffered() == 0
                && p.wire.inbound.is_some()
        });
        assert!(drained, "prefix was not drained into PendingClientLine");
        let t = fx.clock.now_utc_ms().as_i64().saturating_add(11_000);
        fx.clock.set(TimestampMs::new(t));
        assert!(
            wait_eof(&mut fx, &mut ui),
            "stale partial line did not close peer"
        );
        for _ in 0..16 {
            let _ = fx.ep.turn_clock(&fx.clock);
        }
        assert!(fx.ep.peers.is_empty());
        assert!(!fx.ep.decoder.has_any_pending_drops());
    }
}
