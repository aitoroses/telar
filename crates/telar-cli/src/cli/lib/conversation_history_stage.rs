#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{SettleMode, TURN_ENCODE_CAP, TURN_HASH_CAP, TurnBudget};
use super::conversation_history_batch::{PinnedPool, PoolMut, read_compact_alias_deltas};
#[cfg(test)]
use super::conversation_history_compact::ArcByteTracker;
#[cfg(test)]
use super::conversation_history_compact::parse_inline_changes_bounded;
use super::conversation_history_compact::{
    CompactHistoryItem, CompactItemDelta, CompactItemId, CompactRole, check_done_byte_limits,
    extend_str_pool, parse_inline_changes_moving, read_compact_item_deltas,
};
use super::conversation_history_index::{
    AliasDelta, ChunkLines, CompactDeltaApply, HistoryIndex, HistoryMetrics, ItemDelta, json_u64,
    read_alias_delta, read_item_delta, read_str_list,
};
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use super::js_transport::JsTransport;
use super::runner_impl::InstallationWorld;
#[cfg(test)]
use core::hint::black_box;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub(super) const REQ_WIRE_OVERHEAD: usize = 192;
pub(super) const RESP_WIRE_OVERHEAD: usize = 96;
pub(super) const STAGE_ACK_RESP: usize = 160;
pub(super) const FINAL_MIN_RESP: usize = 1_024;
pub(super) const MIN_STAGE_ROOM: usize = 512;
pub(super) const MIN_PAGE_ROOM: usize = 1_024;
pub(super) const MIN_LARGE_KEY_ROOM: usize = 65_536;
pub(super) const STAGE_FRAG_CAP: usize = 262_144;
pub(super) const STAGE_FRAG_TIGHT: usize = 16_384;
pub(super) const MAX_TRACKED_STAGES: usize = 64;

pub(super) type RouteMeta<'a> = (&'a Value, &'a str, &'a str);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StageEdge {
    More,
    Final,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum InputEdge {
    More,
    Done,
}

pub(super) struct StageSpan {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) edge: StageEdge,
    pub(super) raw_len: usize,
    pub(super) max_bytes: Option<usize>,
}

pub(super) enum StagePick {
    Ready(StageSpan),
    Pending,
    Failed,
}

pub(super) struct ReduceBatch {
    pub(super) seen: Vec<String>,
    pub(super) alias_handles: Vec<Value>,
    pub(super) local_ext_links: Vec<Value>,
    pub(super) owner_pool: Vec<String>,
    pub(super) item_meta: Vec<Value>,
    pub(super) next_seen: usize,
    pub(super) next_alias: usize,
    pub(super) next_link: usize,
    pub(super) next_item_ref: usize,
    pub(super) input_edge: InputEdge,
    pub(super) hashing_done: bool,
    pub(super) hash_cap: usize,
    pub(super) max_bytes: usize,
}

pub(super) enum ReducePick {
    Ready(ReduceBatch),
    Pending,
    Failed,
}

pub(super) struct ItemsBatch {
    pub(super) seen: Vec<String>,
    pub(super) alias_handles: Vec<Value>,
    pub(super) local_ext_links: Vec<Value>,
    pub(super) next_seen: usize,
    pub(super) next_alias: usize,
    pub(super) next_link: usize,
    pub(super) input_edge: InputEdge,
    pub(super) max_bytes: usize,
}

pub(super) enum ItemsPick {
    Ready(ItemsBatch),
    Pending,
    Failed,
}

#[derive(Clone, Copy)]
pub(super) struct ReduceLimits {
    pub(super) item_max_changes: Option<usize>,
    pub(super) item_max_incoming_bytes: Option<usize>,
    pub(super) max_changes: usize,
    pub(super) max_change_bytes: Option<usize>,
    pub(super) max_incoming_bytes: usize,
    pub(super) inline_changes: bool,
}

impl ReduceLimits {
    pub(super) const fn bounded(max_changes: usize, max_incoming_bytes: usize) -> Self {
        Self {
            item_max_changes: None,
            item_max_incoming_bytes: Some(max_incoming_bytes),
            max_changes,
            max_change_bytes: None,
            max_incoming_bytes,
            inline_changes: true,
        }
    }
}

