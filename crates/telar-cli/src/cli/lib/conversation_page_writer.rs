use super::conversation_auth::Binding;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{TURN_ENCODE_CAP, TurnBudget};
use super::conversation_endpoint::Page;
use super::conversation_history_compact::CompactHistoryItem;
use super::conversation_history_index::{HistoryMetrics, PAGE_BYTES, PageEnd, u64_decimal_len};
use super::conversation_json_writer::{JsonWriter, WriteStep};
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use core::mem;
use serde_json::{Value, json};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EnvelopeUse {
    First,
    Reused,
}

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

    pub(super) fn assemble(
        &self,
        offset: u64,
        end: PageEnd,
        mut body: Vec<u8>,
        use_kind: EnvelopeUse,
    ) -> Option<String> {
        let total = self.frame_len(offset, end, body.len());
        if total > PAGE_BYTES {
            return None;
        }
        let head = match end {
            PageEnd::Complete => SNAP_HEAD_TRUE,
            PageEnd::Partial => SNAP_HEAD_FALSE,
        };
        let off_str = offset.to_string();
        let body_len = body.len();
        let start = total
            .checked_sub(self.suffix.len())?
            .checked_sub(body_len)?;
        body.resize(total, 0);
        body.copy_within(..body_len, start);
        let mut prefix = body.get_mut(..start)?;
        for part in [head, &self.mid_cursor, off_str.as_bytes(), &self.mid_meta] {
            let (field, rem) = prefix.split_at_mut_checked(part.len())?;
            field.copy_from_slice(part);
            prefix = rem;
        }
        let suffix_at = total.checked_sub(self.suffix.len())?;
        body.get_mut(suffix_at..)?.copy_from_slice(&self.suffix);
        #[cfg(test)]
        {
            let var = head
                .len()
                .saturating_sub(SNAP_HEAD_PREFIX.len())
                .saturating_add(off_str.len());
            let obs = match use_kind {
                EnvelopeUse::First => var,
                EnvelopeUse::Reused => self.static_len.saturating_add(var),
            };
            observe::record_encode(obs);
        }
        let _ = use_kind;
        String::from_utf8(body).ok()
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

#[derive(Debug, Clone, Copy)]
struct PendingFinish {
    offset: u64,
    end: PageEnd,
    rem_charge: usize,
}

#[derive(Debug, Clone)]
pub(super) struct PageBuilder {
    env_builder: Option<EnvelopeBuilder>,
    env: Option<SnapshotEnvelope>,
    env_use: EnvelopeUse,
    cur_index: usize,
    body: Vec<u8>,
    active: Option<JsonWriter>,
    pending_accept: Option<Vec<u8>>,
    pending_finish: Option<PendingFinish>,
    carry: Option<CarryItem>,
    carry_writer: Option<(usize, JsonWriter)>,
}

impl PageBuilder {
    pub(super) fn new(binding: &Binding, request: &str, epoch: &str, start_index: usize) -> Self {
        Self {
            env_builder: Some(EnvelopeBuilder::new(binding, request, epoch)),
            env: None,
            env_use: EnvelopeUse::First,
            cur_index: start_index,
            body: Vec::new(),
            active: None,
            pending_accept: None,
            pending_finish: None,
            carry: None,
            carry_writer: None,
        }
    }

    pub(super) fn continue_next(&mut self, start_index: usize) {
        self.env_use = EnvelopeUse::Reused;
        self.cur_index = start_index;
        self.body.clear();
        self.active = None;
        self.pending_accept = None;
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
        let pend_b = self.pending_accept.as_ref().map_or(0, Vec::len);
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
            .saturating_add(self.body.len())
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
        self.body = encoded;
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
        let var = SnapshotEnvelope::var_len(offset, end);
        let rem_charge = match self.env_use {
            EnvelopeUse::First => var,
            EnvelopeUse::Reused => env.static_len().saturating_add(var),
        };
        self.pending_finish = Some(PendingFinish {
            offset,
            end,
            rem_charge,
        });
        self.step_pending_finish(budget, metrics)
    }

    fn step_pending_finish(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> PageBuildStep {
        let Some(mut pf) = self.pending_finish.take() else {
            return PageBuildStep::Impossible;
        };
        if pf.rem_charge <= TURN_ENCODE_CAP {
            if budget.encode_rem() < pf.rem_charge {
                self.pending_finish = Some(pf);
                return PageBuildStep::Pending;
            }
            budget.charge_encode(pf.rem_charge);
            metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(pf.rem_charge);
        } else {
            let take = budget.max_encode(pf.rem_charge);
            if take == 0 {
                self.pending_finish = Some(pf);
                return PageBuildStep::Pending;
            }
            budget.charge_encode(take);
            metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(take);
            pf.rem_charge = pf.rem_charge.saturating_sub(take);
            if pf.rem_charge > 0 {
                self.pending_finish = Some(pf);
                return PageBuildStep::Pending;
            }
        }
        self.assemble_page(pf)
    }

    fn assemble_page(&mut self, pf: PendingFinish) -> PageBuildStep {
        let Some(env) = self.env.as_ref() else {
            return PageBuildStep::Impossible;
        };
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(self.writer_live_bytes());
        let body = mem::take(&mut self.body);
        let assemble = || env.assemble(pf.offset, pf.end, body, self.env_use);
        #[cfg(test)]
        let result = live_ledger::measure_loop_alloc(assemble);
        #[cfg(not(test))]
        let result = assemble();
        let Some(line) = result else {
            return PageBuildStep::Impossible;
        };
        let page = Page {
            cursor: env.cursor(pf.offset),
            items: Vec::new(),
            complete: pf.end == PageEnd::Complete,
            encoded_line: Some(line),
        };
        #[cfg(test)]
        {
            live_ledger::set_page_writer_bytes(
                self.writer_live_bytes()
                    .saturating_add(page.encoded_line.as_ref().map_or(0, String::len)),
            );
            live_ledger::set_page_writer_bytes(self.writer_live_bytes());
        }
        PageBuildStep::Ready {
            page,
            next_index: self.cur_index,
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
        if env.frame_len(next_u64, end, encoded.len()) > PAGE_BYTES {
            return AcceptItem::Impossible;
        }
        let sep = usize::from(!self.body.is_empty());
        let next_body = self
            .body
            .len()
            .saturating_add(sep)
            .saturating_add(encoded.len());
        if !self.body.is_empty() && env.frame_len(next_u64, end, next_body) > PAGE_BYTES {
            self.carry = Some((self.cur_index, encoded));
            return AcceptItem::PageReady(self.begin_finish_page(total_items, budget, metrics));
        }
        if !self.body.is_empty() {
            if budget.encode_rem() == 0 {
                self.pending_accept = Some(encoded);
                return AcceptItem::PageReady(PageBuildStep::Pending);
            }
            budget.charge_encode(1);
            metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(1);
            self.body.push(b',');
            #[cfg(test)]
            observe::record_encode(1);
        }
        #[cfg(test)]
        live_ledger::set_page_writer_bytes(self.writer_live_bytes().saturating_add(encoded.len()));
        if self.body.is_empty() {
            self.body = encoded;
        } else {
            self.body.extend_from_slice(&encoded);
        }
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
        let Some(slot) = items.get_mut(self.cur_index) else {
            return AcceptItem::Impossible;
        };
        let mut item = slot.without_text().to_value();
        if !slot.text.is_empty() {
            let value = Arc::make_mut(slot);
            let Some(text) = item.get_mut("text") else {
                return AcceptItem::Impossible;
            };
            *text = Value::String(mem::take(&mut value.text));
            #[cfg(test)]
            live_ledger::set_stream_items(items, &[]);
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
        let max_item = env.max_body_len(next_u64, end);
        let mut writer = JsonWriter::new_value(item, max_item);
        if !self.body.is_empty() {
            let sep = usize::from(!self.body.is_empty());
            let used = env.frame_len(next_u64, end, self.body.len().saturating_add(sep));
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
        match active.step(budget, metrics) {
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
        if let Some(pair) = self.pending_accept.take() {
            match self.accept_encoded_item(pair, items.len(), budget, metrics) {
                AcceptItem::Impossible => return PageBuildStep::Impossible,
                AcceptItem::PageReady(done) => return done,
                AcceptItem::Added => {}
            }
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
