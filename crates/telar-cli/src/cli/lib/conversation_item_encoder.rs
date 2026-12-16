#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{SettleMode, TurnBudget};
use super::conversation_history_compact::{CompactHistoryItem, CompactItemId};
use super::conversation_history_index::{HistoryMetrics, u64_decimal_len};
use core::mem;

use std::io::{self, Write};
use std::sync::Arc;

use super::conversation_source_view::{EMPTY_SOURCE_POS, JsonTokenCursor, SourceErr, SourceView};
use super::conversation_wire_frame::{
    WireFrame, json_byte_escaped_len, json_escaped_body_len, push_json_escaped_str,
};
use telar_powers::files::FileStamp;

const INLINE_TEXT_THRESHOLD: usize = 512;
const INLINE_ANCHOR_THRESHOLD: usize = 64;
const RANGE_SEGMENT_BYTES: usize = 16_384;

#[derive(Debug, Clone)]
pub(super) enum ItemEncodeStep {
    Pending,
    SoftLimit,
    Done(WireFrame),
    Overflow,
    StampChanged(FileStamp),
}

#[derive(Debug, Clone)]
struct RangeBodyState {
    raw_start: u32,
    raw_len: u32,
    cursor: Option<JsonTokenCursor>,
    done: bool,
    segments: WireFrame,
    emitted_len: usize,
    pending_bytes: [u8; 6],
    pending_len: usize,
}

#[derive(Debug, Clone)]
pub(super) struct ItemFrameEncoder {
    item: CompactHistoryItem,
    text: String,
    range: Option<RangeBodyState>,
    raw_len: usize,
    anchor_len: usize,
    text_len: usize,
    scan_pos: usize,
    max_len: usize,
    soft_limit: Option<usize>,
}

const ID_OPEN: &[u8] = b"{\"id\":\"";
const ORDER: &[u8] = b"\",\"order\":";
const REV: &[u8] = b",\"revision\":";
const ROLE: &[u8] = b",\"role\":\"";
const TEXT: &[u8] = b"\",\"text\":\"";
const END: &[u8] = b"\"}";

fn item_fixed_len(item: &CompactHistoryItem) -> usize {
    let extra = item
        .id
        .expanded_len()
        .saturating_sub(item.id.anchor_arc().len());
    [
        ID_OPEN.len(),
        extra,
        ORDER.len(),
        u64_decimal_len(item.order),
        REV.len(),
        u64_decimal_len(item.revision),
        ROLE.len(),
        item.role.as_str().len(),
        TEXT.len(),
        END.len(),
    ]
    .into_iter()
    .fold(0, usize::saturating_add)
}

impl ItemFrameEncoder {
    pub(super) fn new(
        item: &CompactHistoryItem,
        text: String,
        max_len: usize,
        soft_limit: Option<usize>,
    ) -> Self {
        let anchor = item.id.anchor_arc();
        let mut raw_len = item_fixed_len(item);
        if anchor.len() <= INLINE_ANCHOR_THRESHOLD {
            raw_len = raw_len.saturating_add(json_escaped_body_len(anchor));
        }
        if text.len() <= INLINE_TEXT_THRESHOLD {
            raw_len = raw_len.saturating_add(json_escaped_body_len(&text));
        }
        Self {
            item: item.without_text(),
            text,
            range: None,
            raw_len,
            anchor_len: 0,
            text_len: 0,
            scan_pos: 0,
            max_len,
            soft_limit,
        }
    }

    pub(super) fn new_from_range(
        item: &CompactHistoryItem,
        (raw_start, raw_len): (u32, u32),
        max_len: usize,
        soft_limit: Option<usize>,
    ) -> Self {
        let anchor = item.id.anchor_arc();
        let mut base_len = item_fixed_len(item);
        if anchor.len() <= INLINE_ANCHOR_THRESHOLD {
            base_len = base_len.saturating_add(json_escaped_body_len(anchor));
        }
        Self {
            item: item.without_text(),
            text: String::new(),
            range: Some(RangeBodyState {
                raw_start,
                raw_len,
                cursor: None,
                done: false,
                segments: WireFrame::default(),
                emitted_len: 0,
                pending_bytes: [0; 6],
                pending_len: 0,
            }),
            raw_len: base_len,
            anchor_len: 0,
            text_len: 0,
            scan_pos: 0,
            max_len,
            soft_limit,
        }
    }