pub(super) enum DoneHeaderCheck {
    Ok(DoneHeader),
    CapacityExceeded,
    Invalid,
}

pub(super) struct DoneHeader {
    pub(super) next_line: u64,
    pub(super) next_order: u64,
    pub(super) inline_changes: Vec<CompactHistoryItem>,
    pub(super) change_count: usize,
    pub(super) incoming_bytes: usize,
}

pub(super) struct ReducedChunk {
    pub(super) cl: ChunkLines,
    pub(super) next_line: u64,
    pub(super) next_order: u64,
    pub(super) str_pool: Vec<Arc<str>>,
    pub(super) pinned: PinnedPool,
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: AliasDelta,
    pub(super) item_delta: ItemDelta,
    pub(super) item_delta_compact: Vec<CompactItemDelta>,
    pub(super) changes: Vec<CompactHistoryItem>,
}

pub(super) type CommittedChunk = (ChunkLines, Vec<CompactHistoryItem>);

impl ReducedChunk {
    pub(super) fn commit_index(self, index: &mut HistoryIndex) -> Option<CommittedChunk> {
        #[cfg(test)]
        {
            live_ledger::set_stream_index(index);
            live_ledger::set_stage_pools(&self);
            live_ledger::set_pull_changes(&self.changes);
            live_ledger::mark_commit_peak();
            if observe::tracking_rust_peaks() {
                let mut before = ArcByteTracker::new();
                before.add_index(index);
                before.add_reduced_chunk(&self);
                observe::record_rust_commit_peak(before.total());
            }
        }
        index.apply_compact_validated(
            (self.next_line, self.next_order),
            (&self.str_pool, &self.pinned),
            CompactDeltaApply {
                seen_delta: self.seen_delta,
                alias_delta: self.alias_delta,
                compact: self.item_delta_compact,
                legacy: self.item_delta,
            },
        )?;
        #[cfg(test)]
        record_commit_peaks_after(index, &self.changes);
        Some((self.cl, self.changes))
    }
}

#[cfg(test)]
fn record_commit_peaks_after(index: &HistoryIndex, changes: &[CompactHistoryItem]) {
    live_ledger::set_stream_index(index);
    live_ledger::clear_owner(live_ledger::OwnerTag::StagePools);
    live_ledger::mark_commit_peak();
    if !observe::tracking_rust_peaks() {
        return;
    }
    let mut after = ArcByteTracker::new();
    after.add_index(index);
    for item in changes {
        after.add_item(item);
    }
    observe::record_rust_commit_peak(after.total());
}

pub(super) enum ReduceStep {
    Pending,
    Done(Box<ReducedChunk>),
    CapacityExceeded,
    Failed,
}

pub(super) struct ReduceDelta {
    pub(super) next_line: u64,
    pub(super) next_order: u64,
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: AliasDelta,
    pub(super) item_delta: ItemDelta,
    pub(super) item_delta_compact: Vec<CompactItemDelta>,
}

#[derive(Clone)]
pub(super) struct DropRoute {
    #[cfg(test)]
    pub(super) seat: String,
    pub(super) profile: Value,
    pub(super) session: String,
    pub(super) cwd: String,
}

