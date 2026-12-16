use super::attach_transcript::Transcript;
use super::conversation_budget::{BudgetReservation, SettleMode, TurnBudget};
use super::conversation_endpoint::Page;
use super::conversation_history_compact::{clear_if_consumed, incoming_room_for_budget};
use super::conversation_history_index::{
    HistoryIndex, HistoryMetrics, IncompleteRecheck, MAX_BYTES, PAGE_BYTES, PageEnd, StampCheck,
    VerifyOutcome, VerifyPass,
};
use super::conversation_history_resume::ResumeState;
use super::conversation_history_stage::{
    InputEdge, ItemsBatch, ItemsPick, MIN_LARGE_KEY_ROOM, MIN_PAGE_ROOM, RESP_WIRE_OVERHEAD,
    ReduceLimits, RouteMeta, call_staged_bounded, clamp_req_max_bytes, exact_req_cap,
    json_value_utf8_bytes, pack_str_batch, record_js_digest_metrics, split_caps,
};
use super::conversation_history_state::{MAX_LOG, Stream};
use super::conversation_inbound_frame::RequestId;
use super::conversation_page_writer::{FrameSink, PageBuilder};
use super::conversation_range_reduce::RangeReducerPass;
use super::conversation_source_view::{EMPTY_SOURCE_POS, SourceErr, SourceView};
use super::conversation_stream_reader::DeferredRangeSuffix;
use super::runner_impl::InstallationWorld;
use core::mem;
use core::task::Poll;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use telar_powers::files::{FileIdentity, FileStamp};

#[cfg(test)]
pub(super) type PoolRef<'a> = (&'a [Arc<str>], &'a PinnedPool);
pub(super) type AliasHandleLists = (Vec<Value>, Vec<Value>);

pub(super) fn resume_suffix_limits(r: &ResumeState) -> ReduceLimits {
    let used = usize::try_from(r.staged_sent.saturating_sub(r.from_off)).unwrap_or(MAX_LOG);
    let max_changes = MAX_LOG.saturating_sub(used);
    let empty_prev = r.delta_encoded.is_empty();
    let end = r
        .staged_sent
        .saturating_add(u64::try_from(max_changes).unwrap_or(u64::MAX));
    let wire = r
        .env
        .as_ref()
        .filter(|_| empty_prev)
        .map_or(PAGE_BYTES, |f| f.max_body_len(end, PageEnd::Complete));
    let res = r.delta_total_bytes;
    ReduceLimits {
        max_change_bytes: Some(wire),
        inline_changes: false,
        ..ReduceLimits::bounded(max_changes, incoming_room_for_budget(res))
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct PinnedPool {
    strings: Vec<Arc<str>>,
    positions: Vec<u32>,
    by_str: BTreeMap<Arc<str>, i32>,
}

impl PinnedPool {
    pub(super) fn pin_with_pos(&mut self, s: Arc<str>, pos: u32) -> Option<i32> {
        if let Some(&h) = self.by_str.get(s.as_ref()) {
            if pos != EMPTY_SOURCE_POS
                && let Some(idx) = h
                    .checked_neg()
                    .and_then(|n| n.checked_sub(1))
                    .and_then(|n| usize::try_from(n).ok())
                && let Some(slot) = self.positions.get_mut(idx)
                && *slot == EMPTY_SOURCE_POS
            {
                *slot = pos;
            }
            return Some(h);
        }
        let idx = i32::try_from(self.strings.len()).ok()?;
        let handle = idx.checked_add(1)?.checked_neg()?;
        self.strings.push(Arc::clone(&s));
        self.positions.push(pos);
        self.by_str.insert(s, handle);
        Some(handle)
    }

    pub(super) fn resolve_pos(&self, handle: i32, local_pos: &[u32]) -> u32 {
        if handle < 0 {
            handle
                .checked_neg()
                .and_then(|n| n.checked_sub(1))
                .and_then(|n| usize::try_from(n).ok())
                .and_then(|idx| self.positions.get(idx).copied())
                .unwrap_or(EMPTY_SOURCE_POS)
        } else {
            usize::try_from(handle)
                .ok()
                .and_then(|idx| local_pos.get(idx).copied())
                .unwrap_or(EMPTY_SOURCE_POS)
        }
    }

    pub(super) fn lookup(&self, s: &str) -> Option<i32> {
        self.by_str.get(s).copied()
    }

    pub(super) fn resolve<'a>(
        &'a self,
        handle: i32,
        local: &'a [Arc<str>],
    ) -> Option<&'a Arc<str>> {
        if handle < 0 {
            let idx = usize::try_from(handle.checked_neg()?.checked_sub(1)?).ok()?;
            self.strings.get(idx)
        } else {
            let idx = usize::try_from(handle).ok()?;
            local.get(idx)
        }
    }

    #[cfg(test)]
    pub(super) const fn len(&self) -> usize {
        self.strings.len()
    }

    #[cfg(test)]
    pub(super) fn strings(&self) -> &[Arc<str>] {
        &self.strings
    }
}

