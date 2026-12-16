#[cfg(test)]
#[path = "conversation_item_credit_test.rs"]
mod item_credit;
use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_endpoint::Page;
#[cfg(test)]
use super::conversation_history_compact::CompactHistoryItem;
use super::conversation_history_index::{
    HistoryIndex, HistoryMetrics, PAGE_BYTES, PageEnd, u64_decimal_len,
};
use super::conversation_inbound_frame::RequestId;
use super::conversation_item_encoder::{ItemEncodeStep, ItemFrameEncoder};
use super::conversation_json_writer::{JsonWriter, WriteStep};
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use super::conversation_source_view::{SourceErr, SourceView};
use super::conversation_wire_frame::{WireFrame, json_escaped_body_len};
use core::mem;
use core::task::Poll;
use serde_json::{Value, json};
#[cfg(test)]
use std::sync::Arc;
use telar_powers::files::FileStamp;

const PAGE_SIMULTANEOUS_BUDGET: usize = 1_325_000;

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

pub(super) fn exact_snapshot_frame_len(
    binding: &Binding,
    request: &RequestId,
    epoch: &str,
) -> usize {
    SNAP_FIXED_STATIC
        .saturating_add(MIN_VAR_LEN)
        .saturating_add(json_escaped_body_len(epoch).saturating_add(2))
        .saturating_add(json_escaped_body_len(&binding.generation).saturating_add(2))
        .saturating_add(json_escaped_body_len(&binding.instance).saturating_add(2))
        .saturating_add(request.escaped_len().saturating_add(2))
        .saturating_add(json_escaped_body_len(&binding.seat).saturating_add(2))
        .saturating_add(json_escaped_body_len(&binding.surface).saturating_add(2))
}

pub(super) fn min_snapshot_frame_len(binding: &Binding, request: &RequestId) -> usize {
    exact_snapshot_frame_len(binding, request, "")
}

#[derive(Debug, Clone)]
pub(super) struct SnapshotEnvelope {
    epoch: String,
    mid_cursor: Vec<u8>,
    mid_meta: Vec<u8>,
    suffix_before_req: Vec<u8>,
    request: RequestId,
    suffix_after_req: Vec<u8>,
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
            .saturating_add(self.suffix_before_req.len())
            .saturating_add(self.suffix_after_req.len())
    }
}

#[derive(Debug, Clone)]
pub(super) struct EnvelopeBuilder {
    epoch: String,
    request: RequestId,
    fields: [String; 5],
    encoded: Vec<Vec<u8>>,
    active: Option<JsonWriter>,
    fixed_charged: usize,
    req_charged: usize,
    total_len: usize,
}

#[derive(Debug, Clone)]
pub(super) enum EnvelopeStep {
    Pending,
    Ready(SnapshotEnvelope),
    Overflow,
}