#[derive(Clone)]
pub(super) struct StageRecord {
    pub(super) world_gen: u64,
    pub(super) owner: u64,
    pub(super) stage_id: String,
    pub(super) route: DropRoute,
    #[cfg(test)]
    pub(super) bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DropOutcome {
    Confirmed,
    NoBudget,
    Failed,
}

fn fits_single_fresh_stage(rest: &str, req_fixed: usize) -> bool {
    let fresh_hash = TURN_HASH_CAP.saturating_sub(1);
    if rest.len() > fresh_hash {
        return false;
    }
    let fresh_json = TURN_ENCODE_CAP
        .saturating_sub(req_fixed)
        .saturating_sub(FINAL_MIN_RESP)
        .saturating_sub(RESP_WIRE_OVERHEAD)
        .min(STAGE_FRAG_CAP);
    slice_stage_fragment(rest, fresh_hash, fresh_json).0 == rest.len()
}

fn pick_more_stage_span(
    (pos, raw_len, frag_cap): (usize, usize, usize),
    rest: &str,
    (req_fixed, avail, max_hash): (usize, usize, usize),
) -> StagePick {
    let fresh_avail = TURN_ENCODE_CAP.saturating_sub(req_fixed);
    let fresh_hash = TURN_HASH_CAP.saturating_sub(1);
    if pos == 0
        && (avail < fresh_avail || max_hash < fresh_hash)
        && fits_single_fresh_stage(rest, req_fixed)
    {
        return StagePick::Pending;
    }
    let max_json_more = avail
        .saturating_sub(STAGE_ACK_RESP)
        .saturating_sub(RESP_WIRE_OVERHEAD)
        .min(frag_cap);
    if max_json_more < MIN_STAGE_ROOM || max_hash < 4 {
        return StagePick::Pending;
    }
    let (frag_len, _) = slice_stage_fragment(rest, max_hash, max_json_more);
    if frag_len == 0 {
        return if avail >= fresh_avail && max_hash >= fresh_hash {
            StagePick::Failed
        } else {
            StagePick::Pending
        };
    }
    StagePick::Ready(StageSpan {
        start: pos,
        end: pos.saturating_add(frag_len),
        edge: StageEdge::More,
        raw_len,
        max_bytes: None,
    })
}

#[cfg(test)]
pub(super) fn pick_stage_span_from_rest(
    (pos, total_len, raw_len): (usize, usize, usize),
    rest: &str,
    (req_fixed, avail, max_hash): (usize, usize, usize),
) -> StagePick {
    pick_stage_span_from_window(
        (pos, total_len, raw_len, true, STAGE_FRAG_CAP),
        rest,
        (req_fixed, avail, max_hash),
    )
}

pub(super) fn pick_stage_span_from_window(
    (pos, total_len, raw_len, is_tail, frag_cap): (usize, usize, usize, bool, usize),
    rest: &str,
    (req_fixed, avail, max_hash): (usize, usize, usize),
) -> StagePick {
    if pos >= total_len {
        let need = FINAL_MIN_RESP.saturating_add(RESP_WIRE_OVERHEAD);
        if avail < need {
            return StagePick::Pending;
        }
        return StagePick::Ready(StageSpan {
            start: total_len,
            end: total_len,
            edge: StageEdge::Final,
            raw_len,
            max_bytes: Some(avail.saturating_sub(RESP_WIRE_OVERHEAD)),
        });
    }
    if is_tail {
        let max_json_final = avail
            .saturating_sub(FINAL_MIN_RESP)
            .saturating_sub(RESP_WIRE_OVERHEAD)
            .min(frag_cap);
        let (f_end, f_json) = slice_stage_fragment(rest, max_hash, max_json_final);
        if f_end == rest.len() && max_hash >= rest.len() {
            return StagePick::Ready(StageSpan {
                start: pos,
                end: total_len,
                edge: StageEdge::Final,
                raw_len,
                max_bytes: Some(
                    avail
                        .saturating_sub(f_json)
                        .saturating_sub(RESP_WIRE_OVERHEAD),
                ),
            });
        }
    }
    pick_more_stage_span((pos, raw_len, frag_cap), rest, (req_fixed, avail, max_hash))
}

pub(super) fn exact_req_cap(route_meta: RouteMeta<'_>, transcript: &str, req: &Value) -> usize {
    base_req_bytes(route_meta)
        .saturating_add(json_str_utf8_bytes(transcript))
        .saturating_add(json_value_utf8_bytes(req))
        .saturating_add(64)
}

pub(super) fn split_caps(rem: usize, req_need: usize, want_resp: usize) -> Option<(usize, usize)> {
    let req_cap = req_need.min(rem);
    let resp_cap = want_resp.min(rem.saturating_sub(req_cap));
    (req_cap >= req_need && resp_cap > 0).then_some((req_cap, resp_cap))
}

pub(super) fn clamp_req_max_bytes(req: &mut Value, resp_cap: usize) {
    let limit = resp_cap.saturating_sub(RESP_WIRE_OVERHEAD);
    if let Some(obj) = req.as_object_mut()
        && let Some(cur) = obj.get("maxBytes").and_then(json_u64)
        && let Ok(cur_usize) = usize::try_from(cur)
        && cur_usize > limit
    {
        obj.insert(String::from("maxBytes"), json!(limit));
    }
}

#[cfg(test)]
pub(super) fn parse_done_header(
    out: &Value,
    (base_line, base_order, expected_lines): (u64, u64, u64),
    limits: ReduceLimits,
) -> DoneHeaderCheck {
    let (Some(next_line), Some(next_order), Some(raw_inline)) = (
        out.get("line").and_then(json_u64),
        out.get("nextOrder").and_then(json_u64),
        out.get("changes").and_then(Value::as_array),
    ) else {
        return DoneHeaderCheck::Invalid;
    };
    let Some(change_count) = out.get("changeCount").map_or_else(
        || Some(raw_inline.len()),
        |v| json_u64(v).and_then(|n| usize::try_from(n).ok()),
    ) else {
        return DoneHeaderCheck::Invalid;
    };
    if next_line != base_line.saturating_add(expected_lines)
        || next_order < base_order
        || (!raw_inline.is_empty() && raw_inline.len() != change_count)
    {
        return DoneHeaderCheck::Invalid;
    }
    let incoming_bytes = match check_done_byte_limits(out, change_count, limits) {
        Ok(n) => n,
        Err(fail) => return fail,
    };
    match parse_inline_changes_bounded(raw_inline, incoming_bytes) {
        Ok(inline_changes) => DoneHeaderCheck::Ok(DoneHeader {
            next_line,
            next_order,
            inline_changes,
            change_count,
            incoming_bytes,
        }),
        Err(fail) => fail,
    }
}

pub(super) fn parse_done_header_mut(
    out: &mut Value,
    (base_line, base_order, expected_lines): (u64, u64, u64),
    limits: ReduceLimits,
) -> DoneHeaderCheck {
    let (Some(next_line), Some(next_order), Some(inline_len)) = (
        out.get("line").and_then(json_u64),
        out.get("nextOrder").and_then(json_u64),
        out.get("changes").and_then(Value::as_array).map(Vec::len),
    ) else {
        return DoneHeaderCheck::Invalid;
    };
    let Some(change_count) = out.get("changeCount").map_or_else(
        || Some(inline_len),
        |v| json_u64(v).and_then(|n| usize::try_from(n).ok()),
    ) else {
        return DoneHeaderCheck::Invalid;
    };
    if next_line != base_line.saturating_add(expected_lines)
        || next_order < base_order
        || (inline_len != 0 && inline_len != change_count)
    {
        return DoneHeaderCheck::Invalid;
    }
    let incoming_bytes = match check_done_byte_limits(out, change_count, limits) {
        Ok(n) => n,
        Err(fail) => return fail,
    };
    let Some(raw_inline) = out.get_mut("changes").and_then(Value::as_array_mut) else {
        return DoneHeaderCheck::Invalid;
    };
    match parse_inline_changes_moving(raw_inline, incoming_bytes) {
        Ok(inline_changes) => DoneHeaderCheck::Ok(DoneHeader {
            next_line,
            next_order,
            inline_changes,
            change_count,
            incoming_bytes,
        }),
        Err(fail) => fail,
    }
}

#[derive(Default)]
struct StageTrackerState {
    world_gen: u64,
    active: BTreeMap<String, StageRecord>,
    closing: VecDeque<StageRecord>,
}

#[derive(Clone, Default)]
pub(super) struct StageTracker(Arc<Mutex<StageTrackerState>>);

impl StageTracker {
    pub(super) fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, StageTrackerState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn try_reserve(&self, rec: StageRecord) -> bool {
        let mut st = self.lock();
        let total = st.active.len().saturating_add(st.closing.len());
        if total >= MAX_TRACKED_STAGES && !st.active.contains_key(&rec.stage_id) {
            return false;
        }
        st.active.insert(rec.stage_id.clone(), rec);
        true
    }

