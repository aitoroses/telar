use super::super::conversation_budget::observe;
use super::{Binding, Decoder, ENTRY, TurnBudget, ValidateStep, WireDirection, WireValidateJob};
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
        "BUFS.set(id, next);",
        "BUFS.set(id, next); throw new Error('x'.repeat(100000));",
    );
    let entry = entry.replace("const BUFS", "let missed = false; const BUFS")
        .replace("export const dropBuf = id => {", "export const dropBuf = id => { if (!missed) { missed=true; BUFS.delete(id); throw Error('lost'); } missed=false;");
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
        "  BUFS.delete(id);\n  return next.finish();",
        "  if (id === 1n) return 'x'.repeat(100000); BUFS.delete(id);\n  return next.finish();",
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
        decoder.step_validate(7, &mut job, &mut second),
        ValidateStep::Err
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

const DIGEST_PRELUDE: &str = r"const BUFS = new Map();
const DIGESTS = new Map();
const flushRun = st => { if (st[4] > 0) { st[0] = Math.imul(st[0] ^ st[3] ^ Math.imul(st[4], 0x9e3779b1), 0x01000193) >>> 0; st[1] = (st[1] + st[0] + st[4]) >>> 0; st[4] = 0; } };
const mixStr = (st, s) => {
  const len = s.length;
  let i = 0;
  while (i < len) {
    const c = s.charCodeAt(i);
    let end = i + 1;
    if (end + 15 < len && s.charCodeAt(i + 15) === c) {
      let step = 16;
      while (end + step <= len && s.charCodeAt(end + step - 1) === c) {
        if (s.slice(end, end + step) !== s[i].repeat(step)) break;
        end += step;
        step = Math.min(step * 2, 4096);
      }
      while (end < len && s.charCodeAt(end) === c) end += 1;
    }
    if (st[4] > 0 && st[3] === c) { st[4] += end - i; }
    else { flushRun(st); st[3] = c; st[4] = end - i; }
    i = end;
  }
  st[2] += len;
};
const finHash = st => { const copy = st.slice(); flushRun(copy); return `${copy[0]}:${copy[1]}:${copy[2]}`; };
const hashStr = s => { const st = [0x811c9dc5, 0x9e3779b1, 0, -1, 0]; mixStr(st, s); return finHash(st); };
const feedDigest = (id, chunk) => { let st = DIGESTS.get(id); if (!st) { st = [0x811c9dc5, 0x9e3779b1, 0, -1, 0]; DIGESTS.set(id, st); } mixStr(st, chunk); };";

fn load_with_drop_wrapper(drop_wrapper: &str) -> Decoder {
    let entry = ENTRY
        .replace("const BUFS = new Map();", DIGEST_PRELUDE)
        .replace(
            "if (!next.feed(chunk)) {\n    BUFS.delete(id);",
            "feedDigest(id, chunk);\n  if (!next.feed(chunk)) {\n    BUFS.delete(id); DIGESTS.delete(id);",
        )
        .replace(
            "  BUFS.delete(id);\n  return next.finish();",
            "  BUFS.delete(id); DIGESTS.delete(id);\n  return next.finish();",
        )
        .replace("export const dropBuf = id => {", drop_wrapper);
    Decoder::load_entry(&entry).unwrap()
}

impl Decoder {
    pub(in super::super) fn with_lost_drop_before_delete() -> Self {
        load_with_drop_wrapper(
            r#"
          const missed = new Set();
          const enabled = new Set();
          export const allowRetry = id => enabled.add(id) && 0;
          export const inspect = id => BUFS.has(id) ? (missed.has(id) ? 2 : 1) : 0;
          export const prefixLen = id => { const s = BUFS.get(id); return s !== undefined ? s.codeUnits : -1; };
          export const prefixMatches = (id, expected) => {
            const st = DIGESTS.get(id);
            if (!st || !BUFS.has(id)) return 0;
            return finHash(st) === hashStr(expected) ? 1 : 0;
          };
          export const bufCount = () => BUFS.size;
          export const dropBuf = id => {
            if (!enabled.delete(id)) { missed.add(id); throw Error("not delivered"); }
            missed.delete(id);
            DIGESTS.delete(id);
        "#,
        )
    }

    pub(in super::super) fn with_lost_drop_after_delete() -> Self {
        load_with_drop_wrapper(
            r#"
          const enabled = new Set();
          export const allowRetry = id => enabled.add(id) && 0;
          export const inspect = id => BUFS.has(id) ? 1 : 0;
          export const prefixLen = id => { const s = BUFS.get(id); return s !== undefined ? s.codeUnits : -1; };
          export const prefixMatches = (id, expected) => {
            const st = DIGESTS.get(id);
            if (!st || !BUFS.has(id)) return 0;
            return finHash(st) === hashStr(expected) ? 1 : 0;
          };
          export const bufCount = () => BUFS.size;
          export const dropBuf = id => {
            BUFS.delete(id);
            DIGESTS.delete(id);
            if (!enabled.delete(id)) throw Error("lost ack after delete");
        "#,
        )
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
        "BUFS.set(id, next);",
        "BUFS.set(id, next); throw new Error('lost after store');",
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