fn split_alias_value<'a>(key: &str, val: &'a str) -> (&'static str, &'a str) {
    if key.starts_with("um:") {
        return ("", val);
    }
    val.strip_prefix("m:").map_or_else(
        || val.strip_prefix("u:").map_or(("", val), |rest| ("u", rest)),
        |rest| ("m", rest),
    )
}

fn strip_alias_key_prefix(key: &str) -> &str {
    key.strip_prefix("um:")
        .or_else(|| key.strip_prefix("u:"))
        .or_else(|| key.strip_prefix("m:"))
        .unwrap_or(key)
}

#[derive(Default)]
pub(super) struct AliasCursor {
    next: usize,
    handles: Vec<Value>,
}
#[cfg(test)]
impl AliasCursor {
    pub(super) fn retained_bytes(&self) -> usize {
        self.handles
            .iter()
            .map(json_value_utf8_bytes)
            .fold(0, usize::saturating_add)
    }
}
pub(super) fn build_alias_handles(
    index: &HistoryIndex,
    view: &mut SourceView<'_>,
    alias_keys: &[String],
    pinned: &mut PinnedPool,
    cursor: &mut AliasCursor,
) -> Result<AliasHandleLists, SourceErr> {
    for (idx, k) in alias_keys.iter().enumerate().skip(cursor.next) {
        view.metrics.key_visits = view.metrics.key_visits.saturating_add(1);
        let found = index.lookup_alias(view, k)?;
        cursor.next = idx.saturating_add(1);
        let Some((val, val_pos)) = found else {
            continue;
        };
        let (val_prefix, val_body) = split_alias_value(k, &val);
        let handle = pinned
            .pin_with_pos(Arc::from(val_body), val_pos)
            .ok_or(SourceErr::Invalid)?;
        cursor
            .handles
            .push(json!([idx, val_prefix, handle, val_body.len()]));
    }
    let mut local_links = Vec::new();
    for (idx, k) in alias_keys.iter().enumerate() {
        let body = strip_alias_key_prefix(k);
        if let Some(handle) = pinned.lookup(body) {
            local_links.push(json!([idx, handle]));
        }
    }
    Ok((mem::take(cursor).handles, local_links))
}

pub(super) fn pack_value_vec_batch(
    list: &[Value],
    pos: usize,
    room: usize,
) -> (Vec<Value>, usize, usize) {
    let mut out = Vec::new();
    let mut idx = pos;
    let mut used = 0_usize;
    while let Some(v) = list.get(idx) {
        let cost = json_value_utf8_bytes(v).saturating_add(1);
        if used.saturating_add(cost) > room {
            break;
        }
        out.push(v.clone());
        used = used.saturating_add(cost);
        idx = idx.saturating_add(1);
    }
    (out, idx, used)
}

#[cfg(test)]
pub(super) fn parse_signed_handle(v: &Value, local_len: usize, pinned_len: usize) -> Option<i32> {
    let h: i32 = serde_json::from_value(v.clone()).ok()?;
    if h < 0 {
        let idx = usize::try_from(h.checked_neg()?.checked_sub(1)?).ok()?;
        (idx < pinned_len).then_some(h)
    } else {
        let idx = usize::try_from(h).ok()?;
        (idx < local_len).then_some(h)
    }
}

pub(super) type StageInputPack = (
    Vec<String>,
    Vec<Value>,
    Vec<Value>,
    usize,
    usize,
    usize,
    usize,
);

pub(super) fn pack_stage_inputs_only(inputs: &StageInputs, req_room: usize) -> StageInputPack {
    let (seen, next_seen, u_s) = pack_str_batch(&inputs.seen, inputs.seen_pos, req_room);
    let (local_links, next_link, u_l) = pack_value_vec_batch(
        &inputs.local_links,
        inputs.link_pos,
        req_room.saturating_sub(u_s),
    );
    let (alias_handles, next_alias, u_a) = pack_value_vec_batch(
        &inputs.alias_handles,
        inputs.alias_pos,
        req_room.saturating_sub(u_s).saturating_sub(u_l),
    );
    (
        seen,
        alias_handles,
        local_links,
        next_seen,
        next_alias,
        next_link,
        u_s.saturating_add(u_l).saturating_add(u_a),
    )
}

