use super::attach_transcript::Transcript;
use super::conversation_budget::{BudgetReservation, SettleMode, TurnBudget};
use super::conversation_endpoint::Page;
use super::conversation_history_compact::{
    CompactHistoryItem, CompactItemId, CompactLookupCursor, StringInterner,
    clamp_incoming_after_pools, clear_if_consumed, fold_one_compact_item, incoming_room_for_budget,
    pack_compact_item_meta_batch, stage_pools_bytes,
};
use super::conversation_history_index::{
    AliasDelta, ChunkLines, ChunkStep, HistoryIndex, HistoryMetrics, IncompleteRecheck, LineSpill,
    MAX_BYTES, MAX_CHUNK_KEYS, MAX_KEY_BYTES, PAGE_BYTES, PageEnd, StampCheck, VerifyOutcome,
    VerifyPass, json_u64, read_chunk_step,
};
use super::conversation_history_reduce::ChunkReducerPass;
use super::conversation_history_resume::ResumeState;
use super::conversation_history_stage::{
    AccumDelta, InputEdge, ItemsBatch, ItemsPick, MIN_LARGE_KEY_ROOM, MIN_PAGE_ROOM,
    RESP_WIRE_OVERHEAD, ReduceBatch, ReduceDelta, ReduceLimits, ReducePick, RouteMeta, StagePick,
    base_req_bytes, call_staged_bounded, clamp_req_max_bytes, exact_req_cap, json_str_utf8_bytes,
    json_value_utf8_bytes, pack_str_batch, pick_stage_span_from_rest, record_js_digest_metrics,
    split_caps,
};
use super::conversation_history_state::{MAX_LOG, Stream};
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use super::conversation_page_writer::{FrameSink, PageBuilder, SnapshotEnvelope};
use super::runner_impl::InstallationWorld;
use core::mem;
use core::task::Poll;
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use telar_powers::files::{FileIdentity, FileStamp};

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
    let res = r
        .delta_total_bytes
        .saturating_add(r.staged_index.meta_bytes);
    let _ = (used, max_changes, empty_prev, wire, res);
    ReduceLimits {
        item_max_changes: None,
        item_max_incoming_bytes: None,
        max_changes: usize::MAX,
        max_change_bytes: None,
        max_incoming_bytes: incoming_room_for_budget(0),
        inline_changes: false,
    }
}

pub(super) fn reply_limits(
    mut limits: ReduceLimits,
    out: &Value,
    (open, delta, pools): (Option<&OpenRetire<'_>>, &AccumDelta, PoolRef<'_>),
) -> ReduceLimits {
    limits.max_incoming_bytes = clamp_incoming_after_pools(
        limits.max_incoming_bytes,
        stage_pools_bytes(pools.0, pools.1, delta),
    );
    let count = out.get("changeCount").and_then(json_u64).unwrap_or(0);
    if count <= u64::try_from(limits.max_changes).unwrap_or(0)
        && let Some(w) = open.and_then(|o| o.window.as_ref())
    {
        limits.max_change_bytes = Some(w.remaining(delta, pools, count).unwrap_or(0));
    }
    limits
}

pub(super) struct ResumeWindow<'a> {
    pub(super) previous: &'a BTreeMap<usize, Vec<u8>>,
    pub(super) sent: u64,
    pub(super) frame: &'a SnapshotEnvelope,
}

impl ResumeWindow<'_> {
    fn remaining(&self, delta: &AccumDelta, pools: PoolRef<'_>, count: u64) -> Option<usize> {
        let mut changed = BTreeSet::new();
        let mut room = self
            .frame
            .max_body_len(self.sent.checked_add(count)?, PageEnd::Complete);
        for d in &delta.item_delta_compact {
            if changed.insert(usize::try_from(d.order).ok()?) {
                let id = CompactItemId::from_compact_ref(d.item_ref, pools.0, pools.1)?;
                let anchor = id.anchor_arc();
                let escaped = id
                    .expanded_len()
                    .saturating_sub(anchor.len())
                    .saturating_add(json_str_utf8_bytes(anchor));
                room = room.saturating_sub(escaped);
            }
        }
        let mut items = changed.len();
        for (ord, body) in self.previous {
            if !changed.contains(ord) {
                room = room.saturating_sub(body.len());
                items = items.saturating_add(1);
            }
        }
        Some(room.saturating_sub(items.saturating_sub(1)))
    }
}

