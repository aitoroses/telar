type KeyPage = (u64, bool, Vec<String>, Vec<String>);

use super::attach_transcript::Transcript;
use super::conversation_budget::{BudgetReservation, SettleMode, TurnBudget};
use super::conversation_history_batch::{
    AliasCursor, ExchangeStep, PinnedPool, StageInputs, build_alias_handles, exchange_max_bytes,
    pack_items_inputs, settle_stage_hash,
};
use super::conversation_history_compact::{
    AnchorPrefix, CompactItemRef, CompactRole, StageMode, build_items_req, build_keys_req,
    build_reduce_req,
};
use super::conversation_history_index::{
    HistoryIndex, HistoryMetrics, MAX_KEY_BYTES, json_u64, read_str_list,
};
use super::conversation_history_stage::{
    InputEdge, ItemsPick, KeysDone, MIN_LARGE_KEY_ROOM, MIN_PAGE_ROOM, RESP_WIRE_OVERHEAD,
    ReduceLimits, RouteMeta, STAGE_ACK_RESP, STAGE_FRAG_CAP, StageEdge, StageTracker,
    base_req_bytes, call_staged_bounded, clamp_req_max_bytes, drain_owner_closing, exact_req_cap,
    parse_keys_page, read_hashed_bytes, record_js_digest_metrics, split_caps,
};
use super::conversation_range_delta::{
    RangeAccumDelta, ReducedRangeChunk, append_range_delta_page, pack_range_reduce_batch,
};
use super::conversation_source_view::{SourceCache, SourceErr, SourceView};
use super::conversation_stream_reader::{ReadSliceStep, StreamChunkMeta, StreamFileCursor};
use super::runner_impl::InstallationWorld;
use core::mem;
use core::sync::atomic::{AtomicU64, Ordering};
use serde_json::{Value, json};
use std::sync::Arc;
use telar_powers::files::FileStamp;

static NEXT_RANGE_STAGE_ID: AtomicU64 = AtomicU64::new(1);

pub(super) enum RangeReduceStep {
    Pending,
    Done(Box<ReducedRangeChunk>),
    StampChanged(FileStamp),
    Incomplete { end: u64, stamp: FileStamp },
    CapacityExceeded,
    Failed,
}

enum RangePhase {
    Staging {
        started: bool,
    },
    DrainKeys {
        lines: u64,
        has_visible: bool,
        replay_keys: Vec<String>,
        alias_keys: Vec<String>,
        keys_done: KeysDone,
        alias_cursor: AliasCursor,
    },
    NeedItems {
        inputs: StageInputs,
        str_pool: Vec<Arc<str>>,
        str_pool_pos: Vec<u32>,
        item_refs: Vec<CompactItemRef>,
        sealed_prefix: bool,
    },
    Reducing {
        inputs: StageInputs,
        str_pool: Vec<Arc<str>>,
        str_pool_pos: Vec<u32>,
        item_refs: Vec<CompactItemRef>,
        item_ref_pos: usize,
        delta: RangeAccumDelta,
    },
    Finished,
}

pub(super) struct RangeReducerPass {
    pub(super) ready: Option<Box<ReducedRangeChunk>>,
    pub(super) progress: Option<Box<super::conversation_history_index::CommitCursor>>,
    cursor: StreamFileCursor,
    meta: Option<StreamChunkMeta>,
    stage_id: String,
    owner_id: u64,
    seat: String,
    base_line: u64,
    base_order: u64,
    pinned: PinnedPool,
    limits: ReduceLimits,
    frag_cap: usize,
    tracker: StageTracker,
    js_active: bool,
    phase: RangePhase,
}

enum RangeTick {
    Continue,
    Pending,
    Done(Box<ReducedRangeChunk>),
    StampChanged(FileStamp),
    Incomplete { end: u64, stamp: FileStamp },
    CapacityExceeded,
    Failed,
}

impl Drop for RangeReducerPass {
    fn drop(&mut self) {
        if self.js_active {
            self.tracker.transfer_to_closing(&self.stage_id);
        }
    }
}

