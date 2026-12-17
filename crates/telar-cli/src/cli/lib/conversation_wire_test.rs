use super::super::conversation_budget::observe;
use super::{
    Binding, Decoder, ENTRY, TurnBudget, ValidateRaw, ValidateStep, WireDirection, WireValidateJob,
    map_error_code,
};
use serde_json::json;

#[test]
fn wire_validate_joins_raw_chunks_only_at_scalar_boundaries() {
    use super::super::conversation_wire_frame::{ValidateCursor, WireFrame};
    let text = "abé字😀end";
    for cap in [8, 10, 16, 512] {
        let mut frame = WireFrame::default();
        for byte in text.bytes() {
            frame.push_raw(vec![byte]);
        }
        let mut cursor = ValidateCursor::new();
        let mut budget = TurnBudget::fresh();
        let mut out = String::new();
        for _ in 0..text.len() {
            let (piece, done) = cursor.next_chunk(&frame, cap, &mut budget).unwrap();
            assert_ne!(piece, "");
            assert!(piece.len() <= cap);
            out.push_str(piece);
            if done {
                break;
            }
        }
        assert_eq!(out, text);
        assert_eq!(cursor.emitted_len(), text.len());
    }
}

#[test]
fn wire_write_continues_at_every_byte_of_a_multibyte_scalar() {
    use super::super::conversation_wire_frame::{WireFrame, WriteCursor};
    use std::sync::Arc;
    for shared in [false, true] {
        let text = "字😀\nend";
        let expected = "字😀\\nend".as_bytes();
        let mut frame = WireFrame::default();
        if shared {
            frame.push_json_arc(Arc::from(text), expected.len());
        } else {
            frame.push_json_str(text.to_owned(), expected.len());
        }
        let mut budget = TurnBudget::fresh();
        let mut cursor = WriteCursor::new();
        for byte in expected {
            let slice = cursor.peek_slice(&mut frame, expected.len(), &mut budget);
            assert_eq!(slice.first(), Some(byte));
            cursor.advance(&mut frame, 1);
        }
        assert_eq!(
            cursor.peek_slice(&mut frame, expected.len(), &mut budget),
            b""
        );
    }
}

#[test]
fn wire_escape_reservation_survives_short_writes_and_stalls() {
    use super::super::conversation_wire_frame::{WireFrame, WriteCursor};
    let mut frame = WireFrame::default();
    frame.push_json_str(String::from("\u{1}"), 6);
    frame.push_raw(b"12345678".to_vec());
    let mut cursor = WriteCursor::new();
    observe::reset();
    let _guard = observe::SeatGuard::enter(Some("s-000001"));
    let mut budget = TurnBudget::with_caps(0, 0, 5);
    assert_eq!(cursor.peek_slice(&mut frame, 1, &mut budget), b"");
    assert_eq!(budget.encode_rem(), 5);
    let mut budget = TurnBudget::with_caps(0, 0, 6);
    for _ in 0..2 {
        assert_eq!(cursor.peek_slice(&mut frame, 1, &mut budget), b"\\");
        assert_eq!(budget.encode_rem(), 0);
    }
    cursor.advance(&mut frame, 1);
    assert_eq!(cursor.peek_slice(&mut frame, 5, &mut budget), b"u0001");
    cursor.advance(&mut frame, 5);
    assert_eq!(cursor.peek_slice(&mut frame, 8, &mut budget), b"12345678");
    assert_eq!(observe::seat_bytes("s-000001").encode, 6);
}

fn register(id: u64, n: usize) -> WireValidateJob {
    let binding = Binding {
        instance: "acme".to_owned(),
        surface: "acme/surface/chat/1".to_owned(),
        seat: "s-000001".to_owned(),
        generation: "gen-1".to_owned(),
    };
    let frame = json!({
        "kind": "register", "format": "telar.conversation/1",
        "seat": binding.seat, "instance": binding.instance, "generation": binding.generation,
        "surface": binding.surface, "requestId": "x".repeat(n)
    });
    WireValidateJob::new(id, frame.to_string(), binding, WireDirection::ClientToHost)
}

