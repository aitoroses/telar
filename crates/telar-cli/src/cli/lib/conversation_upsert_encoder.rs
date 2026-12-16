type EnvelopeMaps = (Map<String, Value>, Map<String, Value>);

use super::attach_transcript::Transcript;
use super::conversation_auth::Binding;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{SettleMode, TurnBudget};
use super::conversation_history_compact::{CompactHistoryItem, StringInterner};
use super::conversation_history_index::HistoryMetrics;
use super::conversation_item_encoder::{ItemEncodeStep, ItemFrameEncoder};
use super::conversation_json_writer::{JsonWriter, WriteStep};
use super::conversation_source_view::{SourceCache, SourceView};
use super::conversation_wire_frame::WireFrame;
use core::{fmt, mem};
use serde_json::{Map, Value};
use std::sync::Arc;
use telar_powers::files::FileStamp;

pub(super) struct RangeUpsertItem {
    pub(super) meta: CompactHistoryItem,
    pub(super) raw_start: u32,
    pub(super) raw_len: u32,
    pub(super) at: Arc<Transcript>,
    pub(super) stamp: FileStamp,
}

enum UpsertInner {
    Json(Value),
    Range(Box<RangeUpsertItem>),
}

pub struct UpsertItem(UpsertInner);

impl fmt::Debug for UpsertItem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            UpsertInner::Json(v) => f.debug_tuple("UpsertItem::Json").field(v).finish(),
            UpsertInner::Range(r) => f
                .debug_struct("UpsertItem::Range")
                .field("order", &r.meta.order)
                .field("revision", &r.meta.revision)
                .field("raw_start", &r.raw_start)
                .field("raw_len", &r.raw_len)
                .finish(),
        }
    }
}

impl UpsertItem {
    pub(super) fn from_range(range: RangeUpsertItem) -> Self {
        Self(UpsertInner::Range(Box::new(range)))
    }
}

impl From<Value> for UpsertItem {
    fn from(value: Value) -> Self {
        Self(UpsertInner::Json(value))
    }
}

#[cfg(test)]
impl UpsertItem {
    pub(super) fn to_value_for_test(&self) -> Value {
        match &self.0 {
            UpsertInner::Json(v) => v.clone(),
            UpsertInner::Range(r) => Self::range_value(r),
        }
    }
    fn range_value(r: &RangeUpsertItem) -> Value {
        let mut enc = ItemFrameEncoder::new_from_range(
            &r.meta,
            (r.raw_start, r.raw_len),
            super::conversation_history_index::PAGE_BYTES,
            None,
        );
        let mut cache = SourceCache::new(1);
        let mut metrics = HistoryMetrics::default();
        for _ in 0..512 {
            let mut tb = TurnBudget::fresh();
            let mut view = SourceView::file(&r.at, r.stamp, &mut cache, &mut tb, &mut metrics);
            match enc.step_from_source(&mut view) {
                ItemEncodeStep::Pending => {}
                ItemEncodeStep::Done(frame) => {
                    let s = frame.to_string_for_test();
                    return serde_json::from_str(&s).expect("valid encoded upsert item");
                }
                other @ (ItemEncodeStep::Overflow
                | ItemEncodeStep::SoftLimit
                | ItemEncodeStep::StampChanged(_)) => {
                    panic!("range upsert encode failed in test: {other:?}")
                }
            }
        }
        panic!("range upsert encode did not finish")
    }
}

pub(super) enum UpsertEncodeStep {
    Pending,
    Ready(WireFrame),
    Overflow,
    StampChanged(FileStamp),
}

const ITEM_KEY: &[u8] = b",\"item\":";

struct RangeReadCtx {
    at: Arc<Transcript>,
    stamp: FileStamp,
    cache: SourceCache,
}

pub(super) struct UpsertEncoder {
    writer: JsonWriter,
    max_len: usize,
    head: Option<Vec<u8>>,
    tail_writer: Option<JsonWriter>,
    tail: Option<Vec<u8>>,
    item: Option<ItemFrameEncoder>,
    range_ctx: Option<RangeReadCtx>,
}

fn envelope_maps(binding: &Binding, cursor: Value) -> EnvelopeMaps {
    let full = Map::from_iter([
        ("format".to_owned(), Value::from("telar.conversation/1")),
        (
            "instance".to_owned(),
            Value::String(binding.instance.clone()),
        ),
        (
            "generation".to_owned(),
            Value::String(binding.generation.clone()),
        ),
        ("cursor".to_owned(), cursor),
    ]);
    let tail = Map::from_iter([
        ("kind".to_owned(), Value::from("upsert")),
        ("surface".to_owned(), Value::String(binding.surface.clone())),
        ("seat".to_owned(), Value::String(binding.seat.clone())),
    ]);
    (full, tail)
}

impl UpsertEncoder {
    pub(super) fn new_item(
        binding: &Binding,
        cursor: Value,
        item: UpsertItem,
        max_len: usize,
    ) -> Self {
        match item.0 {
            UpsertInner::Json(v) => Self::new(binding, cursor, v, max_len),
            UpsertInner::Range(r) => Self::new_range(binding, cursor, *r, max_len),
        }
    }

