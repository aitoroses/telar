use super::conversation_budget::{BudgetReservation, SettleMode, TurnBudget};
use super::conversation_history_batch::{
    ExchangeStep, IncompleteReduceDecision, OpenRetire, PinnedPool, StageInputs,
    build_alias_handles, continue_incomplete_reduce_decision, exchange_max_bytes,
    pack_items_inputs, pack_reduce_inputs, reply_limits, retire_replaced_open_items,
    seal_chunk_prefix, settle_stage_hash,
};
use super::conversation_history_compact::{
    CompactItemRef, CompactLookupCursor, StageMode, build_items_req, build_keys_req,
    build_pull_req, build_reduce_req, build_stage_req, clear_if_consumed, empty_reduced_chunk,
    incoming_room_for_budget, into_reduced_chunk, parse_items_compact_reply,
};
#[cfg(test)]
use super::conversation_history_compact::{
    need_items_retained_bytes, pulling_retained_bytes, reducing_retained_bytes, str_slice_bytes,
};
use super::conversation_history_index::{ChunkLines, HistoryIndex, HistoryMetrics, json_u64};
use super::conversation_history_pull::pick_stage_span_for_chunk;
use super::conversation_history_stage::{
    AccumDelta, DoneHeaderCheck, InputEdge, ItemsBatch, ItemsPick, KeysDone, MIN_LARGE_KEY_ROOM,
    MIN_PAGE_ROOM, PullItemBuilder, RESP_WIRE_OVERHEAD, ReduceBatch, ReduceDelta, ReduceLimits,
    ReducePick, RouteMeta, STAGE_ACK_RESP, STAGE_FRAG_CAP, STAGE_FRAG_TIGHT, StageEdge, StagePick,
    StageSpan, StageTracker, apply_pull_chunk, base_req_bytes, call_staged_bounded,
    clamp_req_max_bytes, drain_owner_closing, exact_req_cap, finalize_pulled_items,
    json_str_utf8_bytes, merge_delta_fields, parse_done_header_mut, parse_keys_page,
    read_hashed_bytes, record_js_digest_metrics, split_caps,
};
pub(super) use super::conversation_history_stage::{ReduceStep, ReducedChunk};
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use super::runner_impl::InstallationWorld;
use core::mem;
use core::sync::atomic::{AtomicU64, Ordering};
use serde_json::Value;
use std::sync::Arc;

static NEXT_STAGE_ID: AtomicU64 = AtomicU64::new(1);

const PULL_REPLY_CAP: usize = 131_072;
const PULL_REPLY_TIGHT: usize = 32_768;
const MAX_PULL_CHUNKS: usize = 16_384;

enum ReducePhase {
    Staging {
        pos: usize,
        mode: StageMode,
    },
    DrainKeys {
        lines: u64,
        has_visible: bool,
        replay_keys: Vec<String>,
        alias_keys: Vec<String>,
    },
    NeedItems {
        inputs: StageInputs,
        str_pool: Vec<Arc<str>>,
        item_refs: Vec<CompactItemRef>,
        sealed_prefix: bool,
    },
    Reducing {
        inputs: StageInputs,
        str_pool: Vec<Arc<str>>,
        item_refs: Vec<CompactItemRef>,
        item_ref_pos: usize,
        delta: AccumDelta,
    },
    Pulling {
        delta: ReduceDelta,
        str_pool: Vec<Arc<str>>,
        change_count: usize,
        incoming: (usize, usize),
        items: Vec<Option<PullItemBuilder>>,
    },
    Finished,
}

pub(super) struct ChunkReducerPass {
    cl: Option<ChunkLines>,
    stage_id: String,
    owner_id: u64,
    #[cfg(test)]
    seat: String,
    base_line: u64,
    base_order: u64,
    tracker: StageTracker,
    js_active: bool,
    limits: ReduceLimits,
    stage_frag_cap: usize,
    pull_reply_cap: usize,
    pinned: PinnedPool,
    phase: ReducePhase,
}