#[test]
fn lost_push_and_drop_replies_keep_ownership_until_confirmed() {
    let entry = ENTRY.replace(
        "  if (step.state === \"pending\") {",
        "  if (step.state === \"pending\") { throw new Error('x'.repeat(100000));",
    );
    let entry = entry
        .replace("const JOBS", "let missed = false; const JOBS")
        .replace(
            "export const dropBuf = id => {",
            "export const dropBuf = id => { if (!missed) { missed=true; JOBS.delete(id); throw Error('lost'); } missed=false;",
        );
    let mut decoder = Decoder::load_entry(&entry).unwrap();
    for cycle in 1..=66 {
        let mut job = register(cycle, 300_000);
        let mut turn = TurnBudget::fresh();
        observe::reset();
        let reply = decoder.step_validate(7, &mut job, &mut turn);
        assert!(matches!(reply, ValidateStep::Err));
        assert_eq!(decoder.pending_drops.len(), 1, "lost ownership at {cycle}");
        assert_eq!(turn.encode_rem(), 0);
        assert_eq!(observe::seat_bytes("_unscoped").encode, 262_144 - 4);
        assert_eq!(decoder.step_owner_drops(7, &mut turn), 0);
        assert_eq!(decoder.step_owner_drops(9, &mut TurnBudget::fresh()), 0);
        assert_eq!(decoder.step_owner_drops(7, &mut TurnBudget::fresh()), 1);
        assert_eq!(decoder.pending_drops.len(), 1);
        assert_eq!(decoder.step_owner_drops(7, &mut TurnBudget::fresh()), 1);
        assert!(decoder.pending_drops.is_empty());
    }
    let mut fresh = register(67, 16);
    assert!(matches!(
        decoder.step_validate(7, &mut fresh, &mut TurnBudget::fresh()),
        ValidateStep::Ok(_)
    ));
}

#[test]
fn unknown_final_status_retires_the_existing_prefix_without_recharging() {
    let entry = ENTRY.replace(
        "  if (isFinal) JOBS.delete(id);",
        "  if (isFinal && id === 1n) return 'x'.repeat(100000); if (isFinal) JOBS.delete(id);",
    );
    let mut decoder = Decoder::load_entry(&entry).unwrap();
    let mut job = register(1, 300_000);
    let mut first = TurnBudget::fresh();
    assert!(matches!(
        decoder.step_validate(7, &mut job, &mut first),
        ValidateStep::Pending
    ));
    assert_eq!(first.encode_rem(), 0);
    observe::reset();
    let mut second = TurnBudget::fresh();
    assert!(matches!(
        decoder.step_validate_raw(7, &mut job, &mut second),
        ValidateRaw::Err(e) if e.code == 1
    ));
    assert_eq!(decoder.pending_drops.len(), 1);
    let measured = observe::seat_bytes("_unscoped").encode;
    assert_eq!(
        measured
            .saturating_add(4)
            .saturating_add(second.encode_rem()),
        262_144
    );
    assert_eq!(decoder.step_owner_drops(7, &mut second), 1);
    assert!(decoder.pending_drops.is_empty());
    assert_eq!(
        observe::seat_bytes("_unscoped").encode,
        measured.saturating_add(12)
    );
}

