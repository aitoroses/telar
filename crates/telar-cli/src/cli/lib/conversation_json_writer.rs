#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{TURN_ENCODE_CAP, TurnBudget};
use super::conversation_history_index::HistoryMetrics;
use core::mem;
use core::str;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WriteStep {
    Pending,
    SoftLimit,
    Done(Vec<u8>),
    Overflow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Emit {
    Done,
    Pending,
    SoftLimit,
    Overflow,
}

type ObjectFields = (Vec<(String, Value)>, usize, bool);

#[derive(Debug, Clone)]
enum Frame {
    Literal {
        bytes: Vec<u8>,
        pos: usize,
    },
    Str {
        text: String,
        pos: usize,
        phase: StrPhase,
    },
    Value(Value),
    Array {
        items: Vec<Value>,
        idx: usize,
        started: bool,
    },
    Object {
        entries: Vec<(String, Value)>,
        idx: usize,
        started: bool,
        pending_val: Option<Value>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrPhase {
    Open,
    Body,
    Close,
}

#[derive(Debug, Clone)]
pub(super) struct JsonWriter {
    stack: Vec<Frame>,
    pending: [u8; 6],
    pending_pos: usize,
    pending_len: usize,
    out: Vec<u8>,
    max_len: usize,
    soft_limit: Option<usize>,
    overflowed: bool,
}

#[cfg(test)]
fn value_bytes(v: &Value) -> usize {
    match v {
        Value::String(s) => s.len(),
        Value::Array(items) => items.iter().map(value_bytes).sum(),
        Value::Object(entries) => entries
            .iter()
            .map(|(k, v)| k.len().saturating_add(value_bytes(v)))
            .sum(),
        Value::Bool(_) | Value::Null | Value::Number(_) => 0,
    }
}

impl JsonWriter {
    pub(super) fn new_value(value: Value, max_len: usize) -> Self {
        Self {
            stack: vec![Frame::Value(value)],
            pending: [0; 6],
            pending_pos: 0,
            pending_len: 0,
            out: Vec::new(),
            max_len,
            soft_limit: None,
            overflowed: false,
        }
    }

    pub(super) fn new_str(text: String, max_len: usize) -> Self {
        Self {
            stack: vec![Frame::Str {
                text,
                pos: 0,
                phase: StrPhase::Open,
            }],
            pending: [0; 6],
            pending_pos: 0,
            pending_len: 0,
            out: Vec::new(),
            max_len,
            soft_limit: None,
            overflowed: false,
        }
    }

    fn release_read_prefix(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> bool {
        let Some(Frame::Str { text, pos, .. }) = self.stack.last_mut() else {
            return true;
        };
        let moved = text.len().saturating_sub(*pos);
        if *pos < TURN_ENCODE_CAP / 2
            || text.len() <= TURN_ENCODE_CAP
            || moved > TURN_ENCODE_CAP
            || !text.is_char_boundary(*pos)
        {
            return true;
        }
        if moved > budget.encode_rem() {
            return false;
        }
        budget.charge_encode(moved);
        drop(text.drain(..*pos));
        *pos = 0;
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(moved);
        #[cfg(test)]
        observe::record_encode(text.len());
        true
    }

    pub(super) fn step_paged(
        &mut self,
        segments: &mut Vec<Vec<u8>>,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> WriteStep {
        const SEGMENT: usize = TURN_ENCODE_CAP / 4;
        let _ = self.release_read_prefix(budget, metrics);
        while self.max_len > SEGMENT && self.soft_limit.is_none_or(|n| n > SEGMENT) {
            let limit = self.soft_limit.replace(SEGMENT);
            let result = self.step(budget, metrics);
            self.soft_limit = limit;
            if !matches!(result, WriteStep::SoftLimit) {
                return result;
            }
            let end = match str::from_utf8(&self.out) {
                Ok(_) => self.out.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => return WriteStep::Overflow,
            };
            if end == 0 {
                return WriteStep::Overflow;
            }
            let tail = self.out.split_off(end);
            segments.push(mem::replace(&mut self.out, tail));
            self.max_len = self.max_len.saturating_sub(end);
            self.soft_limit = limit.map(|n| n.saturating_sub(end));
            if !self.release_read_prefix(budget, metrics) {
                return WriteStep::Pending;
            }
        }
        self.step(budget, metrics)
    }

    pub(super) const fn set_soft_limit(&mut self, limit: Option<usize>) {
        self.soft_limit = limit;
    }

    fn soft_room(&self) -> Option<usize> {
        self.soft_limit
            .map(|limit| limit.saturating_sub(self.out.len()))
    }

    #[cfg(test)]
    pub(super) const fn retained_bytes(&self) -> usize {
        self.out.len()
    }

    #[cfg(test)]
    pub(super) fn payload_bytes(&self) -> usize {
        let mut len = self.out.len();
        for f in &self.stack {
            let held = match f {
                Frame::Literal { bytes, .. } => bytes.len(),
                Frame::Str { text, .. } => text.len(),
                Frame::Value(value) => value_bytes(value),
                Frame::Array { items, .. } => items.iter().map(value_bytes).sum(),
                Frame::Object {
                    entries,
                    pending_val,
                    ..
                } => entries
                    .iter()
                    .map(|(k, v)| k.len().saturating_add(value_bytes(v)))
                    .sum::<usize>()
                    .saturating_add(pending_val.as_ref().map_or(0, value_bytes)),
            };
            len = len.saturating_add(held);
        }
        len
    }

    fn flush_pending(&mut self, budget: &mut TurnBudget, metrics: &mut HistoryMetrics) -> Emit {
        if self.pending_pos >= self.pending_len {
            return Emit::Done;
        }
        if self.soft_room() == Some(0) {
            return Emit::SoftLimit;
        }
        let rem = self.pending_len.saturating_sub(self.pending_pos);
        let want = self.soft_room().map_or(rem, |room| rem.min(room));
        let take = budget.max_encode(want);
        if take == 0 {
            return Emit::Pending;
        }
        self.write_pending_chunk(take, budget, metrics)
    }

    fn write_pending_chunk(
        &mut self,
        take: usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        let end = self.pending_pos.saturating_add(take);
        let Some(slice) = self.pending.get(self.pending_pos..end) else {
            return Emit::Overflow;
        };
        self.out.extend_from_slice(slice);
        #[cfg(test)]
        observe::record_encode(slice.len());
        budget.charge_encode(take);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(take);
        self.pending_pos = end;
        if self.out.len() > self.max_len {
            self.overflowed = true;
            return Emit::Overflow;
        }
        if self.pending_pos >= self.pending_len {
            Emit::Done
        } else if self.soft_room() == Some(0) {
            Emit::SoftLimit
        } else {
            Emit::Pending
        }
    }

    fn emit_short(
        &mut self,
        bytes: &[u8],
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        if self.soft_room().is_some_and(|room| room < bytes.len()) {
            return Emit::SoftLimit;
        }
        let take = budget.max_encode(bytes.len());
        if take == 0 {
            return Emit::Pending;
        }
        let Some(head) = bytes.get(..take) else {
            return Emit::Overflow;
        };
        self.out.extend_from_slice(head);
        #[cfg(test)]
        observe::record_encode(head.len());
        budget.charge_encode(take);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(take);
        if self.out.len() > self.max_len {
            self.overflowed = true;
            return Emit::Overflow;
        }
        if take < bytes.len() {
            let Some(tail) = bytes.get(take..) else {
                return Emit::Overflow;
            };
            let Some(dst) = self.pending.get_mut(..tail.len()) else {
                return Emit::Overflow;
            };
            dst.copy_from_slice(tail);
            self.pending_pos = 0;
            self.pending_len = tail.len();
            return Emit::Pending;
        }
        Emit::Done
    }

    fn step_literal(
        &mut self,
        bytes: &[u8],
        pos: &mut usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        let rem = bytes.len().saturating_sub(*pos);
        if self.soft_room() == Some(0) {
            return Emit::SoftLimit;
        }
        let allowed = self
            .max_len
            .saturating_add(1)
            .saturating_sub(self.out.len())
            .min(self.soft_room().unwrap_or(usize::MAX));
        let take = budget.max_encode(rem.min(allowed));
        if take == 0 {
            return Emit::Pending;
        }
        let end = pos.saturating_add(take);
        let Some(slice) = bytes.get(*pos..end) else {
            return Emit::Overflow;
        };
        self.out.extend_from_slice(slice);
        #[cfg(test)]
        observe::record_encode(slice.len());
        budget.charge_encode(take);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(take);
        *pos = end;
        if self.out.len() > self.max_len {
            self.overflowed = true;
            return Emit::Overflow;
        }
        if *pos >= bytes.len() {
            Emit::Done
        } else if self.soft_room() == Some(0) {
            Emit::SoftLimit
        } else {
            Emit::Pending
        }
    }

    fn step_str_run(
        &mut self,
        text: &str,
        pos: &mut usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        if self.soft_room() == Some(0) {
            return Emit::SoftLimit;
        }
        let bytes = text.as_bytes();
        let start = *pos;
        let allowed = self
            .max_len
            .saturating_add(1)
            .saturating_sub(self.out.len())
            .min(self.soft_room().unwrap_or(usize::MAX));
        let cap = budget.max_encode(bytes.len().saturating_sub(start).min(allowed));
        if cap == 0 {
            return Emit::Pending;
        }
        let run = plain_json_run(text, start, cap);
        if run > 0 {
            let end = start.saturating_add(run);
            let Some(slice) = bytes.get(start..end) else {
                return Emit::Overflow;
            };
            self.out.extend_from_slice(slice);
            #[cfg(test)]
            observe::record_encode(slice.len());
            budget.charge_encode(run);
            metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(run);
            *pos = end;
            if self.out.len() > self.max_len {
                self.overflowed = true;
                return Emit::Overflow;
            }
            return Emit::Done;
        }
        let Some(ch) = text.get(start..).and_then(|s| s.chars().next()) else {
            return Emit::Overflow;
        };
        let mut buf = [0_u8; 6];
        let encoded = encode_json_char(ch, &mut buf);
        if self.soft_room().is_some_and(|room| room < encoded.len()) {
            return Emit::SoftLimit;
        }
        *pos = start.saturating_add(ch.len_utf8());
        self.emit_short(encoded, budget, metrics)
    }

    fn step_str_frame(
        &mut self,
        text: &str,
        (pos, phase): (&mut usize, &mut StrPhase),
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        if *phase == StrPhase::Open {
            match self.emit_short(b"\"", budget, metrics) {
                Emit::Done => *phase = StrPhase::Body,
                other @ (Emit::Pending | Emit::SoftLimit | Emit::Overflow) => return other,
            }
        }
        if *phase == StrPhase::Body {
            match self.drain_str_body(text, pos, budget, metrics) {
                Emit::Done => *phase = StrPhase::Close,
                other @ (Emit::Pending | Emit::SoftLimit | Emit::Overflow) => return other,
            }
        }
        self.emit_short(b"\"", budget, metrics)
    }

    fn drain_str_body(
        &mut self,
        text: &str,
        pos: &mut usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        while *pos < text.len() {
            match self.step_str_run(text, pos, budget, metrics) {
                Emit::Done => {}
                other @ (Emit::Pending | Emit::SoftLimit | Emit::Overflow) => return other,
            }
        }
        Emit::Done
    }

    fn push_value_frame(&mut self, value: Value) {
        let frame = match value {
            Value::Null => Frame::Literal {
                bytes: b"null".to_vec(),
                pos: 0,
            },
            Value::Bool(b) => Frame::Literal {
                bytes: if b {
                    b"true".to_vec()
                } else {
                    b"false".to_vec()
                },
                pos: 0,
            },
            Value::Number(n) => Frame::Literal {
                bytes: n.to_string().into_bytes(),
                pos: 0,
            },
            Value::String(text) => Frame::Str {
                text,
                pos: 0,
                phase: StrPhase::Open,
            },
            Value::Array(items) => Frame::Array {
                items,
                idx: 0,
                started: false,
            },
            Value::Object(map) => Frame::Object {
                entries: map.into_iter().collect(),
                idx: 0,
                started: false,
                pending_val: None,
            },
        };
        self.stack.push(frame);
    }

    fn step_array_frame(
        &mut self,
        (mut items, mut idx, mut started): (Vec<Value>, usize, bool),
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        if !started {
            let res = self.emit_short(b"[", budget, metrics);
            if res != Emit::Done {
                self.stack.push(Frame::Array {
                    items,
                    idx,
                    started,
                });
                return res;
            }
            started = true;
        }
        if idx >= items.len() {
            let res = self.emit_short(b"]", budget, metrics);
            if matches!(res, Emit::Pending | Emit::SoftLimit) {
                self.stack.push(Frame::Array {
                    items,
                    idx,
                    started,
                });
            }
            return res;
        }
        if idx > 0 {
            let res = self.emit_short(b",", budget, metrics);
            if res != Emit::Done {
                self.stack.push(Frame::Array {
                    items,
                    idx,
                    started,
                });
                return res;
            }
        }
        let Some(slot) = items.get_mut(idx) else {
            return Emit::Overflow;
        };
        let next = mem::replace(slot, Value::Null);
        idx = idx.saturating_add(1);
        self.stack.push(Frame::Array {
            items,
            idx,
            started,
        });
        self.push_value_frame(next);
        Emit::Done
    }

    fn push_obj(&mut self, (entries, idx, started): ObjectFields, pending_val: Option<Value>) {
        self.stack.push(Frame::Object {
            entries,
            idx,
            started,
            pending_val,
        });
    }

    fn step_object_frame(
        &mut self,
        (mut entries, mut idx, mut started): ObjectFields,
        pending_val: Option<Value>,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        if let Some(val) = pending_val {
            return self.step_object_colon((entries, idx, started), val, budget, metrics);
        }
        if !started {
            let res = self.emit_short(b"{", budget, metrics);
            if res != Emit::Done {
                self.push_obj((entries, idx, started), None);
                return res;
            }
            started = true;
        }
        if idx >= entries.len() {
            let res = self.emit_short(b"}", budget, metrics);
            if matches!(res, Emit::Pending | Emit::SoftLimit) {
                self.push_obj((entries, idx, started), None);
            }
            return res;
        }
        if idx > 0 {
            let res = self.emit_short(b",", budget, metrics);
            if res != Emit::Done {
                self.push_obj((entries, idx, started), None);
                return res;
            }
        }
        let Some(slot) = entries.get_mut(idx) else {
            return Emit::Overflow;
        };
        let (k, v) = mem::replace(slot, (String::new(), Value::Null));
        idx = idx.saturating_add(1);
        self.push_obj((entries, idx, started), Some(v));
        self.stack.push(Frame::Str {
            text: k,
            pos: 0,
            phase: StrPhase::Open,
        });
        Emit::Done
    }

    fn step_object_colon(
        &mut self,
        (entries, idx, started): ObjectFields,
        val: Value,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        let res = self.emit_short(b":", budget, metrics);
        if res != Emit::Done {
            self.push_obj((entries, idx, started), Some(val));
            return res;
        }
        self.push_obj((entries, idx, started), None);
        self.push_value_frame(val);
        Emit::Done
    }

    fn step_top_frame(
        &mut self,
        frame: Frame,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Emit {
        match frame {
            Frame::Value(v) => {
                self.push_value_frame(v);
                Emit::Done
            }
            Frame::Literal { bytes, mut pos } => {
                let res = self.step_literal(&bytes, &mut pos, budget, metrics);
                if matches!(res, Emit::Pending | Emit::SoftLimit) {
                    self.stack.push(Frame::Literal { bytes, pos });
                }
                res
            }
            Frame::Str {
                text,
                mut pos,
                mut phase,
            } => {
                let res = self.step_str_frame(&text, (&mut pos, &mut phase), budget, metrics);
                if matches!(res, Emit::Pending | Emit::SoftLimit) {
                    self.stack.push(Frame::Str { text, pos, phase });
                }
                res
            }
            Frame::Array {
                items,
                idx,
                started,
            } => self.step_array_frame((items, idx, started), budget, metrics),
            Frame::Object {
                entries,
                idx,
                started,
                pending_val,
            } => self.step_object_frame((entries, idx, started), pending_val, budget, metrics),
        }
    }

    pub(super) fn step(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> WriteStep {
        if self.overflowed {
            return WriteStep::Overflow;
        }
        loop {
            match self.flush_pending(budget, metrics) {
                Emit::Overflow => return WriteStep::Overflow,
                Emit::Pending => return WriteStep::Pending,
                Emit::SoftLimit => return WriteStep::SoftLimit,
                Emit::Done => {}
            }
            let Some(frame) = self.stack.pop() else {
                return WriteStep::Done(mem::take(&mut self.out));
            };
            match self.step_top_frame(frame, budget, metrics) {
                Emit::Overflow => return WriteStep::Overflow,
                Emit::Pending => return WriteStep::Pending,
                Emit::SoftLimit => return WriteStep::SoftLimit,
                Emit::Done => {}
            }
        }
    }
}

fn plain_json_run(text: &str, start: usize, cap: usize) -> usize {
    let bytes = text.as_bytes();
    let max_end = start.saturating_add(cap).min(bytes.len());
    let slice = bytes.get(start..max_end).unwrap_or_default();
    let mut run = slice
        .iter()
        .position(|&b| b < 0x20 || b == b'"' || b == b'\\')
        .unwrap_or(slice.len());
    while run > 0 && !text.is_char_boundary(start.saturating_add(run)) {
        run = run.saturating_sub(1);
    }
    run
}

fn encode_json_char(ch: char, buf: &mut [u8; 6]) -> &[u8] {
    match ch {
        '"' => b"\\\"",
        '\\' => b"\\\\",
        '\x08' => b"\\b",
        '\x0c' => b"\\f",
        '\n' => b"\\n",
        '\r' => b"\\r",
        '\t' => b"\\t",
        c if u32::from(c) < 0x20 => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let code = usize::try_from(u32::from(c)).unwrap_or(0);
            let hi = HEX.get((code >> 4) & 0x0f).copied().unwrap_or(b'0');
            let lo = HEX.get(code & 0x0f).copied().unwrap_or(b'0');
            buf.copy_from_slice(&[b'\\', b'u', b'0', b'0', hi, lo]);
            buf.as_slice()
        }
        c => c.encode_utf8(buf).as_bytes(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn paged_writer_preserves_utf8_and_escapes_across_carry_and_segment_edges() {
        let sample = json!({"text":"🌿中\n\"\\a".repeat(34_000)});
        let expected = serde_json::to_vec(&sample).unwrap();
        let mut writer = JsonWriter::new_value(sample, expected.len());
        writer.set_soft_limit(Some(150_001));
        let mut parts = Vec::new();
        let mut carried = 0_usize;
        for cap in [1, 2, 65_534, TURN_ENCODE_CAP].into_iter().cycle().take(40) {
            let mut budget = TurnBudget::with_caps(0, 0, cap);
            let mut metrics = HistoryMetrics::default();
            observe::reset();
            let step = writer.step_paged(&mut parts, &mut budget, &mut metrics);
            let spent = cap.checked_sub(budget.encode_rem()).unwrap();
            assert_eq!(spent, metrics.page_encode_bytes);
            assert_eq!(observe::seat_bytes("_unscoped").encode, spent);
            match step {
                WriteStep::Pending => {}
                WriteStep::SoftLimit => {
                    carried = carried.saturating_add(1);
                    writer.set_soft_limit(None);
                }
                WriteStep::Done(last) => {
                    parts.push(last);
                    assert_eq!(carried, 1);
                    assert!(
                        parts
                            .iter()
                            .all(|p| p.len() <= TURN_ENCODE_CAP / 4 && str::from_utf8(p).is_ok())
                    );
                    assert_eq!(parts.concat(), expected);
                    return;
                }
                WriteStep::Overflow => panic!("exact wire size must fit"),
            }
        }
        panic!("writer did not drain");
    }

    fn encode_with_cap(sample: &Value, max_len: usize, cap: usize) -> (String, usize) {
        let mut writer = JsonWriter::new_value(sample.clone(), max_len);
        let mut metrics = HistoryMetrics::default();
        for _ in 0..4_096 {
            let mut budget = TurnBudget::with_caps(0, 0, cap);
            let before = metrics.page_encode_bytes;
            match writer.step(&mut budget, &mut metrics) {
                WriteStep::Pending => {
                    let spent = metrics.page_encode_bytes.saturating_sub(before);
                    assert!(spent <= cap);
                    assert_eq!(budget.encode_rem(), cap.saturating_sub(spent));
                }
                WriteStep::Done(bytes) => {
                    let spent = metrics.page_encode_bytes.saturating_sub(before);
                    assert!(spent <= cap);
                    return (String::from_utf8(bytes).unwrap(), metrics.page_encode_bytes);
                }
                WriteStep::Overflow | WriteStep::SoftLimit => {
                    panic!("unexpected overflow at cap {cap}")
                }
            }
        }
        panic!("writer did not finish at cap {cap}");
    }

    #[test]
    fn resumable_json_writer_matches_serde_json_across_tiny_and_large_budgets() {
        let mut ctrl = String::new();
        for b in 0_u8..=0x25 {
            ctrl.push(char::from(b));
        }
        let sample = json!({
            "z": [null, true, false, 0, 42, -7, 1.5],
            "a": format!("quote\"slash\\tabs\t\t\t{ctrl}utf8-é中🚀"),
            "nested": { "k\"1": "\n\r\x08\x0c\x00\x1f", "arr": ["", "x"] }
        });
        let oracle = serde_json::to_string(&sample).unwrap();
        for cap in [1_usize, 2, 3, 5, 7, 17, 262_144] {
            let (got, total) = encode_with_cap(&sample, oracle.len(), cap);
            assert_eq!(got, oracle, "mismatch at cap {cap}");
            assert_eq!(total, oracle.len());
        }
    }

    #[test]
    fn resumable_json_writer_charges_and_stops_on_overflow() {
        let val = json!({ "text": "\t".repeat(100) });
        let mut writer = JsonWriter::new_value(val, 64);
        let mut metrics = HistoryMetrics::default();
        let mut overflowed = false;
        for _ in 0..16 {
            let mut budget = TurnBudget::with_caps(0, 0, 19);
            let before = metrics.page_encode_bytes;
            match writer.step(&mut budget, &mut metrics) {
                WriteStep::Pending => {
                    assert!(metrics.page_encode_bytes.saturating_sub(before) <= 19);
                }
                WriteStep::Overflow => {
                    assert!(metrics.page_encode_bytes.saturating_sub(before) <= 19);
                    overflowed = true;
                    break;
                }
                WriteStep::Done(_) | WriteStep::SoftLimit => panic!("expected overflow"),
            }
        }
        assert!(overflowed);
        assert!(metrics.page_encode_bytes > 64);
    }
}