    pub(super) fn reserve_pass(
        &self,
        (owner, stage_id, seat): (u64, &str, &str),
        route_meta: RouteMeta<'_>,
        raw_len: usize,
    ) -> bool {
        #[cfg(not(test))]
        let _ = (seat, raw_len);
        self.try_reserve(StageRecord {
            world_gen: self.current_world_gen(),
            owner,
            stage_id: stage_id.to_owned(),
            route: DropRoute {
                #[cfg(test)]
                seat: seat.to_owned(),
                profile: route_meta.0.clone(),
                session: route_meta.1.to_owned(),
                cwd: route_meta.2.to_owned(),
            },
            #[cfg(test)]
            bytes: raw_len,
        })
    }

    pub(super) fn mark_confirmed_absent(&self, id: &str) {
        self.lock().active.remove(id);
    }

    pub(super) fn transfer_to_closing(&self, id: &str) {
        if id.is_empty() {
            return;
        }
        let mut st = self.lock();
        if let Some(rec) = st.active.remove(id) {
            st.closing.push_back(rec);
        }
    }

    pub(super) fn current_world_gen(&self) -> u64 {
        self.lock().world_gen
    }

    pub(super) fn advance_world_gen(&self) -> u64 {
        let mut st = self.lock();
        let old = st.world_gen;
        let next = old.saturating_add(1);
        st.world_gen = next;
        st.active.retain(|_, r| r.world_gen != old);
        st.closing.retain(|r| r.world_gen != old);
        next
    }

