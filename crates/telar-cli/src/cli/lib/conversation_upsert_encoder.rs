use super::conversation_auth::Binding;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{SettleMode, TurnBudget};
use super::conversation_history_compact::{CompactHistoryItem, StringInterner};
use super::conversation_history_index::HistoryMetrics;
use super::conversation_item_encoder::{ItemEncodeStep, ItemFrameEncoder};
use super::conversation_json_writer::{JsonWriter, WriteStep};
use super::conversation_wire_frame::WireFrame;
use core::mem;
use serde_json::{Map, Value};

pub(super) enum UpsertEncodeStep {
    Pending,
    Ready(WireFrame),
    Overflow,
}

const ITEM_KEY: &[u8] = b",\"item\":";

pub(super) struct UpsertEncoder {
    writer: JsonWriter,
    max_len: usize,
    head: Option<Vec<u8>>,
    tail_writer: Option<JsonWriter>,
    tail: Option<Vec<u8>>,
    item: Option<ItemFrameEncoder>,
}

impl UpsertEncoder {
    pub(super) fn new(binding: &Binding, cursor: Value, mut item: Value, max_len: usize) -> Self {
        let mut full = Map::from_iter([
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
        let step = item.step(budget, metrics);
        let ItemEncodeStep::Done(body) = step else {
            budget.settle_encode(res, 0, SettleMode::Exact);
            return if matches!(step, ItemEncodeStep::Pending) {
                UpsertEncodeStep::Pending
            } else {
                UpsertEncodeStep::Overflow
            };
        };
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
