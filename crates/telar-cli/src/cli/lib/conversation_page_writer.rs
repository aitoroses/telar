use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_endpoint::Page;
use super::conversation_history_compact::CompactHistoryItem;
use super::conversation_history_index::{HistoryMetrics, PAGE_BYTES, PageEnd, u64_decimal_len};
use super::conversation_json_writer::{JsonWriter, WriteStep};
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use core::mem;
use core::str;
use core::task::Poll;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;

const SNAP_HEAD_PREFIX: &[u8] = b"{\"complete\":";
const SNAP_HEAD_TRUE: &[u8] = b"{\"complete\":true";
const SNAP_HEAD_FALSE: &[u8] = b"{\"complete\":false";
const SNAP_CURSOR_OPEN: &[u8] = b",\"cursor\":{\"epoch\":";
const SNAP_OFFSET_KEY: &[u8] = b",\"offset\":";
const SNAP_FMT_GEN: &[u8] = b"},\"format\":\"telar.conversation/1\",\"generation\":";
const SNAP_INST_KEY: &[u8] = b",\"instance\":";
const SNAP_ITEMS_OPEN: &[u8] = b",\"items\":[";
const SNAP_KIND_REQ: &[u8] = b"],\"kind\":\"snapshot\",\"requestId\":";
const SNAP_SEAT_KEY: &[u8] = b",\"seat\":";
const SNAP_SURF_KEY: &[u8] = b",\"surface\":";

const SNAP_FIXED_STATIC: usize = SNAP_HEAD_PREFIX.len()
    + SNAP_CURSOR_OPEN.len()
    + SNAP_OFFSET_KEY.len()
    + SNAP_FMT_GEN.len()
    + SNAP_INST_KEY.len()
    + SNAP_ITEMS_OPEN.len()
    + SNAP_KIND_REQ.len()
    + SNAP_SEAT_KEY.len()
    + SNAP_SURF_KEY.len()
    + 1;
const MIN_VAR_LEN: usize = 5;

#[derive(Debug, Clone)]
pub(super) struct SnapshotEnvelope {
    epoch: String,
    mid_cursor: Vec<u8>,
    mid_meta: Vec<u8>,
    suffix: Vec<u8>,
    static_len: usize,
}

impl SnapshotEnvelope {
    pub(super) const fn var_len(offset: u64, end: PageEnd) -> usize {
        let bool_len: usize = match end {
            PageEnd::Complete => 4,
            PageEnd::Partial => 5,
        };
        bool_len.saturating_add(u64_decimal_len(offset))
    }

    #[cfg(test)]
    pub(super) const fn static_len(&self) -> usize {
        self.static_len
    }

    pub(super) const fn frame_len(&self, offset: u64, end: PageEnd, body_len: usize) -> usize {
        self.static_len
            .saturating_add(Self::var_len(offset, end))
            .saturating_add(body_len)
    }

    pub(super) const fn max_body_len(&self, offset: u64, end: PageEnd) -> usize {
        PAGE_BYTES.saturating_sub(self.frame_len(offset, end, 0))
    }

    pub(super) fn cursor(&self, offset: u64) -> Value {
        json!({ "epoch": self.epoch, "offset": offset })
    }

    #[cfg(test)]
    pub(super) const fn retained_bytes(&self) -> usize {
        self.mid_cursor
            .len()
            .saturating_add(self.mid_meta.len())
            .saturating_add(self.suffix.len())
    }
}

#[derive(Debug, Clone)]
pub(super) struct EnvelopeBuilder {
    epoch: String,
    fields: [String; 6],
    encoded: Vec<Vec<u8>>,
    active: Option<JsonWriter>,
    fixed_charged: usize,
    total_len: usize,
}

#[derive(Debug, Clone)]
pub(super) enum EnvelopeStep {
    Pending,
    Ready(SnapshotEnvelope),
    Overflow,
}

impl EnvelopeBuilder {
    pub(super) fn new(binding: &Binding, request: &str, epoch: &str) -> Self {
        Self {
            epoch: epoch.to_owned(),
            fields: [
                epoch.to_owned(),
                binding.generation.clone(),
                binding.instance.clone(),
                request.to_owned(),
                binding.seat.clone(),
                binding.surface.clone(),
            ],
            encoded: Vec::with_capacity(6),
            active: None,
            fixed_charged: 0,
            total_len: SNAP_FIXED_STATIC.saturating_add(MIN_VAR_LEN),
        }
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let enc: usize = self.encoded.iter().map(Vec::len).sum();
        let act = self.active.as_ref().map_or(0, JsonWriter::retained_bytes);
        enc.saturating_add(act)
    }