    pub(super) fn has_closing(&self) -> bool {
        !self.lock().closing.is_empty()
    }

    pub(super) fn has_any(&self) -> bool {
        let st = self.lock();
        !st.active.is_empty() || !st.closing.is_empty()
    }

    pub(super) fn has_closing_for_owner(&self, owner: u64) -> bool {
        self.lock().closing.iter().any(|r| r.owner == owner)
    }

    pub(super) fn pop_closing_for_owner(&self, owner: u64) -> Option<StageRecord> {
        let mut st = self.lock();
        let pos = st.closing.iter().position(|r| r.owner == owner)?;
        st.closing.remove(pos)
    }

    pub(super) fn pop_closing_any(&self) -> Option<StageRecord> {
        self.lock().closing.pop_front()
    }

    pub(super) fn requeue_closing(&self, rec: StageRecord) {
        self.lock().closing.push_back(rec);
    }

    pub(super) fn closing_len(&self) -> usize {
        self.lock().closing.len()
    }

    #[cfg(test)]
    pub(super) fn active_stage_ids(&self) -> Vec<String> {
        self.lock().active.keys().cloned().collect()
    }

    #[cfg(test)]
    pub(super) fn closing_stage_ids(&self) -> Vec<String> {
        self.lock()
            .closing
            .iter()
            .map(|r| r.stage_id.clone())
            .collect()
    }

    #[cfg(test)]
    pub(super) fn retained_js_bytes(&self) -> usize {
        let st = self.lock();
        let active: usize = st.active.values().map(|r| r.bytes).sum();
        let closing: usize = st.closing.iter().map(|r| r.bytes).sum();
        drop(st);
        active.saturating_add(closing)
    }
}

pub(super) fn drop_one_budgeted(
    world: &mut InstallationWorld,
    rec: StageRecord,
    tracker: &StageTracker,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> DropOutcome {
    if rec.world_gen != tracker.current_world_gen() {
        return DropOutcome::Confirmed;
    }
    let route_meta = (
        &rec.route.profile,
        rec.route.session.as_str(),
        rec.route.cwd.as_str(),
    );
    let id_len = json_str_utf8_bytes(&rec.stage_id);
    let req_cap = base_req_bytes(route_meta)
        .saturating_add(128)
        .saturating_add(id_len);
    let resp_cap = RESP_WIRE_OVERHEAD
        .saturating_add(192)
        .saturating_add(id_len);
    if budget.encode_rem() < req_cap.saturating_add(resp_cap) {
        tracker.requeue_closing(rec);
        return DropOutcome::NoBudget;
    }
    let req = json!({ "phase": "drop", "stageIds": [rec.stage_id], "line": 0 });
    let out = call_staged_bounded(
        world,
        (route_meta, String::new(), &req),
        (req_cap, resp_cap),
        (budget, metrics),
    );
    let confirmed = out.as_ref().is_some_and(|v| {
        v.get("phase").and_then(Value::as_str) == Some("drop")
            && v.get("confirmed")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|item| item.as_str() == Some(rec.stage_id.as_str()))
                })
    });
    if confirmed {
        DropOutcome::Confirmed
    } else {
        tracker.requeue_closing(rec);
        DropOutcome::Failed
    }
}