pub(super) struct OpenRetire<'a> {
    pub(super) window: Option<ResumeWindow<'a>>,
    pub(super) items: &'a mut [Arc<CompactHistoryItem>],
    pub(super) retired: &'a mut BTreeSet<usize>,
}

pub(super) fn retire_replaced_open_items(
    open: &mut OpenRetire<'_>,
    delta: &ReduceDelta,
    (str_pool, pinned): PoolRef<'_>,
) -> Option<()> {
    let mut to_retire = Vec::new();
    for d in &delta.item_delta_compact {
        let id = CompactItemId::from_compact_ref(d.item_ref, str_pool, pinned)?;
        let ord = usize::try_from(d.order).ok()?;
        if let Some(existing) = open.items.get(ord) {
            if existing.id != id {
                return None;
            }
            to_retire.push(ord);
        }
    }
    for (raw_id, meta) in &delta.item_delta {
        let ord = usize::try_from(meta.order).ok()?;
        if let Some(existing) = open.items.get(ord) {
            if existing.id.to_string_id() != *raw_id {
                return None;
            }
            to_retire.push(ord);
        }
    }
    let mut changed = false;
    for ord in to_retire {
        if let Some(slot) = open.items.get_mut(ord)
            && !slot.text.is_empty()
        {
            *slot = Arc::new(slot.without_text());
            open.retired.insert(ord);
            changed = true;
        }
    }
    #[cfg(test)]
    if changed {
        live_ledger::set_stream_items(open.items, &[]);
    }
    #[cfg(not(test))]
    let _ = changed;
    Some(())
}

pub(super) fn all_retired_replaced(
    retired: &BTreeSet<usize>,
    changes: &[CompactHistoryItem],
) -> bool {
    if retired.is_empty() {
        return true;
    }
    let present: BTreeSet<usize> = changes
        .iter()
        .filter_map(|c| usize::try_from(c.order).ok())
        .collect();
    retired.iter().all(|ord| present.contains(ord))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum IncompleteReduceDecision {
    Continue,
    Pending,
    PendingOrFail,
}

pub(super) fn continue_incomplete_reduce_decision(
    (input_edge, hashing_done): (InputEdge, bool),
    (hashed, added, hash_rem): (usize, usize, usize),
) -> IncompleteReduceDecision {
    if input_edge == InputEdge::More {
        return IncompleteReduceDecision::Continue;
    }
    if !hashing_done {
        return if hash_rem < 4 || hashed == 0 {
            IncompleteReduceDecision::Pending
        } else {
            IncompleteReduceDecision::Continue
        };
    }
    if added == 0 {
        IncompleteReduceDecision::PendingOrFail
    } else {
        IncompleteReduceDecision::Continue
    }
}

pub(super) type PoolRef<'a> = (&'a [Arc<str>], &'a PinnedPool);
pub(super) type PoolMut<'a> = (&'a mut Vec<Arc<str>>, &'a PinnedPool);
pub(super) type AliasHandleLists = (Vec<Value>, Vec<Value>);
pub(super) type ChunkReadState<'a> = (
    &'a mut Option<Box<DeferredSuffix>>,
    &'a mut Option<LineSpill>,
    &'a Sha256,
);

#[derive(Debug, Default, Clone)]
pub(super) struct PinnedPool {
    strings: Vec<Arc<str>>,
    by_str: BTreeMap<Arc<str>, i32>,
}

impl PinnedPool {
    pub(super) fn pin(&mut self, s: Arc<str>) -> Option<i32> {
        if let Some(&h) = self.by_str.get(s.as_ref()) {
            return Some(h);
        }
        let idx = i32::try_from(self.strings.len()).ok()?;
        let handle = idx.checked_add(1)?.checked_neg()?;
        self.strings.push(Arc::clone(&s));
        self.by_str.insert(s, handle);
        Some(handle)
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

    pub(super) const fn len(&self) -> usize {
        self.strings.len()
    }

    pub(super) fn strings(&self) -> &[Arc<str>] {
        &self.strings
    }
}

pub(super) struct DeferredSuffix {
    pub(super) stamp: FileStamp,
    pub(super) base_offset: u64,
    pub(super) bytes: Vec<u8>,
    pub(super) line_ends: Vec<usize>,
    pub(super) line_hashers: Vec<Sha256>,
    pub(super) has_more_before_limit: bool,
    pub(super) trailing_incomplete: Option<u64>,
}

impl DeferredSuffix {
    pub(super) fn matches(&self, stamp: FileStamp, offset: u64) -> bool {
        self.stamp == stamp && self.base_offset == offset && !self.line_ends.is_empty()
    }