    const fn charge_fixed(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<usize> {
        let rem = SNAP_FIXED_STATIC.saturating_sub(self.fixed_charged);
        if rem == 0 {
            return Some(0);
        }
        if budget.encode_rem() < rem {
            return None;
        }
        budget.charge_encode(rem);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(rem);
        self.fixed_charged = SNAP_FIXED_STATIC;
        Some(rem)
    }

    fn step_one_field(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        let idx = self.encoded.len();
        let writer = self.active.get_or_insert_with(|| {
            let raw = self.fields.get(idx).cloned().unwrap_or_default();
            let room = PAGE_BYTES.saturating_sub(self.total_len);
            JsonWriter::new_str(raw, room)
        });
        match writer.step(budget, metrics) {
            WriteStep::Pending => Some(false),
            WriteStep::Overflow | WriteStep::SoftLimit => None,
            WriteStep::Done(bytes) => {
                self.total_len = self.total_len.saturating_add(bytes.len());
                self.encoded.push(bytes);
                self.active = None;
                (self.total_len <= PAGE_BYTES).then_some(true)
            }
        }
    }

    pub(super) fn step(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> EnvelopeStep {
        let Some(charged) = self.charge_fixed(budget, metrics) else {
            return EnvelopeStep::Pending;
        };
        #[cfg(test)]
        observe::record_encode(charged);
        let _ = charged;
        while self.encoded.len() < 6 {
            match self.step_one_field(budget, metrics) {
                None => return EnvelopeStep::Overflow,
                Some(false) => return EnvelopeStep::Pending,
                Some(true) => {}
            }
        }
        self.finish()
    }

    fn finish(&mut self) -> EnvelopeStep {
        let mut parts = mem::take(&mut self.encoded).into_iter();
        let (Some(ep), Some(gen_j), Some(inst), Some(req), Some(seat), Some(surf)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return EnvelopeStep::Overflow;
        };
        let mid_cursor = concat_bytes(&[SNAP_CURSOR_OPEN, &ep, SNAP_OFFSET_KEY]);
        let mid_meta = concat_bytes(&[SNAP_FMT_GEN, &gen_j, SNAP_INST_KEY, &inst, SNAP_ITEMS_OPEN]);
        let suffix = concat_bytes(&[
            SNAP_KIND_REQ,
            &req,
            SNAP_SEAT_KEY,
            &seat,
            SNAP_SURF_KEY,
            &surf,
            b"}",
        ]);
        let static_len = SNAP_HEAD_PREFIX
            .len()
            .saturating_add(mid_cursor.len())
            .saturating_add(mid_meta.len())
            .saturating_add(suffix.len());
        EnvelopeStep::Ready(SnapshotEnvelope {
            epoch: mem::take(&mut self.epoch),
            mid_cursor,
            mid_meta,
            suffix,
            static_len,
        })
    }
}

fn concat_bytes(slices: &[&[u8]]) -> Vec<u8> {
    let cap: usize = slices.iter().map(|s| s.len()).sum();
    let mut out = Vec::with_capacity(cap);
    for s in slices {
        out.extend_from_slice(s);
    }
    out
}

#[derive(Debug, Clone)]
pub(super) enum PageBuildStep {
    Pending,
    Ready { page: Page, next_index: usize },
    Impossible,
}

type CarryItem = (usize, Vec<u8>);

enum AcceptItem {
    Added,
    PageReady(PageBuildStep),
    Impossible,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PageParts {
    items: VecDeque<Option<Vec<u8>>>,
    len: usize,
}

impl PageParts {
    fn push(&mut self, item: Vec<u8>) {
        self.push_segmented(Vec::new(), item);
    }

    fn push_segmented(&mut self, segments: Vec<Vec<u8>>, item: Vec<u8>) {
        if !self.items.is_empty() {
            self.items.push_back(None);
        }
        self.len = self
            .len
            .saturating_add(segments.iter().map(Vec::len).sum::<usize>());

        self.len = self
            .len
            .saturating_add(usize::from(!self.items.is_empty()))
            .saturating_add(item.len());
        self.items.extend(segments.into_iter().map(Some));
        if !item.is_empty() {
            self.items.push_back(Some(item));
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct FrameSink {
    parts: PageParts,
    offset: u64,
    end: PageEnd,
    digits: String,
    phase: FramePart,
    pos: usize,
    line: String,
}

#[derive(Debug, Clone, Copy)]
enum FramePart {
    Head,
    Cursor,
    Offset,
    Meta,
    Item,
    Suffix,
    Done,
}

impl FrameSink {
    fn append(&self, line: &mut String, text: &str, extra: usize) {
        #[cfg(test)]
        let before = line.len();
        let mut append = || line.push_str(text);
        #[cfg(test)]
        {
            let retained = extra.saturating_add(self.retained_bytes());
            live_ledger::set_page_writer_bytes(retained.saturating_add(before));
            live_ledger::measure_loop_alloc(&mut append);
            observe::record_encode(line.len().saturating_sub(before));
            live_ledger::set_page_writer_bytes(retained.saturating_add(line.len()));
        }
        #[cfg(not(test))]
        {
            let _ = (self, extra);
            append();
        }
    }

    pub(super) fn new(
        env: &SnapshotEnvelope,
        offset: u64,
        end: PageEnd,
        items: impl IntoIterator<Item = Vec<u8>>,
    ) -> Option<Self> {
        let mut parts = PageParts::default();
        for item in items {
            parts.push(item);
        }
        Self::start(env, offset, end, parts)
    }

    fn start(env: &SnapshotEnvelope, offset: u64, end: PageEnd, parts: PageParts) -> Option<Self> {
        let total = env.frame_len(offset, end, parts.len);
        if total > PAGE_BYTES {
            return None;
        }
        Some(Self {
            parts,
            offset,
            end,
            digits: offset.to_string(),
            phase: FramePart::Head,
            pos: 0,
            line: String::with_capacity(total.checked_add(1)?),
        })
    }

    #[cfg(test)]
    pub(super) const fn retained_bytes(&self) -> usize {
        self.parts
            .len
            .saturating_add(self.line.len())
            .saturating_add(self.digits.len())
    }

    fn fragment<'a>(&'a self, env: &'a SnapshotEnvelope) -> Option<&'a [u8]> {
        Some(match self.phase {
            FramePart::Head => match self.end {
                PageEnd::Complete => SNAP_HEAD_TRUE,
                PageEnd::Partial => SNAP_HEAD_FALSE,
            },
            FramePart::Cursor => &env.mid_cursor,
            FramePart::Offset => self.digits.as_bytes(),
            FramePart::Meta => &env.mid_meta,
            FramePart::Item => self.parts.items.front()?.as_deref().unwrap_or(b","),
            FramePart::Suffix => &env.suffix,
            FramePart::Done => return None,
        })
    }

    fn advance(&mut self) -> Option<()> {
        self.pos = 0;
        self.phase = match self.phase {
            FramePart::Head => FramePart::Cursor,
            FramePart::Cursor => FramePart::Offset,
            FramePart::Offset => FramePart::Meta,
            FramePart::Meta if self.parts.items.is_empty() => FramePart::Suffix,
            FramePart::Meta => FramePart::Item,
            FramePart::Item => {
                let item = self.parts.items.pop_front()?;
                self.parts.len = self
                    .parts
                    .len
                    .checked_sub(item.as_ref().map_or(1, Vec::len))?;
                if self.parts.items.is_empty() {
                    FramePart::Suffix
                } else {
                    FramePart::Item
                }
            }
            FramePart::Suffix => FramePart::Done,
            FramePart::Done => return None,
        };
        Some(())
    }

    pub(super) fn step(
        &mut self,
        env: &SnapshotEnvelope,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
        extra: usize,
    ) -> Option<Poll<Page>> {
        let mut line = mem::take(&mut self.line);
        while let Some(fragment) = self.fragment(env) {
            let rem = fragment.get(self.pos..)?;
            let chunk = rem.get(..budget.max_encode(rem.len()))?;
            let text = match str::from_utf8(chunk) {
                Ok(s) => s,
                Err(err) if err.error_len().is_none() => {
                    str::from_utf8(chunk.get(..err.valid_up_to())?).ok()?
                }
                Err(_) => return None,
            };
            if text.is_empty() && !rem.is_empty() {
                self.line = line;
                return Some(Poll::Pending);
            }
            let done = text.len() == rem.len();
            let n = text.len();
            budget.charge_encode(n);
            metrics.page_assembly_bytes = metrics.page_assembly_bytes.saturating_add(n);
            self.append(&mut line, text, extra);
            if done {
                self.advance()?;
            } else {
                self.pos = self.pos.checked_add(n)?;
            }
        }
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(extra);
        Some(Poll::Ready(Page {
            cursor: env.cursor(self.offset),
            items: Vec::new(),
            complete: self.end == PageEnd::Complete,
            #[cfg(test)]
            lease: super::conversation_delivery::handoff::FrameLease::start(&line),
            encoded_line: Some(line),
        }))
    }
}
#[derive(Debug, Clone)]
pub(super) struct PageBuilder {
    env_builder: Option<EnvelopeBuilder>,
    env: Option<SnapshotEnvelope>,
    cur_index: usize,
    body: PageParts,
    segments: Vec<Vec<u8>>,
    active: Option<JsonWriter>,
    pending_finish: Option<FrameSink>,
    carry: Option<CarryItem>,
    carry_writer: Option<(usize, JsonWriter)>,
}

impl PageBuilder {
    pub(super) fn new(binding: &Binding, request: &str, epoch: &str, start_index: usize) -> Self {
        Self {
            env_builder: Some(EnvelopeBuilder::new(binding, request, epoch)),
            env: None,
            cur_index: start_index,
            body: PageParts::default(),
            segments: Vec::new(),
            active: None,
            pending_finish: None,
            carry: None,
            carry_writer: None,
        }
    }

    pub(super) fn continue_next(&mut self, start_index: usize) {
        self.cur_index = start_index;
        self.body = PageParts::default();
        self.active = None;
        self.pending_finish = None;
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let env_b = self
            .env_builder
            .as_ref()
            .map_or(0, EnvelopeBuilder::retained_bytes)
            .saturating_add(
                self.env
                    .as_ref()
                    .map_or(0, SnapshotEnvelope::retained_bytes),
            );
        let act_b = self.active.as_ref().map_or(0, JsonWriter::payload_bytes);
        let pend_b = self
            .pending_finish
            .as_ref()
            .map_or(0, FrameSink::retained_bytes);
        let carry_b = self
            .carry
            .as_ref()
            .map_or(0, |(_, b)| b.len())
            .saturating_add(
                self.carry_writer
                    .as_ref()
                    .map_or(0, |(_, a)| a.payload_bytes()),
            );
        env_b
            .saturating_add(self.body.len)
            .saturating_add(self.segments.iter().map(Vec::len).sum::<usize>())
            .saturating_add(act_b)
            .saturating_add(pend_b)
            .saturating_add(carry_b)
    }

    fn ensure_envelope(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        if self.env.is_some() {
            return Some(true);
        }
        let builder = self.env_builder.as_mut()?;
        match builder.step(budget, metrics) {
            EnvelopeStep::Pending => Some(false),
            EnvelopeStep::Overflow => None,
            EnvelopeStep::Ready(env) => {
                self.env = Some(env);
                self.env_builder = None;
                Some(true)
            }
        }
    }

    fn seed_from_carry(&mut self, total_items: usize) -> Option<bool> {
        let Some((ord, encoded)) = self.carry.take() else {
            return Some(true);
        };
        if ord != self.cur_index {
            return Some(true);
        }
        let env = self.env.as_ref()?;
        let next_idx = self.cur_index.saturating_add(1);
        let next_u64 = u64::try_from(next_idx).ok()?;
        let end = if next_idx >= total_items {
            PageEnd::Complete
        } else {
            PageEnd::Partial
        };
        let encoded_len = encoded
            .len()
            .saturating_add(self.segments.iter().map(Vec::len).sum::<usize>());
        if env.frame_len(next_u64, end, encoded_len) > PAGE_BYTES {
            return None;
        }
        self.body
            .push_segmented(mem::take(&mut self.segments), encoded);
        self.cur_index = next_idx;
        Some(true)
    }

    fn begin_finish_page(
        &mut self,
        total_items: usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> PageBuildStep {
        let Some(env) = self.env.as_ref() else {
            return PageBuildStep::Impossible;
        };
        let complete = self.cur_index >= total_items;
        let Ok(offset) = u64::try_from(self.cur_index) else {
            return PageBuildStep::Impossible;
        };
        let end = if complete {
            PageEnd::Complete
        } else {
            PageEnd::Partial
        };
        self.pending_finish = FrameSink::start(env, offset, end, mem::take(&mut self.body));
        self.step_pending_finish(budget, metrics)
    }

    fn step_pending_finish(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> PageBuildStep {
        let (Some(env), Some(mut sink)) = (self.env.as_ref(), self.pending_finish.take()) else {
            return PageBuildStep::Impossible;
        };
        #[cfg(test)]
        let extra = self.retained_bytes();
        #[cfg(not(test))]
        let extra = 0;
        match sink.step(env, budget, metrics, extra) {
            None => PageBuildStep::Impossible,
            Some(Poll::Pending) => {
                self.pending_finish = Some(sink);
                PageBuildStep::Pending
            }
            Some(Poll::Ready(page)) => PageBuildStep::Ready {
                page,
                next_index: self.cur_index,
            },
        }
    }

    #[cfg(test)]
    fn writer_live_bytes(&self) -> usize {
        self.retained_bytes()
    }

    fn accept_encoded_item(
        &mut self,
        encoded: Vec<u8>,
        total_items: usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> AcceptItem {
        let Some(env) = self.env.as_ref() else {
            return AcceptItem::Impossible;
        };
        let next_idx = self.cur_index.saturating_add(1);
        let Ok(next_u64) = u64::try_from(next_idx) else {
            return AcceptItem::Impossible;
        };
        let end = if next_idx >= total_items {
            PageEnd::Complete
        } else {
            PageEnd::Partial
        };
        let encoded_len = encoded
            .len()
            .saturating_add(self.segments.iter().map(Vec::len).sum::<usize>());
        if env.frame_len(next_u64, end, encoded_len) > PAGE_BYTES {
            return AcceptItem::Impossible;
        }
        let sep = usize::from(!self.body.items.is_empty());
        let next_body = self
            .body
            .len
            .saturating_add(sep)
            .saturating_add(encoded_len);
        if !self.body.items.is_empty() && env.frame_len(next_u64, end, next_body) > PAGE_BYTES {
            self.carry = Some((self.cur_index, encoded));
            return AcceptItem::PageReady(self.begin_finish_page(total_items, budget, metrics));
        }
        self.body
            .push_segmented(mem::take(&mut self.segments), encoded);
        self.cur_index = next_idx;
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(self.writer_live_bytes());
        AcceptItem::Added
    }

    fn prepare_active_item(
        &mut self,
        items: &mut [Arc<CompactHistoryItem>],
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> AcceptItem {
        if self.active.is_some() {
            return AcceptItem::Added;
        }
        if let Some((ord, mut act)) = self.carry_writer.take()
            && ord == self.cur_index
        {
            act.set_soft_limit(None);
            self.active = Some(act);
            return AcceptItem::Added;
        }
        if self.cur_index >= items.len() {
            return AcceptItem::PageReady(self.begin_finish_page(items.len(), budget, metrics));
        }
        let Some(item) = take_item(items, self.cur_index) else {
            return AcceptItem::Impossible;
        };
        let next_idx = self.cur_index.saturating_add(1);
        let Ok(next_u64) = u64::try_from(next_idx) else {
            return AcceptItem::Impossible;
        };
        let end = if next_idx >= items.len() {
            PageEnd::Complete
        } else {
            PageEnd::Partial
        };
        let Some(env) = self.env.as_ref() else {
            return AcceptItem::Impossible;
        };
        let max_item = env.max_body_len(next_u64, end);
        let mut writer = JsonWriter::new_value(item, max_item);
        if !self.body.items.is_empty() {
            let sep = usize::from(!self.body.items.is_empty());
            let used = env.frame_len(next_u64, end, self.body.len.saturating_add(sep));
            writer.set_soft_limit(Some(PAGE_BYTES.saturating_sub(used)));
        }
        self.active = Some(writer);
        AcceptItem::Added
    }

    fn step_one_active(
        &mut self,
        total_items: usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> AcceptItem {
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(self.writer_live_bytes());
        let Some(mut active) = self.active.take() else {
            return AcceptItem::Impossible;
        };
        match active.step_paged(&mut self.segments, budget, metrics) {
            WriteStep::Pending => {
                self.active = Some(active);
                AcceptItem::PageReady(PageBuildStep::Pending)
            }
            WriteStep::SoftLimit => {
                self.carry_writer = Some((self.cur_index, active));
                AcceptItem::PageReady(self.begin_finish_page(total_items, budget, metrics))
            }
            WriteStep::Overflow => AcceptItem::Impossible,
            WriteStep::Done(encoded) => {
                self.accept_encoded_item(encoded, total_items, budget, metrics)
            }
        }
    }

    pub(super) fn step(
        &mut self,
        items: &mut [Arc<CompactHistoryItem>],
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> PageBuildStep {
        match self.ensure_envelope(budget, metrics) {
            None => return PageBuildStep::Impossible,
            Some(false) => return PageBuildStep::Pending,
            Some(true) => {}
        }
        if self.pending_finish.is_some() {
            return self.step_pending_finish(budget, metrics);
        }
        if items.is_empty() && self.cur_index == 0 {
            return self.begin_finish_page(0, budget, metrics);
        }
        if self.seed_from_carry(items.len()).is_none() {
            return PageBuildStep::Impossible;
        }
        loop {
            match self.prepare_active_item(items, budget, metrics) {
                AcceptItem::Impossible => return PageBuildStep::Impossible,
                AcceptItem::PageReady(done) => return done,
                AcceptItem::Added => {}
            }
            match self.step_one_active(items.len(), budget, metrics) {
                AcceptItem::Impossible => return PageBuildStep::Impossible,
                AcceptItem::PageReady(done) => return done,
                AcceptItem::Added => {}
            }
        }
    }
}

pub(super) enum UpsertEncodeStep {
    Pending,
    Ready(String),
    Overflow,
}

pub(super) struct UpsertEncoder {
    writer: JsonWriter,
}

impl UpsertEncoder {
    pub(super) fn new(binding: &Binding, cursor: &Value, item: &Value, max_len: usize) -> Self {
        let full = json!({
            "format": "telar.conversation/1",
            "kind": "upsert",
            "instance": binding.instance,
            "surface": binding.surface,
            "seat": binding.seat,
            "generation": binding.generation,
            "cursor": cursor,
            "item": item
        });
        Self {
            writer: JsonWriter::new_value(full, max_len),
        }
    }

    pub(super) fn step(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> UpsertEncodeStep {
        match self.writer.step(budget, metrics) {
            WriteStep::Pending => UpsertEncodeStep::Pending,
            WriteStep::Overflow | WriteStep::SoftLimit => UpsertEncodeStep::Overflow,
            WriteStep::Done(bytes) => {
                String::from_utf8(bytes).map_or(UpsertEncodeStep::Overflow, UpsertEncodeStep::Ready)
            }
        }
    }
}

pub(super) fn take_item(items: &mut [Arc<CompactHistoryItem>], ord: usize) -> Option<Value> {
    let slot = items.get_mut(ord)?;
    let mut item = slot.without_text().to_value();
    if !slot.text.is_empty() {
        *item.get_mut("text")? = Value::String(mem::take(&mut Arc::make_mut(slot).text));
        #[cfg(test)]
        live_ledger::set_stream_items(items, &[]);
    }
    Some(item)
}

pub(super) fn encode_delta(
    writer: &mut JsonWriter,
    previous: usize,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> WriteStep {
    #[cfg(test)]
    live_ledger::set_page_writer_bytes(previous.saturating_add(writer.payload_bytes()));
    let step = writer.step(budget, metrics);
    #[cfg(test)]
    {
        let held = match &step {
            WriteStep::Done(bytes) => bytes.len(),
            WriteStep::Overflow | WriteStep::Pending | WriteStep::SoftLimit => {
                writer.payload_bytes()
            }
        };
        live_ledger::set_page_writer_bytes(previous.saturating_add(held));
    }
    #[cfg(not(test))]
    let _ = previous;
    step
}