impl Drop for ChunkReducerPass {
    fn drop(&mut self) {
        self.transfer_to_closing();
    }
}

enum StepTick {
    Continue,
    Pending,
    Done(Box<ReducedChunk>),
    CapacityExceeded,
    Failed,
}

impl ChunkReducerPass {
    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let phase_b = match &self.phase {
            ReducePhase::Staging { .. } | ReducePhase::Finished => 0,
            ReducePhase::DrainKeys {
                replay_keys,
                alias_keys,
                ..
            } => str_slice_bytes(replay_keys).saturating_add(str_slice_bytes(alias_keys)),
            ReducePhase::NeedItems {
                inputs,
                str_pool,
                item_refs,
                ..
            } => need_items_retained_bytes(inputs, str_pool, item_refs),
            ReducePhase::Reducing {
                inputs,
                str_pool,
                item_refs,
                delta,
                ..
            } => reducing_retained_bytes(inputs, str_pool, item_refs, delta),
            ReducePhase::Pulling {
                delta,
                str_pool,
                items,
                ..
            } => pulling_retained_bytes(delta, str_pool, items),
        };
        self.cl
            .as_ref()
            .map_or(0, |c| c.bytes.retained_bytes())
            .saturating_add(phase_b)
    }

    pub(super) fn new(
        cl: ChunkLines,
        index: &HistoryIndex,
        (owner_id, seat): (u64, String),
        tracker: StageTracker,
    ) -> Self {
        let id = NEXT_STAGE_ID.fetch_add(1, Ordering::Relaxed);
        #[cfg(not(test))]
        drop(seat);
        let tight = cl.cut > 262_144;
        let (stage_frag_cap, pull_reply_cap) = if tight {
            (STAGE_FRAG_TIGHT, PULL_REPLY_TIGHT)
        } else {
            (STAGE_FRAG_CAP, PULL_REPLY_CAP)
        };
        Self {
            cl: Some(cl),
            stage_id: format!("o{owner_id}-p{id}"),
            owner_id,
            #[cfg(test)]
            seat,
            base_line: index.line,
            base_order: index.next_order,
            tracker,
            js_active: false,
            limits: ReduceLimits::bounded(MAX_PULL_CHUNKS, incoming_room_for_budget(0)),
            stage_frag_cap,
            pull_reply_cap,
            pinned: PinnedPool::default(),
            phase: ReducePhase::Staging {
                pos: 0,
                mode: StageMode::Reset,
            },
        }
    }

    pub(super) const fn with_limits(mut self, limits: ReduceLimits) -> Self {
        self.limits = limits;
        if let Some(m) = limits.item_max_incoming_bytes
            && m < 700_000
        {
            self.stage_frag_cap = STAGE_FRAG_TIGHT;
            self.pull_reply_cap = PULL_REPLY_TIGHT;
        }
        self
    }

    fn mark_js_confirmed_absent(&mut self) {
        if self.js_active {
            self.js_active = false;
            self.tracker.mark_confirmed_absent(&self.stage_id);
        }
    }

    fn transfer_to_closing(&mut self) {
        if self.js_active {
            self.js_active = false;
            self.tracker.transfer_to_closing(&self.stage_id);
        }
    }

    fn fail_and_close(
        &mut self,
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        #[cfg(test)]
        {
            live_ledger::clear_owner(live_ledger::OwnerTag::RawReply);
            live_ledger::clear_owner(live_ledger::OwnerTag::PullAssembly);
            live_ledger::clear_owner(live_ledger::OwnerTag::StagePools);
        }
        self.transfer_to_closing();
        let _ = drain_owner_closing(world, self.owner_id, &self.tracker, (budget, metrics));
        StepTick::Failed
    }

    fn pending_or_fail(
        &mut self,
        room: usize,
        world: &mut InstallationWorld,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if room < MIN_LARGE_KEY_ROOM {
            StepTick::Pending
        } else {
            self.fail_and_close(world, (budget, metrics))
        }
    }

    pub(super) fn step(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReduceStep {
        self.step_inner(world, route_meta, (index, None), (budget, metrics))
    }

    pub(super) fn step_open(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (index, open): (&HistoryIndex, OpenRetire<'_>),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReduceStep {
        self.step_inner(world, route_meta, (index, Some(open)), (budget, metrics))
    }

    fn step_inner(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (index, mut open): (&HistoryIndex, Option<OpenRetire<'_>>),
        (b, m): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReduceStep {
        loop {
            let tick = match &self.phase {
                ReducePhase::Staging { .. } => self.step_staging(world, route_meta, index, (b, m)),
                ReducePhase::DrainKeys { .. } => {
                    self.step_drain_keys(world, route_meta, index, (b, m))
                }
                ReducePhase::NeedItems { .. } => self.step_items(world, route_meta, (b, m)),
                ReducePhase::Reducing { .. } => {
                    self.step_reduce(world, route_meta, (index, open.as_mut()), (b, m))
                }
                ReducePhase::Pulling { .. } => self.step_pull(world, route_meta, (b, m)),
                ReducePhase::Finished => StepTick::Failed,
            };
            match tick {
                StepTick::Continue => {}
                StepTick::Pending => return ReduceStep::Pending,
                StepTick::Done(done) => return ReduceStep::Done(done),
                StepTick::CapacityExceeded => return ReduceStep::CapacityExceeded,
                StepTick::Failed => return ReduceStep::Failed,
            }
        }
    }

    fn take_cl(&mut self) -> Option<ChunkLines> {
        self.phase = ReducePhase::Finished;
        self.cl.take()
    }

    fn reserve_stage_slot(&mut self, route_meta: RouteMeta<'_>, raw_len: usize) -> bool {
        #[cfg(test)]
        let seat = self.seat.as_str();
        #[cfg(not(test))]
        let seat = "";
        if !self
            .tracker
            .reserve_pass((self.owner_id, &self.stage_id, seat), route_meta, raw_len)
        {
            return false;
        }
        self.js_active = true;
        true
    }

    fn dispatch_stage_fragment(
        &mut self,
        (mode, span, frag): (StageMode, &StageSpan, String),
        (route_meta, index): (RouteMeta<'_>, &HistoryIndex),
        (world, budget, metrics): (&mut InstallationWorld, &mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let hash_need = frag.len().saturating_add(1).min(budget.hash_rem());
        let Some(hash_res) = budget.reserve_hash(hash_need) else {
            return StepTick::Pending;
        };
        let mut req = build_stage_req((&self.stage_id, self.base_line), mode, span, hash_need);
        let want_resp = span
            .max_bytes
            .map_or(STAGE_ACK_RESP.saturating_add(RESP_WIRE_OVERHEAD), |mb| {
                mb.saturating_add(RESP_WIRE_OVERHEAD)
            });
        let req_need = exact_req_cap(route_meta, &frag, &req);
        let Some(caps) = split_caps(budget.encode_rem(), req_need, want_resp) else {
            budget.settle_hash(hash_res, 0, SettleMode::Exact);
            return StepTick::Pending;
        };
        clamp_req_max_bytes(&mut req, caps.1);
        if mode == StageMode::Reset {
            if !self.reserve_stage_slot(route_meta, span.raw_len) {
                budget.settle_hash(hash_res, 0, SettleMode::Exact);
                return StepTick::Pending;
            }
            metrics.proj_input_bytes = metrics.proj_input_bytes.saturating_add(span.raw_len);
        }
        let Some(out) =
            call_staged_bounded(world, (route_meta, frag, &req), caps, (budget, metrics))
        else {
            budget.settle_hash(hash_res, hash_need, SettleMode::Conservative);
            record_js_digest_metrics(metrics, hash_need);
            return self.fail_and_close(world, (budget, metrics));
        };
        self.finish_stage_reply(
            &out,
            (span.end, span.edge),
            (hash_res, hash_need),
            (index, world, budget, metrics),
        )
    }

    fn step_staging(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let ReducePhase::Staging { pos, mode } = self.phase else {
            return StepTick::Failed;
        };
        if self.tracker.has_closing_for_owner(self.owner_id)
            && !drain_owner_closing(world, self.owner_id, &self.tracker, (budget, metrics))
        {
            return StepTick::Pending;
        }
        let (span, frag) = match pick_stage_span_for_chunk(
            self.cl.as_ref(),
            (&self.stage_id, pos, self.stage_frag_cap),
            route_meta,
            budget,
        ) {
            (StagePick::Ready(v), Some(f)) => (v, f),
            (StagePick::Pending, _) => return StepTick::Pending,
            (StagePick::Failed | StagePick::Ready(_), _) => {
                return self.fail_and_close(world, (budget, metrics));
            }
        };
        self.dispatch_stage_fragment(
            (mode, &span, frag),
            (route_meta, index),
            (world, budget, metrics),
        )
    }

    fn finish_stage_reply(
        &mut self,
        out: &Value,
        (next_pos, edge): (usize, StageEdge),
        (hash_res, hash_need): (BudgetReservation, usize),
        (index, world, budget, metrics): (
            &HistoryIndex,
            &mut InstallationWorld,
            &mut TurnBudget,
            &mut HistoryMetrics,
        ),
    ) -> StepTick {
        let valid_stage = out.get("phase").and_then(Value::as_str) == Some("stage")
            && out.get("accepted").and_then(Value::as_bool) == Some(true);
        let Some(hashed) = valid_stage.then(|| read_hashed_bytes(out)).flatten() else {
            budget.settle_hash(hash_res, hash_need, SettleMode::Conservative);
            record_js_digest_metrics(metrics, hash_need);
            return self.fail_and_close(world, (budget, metrics));
        };
        settle_stage_hash((budget, metrics), hash_res, hash_need, hashed);
        if edge == StageEdge::More {
            if let Some(cl) = self.cl.as_mut()
                && cl.line_ends.len() <= 1
            {
                cl.bytes.release_prefix(next_pos);
            }
            self.phase = ReducePhase::Staging {
                pos: next_pos,
                mode: StageMode::Append,
            };
            return StepTick::Continue;
        }
        self.finish_stage_final(out, index, (world, budget, metrics))
    }

    fn finish_stage_final(
        &mut self,
        out: &Value,
        index: &HistoryIndex,
        (world, budget, metrics): (&mut InstallationWorld, &mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if let Some(cl) = self.cl.as_mut()
            && cl.line_ends.len() <= 1
        {
            cl.bytes.clear();
        }
        let Some(expected_lines) = self.cl.as_ref().map(|c| c.lines) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let Some(keys) = out
            .get("keys")
            .and_then(|v| parse_keys_page(v, expected_lines))
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if keys.done == KeysDone::More {
            self.phase = ReducePhase::DrainKeys {
                lines: keys.lines,
                has_visible: keys.has_visible,
                replay_keys: keys.replay_keys,
                alias_keys: keys.alias_keys,
            };
            return StepTick::Continue;
        }
        self.advance_after_keys(
            (keys.lines, keys.has_visible),
            (&keys.replay_keys, &keys.alias_keys),
            index,
            metrics,
        )
    }

    fn avail_room(&self, route_meta: RouteMeta<'_>, overhead: usize, budget: &TurnBudget) -> usize {
        let req = base_req_bytes(route_meta)
            .saturating_add(overhead)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        budget
            .encode_rem()
            .saturating_sub(req)
            .saturating_sub(RESP_WIRE_OVERHEAD)
    }

    fn step_drain_keys(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let Some(expected_lines) = self.cl.as_ref().map(|c| c.lines) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let max_bytes = self.avail_room(route_meta, 192, budget);
        if max_bytes < MIN_PAGE_ROOM {
            return StepTick::Pending;
        }
        let req = build_keys_req(&self.stage_id, self.base_line, max_bytes);
        let out = match exchange_max_bytes(world, route_meta, req, max_bytes, (budget, metrics)) {
            ExchangeStep::Ok(v) => v,
            ExchangeStep::Pending => return StepTick::Pending,
            ExchangeStep::Failed => return self.fail_and_close(world, (budget, metrics)),
        };
        self.apply_drain_keys_reply(
            &out,
            (expected_lines, max_bytes),
            index,
            (world, budget, metrics),
        )
    }

    fn apply_drain_keys_reply(
        &mut self,
        out: &Value,
        (expected_lines, max_bytes): (u64, usize),
        index: &HistoryIndex,
        (world, budget, metrics): (&mut InstallationWorld, &mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("keys") {
            return self.fail_and_close(world, (budget, metrics));
        }
        let Some(page) = parse_keys_page(out, expected_lines) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let empty = page.replay_keys.is_empty() && page.alias_keys.is_empty();
        let ReducePhase::DrainKeys {
            lines,
            has_visible,
            replay_keys,
            alias_keys,
        } = &mut self.phase
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        replay_keys.extend(page.replay_keys);
        alias_keys.extend(page.alias_keys);
        if page.done == KeysDone::More {
            return if empty {
                self.pending_or_fail(max_bytes, world, (budget, metrics))
            } else {
                StepTick::Continue
            };
        }
        let (done_lines, done_vis) = (*lines, *has_visible);
        let ReducePhase::DrainKeys {
            replay_keys,
            alias_keys,
            ..
        } = mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        self.advance_after_keys(
            (done_lines, done_vis),
            (&replay_keys, &alias_keys),
            index,
            metrics,
        )
    }

    fn advance_after_keys(
        &mut self,
        (lines, has_visible): (u64, bool),
        (replay_keys, alias_keys): (&[String], &[String]),
        index: &HistoryIndex,
        metrics: &mut HistoryMetrics,
    ) -> StepTick {
        if !has_visible && alias_keys.is_empty() {
            self.mark_js_confirmed_absent();
            let Some(mut cl) = self.take_cl() else {
                return StepTick::Failed;
            };
            cl.bytes.clear();
            return StepTick::Done(Box::new(empty_reduced_chunk(
                cl,
                self.base_line.saturating_add(lines),
                self.base_order,
            )));
        }
        let seen = index.lookup_seen(replay_keys, metrics);
        let Some((alias_handles, local_links)) =
            build_alias_handles(index, alias_keys, &mut self.pinned, metrics)
        else {
            return StepTick::Failed;
        };
        if !has_visible && let Some(cl) = self.cl.as_mut() {
            cl.bytes.clear();
        }
        let inputs = StageInputs {
            seen,
            seen_pos: 0,
            alias_handles,
            alias_pos: 0,
            local_links,
            link_pos: 0,
        };
        self.phase = if has_visible {
            ReducePhase::NeedItems {
                inputs,
                str_pool: Vec::new(),
                item_refs: Vec::new(),
                sealed_prefix: false,
            }
        } else {
            ReducePhase::Reducing {
                inputs,
                str_pool: Vec::new(),
                item_refs: Vec::new(),
                item_ref_pos: 0,
                delta: AccumDelta::default(),
            }
        };
        StepTick::Continue
    }

    fn pick_items_batch(&self, route_meta: RouteMeta<'_>, budget: &TurnBudget) -> ItemsPick {
        let avail = self.avail_room(route_meta, 256, budget);
        if avail < MIN_PAGE_ROOM {
            return ItemsPick::Pending;
        }
        let ReducePhase::NeedItems { inputs, .. } = &self.phase else {
            return ItemsPick::Failed;
        };
        pack_items_inputs(inputs, avail)
    }

    fn step_items(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let batch = match self.pick_items_batch(route_meta, budget) {
            ItemsPick::Ready(v) => v,
            ItemsPick::Pending => return StepTick::Pending,
            ItemsPick::Failed => return self.fail_and_close(world, (budget, metrics)),
        };
        let req = build_items_req((&self.stage_id, self.base_line), &batch, self.limits);
        let out =
            match exchange_max_bytes(world, route_meta, req, batch.max_bytes, (budget, metrics)) {
                ExchangeStep::Ok(v) => v,
                ExchangeStep::Pending => return StepTick::Pending,
                ExchangeStep::Failed => return self.fail_and_close(world, (budget, metrics)),
            };
        self.finish_items_reply(&out, &batch, (world, budget, metrics))
    }

    fn finish_items_reply(
        &mut self,
        out: &Value,
        batch: &ItemsBatch,
        (world, budget, metrics): (&mut InstallationWorld, &mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("items")
            || out.get("itemKeys").and_then(Value::as_array).is_none()
        {
            return self.fail_and_close(world, (budget, metrics));
        }
        let done = out.get("done").and_then(Value::as_bool).unwrap_or(true);
        let admitted = out.get("admittedLines").and_then(json_u64);
        let pinned_len = self.pinned.len();
        let ReducePhase::NeedItems {
            inputs,
            str_pool,
            item_refs,
            sealed_prefix,
        } = &mut self.phase
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let Some(empty) = parse_items_compact_reply(out, str_pool, pinned_len, item_refs) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        inputs.advance(batch.next_seen, batch.next_alias, batch.next_link);
        if batch.input_edge == InputEdge::More {
            return StepTick::Continue;
        }
        if !*sealed_prefix {
            let Some(cl) = self.cl.as_mut() else {
                return self.fail_and_close(world, (budget, metrics));
            };
            let keep = admitted.unwrap_or(cl.lines);
            if seal_chunk_prefix(cl, keep).is_none() {
                return self.fail_and_close(world, (budget, metrics));
            }
            *sealed_prefix = true;
        }
        if !done {
            return if empty {
                self.pending_or_fail(batch.max_bytes, world, (budget, metrics))
            } else {
                StepTick::Continue
            };
        }
        self.transition_items_to_reducing()
    }

    fn transition_items_to_reducing(&mut self) -> StepTick {
        let ReducePhase::NeedItems {
            str_pool,
            item_refs,
            ..
        } = mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return StepTick::Failed;
        };
        self.phase = ReducePhase::Reducing {
            inputs: StageInputs::default(),
            str_pool,
            item_refs,
            item_ref_pos: 0,
            delta: AccumDelta::default(),
        };
        StepTick::Continue
    }

    fn pick_reduce_batch(
        &mut self,
        route_meta: RouteMeta<'_>,
        index: &HistoryIndex,
        budget: &TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> ReducePick {
        let avail = self.avail_room(route_meta, 352, budget);
        if avail < MIN_PAGE_ROOM {
            return ReducePick::Pending;
        }
        let ReducePhase::Reducing {
            inputs,
            str_pool,
            item_refs,
            item_ref_pos,
            delta,
        } = &self.phase
        else {
            return ReducePick::Failed;
        };
        let cursor = CompactLookupCursor {
            str_pool,
            item_refs,
            pos: *item_ref_pos,
        };
        pack_reduce_inputs(
            inputs,
            (index, cursor, &mut self.pinned),
            (avail, budget.hash_rem(), delta.hashing_done),
            metrics,
        )
    }

    fn step_reduce(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (index, open): (&HistoryIndex, Option<&mut OpenRetire<'_>>),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let Some(lines) = self.cl.as_ref().map(|c| c.lines) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let batch = match self.pick_reduce_batch(route_meta, index, budget, metrics) {
            ReducePick::Ready(v) => v,
            ReducePick::Pending => return StepTick::Pending,
            ReducePick::Failed => return self.fail_and_close(world, (budget, metrics)),
        };
        let hash_need = if batch.input_edge == InputEdge::Done && !batch.hashing_done {
            batch.hash_cap
        } else {
            0
        };
        let Some(hash_res) = budget.reserve_hash(hash_need) else {
            return StepTick::Pending;
        };
        let req = build_reduce_req(
            (&self.stage_id, self.base_line, self.base_order),
            &batch,
            (hash_need, self.limits),
        );
        let mut out =
            match exchange_max_bytes(world, route_meta, req, batch.max_bytes, (budget, metrics)) {
                ExchangeStep::Ok(v) => v,
                ExchangeStep::Pending => {
                    budget.settle_hash(hash_res, 0, SettleMode::Exact);
                    return StepTick::Pending;
                }
                ExchangeStep::Failed => {
                    budget.settle_hash(hash_res, hash_need, SettleMode::Conservative);
                    record_js_digest_metrics(metrics, hash_need);
                    return self.fail_and_close(world, (budget, metrics));
                }
            };
        self.finish_reduce_reply(
            (&mut out, lines),
            (&batch, hash_res, hash_need),
            open,
            (world, budget, metrics),
        )
    }

    fn finish_reduce_reply(
        &mut self,
        (out, expected_lines): (&mut Value, u64),
        (batch, hash_res, hash_need): (&ReduceBatch, BudgetReservation, usize),
        open: Option<&mut OpenRetire<'_>>,
        (world, budget, metrics): (&mut InstallationWorld, &mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("reduce") {
            budget.settle_hash(hash_res, hash_need, SettleMode::Conservative);
            record_js_digest_metrics(metrics, hash_need);
            return self.fail_and_close(world, (budget, metrics));
        }
        let hashed = read_hashed_bytes(out).unwrap_or(0);
        settle_stage_hash((budget, metrics), hash_res, hash_need, hashed);
        let ReducePhase::Reducing {
            inputs,
            str_pool,
            item_refs,
            item_ref_pos,
            delta,
        } = &mut self.phase
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        inputs.advance(batch.next_seen, batch.next_alias, batch.next_link);
        *item_ref_pos = batch.next_item_ref;
        clear_if_consumed(item_refs, item_ref_pos);
        let Some(added) = merge_delta_fields(out, (str_pool, &self.pinned), delta) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let hashing_done = delta.hashing_done;
        if out.get("done").and_then(Value::as_bool) == Some(false) {
            return match continue_incomplete_reduce_decision(
                (batch.input_edge, hashing_done),
                (hashed, added, budget.hash_rem()),
            ) {
                IncompleteReduceDecision::Continue => StepTick::Continue,
                IncompleteReduceDecision::Pending => StepTick::Pending,
                IncompleteReduceDecision::PendingOrFail => {
                    self.pending_or_fail(batch.max_bytes, world, (budget, metrics))
                }
            };
        }
        self.complete_reduce_done((out, expected_lines), open, (world, budget, metrics))
    }

    fn finish_changes(
        &mut self,
        full: ReduceDelta,
        str_pool: Vec<Arc<str>>,
        changes: Vec<super::conversation_history_compact::CompactHistoryItem>,
    ) -> StepTick {
        self.mark_js_confirmed_absent();
        let pinned = mem::take(&mut self.pinned);
        let Some(cl) = self.take_cl() else {
            return StepTick::Failed;
        };
        StepTick::Done(Box::new(into_reduced_chunk(
            cl,
            full,
            (str_pool, pinned),
            changes,
        )))
    }

    fn complete_reduce_done(
        &mut self,
        (out, expected_lines): (&mut Value, u64),
        open: Option<&mut OpenRetire<'_>>,
        (world, budget, metrics): (&mut InstallationWorld, &mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let ReducePhase::Reducing {
            delta, str_pool, ..
        } = mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let input = (open.as_deref(), &delta, (&*str_pool, &self.pinned));
        let limits = reply_limits(self.limits, out, input);
        let hdr = match parse_done_header_mut(
            out,
            (self.base_line, self.base_order, expected_lines),
            limits,
        ) {
            DoneHeaderCheck::Ok(h) => h,
            DoneHeaderCheck::CapacityExceeded => {
                drop(self.fail_and_close(world, (budget, metrics)));
                return StepTick::CapacityExceeded;
            }
            DoneHeaderCheck::Invalid => return self.fail_and_close(world, (budget, metrics)),
        };
        let full = ReduceDelta {
            next_line: hdr.next_line,
            next_order: hdr.next_order,
            seen_delta: delta.seen_delta,
            alias_delta: delta.alias_delta,
            item_delta: delta.item_delta,
            item_delta_compact: delta.item_delta_compact,
        };
        if hdr.inline_changes.len() == hdr.change_count {
            return self.finish_changes(full, str_pool, hdr.inline_changes);
        }
        if !hdr.inline_changes.is_empty()
            || hdr.change_count > MAX_PULL_CHUNKS
            || open.is_some_and(|r| {
                retire_replaced_open_items(r, &full, (&str_pool, &self.pinned)).is_none()
            })
        {
            return self.fail_and_close(world, (budget, metrics));
        }
        let items = (0..hdr.change_count).map(|_| None).collect();
        #[cfg(test)]
        live_ledger::set_stage_pools_live(&str_pool, &self.pinned, Some(&full));
        self.phase = ReducePhase::Pulling {
            delta: full,
            str_pool,
            change_count: hdr.change_count,
            incoming: (0, hdr.incoming_bytes.min(limits.max_incoming_bytes)),
            items,
        };
        StepTick::Continue
    }

    fn step_pull(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let max_b = self
            .avail_room(route_meta, 192, budget)
            .min(self.pull_reply_cap);
        if max_b < MIN_PAGE_ROOM {
            return StepTick::Pending;
        }
        #[cfg(test)]
        {
            metrics.pull_calls = metrics.pull_calls.saturating_add(1);
        }
        let req = build_pull_req(&self.stage_id, self.base_line, max_b);
        match exchange_max_bytes(world, route_meta, req, max_b, (budget, metrics)) {
            ExchangeStep::Ok(v) => self.apply_pull_reply(world, v, max_b, (budget, metrics)),
            ExchangeStep::Pending => StepTick::Pending,
            ExchangeStep::Failed => self.fail_and_close(world, (budget, metrics)),
        }
    }

    fn apply_pull_reply(
        &mut self,
        world: &mut InstallationWorld,
        mut out: Value,
        max_bytes: usize,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let Some(done) = (out.get("phase").and_then(Value::as_str) == Some("pull"))
            .then(|| out.get("done").and_then(Value::as_bool))
            .flatten()
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let Some(chunks) = out.get_mut("chunks").and_then(Value::as_array_mut) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if !done && chunks.is_empty() {
            return self.pending_or_fail(max_bytes, world, (budget, metrics));
        }
        let ReducePhase::Pulling {
            items,
            str_pool,
            incoming,
            ..
        } = &mut self.phase
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        #[cfg(test)]
        live_ledger::set_raw_reply_chunks(chunks);
        let (cap, mut pulled) = (incoming.1, incoming.0);
        for raw in chunks.drain(..) {
            if apply_pull_chunk(items, raw, (str_pool, &self.pinned), (&mut pulled, cap)).is_none()
            {
                #[cfg(test)]
                live_ledger::clear_owner(live_ledger::OwnerTag::RawReply);
                return self.fail_and_close(world, (budget, metrics));
            }
            #[cfg(test)]
            live_ledger::set_pull_assembly(str_pool, items);
        }
        incoming.0 = pulled;
        #[cfg(test)]
        live_ledger::clear_owner(live_ledger::OwnerTag::RawReply);
        if !done {
            return StepTick::Continue;
        }
        self.finish_pull()
    }

    fn finish_pull(&mut self) -> StepTick {
        let ReducePhase::Pulling {
            delta,
            str_pool,
            change_count,
            incoming,
            items,
        } = mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return StepTick::Failed;
        };
        let Some(changes) = (incoming.0 == incoming.1)
            .then(|| finalize_pulled_items(items))
            .flatten()
            .filter(|c| c.len() == change_count)
        else {
            #[cfg(test)]
            live_ledger::clear_owner(live_ledger::OwnerTag::PullAssembly);
            return StepTick::Failed;
        };
        self.finish_changes(delta, str_pool, changes)
    }
}