impl Decoder {
    pub(in super::super) fn with_lost_drop_before_delete() -> Self {
        let entry = ENTRY
            .replace(
                "const JOBS = new Map();",
                "const JOBS = new Map(); const SEEN = new Map();",
            )
            .replace(
                "  const step = job.push(chunk, isFinal);",
                "  SEEN.set(id, (SEEN.get(id) ?? '') + chunk);\n  const step = job.push(chunk, isFinal);",
            )
            .replace(
                "  if (isFinal) JOBS.delete(id);",
                "  if (isFinal) { JOBS.delete(id); SEEN.delete(id); }",
            )
            .replace(
                "export const dropBuf = id => {",
                r#"
          const missed = new Set();
          const enabled = new Set();
          export const allowRetry = id => enabled.add(id) && 0;
          export const inspect = id => JOBS.has(id) ? (missed.has(id) ? 2 : 1) : 0;
          export const prefixLen = id => { const j = JOBS.get(id); return j !== undefined ? j.bytes() : -1; };
          export const prefixMatches = (id, expected) => JOBS.has(id) && SEEN.get(id) === expected ? 1 : 0;
          export const bufCount = () => JOBS.size;
          export const dropBuf = id => {
            if (!enabled.delete(id)) { missed.add(id); throw Error("not delivered"); }
            missed.delete(id);
            SEEN.delete(id);
        "#,
            );
        Self::load_entry(&entry).unwrap()
    }

    pub(in super::super) fn with_lost_drop_after_delete() -> Self {
        let entry = ENTRY
            .replace(
                "const JOBS = new Map();",
                "const JOBS = new Map(); const SEEN = new Map();",
            )
            .replace(
                "  const step = job.push(chunk, isFinal);",
                "  SEEN.set(id, (SEEN.get(id) ?? '') + chunk);\n  const step = job.push(chunk, isFinal);",
            )
            .replace(
                "  if (isFinal) JOBS.delete(id);",
                "  if (isFinal) { JOBS.delete(id); SEEN.delete(id); }",
            )
            .replace(
                "export const dropBuf = id => {",
                r#"
          const enabled = new Set();
          export const allowRetry = id => enabled.add(id) && 0;
          export const inspect = id => JOBS.has(id) ? 1 : 0;
          export const prefixLen = id => { const j = JOBS.get(id); return j !== undefined ? j.bytes() : -1; };
          export const prefixMatches = (id, expected) => JOBS.has(id) && SEEN.get(id) === expected ? 1 : 0;
          export const bufCount = () => JOBS.size;
          export const dropBuf = id => {
            JOBS.delete(id);
            SEEN.delete(id);
            if (!enabled.delete(id)) throw Error("lost ack after delete");
        "#,
            );
        Self::load_entry(&entry).unwrap()
    }

    pub(in super::super) fn inspect_prefix(&mut self, id: u64) -> i32 {
        self.plugin.call_status("inspect", id, &[], |_| {}).unwrap()
    }

    pub(in super::super) fn prefix_len(&mut self, id: u64) -> i32 {
        self.plugin
            .call_status("prefixLen", id, &[], |_| {})
            .unwrap()
    }

    pub(in super::super) fn prefix_matches(&mut self, id: u64, expected: &str) -> bool {
        self.plugin
            .call_status("prefixMatches", id, &[expected], |_| {})
            == Some(1)
    }

    pub(in super::super) fn buf_count(&mut self) -> i32 {
        self.plugin.call_status("bufCount", 0, &[], |_| {}).unwrap()
    }

    pub(in super::super) fn allow_retry(&mut self, id: u64) {
        assert_eq!(
            self.plugin.call_status("allowRetry", id, &[], |_| {}),
            Some(0)
        );
    }

    pub(in super::super) fn pending_owner(&self, id: u64) -> Option<(u64, &str)> {
        self.pending_drops
            .iter()
            .find(|ob| ob.buf_id == id)
            .map(|ob| (ob.owner_id, ob.seat.as_str()))
    }

    pub(in super::super) fn memory_usage_bytes(&self) -> usize {
        self.plugin.memory_usage_bytes()
    }

    pub(in super::super) fn run_gc(&self) {
        self.plugin.run_gc();
    }
}

impl super::ReadyUpsert {
    pub(in super::super) fn staged_prefix(&self) -> Option<(u64, String)> {
        match self {
            Self::Validating(job) if job.staged => {
                let rendered = job.frame.to_string_for_test();
                let end = job.cursor.emitted_len().min(rendered.len());
                Some((job.id, rendered.get(..end).unwrap_or_default().to_owned()))
            }
            Self::Validating(_) | Self::Validated(_) => None,
        }
    }
}

#[test]
fn focus_ack_prefix_credit_boundary_11_vs_12_and_completion_first() {
    let mut decoder = Decoder::with_lost_drop_before_delete();
    let mut job = register(1, 300_000);
    let mut first = TurnBudget::fresh();
    assert!(matches!(
        decoder.step_validate(7, &mut job, &mut first),
        ValidateStep::Pending
    ));
    let pos = job.cursor.emitted_len();
    assert!(job.staged && pos > 0);
    let rendered = job.frame.to_string_for_test();
    let expected = rendered.get(..pos).unwrap().to_owned();
    assert_eq!(
        decoder.prefix_len(1),
        i32::try_from(expected.len()).unwrap()
    );
    assert!(decoder.prefix_matches(1, &expected));

    decoder.retire_job(7, "s-000001", &mut job);
    assert_eq!(decoder.pending_owner(1), Some((7, "s-000001")));
    decoder.allow_retry(1);

    observe::reset();
    let mut eleven = TurnBudget::with_caps(0, 0, 11);
    assert_eq!(decoder.step_owner_drops(7, &mut eleven), 0);
    assert_eq!(eleven.encode_rem(), 11);
    assert_eq!(observe::seat_bytes("_unscoped").encode, 0);
    assert_eq!(decoder.inspect_prefix(1), 1);

    observe::reset();
    let mut twelve = TurnBudget::with_caps(0, 0, 12);
    assert_eq!(decoder.step_owner_drops(7, &mut twelve), 1);
    assert_eq!(twelve.encode_rem(), 0);
    assert_eq!(observe::seat_bytes("_unscoped").encode, 12);
    assert_eq!(decoder.inspect_prefix(1), 0);
    assert_eq!(decoder.buf_count(), 0);

    let mut clean = register(2, 16);
    assert!(matches!(
        decoder.step_validate(7, &mut clean, &mut TurnBudget::fresh()),
        ValidateStep::Ok(_)
    ));
    assert!(!clean.staged);
    decoder.retire_job(7, "s-000001", &mut clean);
    assert!(!decoder.has_any_pending_drops());
    assert_eq!(decoder.buf_count(), 0);
}

#[test]
fn focus_ack_prefix_lost_push_and_drop_before_and_after_delete() {
    let entry = ENTRY.replace(
        "  if (step.state === \"pending\") {",
        "  if (step.state === \"pending\") { throw new Error('lost after store');",
    );
    let mut lost_push = Decoder::load_entry(&entry).unwrap();
    let mut job = register(1, 300_000);
    let mut budget = TurnBudget::fresh();
    assert!(matches!(
        lost_push.step_validate(42, &mut job, &mut budget),
        ValidateStep::Err
    ));
    assert_eq!(lost_push.pending_owner(1), Some((42, "s-000001")));
    assert_eq!(lost_push.step_owner_drops(99, &mut TurnBudget::fresh()), 0);
    assert_eq!(lost_push.step_owner_drops(42, &mut TurnBudget::fresh()), 1);
    assert!(!lost_push.has_any_pending_drops());

    let mut after_del = Decoder::with_lost_drop_after_delete();
    let mut job2 = register(2, 300_000);
    assert!(matches!(
        after_del.step_validate(55, &mut job2, &mut TurnBudget::fresh()),
        ValidateStep::Pending
    ));
    let rendered = job2.frame.to_string_for_test();
    let expected = rendered
        .get(..job2.cursor.emitted_len())
        .unwrap()
        .to_owned();
    assert!(after_del.prefix_matches(2, &expected));
    after_del.retire_job(55, "s-000001", &mut job2);
    assert_eq!(after_del.step_owner_drops(55, &mut TurnBudget::fresh()), 1);
    assert_eq!(after_del.inspect_prefix(2), 0);
    assert_eq!(after_del.pending_owner(2), Some((55, "s-000001")));
    after_del.allow_retry(2);
    assert_eq!(after_del.step_owner_drops(55, &mut TurnBudget::fresh()), 1);
    assert!(!after_del.has_any_pending_drops());
}

const DIRECT_DECODE_ENTRY: &str = r#"
import { decodeConversationFrame } from "telar/conversation.js";
export const decode = (_id, line, instance, surface, seat, generation, direction) => {
  const binding = { instance, surface, seat, generation };
  const r = decodeConversationFrame(line, { binding, direction });
  if (r.ok) return 0;
  switch (r.code) {
    case "UNSUPPORTED_VERSION": return 2;
    case "WRONG_DIRECTION": return 3;
    case "STALE_BINDING": return 4;
    default: return 1;
  }
};
"#;

fn direct_decode_status(
    direct: &mut Decoder,
    line: &str,
    b: &Binding,
    dir: WireDirection,
) -> Option<&'static str> {
    let dir_str = match dir {
        WireDirection::ClientToHost => "client-to-host",
        WireDirection::HostToClient => "host-to-client",
    };
    let fields = [
        line,
        &b.instance,
        &b.surface,
        &b.seat,
        &b.generation,
        dir_str,
    ];
    match direct.plugin.call_status("decode", 1, &fields, |_| {}) {
        Some(0) => None,
        Some(2) => Some("UNSUPPORTED_VERSION"),
        Some(3) => Some("WRONG_DIRECTION"),
        Some(4) => Some("STALE_BINDING"),
        _ => Some("INVALID_FRAME"),
    }
}

fn wire_validate_status(
    wire: &mut Decoder,
    frame: super::super::conversation_wire_frame::WireFrame,
    b: &Binding,
    dir: WireDirection,
    turn_cap: usize,
) -> Option<&'static str> {
    let id = wire.next_id();
    let mut job = WireValidateJob::from_frame(id, frame, b.clone(), dir);
    for _ in 0..256 {
        let mut budget = TurnBudget::with_caps(0, 0, turn_cap);
        match wire.step_validate_raw(1, &mut job, &mut budget) {
            ValidateRaw::Pending => {}
            ValidateRaw::Ok(_) => return None,
            ValidateRaw::Err(e) => return Some(map_error_code(e.code)),
        }
    }
    panic!("wire validation did not settle");
}