    pub(super) const fn set_soft_limit(&mut self, limit: Option<usize>) {
        self.soft_limit = limit;
    }

    #[cfg(test)]
    pub(super) const fn payload_bytes(&self) -> usize {
        if let Some(r) = &self.range {
            r.emitted_len
        } else {
            self.text.len()
        }
    }

    fn limit(&self, len: usize) -> Option<ItemEncodeStep> {
        if len > self.max_len {
            return Some(ItemEncodeStep::Overflow);
        }
        self.soft_limit
            .is_some_and(|lim| len > lim)
            .then_some(ItemEncodeStep::SoftLimit)
    }

    fn external_len(&self) -> usize {
        let a = self.item.id.anchor_arc().len();
        let t = self.text.len();
        (if a > INLINE_ANCHOR_THRESHOLD { a } else { 0 })
            .saturating_add(if t > INLINE_TEXT_THRESHOLD { t } else { 0 })
    }
    fn advance_external(
        &mut self,
        len: usize,
        base: usize,
        cap: usize,
    ) -> (usize, Option<ItemEncodeStep>) {
        let anchor = self.item.id.anchor_arc();
        let outside_anchor = if anchor.len() > INLINE_ANCHOR_THRESHOLD {
            anchor.as_bytes()
        } else {
            &[]
        };
        let outside_text = if self.text.len() > INLINE_TEXT_THRESHOLD {
            self.text.as_bytes()
        } else {
            &[]
        };
        let mut added = 0_usize;
        let mut result = None;
        while self.scan_pos < len {
            let (src, dst) = if let Some(b) = outside_anchor.get(self.scan_pos) {
                (*b, &mut self.anchor_len)
            } else if let Some(b) =
                outside_text.get(self.scan_pos.saturating_sub(outside_anchor.len()))
            {
                (*b, &mut self.text_len)
            } else {
                result = Some(ItemEncodeStep::Overflow);
                break;
            };
            let n = json_byte_escaped_len(src);
            if added.saturating_add(n) > cap {
                result = Some(ItemEncodeStep::Pending);
                break;
            }
            *dst = dst.saturating_add(n);
            self.scan_pos = self.scan_pos.saturating_add(1);
            added = added.saturating_add(n);
            if base.saturating_add(added)
                > self.soft_limit.unwrap_or(self.max_len).min(self.max_len)
            {
                result = self.limit(base.saturating_add(added));
                break;
            }
        }
        (added, result)
    }

