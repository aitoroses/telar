#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{SettleMode, TurnBudget};
use super::conversation_history_compact::{CompactHistoryItem, CompactItemId};
use super::conversation_history_index::{HistoryMetrics, u64_decimal_len};
use core::mem;

use std::io::{self, Write};
use std::sync::Arc;

use super::conversation_wire_frame::{
    WireFrame, json_byte_escaped_len, json_escaped_body_len, push_json_escaped_str,
};
const INLINE_TEXT_THRESHOLD: usize = 512;
const INLINE_ANCHOR_THRESHOLD: usize = 64;

#[derive(Debug, Clone)]
pub(super) enum ItemEncodeStep {
    Pending,
    SoftLimit,
    Done(WireFrame),
    Overflow,
}

#[derive(Debug, Clone)]
pub(super) struct ItemFrameEncoder {
    item: CompactHistoryItem,
    text: String,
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
            raw_len,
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
        self.text.len()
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

fn append_written(frame: &mut WireFrame, bytes: Vec<u8>, written: &mut usize) {
    #[cfg(test)]
    observe::record_encode(bytes.len());
    *written = written.saturating_add(bytes.len());
    frame.push_raw(bytes);
}