pub(super) fn pack_items_inputs(inputs: &StageInputs, avail: usize) -> ItemsPick {
    let req_room = avail.saturating_sub(MIN_PAGE_ROOM);
    let (seen, alias_handles, local_links, next_seen, next_alias, next_link, used) =
        pack_stage_inputs_only(inputs, req_room);
    let unchanged = next_seen == inputs.seen_pos
        && next_alias == inputs.alias_pos
        && next_link == inputs.link_pos;
    if inputs.has_remaining() && unchanged {
        return if req_room < MIN_LARGE_KEY_ROOM {
            ItemsPick::Pending
        } else {
            ItemsPick::Failed
        };
    }
    let max_bytes = avail.saturating_sub(used);
    if max_bytes < MIN_PAGE_ROOM {
        return ItemsPick::Pending;
    }
    let has_more = next_seen < inputs.seen.len()
        || next_alias < inputs.alias_handles.len()
        || next_link < inputs.local_links.len();
    let input_edge = if has_more {
        InputEdge::More
    } else {
        InputEdge::Done
    };
    ItemsPick::Ready(ItemsBatch {
        seen,
        alias_handles,
        local_ext_links: local_links,
        next_seen,
        next_alias,
        next_link,
        input_edge,
        max_bytes,
    })
}

#[derive(Default)]
pub(super) struct StageInputs {
    pub(super) seen: Vec<String>,
    pub(super) seen_pos: usize,
    pub(super) alias_handles: Vec<Value>,
    pub(super) alias_pos: usize,
    pub(super) local_links: Vec<Value>,
    pub(super) link_pos: usize,
}

impl StageInputs {
    pub(super) const fn new(
        seen: Vec<String>,
        alias_handles: Vec<Value>,
        local_links: Vec<Value>,
    ) -> Self {
        Self {
            seen,
            seen_pos: 0,
            alias_handles,
            alias_pos: 0,
            local_links,
            link_pos: 0,
        }
    }

    pub(super) const fn has_remaining(&self) -> bool {
        self.seen_pos < self.seen.len()
            || self.alias_pos < self.alias_handles.len()
            || self.link_pos < self.local_links.len()
    }

    pub(super) fn advance(&mut self, next_seen: usize, next_alias: usize, next_link: usize) {
        self.seen_pos = next_seen;
        self.alias_pos = next_alias;
        self.link_pos = next_link;
        clear_if_consumed(&mut self.seen, &mut self.seen_pos);
        clear_if_consumed(&mut self.alias_handles, &mut self.alias_pos);
        clear_if_consumed(&mut self.local_links, &mut self.link_pos);
    }
}

#[cfg(not(test))]
pub(super) const fn settle_stage_hash(
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    hash_res: BudgetReservation,
    hash_need: usize,
    hashed: usize,
) {
    let mode = if hashed <= hash_need {
        SettleMode::Exact
    } else {
        SettleMode::Conservative
    };
    budget.settle_hash(hash_res, hashed, mode);
    record_js_digest_metrics(metrics, hashed);
}

#[cfg(test)]
pub(super) fn settle_stage_hash(
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    hash_res: BudgetReservation,
    hash_need: usize,
    hashed: usize,
) {
    let mode = if hashed <= hash_need {
        SettleMode::Exact
    } else {
        SettleMode::Conservative
    };
    budget.settle_hash(hash_res, hashed, mode);
    record_js_digest_metrics(metrics, hashed);
}

pub(super) enum ExchangeStep {
    Pending,
    Failed,
    Ok(Value),
}