    pub(super) fn new(binding: &Binding, cursor: Value, mut item: Value, max_len: usize) -> Self {
        let (mut full, tail) = envelope_maps(binding, cursor);
        let native = if item.as_object().is_some_and(|o| o.len() == 5)
            && item.get("text").is_some_and(Value::is_string)
        {
            CompactHistoryItem::take_from_value(&mut item, &mut StringInterner::default())
        } else {
            None
        };
        let (encoder, tail_writer) = if let Some(mut compact) = native {
            let text = mem::take(&mut compact.text);
            (
                Some(ItemFrameEncoder::new(&compact, text, max_len, None)),
                Some(JsonWriter::new_value(Value::Object(tail), max_len)),
            )
        } else {
            full.extend(tail);
            full.insert("item".to_owned(), item);
            (None, None)
        };
        Self {
            writer: JsonWriter::new_value(Value::Object(full), max_len),
            max_len,
            head: None,
            tail_writer,
            tail: None,
            item: encoder,
            range_ctx: None,
        }
    }

    fn new_range(binding: &Binding, cursor: Value, range: RangeUpsertItem, max_len: usize) -> Self {
        let (full, tail) = envelope_maps(binding, cursor);
        let encoder = ItemFrameEncoder::new_from_range(
            &range.meta,
            (range.raw_start, range.raw_len),
            max_len,
            None,
        );
        Self {
            writer: JsonWriter::new_value(Value::Object(full), max_len),
            max_len,
            head: None,
            tail_writer: Some(JsonWriter::new_value(Value::Object(tail), max_len)),
            tail: None,
            item: Some(encoder),
            range_ctx: Some(RangeReadCtx {
                at: range.at,
                stamp: range.stamp,
                cache: SourceCache::new(1),
            }),
        }
    }

    pub(super) fn update_stamp(&mut self, stamp: FileStamp) {
        if let Some(ctx) = self.range_ctx.as_mut() {
            ctx.stamp = stamp;
            ctx.cache.reset_for_stamp(stamp);
        }
    }

    fn envelope(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<UpsertEncodeStep> {
        if self.head.is_none() {
            let mut bytes = match self.writer.step(budget, metrics) {
                WriteStep::Pending => return Some(UpsertEncodeStep::Pending),
                WriteStep::Overflow | WriteStep::SoftLimit => {
                    return Some(UpsertEncodeStep::Overflow);
                }
                WriteStep::Done(bytes) => bytes,
            };
            if self.item.is_none() {
                return Some(UpsertEncodeStep::Ready(WireFrame::from_raw(bytes)));
            }
            if bytes.pop() != Some(b'}') {
                return Some(UpsertEncodeStep::Overflow);
            }
            self.head = Some(bytes);
        }
        if self.tail.is_some() {
            return None;
        }
        let (Some(writer), Some(head), Some(item)) =
            (&mut self.tail_writer, &self.head, &mut self.item)
        else {
            return Some(UpsertEncodeStep::Overflow);
        };
        let tail = match writer.step(budget, metrics) {
            WriteStep::Pending => return Some(UpsertEncodeStep::Pending),
            WriteStep::Overflow | WriteStep::SoftLimit => return Some(UpsertEncodeStep::Overflow),
            WriteStep::Done(bytes) => bytes,
        };
        let overhead = head
            .len()
            .saturating_add(ITEM_KEY.len())
            .saturating_add(tail.len());
        let Some(room) = self.max_len.checked_sub(overhead) else {
            return Some(UpsertEncodeStep::Overflow);
        };
        item.set_soft_limit(Some(room));
        self.tail = Some(tail);
        None
    }

    pub(super) fn step(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> UpsertEncodeStep {
        if let Some(step) = self.envelope(budget, metrics) {
            return step;
        }
        let Some(item) = &mut self.item else {
            return UpsertEncodeStep::Overflow;
        };
        let extra = ITEM_KEY.len().saturating_add(1);
        let Some(res) = budget.reserve_encode(extra) else {
            return UpsertEncodeStep::Pending;
        };
        let step = if let Some(ctx) = self.range_ctx.as_mut() {
            let mut view = SourceView::file(&ctx.at, ctx.stamp, &mut ctx.cache, budget, metrics);
            item.step_from_source(&mut view)
        } else {
            item.step(budget, metrics)
        };
        let ItemEncodeStep::Done(body) = step else {
            budget.settle_encode(res, 0, SettleMode::Exact);
            return match step {
                ItemEncodeStep::Pending => UpsertEncodeStep::Pending,
                ItemEncodeStep::StampChanged(s) => UpsertEncodeStep::StampChanged(s),
                ItemEncodeStep::SoftLimit | ItemEncodeStep::Overflow | ItemEncodeStep::Done(_) => {
                    UpsertEncodeStep::Overflow
                }
            };
        };
        self.range_ctx = None;
        let mut frame = WireFrame::from_raw(self.head.take().unwrap_or_default());
        let key = ITEM_KEY.to_vec();
        let mut end = self.tail.take().unwrap_or_default();
        let Some(first) = end.first_mut() else {
            return UpsertEncodeStep::Overflow;
        };
        *first = b',';
        let produced = key.len().saturating_add(1);
        #[cfg(test)]
        observe::record_encode(produced);
        budget.settle_encode(res, produced, SettleMode::Exact);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(produced);
        frame.push_raw(key);
        frame.append_frame(body);
        frame.push_raw(end);
        UpsertEncodeStep::Ready(frame)
    }
}