impl EnvelopeBuilder {
    pub(super) fn new(binding: &Binding, request: &RequestId, epoch: &str) -> Self {
        Self {
            epoch: epoch.to_owned(),
            request: request.clone(),
            fields: [
                epoch.to_owned(),
                binding.generation.clone(),
                binding.instance.clone(),
                binding.seat.clone(),
                binding.surface.clone(),
            ],
            encoded: Vec::with_capacity(5),
            active: None,
            fixed_charged: 0,
            req_charged: 0,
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

    fn charge_request(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<bool> {
        let target = self.request.escaped_len().saturating_add(2);
        if self
            .total_len
            .saturating_add(target.saturating_sub(self.req_charged))
            > PAGE_BYTES
        {
            return None;
        }
        let rem = target.saturating_sub(self.req_charged);
        if rem == 0 {
            return Some(true);
        }
        let take = budget.max_encode(rem);
        if take == 0 {
            return Some(false);
        }
        budget.charge_encode(take);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(take);
        #[cfg(test)]
        observe::record_encode(take);
        self.req_charged = self.req_charged.saturating_add(take);
        self.total_len = self.total_len.saturating_add(take);
        Some(self.req_charged >= target)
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
        while self.encoded.len() < 5 {
            match self.step_one_field(budget, metrics) {
                None => return EnvelopeStep::Overflow,
                Some(false) => return EnvelopeStep::Pending,
                Some(true) => {}
            }
        }
        match self.charge_request(budget, metrics) {
            None => return EnvelopeStep::Overflow,
            Some(false) => return EnvelopeStep::Pending,
            Some(true) => {}
        }
        self.finish()
    }

    fn finish(&mut self) -> EnvelopeStep {
        let mut parts = mem::take(&mut self.encoded).into_iter();
        let (Some(ep), Some(gen_j), Some(inst), Some(seat), Some(surf)) = (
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
        let suffix_before_req = concat_bytes(&[SNAP_KIND_REQ, b"\""]);
        let suffix_after_req =
            concat_bytes(&[b"\"", SNAP_SEAT_KEY, &seat, SNAP_SURF_KEY, &surf, b"}"]);
        let static_len = SNAP_HEAD_PREFIX
            .len()
            .saturating_add(mid_cursor.len())
            .saturating_add(mid_meta.len())
            .saturating_add(suffix_before_req.len())
            .saturating_add(self.request.escaped_len())
            .saturating_add(suffix_after_req.len());
        EnvelopeStep::Ready(SnapshotEnvelope {
            epoch: mem::take(&mut self.epoch),
            mid_cursor,
            mid_meta,
            suffix_before_req,
            request: self.request.clone(),
            suffix_after_req,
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
    StampChanged(FileStamp),
}

type CarryItem = (usize, WireFrame);

enum AcceptItem {
    Added,
    PageReady(PageBuildStep),
    Impossible,
}

#[derive(Debug, Clone, Default)]
pub(super) struct PageParts {
    #[cfg(test)]
    retained: usize,
    frame: WireFrame,
    count: usize,
}

impl PageParts {
    const fn is_empty(&self) -> bool {
        self.count == 0
    }

    const fn len(&self) -> usize {
        self.frame.len()
    }

    fn push(&mut self, item: WireFrame) {
        #[cfg(test)]
        {
            self.retained = self
                .retained
                .saturating_add(item.retained_bytes())
                .saturating_add(usize::from(self.count > 0));
        }
        if self.count > 0 {
            self.frame.push_raw(vec![b',']);
        }
        self.frame.append_frame(item);
        self.count = self.count.saturating_add(1);
    }
}

#[derive(Debug, Clone)]
pub(super) struct FrameSink {
    frame: WireFrame,
    offset: u64,
    end: PageEnd,
    pos: usize,
    total: usize,
}

impl FrameSink {
    pub(super) fn new(
        env: &SnapshotEnvelope,
        offset: u64,
        end: PageEnd,
        items: impl IntoIterator<Item = WireFrame>,
    ) -> Option<Self> {
        let mut parts = PageParts::default();
        for item in items {
            parts.push(item);
        }
        Self::start(env, offset, end, parts)
    }

    fn start(
        env: &SnapshotEnvelope,
        offset: u64,
        end: PageEnd,
        mut parts: PageParts,
    ) -> Option<Self> {
        #[cfg(test)]
        assert_eq!(parts.retained, parts.frame.retained_bytes());
        let total = env.frame_len(offset, end, parts.len());
        if total > PAGE_BYTES {
            return None;
        }
        let head_tag = match end {
            PageEnd::Complete => SNAP_HEAD_TRUE,
            PageEnd::Partial => SNAP_HEAD_FALSE,
        };
        let digits = offset.to_string();
        let head = concat_bytes(&[head_tag, &env.mid_cursor, digits.as_bytes(), &env.mid_meta]);
        parts.frame.prepend_raw(head);
        parts.frame.push_raw(env.suffix_before_req.clone());
        parts.frame.push_request_id(&env.request);
        parts.frame.push_raw(env.suffix_after_req.clone());
        Some(Self {
            frame: parts.frame,
            offset,
            end,
            pos: 0,
            total,
        })
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.frame.retained_bytes()
    }

    pub(super) fn step(
        &mut self,
        env: &SnapshotEnvelope,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
        extra: usize,
    ) -> Poll<Page> {
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(extra.saturating_add(self.retained_bytes()));
        let rem = self.total.saturating_sub(self.pos);
        if rem > 0 {
            let take = budget.max_encode(rem);
            if take == 0 {
                return Poll::Pending;
            }
            budget.charge_encode(take);
            metrics.page_assembly_bytes = metrics.page_assembly_bytes.saturating_add(take);
            #[cfg(test)]
            observe::record_encode(take);
            self.pos = self.pos.saturating_add(take);
            if self.pos < self.total {
                return Poll::Pending;
            }
        }
        let frame = mem::take(&mut self.frame);
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(extra);
        #[cfg(not(test))]
        let _ = extra;
        Poll::Ready(Page {
            cursor: env.cursor(self.offset),
            items: Vec::new(),
            complete: self.end == PageEnd::Complete,
            #[cfg(test)]
            lease: super::conversation_delivery::handoff::FrameLease::start(&frame),
            encoded_line: Some(Box::new(frame)),
        })
    }
}

#[derive(Debug, Clone)]
pub(super) struct PageBuilder {
    env_builder: Option<EnvelopeBuilder>,
    env: Option<SnapshotEnvelope>,
    cur_index: usize,
    remaining: usize,
    body: PageParts,
    active: Option<ItemFrameEncoder>,
    pending_finish: Option<FrameSink>,
    carry: Option<CarryItem>,
    carry_writer: Option<(usize, ItemFrameEncoder)>,
}

impl PageBuilder {
    pub(super) fn new(
        binding: &Binding,
        request: &RequestId,
        epoch: &str,
        start_index: usize,
        remaining: usize,
    ) -> Self {
        Self {
            env_builder: Some(EnvelopeBuilder::new(binding, request, epoch)),
            env: None,
            cur_index: start_index,
            remaining,
            body: PageParts::default(),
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
        let act_b = self
            .active
            .as_ref()
            .map_or(0, ItemFrameEncoder::payload_bytes);
        let pend_b = self
            .pending_finish
            .as_ref()
            .map_or(0, FrameSink::retained_bytes);
        let carry_b = self
            .carry
            .as_ref()
            .map_or(0, |(_, b)| b.retained_bytes())
            .saturating_add(
                self.carry_writer
                    .as_ref()
                    .map_or(0, |(_, a)| a.payload_bytes()),
            );
        env_b
            .saturating_add(self.body.retained)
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
        if env.frame_len(next_u64, end, encoded.len()) > PAGE_BYTES {
            return None;
        }
        self.body.push(encoded);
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
            Poll::Pending => {
                self.pending_finish = Some(sink);
                PageBuildStep::Pending
            }
            Poll::Ready(page) => PageBuildStep::Ready {
                page,
                next_index: self.cur_index,
            },
        }
    }

    #[cfg(test)]
    fn writer_live_bytes(&self) -> usize {
        self.retained_bytes()
    }

    const fn page_cap_for_multi(rem: usize) -> usize {
        let slack = PAGE_SIMULTANEOUS_BUDGET.saturating_sub(rem);
        if PAGE_BYTES < slack {
            PAGE_BYTES
        } else {
            slack
        }
    }

    const fn item_soft_limit(
        &self,
        env: &SnapshotEnvelope,
        next_u64: u64,
        end: PageEnd,
        rem: usize,
    ) -> Result<Option<usize>, ()> {
        if self.body.is_empty() {
            return Ok(None);
        }
        let cap = Self::page_cap_for_multi(rem);
        let used = env.frame_len(next_u64, end, self.body.len().saturating_add(1));
        if used >= cap {
            return Err(());
        }
        Ok(Some(cap.saturating_sub(used)))
    }

    fn accept_encoded_item(
        &mut self,
        encoded: WireFrame,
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
        if env.frame_len(next_u64, end, encoded.len()) > PAGE_BYTES {
            return AcceptItem::Impossible;
        }
        let sep = usize::from(!self.body.is_empty());
        let next_body = self
            .body
            .len()
            .saturating_add(sep)
            .saturating_add(encoded.len());
        let cap = Self::page_cap_for_multi(self.remaining);
        if !self.body.is_empty() && env.frame_len(next_u64, end, next_body) > cap {
            self.carry = Some((self.cur_index, encoded));
            return AcceptItem::PageReady(self.begin_finish_page(total_items, budget, metrics));
        }
        self.body.push(encoded);
        self.cur_index = next_idx;
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(self.writer_live_bytes());
        AcceptItem::Added
    }

    #[cfg(test)]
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
        let Some(rem) = items
            .get(self.cur_index)
            .and_then(|item| self.remaining.checked_sub(item.text.len()))
        else {
            return AcceptItem::Impossible;
        };
        let Ok(soft_limit) = self.item_soft_limit(env, next_u64, end, rem) else {
            return AcceptItem::PageReady(self.begin_finish_page(items.len(), budget, metrics));
        };
        let max_item = env.max_body_len(next_u64, end);
        if budget.encode_rem() == 0 {
            return AcceptItem::PageReady(PageBuildStep::Pending);
        }
        let Some(writer) = take_item_encoder(items, self.cur_index, max_item, soft_limit) else {
            return AcceptItem::Impossible;
        };
        self.remaining = rem;
        self.active = Some(writer);
        AcceptItem::Added
    }

    #[cfg(test)]
    fn step_one_active(
        &mut self,
        items: &[Arc<CompactHistoryItem>],
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> AcceptItem {
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(self.writer_live_bytes());
        let Some(mut active) = self.active.take() else {
            return AcceptItem::Impossible;
        };
        match active.step(budget, metrics) {
            ItemEncodeStep::Pending => {
                self.active = Some(active);
                AcceptItem::PageReady(PageBuildStep::Pending)
            }
            ItemEncodeStep::SoftLimit => {
                self.carry_writer = Some((self.cur_index, active));
                AcceptItem::PageReady(self.begin_finish_page(items.len(), budget, metrics))
            }
            ItemEncodeStep::Overflow => AcceptItem::Impossible,
            ItemEncodeStep::StampChanged(s) => {
                AcceptItem::PageReady(PageBuildStep::StampChanged(s))
            }
            ItemEncodeStep::Done(encoded) => {
                self.accept_encoded_item(encoded, items.len(), budget, metrics)
            }
        }
    }

    fn resume_writer(&mut self) -> bool {
        if self.active.is_some() {
            return true;
        }
        if let Some((ord, mut act)) = self.carry_writer.take()
            && ord == self.cur_index
        {
            act.set_soft_limit(None);
            self.active = Some(act);
            return true;
        }
        false
    }
    fn prepare_active_from_index(
        &mut self,
        index: &HistoryIndex,
        view: &mut SourceView<'_>,
    ) -> AcceptItem {
        if self.resume_writer() {
            return AcceptItem::Added;
        }
        let total_items = index.item_count();
        if self.cur_index >= total_items {
            return AcceptItem::PageReady(self.begin_finish_page(
                total_items,
                view.budget,
                view.metrics,
            ));
        }
        let next_idx = self.cur_index.saturating_add(1);
        let Ok(next_u64) = u64::try_from(next_idx) else {
            return AcceptItem::Impossible;
        };
        let end = if next_idx >= total_items {
            PageEnd::Complete
        } else {
            PageEnd::Partial
        };
        let Some(env) = self.env.as_ref() else {
            return AcceptItem::Impossible;
        };
        let Ok(soft_limit) = self.item_soft_limit(env, next_u64, end, 0) else {
            return AcceptItem::PageReady(self.begin_finish_page(
                total_items,
                view.budget,
                view.metrics,
            ));
        };
        let max_item = env.max_body_len(next_u64, end);
        if view.budget.encode_rem() == 0 {
            return AcceptItem::PageReady(PageBuildStep::Pending);
        }
        let (meta, raw_start, raw_len) = match index.item_descriptor(view, self.cur_index) {
            Ok(Some(d)) => d,
            Ok(None) | Err(SourceErr::Invalid) => return AcceptItem::Impossible,
            Err(SourceErr::Budget) => return AcceptItem::PageReady(PageBuildStep::Pending),
            Err(SourceErr::StampChanged(s)) => {
                return AcceptItem::PageReady(PageBuildStep::StampChanged(s));
            }
        };
        let writer =
            ItemFrameEncoder::new_from_range(&meta, (raw_start, raw_len), max_item, soft_limit);
        self.active = Some(writer);
        AcceptItem::Added
    }

    fn step_one_active_from_source(
        &mut self,
        total_items: usize,
        view: &mut SourceView<'_>,
    ) -> AcceptItem {
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(self.writer_live_bytes());
        let Some(mut active) = self.active.take() else {
            return AcceptItem::Impossible;
        };
        match active.step_from_source(view) {
            ItemEncodeStep::Pending => {
                self.active = Some(active);
                AcceptItem::PageReady(PageBuildStep::Pending)
            }
            ItemEncodeStep::SoftLimit => {
                self.carry_writer = Some((self.cur_index, active));
                AcceptItem::PageReady(self.begin_finish_page(
                    total_items,
                    view.budget,
                    view.metrics,
                ))
            }
            ItemEncodeStep::Overflow => AcceptItem::Impossible,
            ItemEncodeStep::StampChanged(s) => {
                self.active = Some(active);
                AcceptItem::PageReady(PageBuildStep::StampChanged(s))
            }
            ItemEncodeStep::Done(encoded) => {
                self.accept_encoded_item(encoded, total_items, view.budget, view.metrics)
            }
        }
    }

    pub(super) fn step_from_index(
        &mut self,
        index: &HistoryIndex,
        view: &mut SourceView<'_>,
    ) -> PageBuildStep {
        match self.ensure_envelope(view.budget, view.metrics) {
            None => return PageBuildStep::Impossible,
            Some(false) => return PageBuildStep::Pending,
            Some(true) => {}
        }
        if self.pending_finish.is_some() {
            return self.step_pending_finish(view.budget, view.metrics);
        }
        let total_items = index.item_count();
        if total_items == 0 && self.cur_index == 0 {
            return self.begin_finish_page(0, view.budget, view.metrics);
        }
        if self.seed_from_carry(total_items).is_none() {
            return PageBuildStep::Impossible;
        }
        loop {
            match self.prepare_active_from_index(index, view) {
                AcceptItem::Impossible => return PageBuildStep::Impossible,
                AcceptItem::PageReady(done) => return done,
                AcceptItem::Added => {}
            }
            match self.step_one_active_from_source(total_items, view) {
                AcceptItem::Impossible => return PageBuildStep::Impossible,
                AcceptItem::PageReady(done) => return done,
                AcceptItem::Added => {}
            }
        }
    }

    #[cfg(test)]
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
            match self.step_one_active(items, budget, metrics) {
                AcceptItem::Impossible => return PageBuildStep::Impossible,
                AcceptItem::PageReady(done) => return done,
                AcceptItem::Added => {}
            }
        }
    }
}

#[cfg(test)]
pub(super) fn take_item_encoder(
    items: &mut [Arc<CompactHistoryItem>],
    ord: usize,
    max_len: usize,
    soft_limit: Option<usize>,
) -> Option<ItemFrameEncoder> {
    let slot = items.get_mut(ord)?;
    let meta = slot.without_text();
    let text = if slot.text.is_empty() {
        String::new()
    } else {
        let taken = mem::take(&mut Arc::make_mut(slot).text);
        #[cfg(test)]
        live_ledger::set_stream_items(items, &[]);
        taken
    };
    Some(ItemFrameEncoder::new(&meta, text, max_len, soft_limit))
}

pub(super) fn encode_delta_from_source(
    writer: &mut ItemFrameEncoder,
    previous: usize,
    view: &mut SourceView<'_>,
) -> ItemEncodeStep {
    #[cfg(test)]
    live_ledger::set_page_writer_bytes(previous.saturating_add(writer.payload_bytes()));
    let step = writer.step_from_source(view);
    #[cfg(test)]
    {
        let held = match &step {
            ItemEncodeStep::Done(frame) => frame.retained_bytes(),
            ItemEncodeStep::Overflow
            | ItemEncodeStep::Pending
            | ItemEncodeStep::SoftLimit
            | ItemEncodeStep::StampChanged(_) => writer.payload_bytes(),
        };
        live_ledger::set_page_writer_bytes(previous.saturating_add(held));
    }
    #[cfg(not(test))]
    let _ = previous;
    step
}