impl RangeReducerPass {
    pub(super) fn new(
        cursor: StreamFileCursor,
        index: &HistoryIndex,
        (owner_id, seat): (u64, String),
        tracker: StageTracker,
    ) -> Self {
        let seq = NEXT_RANGE_STAGE_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            cursor,
            meta: None,
            stage_id: format!("r-{owner_id}-{seq}"),
            owner_id,
            seat,
            base_line: index.line,
            base_order: index.next_order,
            pinned: PinnedPool::default(),
            limits: ReduceLimits::unbounded(),
            frag_cap: STAGE_FRAG_CAP,
            tracker,
            js_active: false,
            ready: None,
            progress: None,
            phase: RangePhase::Staging { started: false },
        }
    }

    pub(super) const fn with_limits(mut self, limits: ReduceLimits) -> Self {
        self.limits = limits;
        self
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let mut total = self.stage_id.len();
        for s in self.pinned.strings() {
            total = total.saturating_add(s.len());
        }
        match &self.phase {
            RangePhase::DrainKeys {
                replay_keys,
                alias_keys,
                alias_cursor,
                ..
            } => {
                total = total.saturating_add(alias_cursor.retained_bytes());
                for s in replay_keys.iter().chain(alias_keys.iter()) {
                    total = total.saturating_add(s.len());
                }
            }
            RangePhase::NeedItems {
                str_pool,
                item_refs,
                ..
            } => {
                for s in str_pool {
                    total = total.saturating_add(s.len());
                }
                total = total
                    .saturating_add(item_refs.len().saturating_mul(size_of::<CompactItemRef>()));
            }
            RangePhase::Reducing {
                str_pool,
                item_refs,
                delta,
                ..
            } => {
                for s in str_pool {
                    total = total.saturating_add(s.len());
                }
                total =
                    total
                        .saturating_add(item_refs.len().saturating_mul(size_of::<CompactItemRef>()))
                        .saturating_add(
                            delta.change_refs.len().saturating_mul(size_of::<
                                super::conversation_range_delta::ChangeRef,
                            >()),
                        );
            }
            RangePhase::Staging { .. } | RangePhase::Finished => {}
        }
        total
    }

    fn mark_js_confirmed_absent(&mut self) {
        if self.js_active {
            self.js_active = false;
            self.tracker.mark_confirmed_absent(&self.stage_id);
        }
    }

    fn fail_and_close(
        &mut self,
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        if self.js_active {
            self.js_active = false;
            self.tracker.transfer_to_closing(&self.stage_id);
        }
        let _ = drain_owner_closing(world, self.owner_id, &self.tracker, (budget, metrics));
        self.phase = RangePhase::Finished;
        RangeTick::Failed
    }

    fn pending_or_fail(
        &mut self,
        room: usize,
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        if room < MIN_LARGE_KEY_ROOM {
            RangeTick::Pending
        } else {
            self.fail_and_close(world, (budget, metrics))
        }
    }

    pub(super) fn step(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (at, cache, index): (&Transcript, &mut SourceCache, &HistoryIndex),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeReduceStep {
        if let Some(red) = self.ready.take() {
            return RangeReduceStep::Done(red);
        }
        if !drain_owner_closing(world, self.owner_id, &self.tracker, (budget, metrics)) {
            return RangeReduceStep::Pending;
        }
        for _ in 0..64 {
            match self.tick(world, route_meta, (at, cache, index), (budget, metrics)) {
                RangeTick::Continue
                    if matches!(self.phase, RangePhase::Staging { started: true })
                        && budget.hash_rem() < 12_288 =>
                {
                    return RangeReduceStep::Pending;
                }
                RangeTick::Continue => {}
                RangeTick::Pending => return RangeReduceStep::Pending,
                RangeTick::Done(red) => return RangeReduceStep::Done(red),
                RangeTick::StampChanged(s) => return RangeReduceStep::StampChanged(s),
                RangeTick::Incomplete { end, stamp } => {
                    return self.finish_incomplete(world, (end, stamp), (budget, metrics));
                }

                RangeTick::CapacityExceeded => return RangeReduceStep::CapacityExceeded,
                RangeTick::Failed => return RangeReduceStep::Failed,
            }
        }
        RangeReduceStep::Pending
    }

    fn finish_incomplete(
        &mut self,
        world: &mut InstallationWorld,
        (end, stamp): (u64, FileStamp),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeReduceStep {
        if self.js_active {
            self.js_active = false;
            self.tracker.transfer_to_closing(&self.stage_id);
        }
        if !drain_owner_closing(world, self.owner_id, &self.tracker, (budget, metrics)) {
            return RangeReduceStep::Pending;
        }
        RangeReduceStep::Incomplete { end, stamp }
    }
    fn tick(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (at, cache, index): (&Transcript, &mut SourceCache, &HistoryIndex),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        match self.phase {
            RangePhase::Staging { .. } => {
                self.step_staging(world, route_meta, (at, cache), (budget, metrics))
            }
            RangePhase::DrainKeys { .. } => {
                self.step_drain_keys(world, route_meta, (at, cache, index), (budget, metrics))
            }
            RangePhase::NeedItems { .. } => {
                self.step_need_items(world, route_meta, (budget, metrics))
            }
            RangePhase::Reducing { .. } => {
                self.step_reducing(world, route_meta, (at, cache, index), (budget, metrics))
            }
            RangePhase::Finished => RangeTick::Failed,
        }
    }

    fn stage_credit(&self, route_meta: RouteMeta<'_>, budget: &TurnBudget) -> usize {
        let overhead = base_req_bytes(route_meta)
            .saturating_add(240)
            .saturating_add(STAGE_ACK_RESP);
        let encode = budget
            .encode_rem()
            .saturating_sub(overhead)
            .checked_div(2)
            .unwrap_or_default();
        let hash = budget.hash_rem().checked_div(3).unwrap_or_default();
        self.frag_cap.min(hash).min(encode)
    }
    fn step_staging(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (at, cache): (&Transcript, &mut SourceCache),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let RangePhase::Staging { started } = self.phase else {
            return RangeTick::Failed;
        };
        let piece_cap = self.stage_credit(route_meta, budget);
        if piece_cap < 4 || (started && piece_cap < 4096 && budget.encode_rem() < 131_072) {
            return RangeTick::Pending;
        }
        let (bytes, is_final, meta) =
            match self
                .cursor
                .next_piece(at, cache, piece_cap, (budget, metrics))
            {
                ReadSliceStep::Piece {
                    bytes,
                    is_final,
                    meta,
                } => (bytes, is_final, meta),
                ReadSliceStep::BudgetExhausted => return RangeTick::Pending,
                ReadSliceStep::StampChanged(s) => return RangeTick::StampChanged(s),
                ReadSliceStep::Incomplete { end, stamp } => {
                    return RangeTick::Incomplete { end, stamp };
                }
                ReadSliceStep::Failed => return self.fail_and_close(world, (budget, metrics)),
            };
        let Ok(piece) = String::from_utf8(bytes) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if let Some(m) = meta {
            self.meta = Some(*m);
        }
        let mode = if started {
            StageMode::Append
        } else {
            StageMode::Reset
        };
        let edge = if is_final {
            StageEdge::Final
        } else {
            StageEdge::More
        };
        self.send_stage_piece(world, route_meta, (piece, mode, edge), (budget, metrics))
    }

    fn send_stage_piece(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (piece, mode, edge): (String, StageMode, StageEdge),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let hash_cap = piece.len().saturating_mul(2).min(budget.hash_rem());
        let want_resp = if edge == StageEdge::Final {
            32_768
        } else {
            STAGE_ACK_RESP
        };
        let mut req = build_range_stage_reducer(
            (&self.stage_id, self.base_line, self.cursor.base_offset()),
            (mode, edge, hash_cap, want_resp),
        );
        let req_need = exact_req_cap(route_meta, &piece, &req);
        let Some(caps) = split_caps(budget.encode_rem(), req_need, want_resp) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        clamp_req_max_bytes(&mut req, caps.1);
        let Some(hash_res) = budget.reserve_hash(hash_cap) else {
            return RangeTick::Pending;
        };
        if mode == StageMode::Reset {
            if !self.tracker.reserve_pass(
                (self.owner_id, &self.stage_id, &self.seat),
                route_meta,
                piece.len(),
            ) {
                budget.settle_hash(hash_res, 0, SettleMode::Exact);
                return RangeTick::Pending;
            }
            self.js_active = true;
        }
        let Some(out) =
            call_staged_bounded(world, (route_meta, piece, &req), caps, (budget, metrics))
        else {
            budget.settle_hash(hash_res, hash_cap, SettleMode::Exact);
            record_js_digest_metrics(metrics, hash_cap);
            return self.fail_and_close(world, (budget, metrics));
        };
        self.finish_stage_reply(&out, (hash_res, hash_cap, edge), world, (budget, metrics))
    }

    fn finish_stage_reply(
        &mut self,
        out: &Value,
        (hash_res, hash_cap, edge): (BudgetReservation, usize, StageEdge),
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let Some(hashed) = read_hashed_bytes(out) else {
            budget.settle_hash(hash_res, hash_cap, SettleMode::Exact);
            record_js_digest_metrics(metrics, hash_cap);
            return self.fail_and_close(world, (budget, metrics));
        };
        settle_stage_hash((budget, metrics), hash_res, hash_cap, hashed);
        if out.get("phase").and_then(Value::as_str) != Some("stage")
            || out.get("accepted").and_then(Value::as_bool) != Some(true)
        {
            return self.fail_and_close(world, (budget, metrics));
        }
        if edge == StageEdge::More {
            self.phase = RangePhase::Staging { started: true };
            return RangeTick::Continue;
        }
        let want_lines = self.meta.as_ref().map_or(0, |m| m.lines);
        let Some(keys_obj) = out.get("keys") else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let Some(page) = parse_keys_page(keys_obj, want_lines) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        self.phase = RangePhase::DrainKeys {
            lines: page.lines,
            has_visible: page.has_visible,
            replay_keys: page.replay_keys,
            alias_keys: page.alias_keys,
            keys_done: page.done,
            alias_cursor: AliasCursor::default(),
        };
        RangeTick::Continue
    }

    fn step_drain_keys(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (at, cache, index): (&Transcript, &mut SourceCache, &HistoryIndex),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let RangePhase::DrainKeys {
            lines,
            has_visible,
            replay_keys,
            alias_keys,
            keys_done,
            alias_cursor,
        } = &mut self.phase
        else {
            return RangeTick::Failed;
        };
        if *keys_done == KeysDone::More {
            let page = (
                *lines,
                *has_visible,
                mem::take(replay_keys),
                mem::take(alias_keys),
            );
            return self.fetch_more_keys(world, route_meta, page, (budget, metrics));
        }
        if !*has_visible && alias_keys.is_empty() {
            let count = *lines;
            return self.finish_empty(count);
        }

        let mut view = SourceView::file(at, self.cursor.stamp(), cache, budget, metrics);
        let (alias_handles, local_links) =
            match build_alias_handles(index, &mut view, alias_keys, &mut self.pinned, alias_cursor)
            {
                Ok(pair) => pair,
                Err(SourceErr::Budget) => return RangeTick::Pending,
                Err(SourceErr::StampChanged(s)) => return RangeTick::StampChanged(s),
                Err(SourceErr::Invalid) => return self.fail_and_close(world, (budget, metrics)),
            };
        let seen = index.lookup_seen(replay_keys, metrics);
        self.phase = RangePhase::NeedItems {
            inputs: StageInputs::new(seen, alias_handles, local_links),
            str_pool: Vec::new(),
            str_pool_pos: Vec::new(),
            item_refs: Vec::new(),
            sealed_prefix: false,
        };
        RangeTick::Continue
    }

    fn finish_empty(&mut self, lines: u64) -> RangeTick {
        self.mark_js_confirmed_absent();
        let Some(meta) = self.meta.take() else {
            return RangeTick::Failed;
        };
        RangeTick::Done(Box::new(ReducedRangeChunk {
            meta,
            next_line: self.base_line.saturating_add(lines),
            next_order: self.base_order,
            str_pool: Vec::new(),
            str_pool_pos: Vec::new(),
            pinned: PinnedPool::default(),
            seen_delta: Vec::new(),
            alias_delta: Vec::new(),
            item_delta_compact: Vec::new(),
            change_refs: Vec::new(),
        }))
    }
    fn fetch_more_keys(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (lines, has_visible, mut replay_keys, mut alias_keys): KeyPage,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let req = build_keys_req(&self.stage_id, self.base_line, 32_768);
        let out = match exchange_max_bytes(world, route_meta, req, 32_768, (budget, metrics)) {
            ExchangeStep::Pending => {
                self.phase = RangePhase::DrainKeys {
                    lines,
                    has_visible,
                    replay_keys,
                    alias_keys,
                    keys_done: KeysDone::More,
                    alias_cursor: AliasCursor::default(),
                };
                return RangeTick::Pending;
            }
            ExchangeStep::Failed => return self.fail_and_close(world, (budget, metrics)),
            ExchangeStep::Ok(v) => v,
        };
        if out.get("phase").and_then(Value::as_str) != Some("keys") {
            return self.fail_and_close(world, (budget, metrics));
        }
        let Some(page) = parse_keys_page(&out, lines) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if page.has_visible != has_visible {
            return self.fail_and_close(world, (budget, metrics));
        }
        replay_keys.extend(page.replay_keys);
        alias_keys.extend(page.alias_keys);
        self.phase = RangePhase::DrainKeys {
            lines,
            has_visible,
            replay_keys,
            alias_keys,
            keys_done: page.done,
            alias_cursor: AliasCursor::default(),
        };
        RangeTick::Continue
    }

    fn step_need_items(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let RangePhase::NeedItems { inputs, .. } = &mut self.phase else {
            return RangeTick::Failed;
        };
        let avail = budget
            .encode_rem()
            .saturating_sub(base_req_bytes(route_meta).saturating_add(240));
        let batch = match pack_items_inputs(inputs, avail) {
            ItemsPick::Ready(b) => b,
            ItemsPick::Pending => {
                return RangeTick::Pending;
            }
            ItemsPick::Failed => return self.fail_and_close(world, (budget, metrics)),
        };
        let input_edge = batch.input_edge;
        let max_bytes = batch.max_bytes;
        let (ns, na, nl) = (batch.next_seen, batch.next_alias, batch.next_link);
        let req = build_items_req((&self.stage_id, self.base_line), &batch, self.limits);
        let out = match exchange_max_bytes(world, route_meta, req, max_bytes, (budget, metrics)) {
            ExchangeStep::Pending => return RangeTick::Pending,
            ExchangeStep::Failed => return self.fail_and_close(world, (budget, metrics)),
            ExchangeStep::Ok(v) => v,
        };
        inputs.advance(ns, na, nl);
        self.finish_items(&out, input_edge, world, (budget, metrics))
    }
    fn finish_items(
        &mut self,
        out: &Value,
        input_edge: InputEdge,
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let RangePhase::NeedItems {
            inputs,
            mut str_pool,
            mut str_pool_pos,
            mut item_refs,
            mut sealed_prefix,
        } = mem::replace(&mut self.phase, RangePhase::Finished)
        else {
            return RangeTick::Failed;
        };
        if out.get("phase").and_then(Value::as_str) != Some("items") {
            return self.fail_and_close(world, (budget, metrics));
        }
        let Some(done) = parse_range_items_reply(
            out,
            (&mut str_pool, &mut str_pool_pos, &self.pinned),
            &mut item_refs,
        ) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if !sealed_prefix && let Some(admitted) = out.get("admittedLines").and_then(json_u64) {
            let Some(meta) = self.meta.as_mut() else {
                return self.fail_and_close(world, (budget, metrics));
            };
            if meta.seal_prefix(admitted).is_none() {
                return self.fail_and_close(world, (budget, metrics));
            }
            sealed_prefix = true;
        }
        if input_edge == InputEdge::Done && done {
            self.phase = RangePhase::Reducing {
                inputs,
                str_pool,
                str_pool_pos,
                item_refs,
                item_ref_pos: 0,
                delta: RangeAccumDelta::default(),
            };
            return RangeTick::Continue;
        }
        self.phase = RangePhase::NeedItems {
            inputs,
            str_pool,
            str_pool_pos,
            item_refs,
            sealed_prefix,
        };
        RangeTick::Continue
    }

    fn step_reducing(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (at, cache, index): (&Transcript, &mut SourceCache, &HistoryIndex),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let RangePhase::Reducing {
            inputs,
            str_pool,
            item_refs,
            item_ref_pos,
            ..
        } = &mut self.phase
        else {
            return RangeTick::Failed;
        };
        let avail = budget
            .encode_rem()
            .saturating_sub(base_req_bytes(route_meta).saturating_add(320));
        let req_room = avail.saturating_sub(MIN_PAGE_ROOM);
        let mut view = SourceView::file(at, self.cursor.stamp(), cache, budget, metrics);
        let mut next_pos = *item_ref_pos;
        let packed = pack_range_reduce_batch(
            index,
            &mut view,
            (inputs, str_pool, item_refs, &mut next_pos),
            &mut self.pinned,
            req_room,
        );
        let (mut batch, input_edge) = match packed {
            Ok(Some(v)) => v,
            Ok(None) => {
                return self.pending_or_fail(req_room, world, (budget, metrics));
            }
            Err(SourceErr::Budget) => return RangeTick::Pending,
            Err(SourceErr::StampChanged(s)) => return RangeTick::StampChanged(s),
            Err(SourceErr::Invalid) => return self.fail_and_close(world, (budget, metrics)),
        };
        let (ns, na, nl) = (batch.next_seen, batch.next_alias, batch.next_link);
        batch.max_bytes = avail.saturating_sub(RESP_WIRE_OVERHEAD).max(MIN_PAGE_ROOM);
        let req = build_reduce_req(
            (&self.stage_id, self.base_line, self.base_order),
            &batch,
            (0, self.limits),
        );
        let out =
            match exchange_max_bytes(world, route_meta, req, batch.max_bytes, (budget, metrics)) {
                ExchangeStep::Pending => return RangeTick::Pending,
                ExchangeStep::Failed => return self.fail_and_close(world, (budget, metrics)),
                ExchangeStep::Ok(v) => v,
            };
        inputs.advance(ns, na, nl);
        *item_ref_pos = next_pos;
        self.finish_reduce_reply(&out, input_edge, world, (budget, metrics))
    }
    fn exceeds_limits(&self, out: &Value) -> bool {
        let change_count = out
            .get("changeCount")
            .and_then(json_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(usize::MAX);
        let change_bytes = out
            .get("changeBytes")
            .and_then(json_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(usize::MAX);
        let incoming_bytes = out
            .get("incomingBytes")
            .and_then(json_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(usize::MAX);
        let over_wire = self
            .limits
            .max_change_bytes
            .is_some_and(|lim| change_bytes > lim);
        change_count > self.limits.max_changes
            || incoming_bytes > self.limits.max_incoming_bytes
            || over_wire
    }
    fn finish_reduce_reply(
        &mut self,
        out: &Value,
        input_edge: InputEdge,
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        let RangePhase::Reducing {
            str_pool,
            str_pool_pos,
            delta,
            ..
        } = &mut self.phase
        else {
            return RangeTick::Failed;
        };
        if out.get("phase").and_then(Value::as_str) != Some("reduce") {
            return self.fail_and_close(world, (budget, metrics));
        }
        if append_range_delta_page(out, (str_pool, str_pool_pos, &self.pinned), delta).is_none() {
            return self.fail_and_close(world, (budget, metrics));
        }
        if out.get("done").and_then(Value::as_bool) != Some(true) || input_edge == InputEdge::More {
            return RangeTick::Continue;
        }
        self.finish_delta(out, world, (budget, metrics))
    }
    fn finish_delta(
        &mut self,
        out: &Value,
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> RangeTick {
        self.mark_js_confirmed_absent();
        let Some(next_line) = out.get("line").and_then(json_u64) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let Some(next_order) = out.get("nextOrder").and_then(json_u64) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if self.exceeds_limits(out) {
            return RangeTick::CapacityExceeded;
        }
        let Some(meta) = self.meta.take() else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if next_line != self.base_line.saturating_add(meta.lines) {
            return self.fail_and_close(world, (budget, metrics));
        }
        let RangePhase::Reducing {
            str_pool,
            str_pool_pos,
            mut delta,
            ..
        } = mem::replace(&mut self.phase, RangePhase::Finished)
        else {
            return RangeTick::Failed;
        };
        delta
            .item_delta_compact
            .sort_unstable_by_key(|item| item.order);
        RangeTick::Done(Box::new(ReducedRangeChunk {
            meta,
            next_line,
            next_order,
            str_pool,
            str_pool_pos,
            pinned: mem::take(&mut self.pinned),
            seen_delta: delta.seen_delta,
            alias_delta: delta.alias_delta,
            item_delta_compact: delta.item_delta_compact,
            change_refs: delta.change_refs,
        }))
    }
}

fn build_range_stage_reducer(
    (stage_id, line, base_offset): (&str, u64, u64),
    (mode, edge, hash_cap, max_bytes): (StageMode, StageEdge, usize, usize),
) -> Value {
    let mut red = json!({
        "phase": "stage",
        "stageId": stage_id,
        "line": line,
        "reset": mode == StageMode::Reset,
        "final": edge == StageEdge::Final,
        "hashCap": hash_cap,
    });
    if let Some(obj) = red.as_object_mut() {
        if mode == StageMode::Reset {
            obj.insert(String::from("baseOffset"), json!(base_offset));
        }
        if edge == StageEdge::Final {
            obj.insert(String::from("maxBytes"), json!(max_bytes));
        }
    }
    red
}

fn read_u32_list(v: Option<&Value>, expected: usize) -> Option<Vec<u32>> {
    let Some(arr) = v.and_then(Value::as_array) else {
        return (expected == 0).then(Vec::new);
    };
    if arr.len() != expected {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for e in arr {
        let n = json_u64(e)?;
        out.push(u32::try_from(n).ok()?);
    }
    Some(out)
}

fn parse_range_items_reply(
    out: &Value,
    (str_pool, str_pool_pos, pinned): super::conversation_range_delta::DeltaPool<'_>,
    item_refs: &mut Vec<CompactItemRef>,
) -> Option<bool> {
    if let Some(pool) = out.get("itemPool") {
        let entries = read_str_list(pool)?;
        let positions = read_u32_list(out.get("itemPoolPos"), entries.len())?;
        for (s, p) in entries.into_iter().zip(positions) {
            if s.len() > MAX_KEY_BYTES {
                return None;
            }
            str_pool.push(Arc::from(s));
            str_pool_pos.push(p);
        }
    }
    if let Some(refs) = out.get("itemRefs").and_then(Value::as_array) {
        for r in refs {
            let arr = r.as_array()?;
            if arr.len() != 4 {
                return None;
            }
            let role = CompactRole::from_code(arr.first()?.as_str()?)?;
            let prefix = AnchorPrefix::from_code(arr.get(1)?.as_str()?)?;
            let anchor_idx: i32 = serde_json::from_value(arr.get(2)?.clone()).ok()?;
            let _ = pinned.resolve(anchor_idx, str_pool)?;
            let slot = json_u64(arr.get(3)?)?;
            item_refs.push(CompactItemRef {
                role,
                prefix,
                anchor_idx,
                slot,
            });
        }
    }
    Some(out.get("done").and_then(Value::as_bool).unwrap_or(true))
}