pub(super) fn exchange_max_bytes(
    world: &mut InstallationWorld,
    route_meta: RouteMeta<'_>,
    mut req: Value,
    max_bytes: usize,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> ExchangeStep {
    let req_need = exact_req_cap(route_meta, "", &req);
    let want_resp = max_bytes.saturating_add(RESP_WIRE_OVERHEAD);
    let Some(caps) = split_caps(budget.encode_rem(), req_need, want_resp) else {
        return ExchangeStep::Pending;
    };
    if caps.1 < MIN_PAGE_ROOM.saturating_add(RESP_WIRE_OVERHEAD) {
        return ExchangeStep::Pending;
    }
    clamp_req_max_bytes(&mut req, caps.1);
    call_staged_bounded(
        world,
        (route_meta, String::new(), &req),
        caps,
        (budget, metrics),
    )
    .map_or(ExchangeStep::Failed, ExchangeStep::Ok)
}

pub(super) struct OpenState {
    pub(super) high_water: u64,
    pub(super) read_offset: u64,
    pub(super) request: RequestId,
    pub(super) verify: Option<VerifyPass>,
    pub(super) deferred: Option<Box<DeferredRangeSuffix>>,
    pub(super) pending_reduce: Option<RangeReducerPass>,
    pub(super) page_builder: Option<PageBuilder>,
}

impl OpenState {
    pub(super) const fn new(high_water: u64, request: RequestId) -> Self {
        Self {
            high_water,
            read_offset: 0,
            request,
            verify: None,
            deferred: None,
            pending_reduce: None,
            page_builder: None,
        }
    }

    pub(super) fn step_verify(
        &mut self,
        at: &Transcript,
        (file_id, prefix_digest): (FileIdentity, &str),
        validated_stamp: &mut FileStamp,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StampCheck {
        let Some(mut pass) = self.verify.take() else {
            return StampCheck::Failed;
        };
        match pass.step(at, file_id, prefix_digest, (budget, metrics)) {
            VerifyOutcome::Pending => {
                self.verify = Some(pass);
                StampCheck::Pending
            }
            VerifyOutcome::Verified(ok) => {
                *validated_stamp = ok;
                self.high_water = self.high_water.min(ok.size());
                StampCheck::Pending
            }
            VerifyOutcome::Failed => StampCheck::Failed,
        }
    }

    pub(super) fn reconcile_stamp(
        &mut self,
        at: &Transcript,
        (file_id, prefix_digest): (FileIdentity, &str),
        validated_stamp: &mut FileStamp,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StampCheck {
        if self.verify.is_some() {
            return self.step_verify(
                at,
                (file_id, prefix_digest),
                validated_stamp,
                (budget, metrics),
            );
        }
        let Some(cur) = at.stamp() else {
            return StampCheck::Failed;
        };
        if cur.id() != file_id || cur.size() < self.read_offset || cur.size() > MAX_BYTES {
            return StampCheck::Failed;
        }
        if cur == *validated_stamp {
            return StampCheck::Clean;
        }
        self.deferred = None;
        self.pending_reduce = None;
        if self.read_offset == 0 {
            *validated_stamp = cur;
            self.high_water = self.high_water.min(cur.size());
            return StampCheck::Clean;
        }
        self.verify = Some(VerifyPass::new(cur, self.read_offset));
        self.step_verify(
            at,
            (file_id, prefix_digest),
            validated_stamp,
            (budget, metrics),
        )
    }

    pub(super) fn handle_stamp_change(
        &mut self,
        file_id: FileIdentity,
        validated_stamp: &mut FileStamp,
        stamp: FileStamp,
    ) -> Option<bool> {
        self.deferred = None;
        self.pending_reduce = None;
        if stamp.id() != file_id || stamp.size() < self.read_offset || stamp.size() > MAX_BYTES {
            return None;
        }
        if self.read_offset > 0 {
            self.verify = Some(VerifyPass::new(stamp, self.read_offset));
            return Some(true);
        }
        *validated_stamp = stamp;
        self.high_water = self.high_water.min(stamp.size());
        Some(true)
    }
}

pub(super) fn adopt_verified_stamp_for_stream(s: &mut Stream, verified: FileStamp) {
    let stale_def = |def: &DeferredRangeSuffix| !def.matches(verified, s.committed_end);
    if s.tail_deferred.as_deref().is_some_and(stale_def) {
        s.tail_deferred = None;
    }
    if verified != s.validated_stamp {
        s.tail_reduce = None;
        s.invalidate_dirty_index();
        s.source_cache.reset_for_stamp(verified);
    }
    if verified.size() <= s.committed_end || s.incomplete.is_some_and(|w| w.stamp != verified) {
        s.incomplete = None;
    }
    if verified != s.validated_stamp || verified.size() > s.committed_end {
        s.recheck_incomplete = if verified.size() > s.committed_end {
            IncompleteRecheck::Pending
        } else {
            IncompleteRecheck::Idle
        };
    }
    s.validated_stamp = verified;
}

pub(super) fn assemble_resume_page(
    r: &mut ResumeState,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> Option<Poll<Page>> {
    let base = r
        .staged_sent
        .saturating_sub(u64::try_from(r.staged_log.len()).unwrap_or(u64::MAX));
    let env = r.env.as_ref()?;
    if r.from_off < base {
        return None;
    }
    if r.frame_sink.is_none() {
        r.frame_sink = FrameSink::new(
            env,
            r.staged_sent,
            PageEnd::Complete,
            mem::take(&mut r.delta_encoded).into_values(),
        );
        r.delta_total_bytes = 0;
    }
    let sink = r.frame_sink.as_mut()?;
    #[cfg(test)]
    return Some(sink.step(env, budget, metrics, env.retained_bytes()));
    #[cfg(not(test))]
    Some(sink.step(env, budget, metrics, 0))
}