    pub(super) fn into_chunk_lines(self) -> Option<ChunkLines> {
        let cut = *self.line_ends.last()?;
        let new_hasher = self.line_hashers.last()?.clone();
        let lines = u64::try_from(self.line_ends.len()).ok()?;
        let new_end = self
            .base_offset
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        Some(ChunkLines {
            bytes: self.bytes,
            cut,
            lines,
            stamp: self.stamp,
            base_offset: self.base_offset,
            new_end,
            new_hasher,
            line_ends: self.line_ends,
            line_hashers: self.line_hashers,
            has_more_before_limit: self.has_more_before_limit,
            trailing_incomplete: self.trailing_incomplete,
            deferred: None,
        })
    }

    #[cfg(test)]
    pub(super) const fn retained_bytes(&self) -> usize {
        self.bytes
            .len()
            .saturating_add(self.line_ends.len().saturating_mul(size_of::<usize>()))
            .saturating_add(self.line_hashers.len().saturating_mul(112))
    }
}

pub(super) fn seal_chunk_prefix(cl: &mut ChunkLines, admitted_lines: u64) -> Option<()> {
    let keep = usize::try_from(admitted_lines).ok()?;
    if keep == 0 || keep > cl.line_ends.len() {
        return None;
    }
    if keep == cl.line_ends.len() {
        cl.bytes.clear();
        cl.bytes.shrink_to_fit();
        cl.deferred = None;
        return Some(());
    }
    let commit_cut = *cl.line_ends.get(keep.checked_sub(1)?)?;
    let commit_hasher = cl.line_hashers.get(keep.checked_sub(1)?)?.clone();
    let commit_end = cl
        .base_offset
        .saturating_add(u64::try_from(commit_cut).unwrap_or(u64::MAX));
    let suffix_bytes = cl.bytes.get(commit_cut..cl.cut)?.to_vec();
    let mut suffix_ends = Vec::with_capacity(cl.line_ends.len().saturating_sub(keep));
    for &end in cl.line_ends.get(keep..)? {
        suffix_ends.push(end.checked_sub(commit_cut)?);
    }
    let suffix_hashers = cl.line_hashers.get(keep..)?.to_vec();
    cl.deferred = Some(Box::new(DeferredSuffix {
        stamp: cl.stamp,
        base_offset: commit_end,
        bytes: suffix_bytes,
        line_ends: suffix_ends,
        line_hashers: suffix_hashers,
        has_more_before_limit: cl.has_more_before_limit,
        trailing_incomplete: cl.trailing_incomplete,
    }));
    cl.bytes.clear();
    cl.bytes.shrink_to_fit();
    cl.cut = commit_cut;
    cl.lines = admitted_lines;
    cl.new_end = commit_end;
    cl.new_hasher = commit_hasher;
    cl.line_ends.truncate(keep);
    cl.line_hashers.truncate(keep);
    cl.has_more_before_limit = true;
    cl.trailing_incomplete = None;
    Some(())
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

pub(super) fn build_alias_handles(
    index: &HistoryIndex,
    alias_keys: &[String],
    pinned: &mut PinnedPool,
    metrics: &mut HistoryMetrics,
) -> Option<AliasHandleLists> {
    let mut alias_handles = Vec::new();
    for (idx, k) in alias_keys.iter().enumerate() {
        metrics.key_visits = metrics.key_visits.saturating_add(1);
        let Some(val) = index.aliases.get(k) else {
            continue;
        };
        let (val_prefix, val_body) = split_alias_value(k, val);
        let arc = index
            .interner
            .get_arc(val_body)
            .unwrap_or_else(|| Arc::from(val_body));
        let handle = pinned.pin(arc)?;
        alias_handles.push(json!([idx, val_prefix, handle, val_body.len()]));
    }
    let mut local_links = Vec::new();
    for (idx, k) in alias_keys.iter().enumerate() {
        let body = strip_alias_key_prefix(k);
        if let Some(handle) = pinned.lookup(body) {
            local_links.push(json!([idx, handle]));
        }
    }
    Some((alias_handles, local_links))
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

fn format_prefixed(prefix: &str, body: &str) -> Option<String> {
    let out = if prefix.is_empty() {
        body.to_owned()
    } else {
        format!("{prefix}:{body}")
    };
    (out.len() <= MAX_KEY_BYTES).then_some(out)
}

pub(super) fn read_compact_alias_deltas(
    v: &Value,
    local_pool: &[Arc<str>],
    pinned: &PinnedPool,
) -> Option<AliasDelta> {
    let arr = v.as_array()?;
    if arr.len() > MAX_CHUNK_KEYS {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let tuple = entry.as_array()?;
        if tuple.len() != 4 {
            return None;
        }
        let kp = tuple.first()?.as_str()?;
        let kh = parse_signed_handle(tuple.get(1)?, local_pool.len(), pinned.len())?;
        let vp = tuple.get(2)?.as_str()?;
        let vh = parse_signed_handle(tuple.get(3)?, local_pool.len(), pinned.len())?;
        let key_body = pinned.resolve(kh, local_pool)?;
        let val_body = pinned.resolve(vh, local_pool)?;
        let key = format_prefixed(kp, key_body)?;
        let val = format_prefixed(vp, val_body)?;
        out.push((key, val));
    }
    Some(out)
}

pub(super) fn validate_fold_item_ids(
    existing: &[CompactItemId],
    changes: &[CompactHistoryItem],
) -> Option<()> {
    let mut appended: Vec<&CompactItemId> = Vec::new();
    for item in changes {
        let order = usize::try_from(item.order).ok()?;
        let total = existing.len().saturating_add(appended.len());
        if let Some(slot) = existing.get(order) {
            if *slot != item.id {
                return None;
            }
        } else if order < total {
            let idx = order.checked_sub(existing.len())?;
            if appended.get(idx).copied() != Some(&item.id) {
                return None;
            }
        } else if order == total {
            appended.push(&item.id);
        } else {
            return None;
        }
    }
    Some(())
}

pub(super) fn fold_one_item_id(
    item_ids: &mut Vec<CompactItemId>,
    id: CompactItemId,
    order: u64,
) -> Option<usize> {
    let ord = usize::try_from(order).ok()?;
    let len = item_ids.len();
    match item_ids.get(ord) {
        Some(existing) if *existing == id => Some(ord),
        None if ord == len => {
            item_ids.push(id);
            Some(ord)
        }
        Some(_) | None => None,
    }
}

struct PackedHead {
    seen: Vec<String>,
    alias_handles: Vec<Value>,
    local_links: Vec<Value>,
    next_seen: usize,
    next_alias: usize,
    next_link: usize,
    used: usize,
}

impl PackedHead {
    fn pack(inputs: &StageInputs, req_room: usize) -> Self {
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
        Self {
            seen,
            alias_handles,
            local_links,
            next_seen,
            next_alias,
            next_link,
            used: u_s.saturating_add(u_l).saturating_add(u_a),
        }
    }

    const fn unchanged(&self, inputs: &StageInputs) -> bool {
        self.next_seen == inputs.seen_pos
            && self.next_alias == inputs.alias_pos
            && self.next_link == inputs.link_pos
    }

    const fn has_more(&self, inputs: &StageInputs) -> bool {
        self.next_seen < inputs.seen.len()
            || self.next_alias < inputs.alias_handles.len()
            || self.next_link < inputs.local_links.len()
    }
}

pub(super) fn pack_reduce_inputs(
    inputs: &StageInputs,
    (index, cursor, pinned): (&HistoryIndex, CompactLookupCursor<'_>, &mut PinnedPool),
    (avail, hash_cap, hashing_done): (usize, usize, bool),
    metrics: &mut HistoryMetrics,
) -> ReducePick {
    let has_inputs = inputs.has_remaining() || cursor.pos < cursor.item_refs.len();
    let req_room = avail.saturating_sub(MIN_PAGE_ROOM);
    let head = PackedHead::pack(inputs, req_room);
    let ib = pack_compact_item_meta_batch(
        index,
        cursor,
        pinned,
        req_room.saturating_sub(head.used),
        metrics,
    );
    if ib.failed {
        return ReducePick::Failed;
    }
    let meta_unchanged = ib.next == cursor.pos;
    if has_inputs && head.unchanged(inputs) && meta_unchanged {
        return if req_room < MIN_LARGE_KEY_ROOM {
            ReducePick::Pending
        } else {
            ReducePick::Failed
        };
    }
    let input_edge = if head.has_more(inputs) || ib.next < cursor.item_refs.len() {
        InputEdge::More
    } else {
        InputEdge::Done
    };
    if input_edge == InputEdge::Done && !hashing_done && hash_cap < 4 {
        return ReducePick::Pending;
    }
    let max_bytes = avail.saturating_sub(head.used.saturating_add(ib.used));
    if max_bytes < MIN_PAGE_ROOM {
        return ReducePick::Pending;
    }
    ReducePick::Ready(ReduceBatch {
        seen: head.seen,
        alias_handles: head.alias_handles,
        local_ext_links: head.local_links,
        owner_pool: ib.owner_pool,
        item_meta: ib.item_meta,
        next_seen: head.next_seen,
        next_alias: head.next_alias,
        next_link: head.next_link,
        next_item_ref: ib.next,
        input_edge,
        hashing_done,
        hash_cap,
        max_bytes,
    })
}

pub(super) fn pack_items_inputs(inputs: &StageInputs, avail: usize) -> ItemsPick {
    let req_room = avail.saturating_sub(MIN_PAGE_ROOM);
    let head = PackedHead::pack(inputs, req_room);
    if inputs.has_remaining() && head.unchanged(inputs) {
        return if req_room < MIN_LARGE_KEY_ROOM {
            ItemsPick::Pending
        } else {
            ItemsPick::Failed
        };
    }
    let max_bytes = avail.saturating_sub(head.used);
    if max_bytes < MIN_PAGE_ROOM {
        return ItemsPick::Pending;
    }
    let input_edge = if head.has_more(inputs) {
        InputEdge::More
    } else {
        InputEdge::Done
    };
    ItemsPick::Ready(ItemsBatch {
        seen: head.seen,
        alias_handles: head.alias_handles,
        local_ext_links: head.local_links,
        next_seen: head.next_seen,
        next_alias: head.next_alias,
        next_link: head.next_link,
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
    clamp_req_max_bytes(&mut req, caps.1);
    call_staged_bounded(world, (route_meta, "", &req), caps, (budget, metrics))
        .map_or(ExchangeStep::Failed, ExchangeStep::Ok)
}

pub(super) fn pick_stage_span_for_chunk(
    cl: Option<&ChunkLines>,
    (stage_id, pos): (&str, usize),
    route_meta: RouteMeta<'_>,
    budget: &TurnBudget,
) -> StagePick {
    let Some(cl) = cl else {
        return StagePick::Failed;
    };
    let Some(raw) = cl.bytes.get(..cl.cut) else {
        return StagePick::Failed;
    };
    let Ok(transcript) = str::from_utf8(raw) else {
        return StagePick::Failed;
    };
    let Some(rest) = transcript.get(pos..) else {
        return StagePick::Failed;
    };
    let req_fixed = base_req_bytes(route_meta)
        .saturating_add(224)
        .saturating_add(json_str_utf8_bytes(stage_id));
    let avail = budget.encode_rem().saturating_sub(req_fixed);
    let max_hash = budget.hash_rem().saturating_sub(1);
    pick_stage_span_from_rest(
        (pos, transcript.len(), raw.len()),
        rest,
        (req_fixed, avail, max_hash),
    )
}

pub(super) struct OpenState {
    pub(super) high_water: u64,
    pub(super) read_offset: u64,
    pub(super) request: String,
    pub(super) verify: Option<VerifyPass>,
    pub(super) spill: Option<LineSpill>,
    pub(super) deferred: Option<Box<DeferredSuffix>>,
    pub(super) pending_reduce: Option<ChunkReducerPass>,
    pub(super) retired_orders: BTreeSet<usize>,
    pub(super) force_verify: bool,
    pub(super) page_builder: Option<PageBuilder>,
}

impl OpenState {
    pub(super) const fn new(high_water: u64, request: String) -> Self {
        Self {
            high_water,
            read_offset: 0,
            request,
            verify: None,
            spill: None,
            deferred: None,
            pending_reduce: None,
            retired_orders: BTreeSet::new(),
            force_verify: false,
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
                self.force_verify = false;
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
        if cur == *validated_stamp && !self.force_verify {
            return StampCheck::Clean;
        }
        if !self.retired_orders.is_empty() {
            if self.pending_reduce.is_none() {
                return StampCheck::Failed;
            }
            self.force_verify = true;
            return StampCheck::Clean;
        }
        self.spill = None;
        self.deferred = None;
        self.pending_reduce = None;
        if self.read_offset == 0 {
            *validated_stamp = cur;
            self.force_verify = false;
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
        if !self.retired_orders.is_empty() {
            return None;
        }
        self.spill = None;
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
        self.force_verify = false;
        self.high_water = self.high_water.min(stamp.size());
        Some(true)
    }
}

pub(super) fn read_or_take_deferred(
    at: &Transcript,
    (file_id, validated_stamp): (FileIdentity, FileStamp),
    (offset, limit): (u64, u64),
    (deferred, spill, prefix_hasher): ChunkReadState<'_>,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> ChunkStep {
    if let Some(def) = deferred.take()
        && def.matches(validated_stamp, offset)
        && let Some(cl) = def.into_chunk_lines()
    {
        return ChunkStep::Lines(Box::new(cl));
    }
    read_chunk_step(
        at,
        (file_id, validated_stamp),
        (offset, limit),
        (spill, prefix_hasher),
        (budget, metrics),
    )
}

pub(super) fn fold_item_ids(
    item_ids: &mut Vec<CompactItemId>,
    changes: Vec<CompactHistoryItem>,
    interner: &mut StringInterner,
) -> Option<()> {
    for item in changes {
        let id = item.id.re_intern(interner);
        let _ = fold_one_item_id(item_ids, id, item.order)?;
    }
    Some(())
}

pub(super) fn compute_seed_orders(
    log: &VecDeque<(CompactItemId, usize)>,
    sent: u64,
    from_off: u64,
) -> BTreeSet<usize> {
    let base = sent.saturating_sub(u64::try_from(log.len()).unwrap_or(u64::MAX));
    if from_off < base || from_off >= sent {
        return BTreeSet::new();
    }
    let skip = usize::try_from(from_off.saturating_sub(base)).unwrap_or(log.len());
    log.iter().skip(skip).map(|(_, ord)| *ord).collect()
}

pub(super) fn fold_compact_items_filtered(
    items: &mut Vec<Arc<CompactHistoryItem>>,
    changes: Vec<CompactHistoryItem>,
    keep_bodies: &BTreeSet<usize>,
    interner: &mut StringInterner,
) -> Option<()> {
    for mut item in changes {
        let keep = usize::try_from(item.order).is_ok_and(|ord| keep_bodies.contains(&ord));
        if !keep {
            item.text.clear();
            item.text.shrink_to_fit();
        }
        let shared = item.re_intern_id(interner);
        let _ = fold_one_compact_item(items, shared)?;
    }
    Some(())
}

pub(super) fn adopt_verified_stamp_for_stream(s: &mut Stream, verified: FileStamp) {
    let stale_spill = |sp: &LineSpill| !sp.matches(verified, s.committed_end);
    let stale_def = |def: &DeferredSuffix| !def.matches(verified, s.committed_end);
    if s.tail_spill.as_ref().is_some_and(stale_spill) {
        s.tail_spill = None;
    }
    if s.tail_deferred.as_deref().is_some_and(stale_def) {
        s.tail_deferred = None;
    }
    if verified != s.validated_stamp {
        s.tail_reduce = None;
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
    if !r.retired_orders.is_empty() || r.from_off < base {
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
    return sink.step(env, budget, metrics, env.retained_bytes());
    #[cfg(not(test))]
    sink.step(env, budget, metrics, 0)
}