fn split_frame_raw(
    line: &str,
    chunk_len: usize,
) -> super::super::conversation_wire_frame::WireFrame {
    use super::super::conversation_wire_frame::WireFrame;
    let mut frame = WireFrame::default();
    for piece in line.as_bytes().chunks(chunk_len) {
        frame.push_raw(piece.to_vec());
    }
    frame
}

fn parity_binding() -> Binding {
    Binding {
        instance: "acme".to_owned(),
        surface: "acme/surface/chat/1".to_owned(),
        seat: "s-000001".to_owned(),
        generation: "gen-1".to_owned(),
    }
}

struct ParityCase {
    label: String,
    dir: WireDirection,
    line: String,
    expect: Option<&'static str>,
}

fn parity_case(
    label: impl Into<String>,
    dir: WireDirection,
    line: String,
    expect: Option<&'static str>,
) -> ParityCase {
    ParityCase {
        label: label.into(),
        dir,
        line,
        expect,
    }
}

fn frame_json(b: &Binding, kind: &str, extra: &serde_json::Value) -> String {
    let mut obj = json!({
        "format": "telar.conversation/1", "kind": kind,
        "instance": b.instance, "surface": b.surface, "seat": b.seat, "generation": b.generation,
    });
    if let (Some(dst), Some(src)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    obj.to_string()
}

fn valid_parity_cases(b: &Binding) -> Vec<ParityCase> {
    let ack_esc = format!(
        "{{\"format\":\"telar.conversation/1\",\"kind\":\"ack\",\"instance\":\"{}\",\"surface\":\"{}\",\"seat\":\"{}\",\"generation\":\"{}\",\"requestId\":\"\\u20ac\",\"cursor\":{{\"epoch\":\"ep-1\",\"offset\":2}}}}",
        b.instance, b.surface, b.seat, b.generation
    );
    let snap = frame_json(
        b,
        "snapshot",
        &json!({
            "requestId": "r-1", "cursor": { "epoch": "ep-1", "offset": 1 }, "complete": true,
            "items": [{ "id": "u:1", "order": 0, "revision": 0, "role": "user", "text": "hi€" }]
        }),
    );
    vec![
        parity_case(
            "register-euro",
            WireDirection::ClientToHost,
            frame_json(b, "register", &json!({ "requestId": "€" })),
            None,
        ),
        parity_case("ack-escaped", WireDirection::ClientToHost, ack_esc, None),
        parity_case(
            "focus",
            WireDirection::HostToClient,
            frame_json(b, "focus", &json!({ "requestId": "f-1" })),
            None,
        ),
        parity_case("snapshot", WireDirection::HostToClient, snap, None),
        parity_case(
            "host-error",
            WireDirection::HostToClient,
            frame_json(b, "error", &json!({ "code": "CONFLICT", "requestId": "€" })),
            None,
        ),
    ]
}

fn unexpected_key_parity_cases(b: &Binding) -> Vec<ParityCase> {
    let base_reg = format!(
        "{{\"format\":\"telar.conversation/1\",\"kind\":\"register\",\"instance\":\"{}\",\"surface\":\"{}\",\"seat\":\"{}\",\"generation\":\"{}\",\"requestId\":\"€\"",
        b.instance, b.surface, b.seat, b.generation
    );
    let base_ack = format!(
        "{{\"format\":\"telar.conversation/1\",\"kind\":\"ack\",\"instance\":\"{}\",\"surface\":\"{}\",\"seat\":\"{}\",\"generation\":\"{}\",\"requestId\":\"r-1\",\"cursor\":{{\"epoch\":\"e\",\"offset\":0}}",
        b.instance, b.surface, b.seat, b.generation
    );
    let base_focus = format!(
        "{{\"format\":\"telar.conversation/1\",\"kind\":\"focus\",\"instance\":\"{}\",\"surface\":\"{}\",\"seat\":\"{}\",\"generation\":\"{}\",\"requestId\":\"f-1\"",
        b.instance, b.surface, b.seat, b.generation
    );
    let mut out = Vec::new();
    for key in ["constructor", "toString", "valueOf", "extra", "__proto__"] {
        let invalid = Some("INVALID_FRAME");
        out.push(parity_case(
            format!("reg-{key}-num"),
            WireDirection::ClientToHost,
            format!("{base_reg},\"{key}\":1}}"),
            invalid,
        ));
        out.push(parity_case(
            format!("reg-{key}-str"),
            WireDirection::ClientToHost,
            format!("{base_reg},\"{key}\":\"v\"}}"),
            invalid,
        ));
        out.push(parity_case(
            format!("ack-{key}-num"),
            WireDirection::ClientToHost,
            format!("{base_ack},\"{key}\":1}}"),
            invalid,
        ));
        out.push(parity_case(
            format!("focus-{key}-num"),
            WireDirection::HostToClient,
            format!("{base_focus},\"{key}\":1}}"),
            invalid,
        ));
    }
    out
}

fn status_parity_cases(b: &Binding) -> Vec<ParityCase> {
    let ver = json!({
        "format": "telar.conversation/2", "kind": "register",
        "instance": b.instance, "surface": b.surface, "seat": b.seat, "generation": b.generation,
        "requestId": "r-1"
    });
    let dir = json!({
        "format": "telar.conversation/1", "kind": "focus",
        "instance": b.instance, "surface": b.surface, "seat": b.seat, "generation": b.generation,
        "requestId": "r-1"
    });
    let stale = json!({
        "format": "telar.conversation/1", "kind": "register",
        "instance": b.instance, "surface": b.surface, "seat": "s-other", "generation": b.generation,
        "requestId": "r-1"
    });
    vec![
        parity_case(
            "unsupported-version",
            WireDirection::ClientToHost,
            ver.to_string(),
            Some("UNSUPPORTED_VERSION"),
        ),
        parity_case(
            "wrong-direction",
            WireDirection::ClientToHost,
            dir.to_string(),
            Some("WRONG_DIRECTION"),
        ),
        parity_case(
            "stale-binding",
            WireDirection::ClientToHost,
            stale.to_string(),
            Some("STALE_BINDING"),
        ),
    ]
}

fn assert_wire_parity(direct: &mut Decoder, wire: &mut Decoder, b: &Binding, case: &ParityCase) {
    let direct_res = direct_decode_status(direct, &case.line, b, case.dir);
    assert_eq!(
        direct_res, case.expect,
        "direct mismatch for {}",
        case.label
    );
    let single = wire_validate_status(
        wire,
        super::super::conversation_wire_frame::WireFrame::from_string(case.line.clone()),
        b,
        case.dir,
        262_144,
    );
    assert_eq!(
        single, direct_res,
        "single-chunk wire mismatch for {}",
        case.label
    );
    for (chunk_len, turn_cap) in [(1, 262_144), (5, 128), (7, 96)] {
        let split = wire_validate_status(
            wire,
            split_frame_raw(&case.line, chunk_len),
            b,
            case.dir,
            turn_cap,
        );
        assert_eq!(
            split, direct_res,
            "split chunk={chunk_len} cap={turn_cap} mismatch for {}",
            case.label
        );
    }
}

#[test]
fn o2_f1_fragmented_wire_validator_matches_adr0087_decoder_including_own_keys() {
    let b = parity_binding();
    let mut direct = Decoder::load_entry(DIRECT_DECODE_ENTRY).unwrap();
    let mut wire = Decoder::load().unwrap();
    for case in valid_parity_cases(&b)
        .into_iter()
        .chain(unexpected_key_parity_cases(&b))
        .chain(status_parity_cases(&b))
    {
        assert_wire_parity(&mut direct, &mut wire, &b, &case);
    }
}