pub(super) fn drain_owner_closing(
    world: &mut InstallationWorld,
    owner: u64,
    tracker: &StageTracker,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> bool {
    while let Some(rec) = tracker.pop_closing_for_owner(owner) {
        match drop_one_budgeted(world, rec, tracker, (budget, metrics)) {
            DropOutcome::Confirmed => {}
            DropOutcome::NoBudget | DropOutcome::Failed => return false,
        }
    }
    true
}

#[derive(Default)]
pub(super) struct AccumDelta {
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: AliasDelta,
    pub(super) item_delta: ItemDelta,
    pub(super) item_delta_compact: Vec<CompactItemDelta>,
    pub(super) hashing_done: bool,
}

pub(super) use super::conversation_history_pull::apply_pull_chunk;
pub(super) struct PullItemBuilder {
    pub(super) text_bytes: usize,
    pub(super) id: CompactItemId,
    pub(super) order: u64,
    pub(super) revision: u64,
    pub(super) role: CompactRole,
    pub(super) text: String,
    pub(super) complete: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum KeysDone {
    More,
    Done,
}

pub(super) struct KeysPage {
    pub(super) lines: u64,
    pub(super) has_visible: bool,
    pub(super) replay_keys: Vec<String>,
    pub(super) alias_keys: Vec<String>,
    pub(super) done: KeysDone,
}

fn json_char_escaped_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if u32::from(c) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

pub(super) fn json_str_utf8_bytes(s: &str) -> usize {
    let mut extra = 2_usize;
    for &b in s.as_bytes() {
        if b >= 0x20 && b != b'"' && b != b'\\' {
            continue;
        }
        let add = match b {
            b'"' | b'\\' | 0x08 | 0x0c | b'\n' | b'\r' | b'\t' => 1,
            _ => 5,
        };
        extra = extra.saturating_add(add);
    }
    s.len().saturating_add(extra)
}

pub(super) fn json_value_utf8_bytes(v: &Value) -> usize {
    match v {
        Value::Null | Value::Bool(true) => 4,
        Value::Bool(false) => 5,
        Value::Number(n) => n.to_string().len(),
        Value::String(s) => json_str_utf8_bytes(s),
        Value::Array(arr) => {
            let mut sum = 2_usize;
            for (idx, item) in arr.iter().enumerate() {
                sum = sum
                    .saturating_add(usize::from(idx > 0))
                    .saturating_add(json_value_utf8_bytes(item));
            }
            sum
        }
        Value::Object(map) => {
            let mut sum = 2_usize;
            for (idx, (k, val)) in map.iter().enumerate() {
                sum = sum
                    .saturating_add(usize::from(idx > 0))
                    .saturating_add(json_str_utf8_bytes(k))
                    .saturating_add(1)
                    .saturating_add(json_value_utf8_bytes(val));
            }
            sum
        }
    }
}

pub(super) fn base_req_bytes((profile, session, cwd): (&Value, &str, &str)) -> usize {
    let rt = profile.get("runtime").map_or(4, json_value_utf8_bytes);
    REQ_WIRE_OVERHEAD
        .saturating_add(rt)
        .saturating_add(json_value_utf8_bytes(profile))
        .saturating_add(json_str_utf8_bytes(session))
        .saturating_add(json_str_utf8_bytes(cwd))
}

pub(super) fn slice_stage_fragment(rest: &str, max_hash: usize, max_json: usize) -> (usize, usize) {
    let cap = rest.len().min(max_hash).min(max_json);
    let prefix = rest.as_bytes().get(..cap).unwrap_or_default();
    let mut end = prefix
        .iter()
        .position(|&b| b < 0x20 || b == b'"' || b == b'\\')
        .unwrap_or(prefix.len());
    while end > 0 && !rest.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    let mut json_used = end;
    if end < cap {
        let base = end;
        for (rel, ch) in rest.get(base..).unwrap_or_default().char_indices() {
            let raw_next = base.saturating_add(rel).saturating_add(ch.len_utf8());
            let json_next = json_used.saturating_add(json_char_escaped_len(ch));
            if raw_next > max_hash || json_next > max_json {
                break;
            }
            end = raw_next;
            json_used = json_next;
        }
    }
    if end < rest.len() && end > 1 && rest.as_bytes().get(end.saturating_sub(1)) == Some(&b'\r') {
        end = end.saturating_sub(1);
        json_used = json_used.saturating_sub(2);
    }
    (end, json_used)
}

fn build_history_args(
    (profile, session, cwd): (&Value, &str, &str),
    transcript: String,
    reducer: &Value,
) -> Value {
    let mut map = serde_json::Map::with_capacity(5);
    map.insert(
        String::from("runtime"),
        profile.get("runtime").cloned().unwrap_or(Value::Null),
    );
    map.insert(String::from("profile"), profile.clone());
    map.insert(String::from("session"), Value::String(session.to_owned()));
    map.insert(
        String::from("context"),
        json!({ "cwd": cwd, "reducer": reducer }),
    );
    map.insert(String::from("transcript"), Value::String(transcript));
    Value::Object(map)
}

pub(super) fn call_staged_bounded(
    world: &mut InstallationWorld,
    (route_meta, transcript, reducer): (RouteMeta<'_>, String, &Value),
    (req_cap, resp_cap): (usize, usize),
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<Value> {
    let tlen = transcript.len();
    exchange_with_credit(
        world,
        ("runtime:history", tlen, move || {
            build_history_args(route_meta, transcript, reducer)
        }),
        (req_cap, resp_cap),
        (budget, metrics),
    )
}

pub(super) fn exchange_with_credit(
    world: &mut InstallationWorld,
    (point, transcript_len, args): (&str, usize, impl FnOnce() -> Value),
    (req_cap, resp_cap): (usize, usize),
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<Value> {
    let total_reserve = req_cap.checked_add(resp_cap)?;
    let reservation = budget.reserve_encode(total_reserve)?;
    let res = world.exchange_frame(point, args(), Some((req_cap, resp_cap)));
    let (req_bytes, resp_bytes) = world
        .transport
        .as_ref()
        .map_or((req_cap, resp_cap), JsTransport::last_wire_bytes);
    let wire = req_bytes.saturating_add(resp_bytes);
    let tainted = world.transport.as_ref().is_none_or(JsTransport::is_tainted);
    let mode = if !tainted && wire <= reservation.amount() {
        SettleMode::Exact
    } else {
        SettleMode::Conservative
    };
    budget.settle_encode(reservation, wire, mode);
    let state_in = req_bytes.saturating_sub(transcript_len);
    metrics.charge_exchange(req_bytes, resp_bytes, state_in.saturating_add(resp_bytes));
    match res.ok()? {
        super::runner_impl::ExchangeReply::Answer(value) => Some(value),
        super::runner_impl::ExchangeReply::Error { .. } => None,
    }
}

pub(super) const fn record_js_digest_metrics(metrics: &mut HistoryMetrics, hashed: usize) {
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(hashed);
}

pub(super) fn parse_keys_page(out: &Value, expected_lines: u64) -> Option<KeysPage> {
    let lines = json_u64(out.get("lines")?)?;
    if lines != expected_lines {
        return None;
    }
    let has_visible = out.get("hasVisible")?.as_bool()?;
    let replay_keys = read_str_list(out.get("replayKeys")?)?;
    let alias_keys = read_str_list(out.get("aliasKeys")?)?;
    let done = if out.get("done").and_then(Value::as_bool).unwrap_or(true) {
        KeysDone::Done
    } else {
        KeysDone::More
    };
    Some(KeysPage {
        lines,
        has_visible,
        replay_keys,
        alias_keys,
        done,
    })
}

pub(super) fn read_hashed_bytes(out: &Value) -> Option<usize> {
    let raw = json_u64(out.get("hashedBytes")?)?;
    usize::try_from(raw).ok()
}

pub(super) fn pack_str_batch(
    list: &[String],
    pos: usize,
    room: usize,
) -> (Vec<String>, usize, usize) {
    let mut out = Vec::new();
    let mut idx = pos;
    let mut used = 0_usize;
    while let Some(s) = list.get(idx) {
        let cost = json_str_utf8_bytes(s).saturating_add(1);
        if used.saturating_add(cost) > room {
            break;
        }
        out.push(s.clone());
        used = used.saturating_add(cost);
        idx = idx.saturating_add(1);
    }
    (out, idx, used)
}

pub(super) fn finalize_pulled_items(
    items: Vec<Option<PullItemBuilder>>,
) -> Option<Vec<CompactHistoryItem>> {
    #[cfg(test)]
    let out = live_ledger::measure_loop_alloc(|| finalize_pulled_items_inner(items))?;
    #[cfg(not(test))]
    let out = finalize_pulled_items_inner(items)?;
    #[cfg(test)]
    {
        live_ledger::set_pull_changes(&out);
        live_ledger::clear_owner(live_ledger::OwnerTag::PullAssembly);
        if observe::tracking_rust_peaks() {
            let mut tracker = ArcByteTracker::new();
            for item in &out {
                tracker.add_item(item);
            }
            observe::record_rust_pull_peak(tracker.total());
        }
    }
    Some(out)
}

fn finalize_pulled_items_inner(
    items: Vec<Option<PullItemBuilder>>,
) -> Option<Vec<CompactHistoryItem>> {
    let mut out = Vec::with_capacity(items.len());
    for slot in items {
        let b = slot?;
        if !b.complete {
            return None;
        }
        out.push(CompactHistoryItem {
            id: b.id,
            order: b.order,
            revision: b.revision,
            role: b.role,
            text: b.text,
        });
        #[cfg(test)]
        if out.len() == 500 && live_ledger::unannounced_pull_clone_enabled() {
            let clone_probe: Vec<String> = out.iter().map(|i| i.text.clone()).collect();
            let total: usize = clone_probe.iter().map(String::len).sum();
            drop(black_box((clone_probe, total)));
        }
    }
    Some(out)
}

pub(super) fn merge_delta_fields(
    out: &Value,
    (str_pool, pinned): PoolMut<'_>,
    delta: &mut AccumDelta,
) -> Option<usize> {
    let mut added = 0_usize;
    if let Some(v) = out.get("deltaPool") {
        let n = extend_str_pool(str_pool, v)?;
        added = added.saturating_add(n);
        if n > 0 {
            delta.hashing_done = true;
        }
    }
    if let Some(v) = out.get("seenDelta") {
        let list = read_str_list(v)?;
        added = added.saturating_add(list.len());
        delta.seen_delta.extend(list);
        delta.hashing_done = true;
    }
    if let Some(v) = out.get("aliasDeltaCompact") {
        let list = read_compact_alias_deltas(v, str_pool, pinned)?;
        added = added.saturating_add(list.len());
        delta.alias_delta.extend(list);
        delta.hashing_done = true;
    }
    if let Some(v) = out.get("aliasDelta") {
        let list = read_alias_delta(v)?;
        added = added.saturating_add(list.len());
        delta.alias_delta.extend(list);
        delta.hashing_done = true;
    }
    if let Some(v) = out.get("itemDeltaCompact") {
        let list = read_compact_item_deltas(v, str_pool.len(), pinned.len())?;
        added = added.saturating_add(list.len());
        delta.item_delta_compact.extend(list);
        delta.hashing_done = true;
    }
    if let Some(v) = out.get("itemDelta") {
        let list = read_item_delta(v)?;
        added = added.saturating_add(list.len());
        delta.item_delta.extend(list);
        delta.hashing_done = true;
    }
    Some(added)
}