    fn scan_external(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<ItemEncodeStep> {
        let len = self.external_len();
        let base = self
            .raw_len
            .saturating_add(self.anchor_len)
            .saturating_add(self.text_len);
        if let Some(result) = self.limit(base.saturating_add(len.saturating_sub(self.scan_pos))) {
            return Some(result);
        }
        if self.scan_pos == len {
            return None;
        }
        let cap = budget.encode_rem();
        if cap == 0 {
            return Some(ItemEncodeStep::Pending);
        }
        let reservation = budget.reserve_encode(cap)?;
        let (added, result) = self.advance_external(len, base, cap);
        budget.settle_encode(reservation, added, SettleMode::Exact);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(added);
        #[cfg(test)]
        observe::record_encode(added);
        result
    }

    pub(super) fn step_from_source(&mut self, view: &mut SourceView<'_>) -> ItemEncodeStep {
        if self.range.is_none() {
            return self.step(view.budget, view.metrics);
        }
        if let Some(early) = self.scan_external(view.budget, view.metrics) {
            return early;
        }
        if let Some(early) = self.stream_range_body(view) {
            return early;
        }
        let Some(res) = view.budget.reserve_encode(self.raw_len) else {
            return ItemEncodeStep::Pending;
        };
        let mut frame = WireFrame::default();
        let mut written = 0;
        let ok = self.emit_range(&mut frame, &mut written).is_ok();
        view.budget.settle_encode(res, written, SettleMode::Exact);
        view.metrics.page_encode_bytes = view.metrics.page_encode_bytes.saturating_add(written);
        if ok && written == self.raw_len {
            ItemEncodeStep::Done(frame)
        } else {
            ItemEncodeStep::Overflow
        }
    }

    fn stream_range_body(&mut self, view: &mut SourceView<'_>) -> Option<ItemEncodeStep> {
        let hard = self.soft_limit.unwrap_or(self.max_len).min(self.max_len);
        let base = self.raw_len.saturating_add(self.anchor_len);
        loop {
            let emitted = self.range.as_ref()?.emitted_len;
            if let Some(stop) = self.limit(base.saturating_add(emitted)) {
                return Some(stop);
            }
            if self.range.as_ref()?.done {
                return None;
            }
            let cap = view.budget.encode_rem().min(RANGE_SEGMENT_BYTES);
            if cap == 0 {
                return Some(ItemEncodeStep::Pending);
            }
            let room = hard.saturating_sub(base.saturating_add(emitted));
            let res = view.budget.reserve_encode(cap)?;
            let mut seg = Vec::new();
            let step = self.fill_range_segment(view, &mut seg, cap, room);
            let produced = seg.len();
            if produced > 0
                && let Some(r) = self.range.as_mut()
            {
                #[cfg(test)]
                observe::record_encode(produced);
                r.emitted_len = r.emitted_len.saturating_add(produced);
                r.segments.push_raw(seg);
            }
            view.budget.settle_encode(res, produced, SettleMode::Exact);
            view.metrics.page_encode_bytes =
                view.metrics.page_encode_bytes.saturating_add(produced);
            if let Some(out) = step {
                return Some(out);
            }
        }
    }

    fn fill_range_segment(
        &mut self,
        view: &mut SourceView<'_>,
        seg: &mut Vec<u8>,
        cap: usize,
        room: usize,
    ) -> Option<ItemEncodeStep> {
        if let Some(early) = self.prepare_range_cursor(view, seg, cap, room) {
            return Some(early);
        }
        let max_add = cap.min(room);
        while seg.len() < max_add {
            let rem = max_add.saturating_sub(seg.len());
            let fast = self.copy_plain_range(view, seg, rem);
            match fast {
                Ok(true) => continue,
                Ok(false) => {}
                Err(step) => return Some(step),
            }
            if let Some(step) = self.copy_one_range_byte(view, seg, cap, room) {
                return Some(step);
            }
            if self.range.as_ref().is_none_or(|r| r.done) {
                return None;
            }
        }
        if seg.len() == room
            && !self.range.as_ref().is_none_or(|r| r.done)
            && let Some(step) = self.copy_one_range_byte(view, seg, cap, room)
        {
            return Some(step);
        }
        None
    }

    fn prepare_range_cursor(
        &mut self,
        view: &mut SourceView<'_>,
        seg: &mut Vec<u8>,
        cap: usize,
        room: usize,
    ) -> Option<ItemEncodeStep> {
        let r = self.range.as_mut()?;
        if r.raw_start == EMPTY_SOURCE_POS {
            r.done = true;
            return None;
        }
        if r.raw_len < 2 {
            return Some(ItemEncodeStep::Overflow);
        }
        if r.cursor.is_none() {
            match JsonTokenCursor::open(view, r.raw_start) {
                Ok(c) => r.cursor = Some(c),
                Err(SourceErr::Budget) => return Some(ItemEncodeStep::Pending),
                Err(SourceErr::StampChanged(s)) => return Some(ItemEncodeStep::StampChanged(s)),
                Err(SourceErr::Invalid) => return Some(ItemEncodeStep::Overflow),
            }
        }
        if r.pending_len == 0 {
            return None;
        }
        if r.pending_len > room {
            let total = self
                .raw_len
                .saturating_add(self.anchor_len)
                .saturating_add(r.emitted_len)
                .saturating_add(r.pending_len);
            return self.limit(total);
        }
        if r.pending_len > cap {
            return Some(ItemEncodeStep::Pending);
        }
        if let Some(slice) = r.pending_bytes.get(..r.pending_len) {
            seg.extend_from_slice(slice);
        }
        r.pending_len = 0;
        None
    }

    fn copy_plain_range(
        &mut self,
        view: &mut SourceView<'_>,
        seg: &mut Vec<u8>,
        rem: usize,
    ) -> Result<bool, ItemEncodeStep> {
        if self.range.as_ref().is_some_and(|r| r.raw_len <= 256) {
            return Ok(false);
        }
        let Some(cur) = self.range.as_mut().and_then(|r| r.cursor.as_mut()) else {
            return Err(ItemEncodeStep::Overflow);
        };
        let plain = match cur.read_plain_ascii(view, rem) {
            Ok(s) => s,
            Err(SourceErr::Budget) => return Err(ItemEncodeStep::Pending),
            Err(SourceErr::StampChanged(s)) => return Err(ItemEncodeStep::StampChanged(s)),
            Err(SourceErr::Invalid) => return Err(ItemEncodeStep::Overflow),
        };
        if plain.is_empty() {
            return Ok(false);
        }
        seg.extend_from_slice(plain);
        Ok(true)
    }

    fn copy_one_range_byte(
        &mut self,
        view: &mut SourceView<'_>,
        seg: &mut Vec<u8>,
        cap: usize,
        room: usize,
    ) -> Option<ItemEncodeStep> {
        let r = self.range.as_mut()?;
        let cur = r.cursor.as_mut()?;
        match cur.next_byte(view) {
            Ok(None) => {
                r.done = true;
                None
            }
            Ok(Some(b)) => {
                let (buf, n) = encode_json_byte(b);
                if seg.len().saturating_add(n) > room {
                    r.pending_bytes = buf;
                    r.pending_len = n;
                    let total = self
                        .raw_len
                        .saturating_add(self.anchor_len)
                        .saturating_add(r.emitted_len)
                        .saturating_add(seg.len())
                        .saturating_add(n);
                    return self.limit(total);
                }
                if seg.len().saturating_add(n) > cap {
                    r.pending_bytes = buf;
                    r.pending_len = n;
                    return Some(ItemEncodeStep::Pending);
                }
                if let Some(slice) = buf.get(..n) {
                    seg.extend_from_slice(slice);
                }
                None
            }
            Err(SourceErr::Budget) => Some(ItemEncodeStep::Pending),
            Err(SourceErr::StampChanged(s)) => Some(ItemEncodeStep::StampChanged(s)),
            Err(SourceErr::Invalid) => Some(ItemEncodeStep::Overflow),
        }
    }

    fn emit_range(&mut self, frame: &mut WireFrame, written: &mut usize) -> io::Result<()> {
        let anchor = self.item.id.anchor_arc();
        let mut buf = Vec::with_capacity(if self.anchor_len == 0 {
            self.raw_len
        } else {
            32
        });
        buf.extend_from_slice(ID_OPEN);
        if let CompactItemId::Pooled { role, prefix, .. } = &self.item.id {
            buf.extend_from_slice(role.as_str().as_bytes());
            buf.push(b':');
            if !prefix.as_str().is_empty() {
                buf.extend_from_slice(prefix.as_str().as_bytes());
                buf.push(b':');
            }
        }
        if self.anchor_len == 0 {
            push_json_escaped_str(&mut buf, anchor);
        } else {
            append_written(frame, buf, written);
            frame.push_json_arc(Arc::clone(anchor), self.anchor_len);
            buf = Vec::with_capacity(self.raw_len.saturating_sub(*written));
        }
        if let CompactItemId::Pooled { slot, .. } = &self.item.id {
            write!(buf, ":{slot}")?;
        }
        buf.extend_from_slice(ORDER);
        write!(buf, "{}", self.item.order)?;
        buf.extend_from_slice(REV);
        write!(buf, "{}", self.item.revision)?;
        buf.extend_from_slice(ROLE);
        buf.extend_from_slice(self.item.role.as_str().as_bytes());
        buf.extend_from_slice(TEXT);
        append_written(frame, buf, written);
        if let Some(r) = self.range.as_mut() {
            frame.append_frame(mem::take(&mut r.segments));
        }
        append_written(frame, END.to_vec(), written);
        Ok(())
    }

    pub(super) fn step(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> ItemEncodeStep {
        if let Some(early) = self.scan_external(budget, metrics) {
            return early;
        }
        let Some(res) = budget.reserve_encode(self.raw_len) else {
            return ItemEncodeStep::Pending;
        };
        let mut frame = WireFrame::default();
        let mut written = 0;
        let ok = self.emit(&mut frame, &mut written).is_ok();
        budget.settle_encode(res, written, SettleMode::Exact);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(written);
        if ok && written == self.raw_len {
            ItemEncodeStep::Done(frame)
        } else {
            ItemEncodeStep::Overflow
        }
    }

    fn emit(&mut self, frame: &mut WireFrame, written: &mut usize) -> io::Result<()> {
        let anchor = self.item.id.anchor_arc();
        let mut buf = Vec::with_capacity(if self.anchor_len == 0 {
            self.raw_len
        } else {
            32
        });
        buf.extend_from_slice(ID_OPEN);
        if let CompactItemId::Pooled { role, prefix, .. } = &self.item.id {
            buf.extend_from_slice(role.as_str().as_bytes());
            buf.push(b':');
            if !prefix.as_str().is_empty() {
                buf.extend_from_slice(prefix.as_str().as_bytes());
                buf.push(b':');
            }
        }
        if self.anchor_len == 0 {
            push_json_escaped_str(&mut buf, anchor);
        } else {
            append_written(frame, buf, written);
            frame.push_json_arc(Arc::clone(anchor), self.anchor_len);
            buf = Vec::with_capacity(self.raw_len.saturating_sub(*written));
        }
        if let CompactItemId::Pooled { slot, .. } = &self.item.id {
            write!(buf, ":{slot}")?;
        }
        buf.extend_from_slice(ORDER);
        write!(buf, "{}", self.item.order)?;
        buf.extend_from_slice(REV);
        write!(buf, "{}", self.item.revision)?;
        buf.extend_from_slice(ROLE);
        buf.extend_from_slice(self.item.role.as_str().as_bytes());
        buf.extend_from_slice(TEXT);
        if self.text_len == 0 {
            push_json_escaped_str(&mut buf, &self.text);
        } else {
            append_written(frame, buf, written);
            frame.push_json_str(mem::take(&mut self.text), self.text_len);
            buf = Vec::with_capacity(END.len());
        }
        buf.extend_from_slice(END);
        append_written(frame, buf, written);
        Ok(())
    }
}

fn encode_json_byte(b: u8) -> ([u8; 6], usize) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let slice: &[u8] = match b {
        b'"' => b"\\\"",
        b'\\' => b"\\\\",
        0x08 => b"\\b",
        0x0C => b"\\f",
        b'\n' => b"\\n",
        b'\r' => b"\\r",
        b'\t' => b"\\t",
        0x00..=0x1F => {
            let hi = HEX.get(usize::from(b >> 4)).copied().unwrap_or(b'0');
            let lo = HEX.get(usize::from(b & 0x0F)).copied().unwrap_or(b'0');
            return ([b'\\', b'u', b'0', b'0', hi, lo], 6);
        }
        other => return ([other, 0, 0, 0, 0, 0], 1),
    };
    let mut out = [0_u8; 6];
    if let Some(dst) = out.get_mut(..slice.len()) {
        dst.copy_from_slice(slice);
    }
    (out, slice.len())
}

fn append_written(frame: &mut WireFrame, bytes: Vec<u8>, written: &mut usize) {
    #[cfg(test)]
    observe::record_encode(bytes.len());
    *written = written.saturating_add(bytes.len());
    frame.push_raw(bytes);
}
