use super::conversation_budget::{BudgetReservation, SettleMode, TurnBudget};
use super::conversation_history_compact::{
    CompactItemRef, CompactLookupCursor, StageMode, build_items_req, build_keys_req,
    build_pull_req, build_reduce_req, build_stage_req, clear_if_consumed, empty_reduced_chunk,
    into_reduced_chunk, parse_items_compact_reply,
};
#[cfg(test)]
use super::conversation_history_compact::{
    need_items_retained_bytes, pulling_retained_bytes, reducing_retained_bytes, str_slice_bytes,
};
use super::conversation_history_index::{ChunkLines, HistoryIndex, HistoryMetrics};
use super::conversation_history_stage::{
    AccumDelta, DropRoute, InputEdge, ItemsBatch, ItemsPick, KeysDone, MIN_LARGE_KEY_ROOM,
    MIN_PAGE_ROOM, PullItemBuilder, RESP_WIRE_OVERHEAD, ReduceBatch, ReduceDelta, ReducePick,
    RouteMeta, STAGE_ACK_RESP, StageEdge, StagePick, StageRecord, StageSpan, StageTracker,
    apply_pull_chunk, base_req_bytes, call_staged_bounded, clamp_req_max_bytes,
    drain_owner_closing, exact_req_cap, finalize_pulled_items, json_str_utf8_bytes,
    merge_delta_fields, pack_items_inputs, pack_reduce_inputs, parse_done_header, parse_keys_page,
    pick_stage_span_from_rest, read_hashed_bytes, record_js_digest_metrics, split_caps,
};
pub(super) use super::conversation_history_stage::{ReduceStep, ReducedChunk};
use super::runner_impl::InstallationWorld;
use core::mem;
use core::sync::atomic::{AtomicU64, Ordering};
use serde_json::Value;

static NEXT_STAGE_ID: AtomicU64 = AtomicU64::new(1);

const PULL_REPLY_CAP: usize = 245_760;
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
        seen: Vec<String>,
        seen_pos: usize,
        aliases: Vec<(String, Value)>,
        alias_pos: usize,
        str_pool: Vec<String>,
        item_refs: Vec<CompactItemRef>,
    },
    Reducing {
        seen: Vec<String>,
        seen_pos: usize,
        aliases: Vec<(String, Value)>,
        alias_pos: usize,
        str_pool: Vec<String>,
        item_refs: Vec<CompactItemRef>,
        item_ref_pos: usize,
        delta: AccumDelta,
    },
    Pulling {
        delta: ReduceDelta,
        str_pool: Vec<String>,
        change_count: usize,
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
    Failed,
}

impl ChunkReducerPass {
    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let cl_b = self.cl.as_ref().map_or(0, |c| c.bytes.len());
        let phase_b = match &self.phase {
            ReducePhase::Staging { .. } | ReducePhase::Finished => 0,
            ReducePhase::DrainKeys {
                replay_keys,
                alias_keys,
                ..
            } => str_slice_bytes(replay_keys).saturating_add(str_slice_bytes(alias_keys)),
            ReducePhase::NeedItems {
                seen,
                aliases,
                str_pool,
                item_refs,
                ..
            } => need_items_retained_bytes(seen, aliases, str_pool, item_refs),
            ReducePhase::Reducing {
                seen,
                aliases,
                str_pool,
                item_refs,
                delta,
                ..
            } => reducing_retained_bytes(seen, aliases, str_pool, item_refs, delta),
            ReducePhase::Pulling {
                delta,
                str_pool,
                items,
                ..
            } => pulling_retained_bytes(delta, str_pool, items),
        };
        cl_b.saturating_add(phase_b)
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
            phase: ReducePhase::Staging {
                pos: 0,
                mode: StageMode::Reset,
            },
        }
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
        loop {
            let tick = match &self.phase {
                ReducePhase::Staging { .. } => {
                    self.step_staging(world, route_meta, index, (budget, metrics))
                }
                ReducePhase::DrainKeys { .. } => {
                    self.step_drain_keys(world, route_meta, index, (budget, metrics))
                }
                ReducePhase::NeedItems { .. } => {
                    self.step_items(world, route_meta, (budget, metrics))
                }
                ReducePhase::Reducing { .. } => {
                    self.step_reduce(world, route_meta, index, (budget, metrics))
                }
                ReducePhase::Pulling { .. } => self.step_pull(world, route_meta, (budget, metrics)),
                ReducePhase::Finished => StepTick::Failed,
            };
            match tick {
                StepTick::Continue => {}
                StepTick::Pending => return ReduceStep::Pending,
                StepTick::Done(done) => return ReduceStep::Done(done),
                StepTick::Failed => return ReduceStep::Failed,
            }
        }
    }

    fn take_cl(&mut self) -> Option<ChunkLines> {
        self.phase = ReducePhase::Finished;
        self.cl.take()
    }

    fn pick_stage_span(
        &self,
        pos: usize,
        route_meta: RouteMeta<'_>,
        budget: &TurnBudget,
    ) -> StagePick {
        let Some(cl) = self.cl.as_ref() else {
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
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let avail = budget.encode_rem().saturating_sub(req_fixed);
        let max_hash = budget.hash_rem().saturating_sub(1);
        pick_stage_span_from_rest(
            (pos, transcript.len(), raw.len()),
            rest,
            (req_fixed, avail, max_hash),
        )
    }

    fn reserve_stage_slot(&mut self, route_meta: RouteMeta<'_>, raw_len: usize) -> bool {
        #[cfg(not(test))]
        let _ = raw_len;
        let rec = StageRecord {
            world_gen: self.tracker.current_world_gen(),
            owner: self.owner_id,
            stage_id: self.stage_id.clone(),
            route: DropRoute {
                #[cfg(test)]
                seat: self.seat.clone(),
                profile: route_meta.0.clone(),
                session: route_meta.1.to_owned(),
                cwd: route_meta.2.to_owned(),
            },
            #[cfg(test)]
            bytes: raw_len,
        };
        if !self.tracker.try_reserve(rec) {
            return false;
        }
        self.js_active = true;
        true
    }

    fn dispatch_stage_fragment(
        &mut self,
        (mode, span, frag): (StageMode, &StageSpan, &str),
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
        let req_need = exact_req_cap(route_meta, frag, &req);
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
        let span = match self.pick_stage_span(pos, route_meta, budget) {
            StagePick::Ready(v) => v,
            StagePick::Pending => return StepTick::Pending,
            StagePick::Failed => return self.fail_and_close(world, (budget, metrics)),
        };
        let Some(frag) = self
            .cl
            .as_ref()
            .and_then(|c| c.bytes.get(span.start..span.end))
            .and_then(|b| str::from_utf8(b).ok())
            .map(ToOwned::to_owned)
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        self.dispatch_stage_fragment(
            (mode, &span, &frag),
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
        let mode = if hashed <= hash_need {
            SettleMode::Exact
        } else {
            SettleMode::Conservative
        };
        budget.settle_hash(hash_res, hashed, mode);
        record_js_digest_metrics(metrics, hashed);
        if edge == StageEdge::More {
            self.phase = ReducePhase::Staging {
                pos: next_pos,
                mode: StageMode::Append,
            };
            return StepTick::Continue;
        }
        if let Some(cl) = self.cl.as_mut() {
            cl.bytes.clear();
            cl.bytes.shrink_to_fit();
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
        let req_bytes = base_req_bytes(route_meta)
            .saturating_add(192)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let max_bytes = budget
            .encode_rem()
            .saturating_sub(req_bytes)
            .saturating_sub(RESP_WIRE_OVERHEAD);
        if max_bytes < MIN_PAGE_ROOM {
            return StepTick::Pending;
        }
        let mut req = build_keys_req(&self.stage_id, self.base_line, max_bytes);
        let req_need = exact_req_cap(route_meta, "", &req);
        let want_resp = max_bytes.saturating_add(RESP_WIRE_OVERHEAD);
        let Some(caps) = split_caps(budget.encode_rem(), req_need, want_resp) else {
            return StepTick::Pending;
        };
        clamp_req_max_bytes(&mut req, caps.1);
        let Some(out) = call_staged_bounded(world, (route_meta, "", &req), caps, (budget, metrics))
        else {
            return self.fail_and_close(world, (budget, metrics));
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
            let Some(cl) = self.take_cl() else {
                return StepTick::Failed;
            };
            return StepTick::Done(Box::new(empty_reduced_chunk(
                cl,
                self.base_line.saturating_add(lines),
                self.base_order,
            )));
        }
        let seen = index.lookup_seen(replay_keys, metrics);
        let aliases: Vec<_> = index
            .lookup_aliases(alias_keys, metrics)
            .into_iter()
            .collect();
        self.phase = if has_visible {
            ReducePhase::NeedItems {
                seen,
                seen_pos: 0,
                aliases,
                alias_pos: 0,
                str_pool: Vec::new(),
                item_refs: Vec::new(),
            }
        } else {
            ReducePhase::Reducing {
                seen,
                seen_pos: 0,
                aliases,
                alias_pos: 0,
                str_pool: Vec::new(),
                item_refs: Vec::new(),
                item_ref_pos: 0,
                delta: AccumDelta::default(),
            }
        };
        StepTick::Continue
    }

    fn pick_items_batch(&self, route_meta: RouteMeta<'_>, budget: &TurnBudget) -> ItemsPick {
        let req_fixed = base_req_bytes(route_meta)
            .saturating_add(224)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let avail = budget
            .encode_rem()
            .saturating_sub(req_fixed)
            .saturating_sub(RESP_WIRE_OVERHEAD);
        if avail < MIN_PAGE_ROOM {
            return ItemsPick::Pending;
        }
        let ReducePhase::NeedItems {
            seen,
            seen_pos,
            aliases,
            alias_pos,
            ..
        } = &self.phase
        else {
            return ItemsPick::Failed;
        };
        pack_items_inputs((seen, *seen_pos), (aliases, *alias_pos), avail)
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
        let mut req = build_items_req((&self.stage_id, self.base_line), &batch);
        let req_need = exact_req_cap(route_meta, "", &req);
        let want_resp = batch.max_bytes.saturating_add(RESP_WIRE_OVERHEAD);
        let Some(caps) = split_caps(budget.encode_rem(), req_need, want_resp) else {
            return StepTick::Pending;
        };
        clamp_req_max_bytes(&mut req, caps.1);
        let Some(out) = call_staged_bounded(world, (route_meta, "", &req), caps, (budget, metrics))
        else {
            return self.fail_and_close(world, (budget, metrics));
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
        let ReducePhase::NeedItems {
            seen,
            seen_pos,
            aliases,
            alias_pos,
            str_pool,
            item_refs,
        } = &mut self.phase
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let Some(empty) = parse_items_compact_reply(out, str_pool, item_refs) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        *seen_pos = batch.next_seen;
        *alias_pos = batch.next_alias;
        clear_if_consumed(seen, seen_pos);
        clear_if_consumed(aliases, alias_pos);
        if batch.input_edge == InputEdge::More {
            return StepTick::Continue;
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
            seen: Vec::new(),
            seen_pos: 0,
            aliases: Vec::new(),
            alias_pos: 0,
            str_pool,
            item_refs,
            item_ref_pos: 0,
            delta: AccumDelta::default(),
        };
        StepTick::Continue
    }

    fn pick_reduce_batch(
        &self,
        route_meta: RouteMeta<'_>,
        index: &HistoryIndex,
        budget: &TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> ReducePick {
        let req_fixed = base_req_bytes(route_meta)
            .saturating_add(320)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let avail = budget
            .encode_rem()
            .saturating_sub(req_fixed)
            .saturating_sub(RESP_WIRE_OVERHEAD);
        if avail < MIN_PAGE_ROOM {
            return ReducePick::Pending;
        }
        let ReducePhase::Reducing {
            seen,
            seen_pos,
            aliases,
            alias_pos,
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
            (seen, *seen_pos),
            (aliases, *alias_pos),
            (index, cursor),
            (avail, budget.hash_rem(), delta.hashing_done),
            metrics,
        )
    }

    fn step_reduce(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: RouteMeta<'_>,
        index: &HistoryIndex,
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
        let mut req = build_reduce_req(
            (&self.stage_id, self.base_line, self.base_order),
            &batch,
            hash_need,
        );
        let req_need = exact_req_cap(route_meta, "", &req);
        let want_resp = batch.max_bytes.saturating_add(RESP_WIRE_OVERHEAD);
        let Some(caps) = split_caps(budget.encode_rem(), req_need, want_resp) else {
            budget.settle_hash(hash_res, 0, SettleMode::Exact);
            return StepTick::Pending;
        };
        clamp_req_max_bytes(&mut req, caps.1);
        let Some(out) = call_staged_bounded(world, (route_meta, "", &req), caps, (budget, metrics))
        else {
            budget.settle_hash(hash_res, hash_need, SettleMode::Conservative);
            record_js_digest_metrics(metrics, hash_need);
            return self.fail_and_close(world, (budget, metrics));
        };
        self.finish_reduce_reply(
            &out,
            lines,
            (&batch, hash_res, hash_need),
            (world, budget, metrics),
        )
    }

    fn finish_reduce_reply(
        &mut self,
        out: &Value,
        expected_lines: u64,
        (batch, hash_res, hash_need): (&ReduceBatch, BudgetReservation, usize),
        (world, budget, metrics): (&mut InstallationWorld, &mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("reduce") {
            budget.settle_hash(hash_res, hash_need, SettleMode::Conservative);
            record_js_digest_metrics(metrics, hash_need);
            return self.fail_and_close(world, (budget, metrics));
        }
        let hashed = read_hashed_bytes(out).unwrap_or(0);
        let mode = if hashed <= hash_need {
            SettleMode::Exact
        } else {
            SettleMode::Conservative
        };
        budget.settle_hash(hash_res, hashed, mode);
        record_js_digest_metrics(metrics, hashed);
        let ReducePhase::Reducing {
            seen,
            seen_pos,
            aliases,
            alias_pos,
            str_pool,
            item_refs,
            item_ref_pos,
            delta,
        } = &mut self.phase
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        *seen_pos = batch.next_seen;
        *alias_pos = batch.next_alias;
        *item_ref_pos = batch.next_item_ref;
        clear_if_consumed(seen, seen_pos);
        clear_if_consumed(aliases, alias_pos);
        clear_if_consumed(item_refs, item_ref_pos);
        let Some(added) = merge_delta_fields(out, str_pool, delta) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let hashing_done = delta.hashing_done;
        if out.get("done").and_then(Value::as_bool) == Some(false) {
            return self.continue_incomplete_reduce(
                world,
                (batch.input_edge, hashing_done),
                (hashed, added, batch.max_bytes),
                (budget, metrics),
            );
        }
        self.complete_reduce_done(world, out, expected_lines, (budget, metrics))
    }

    fn continue_incomplete_reduce(
        &mut self,
        world: &mut InstallationWorld,
        (input_edge, hashing_done): (InputEdge, bool),
        (hashed, added, max_bytes): (usize, usize, usize),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if input_edge == InputEdge::More {
            return StepTick::Continue;
        }
        if !hashing_done {
            return if budget.hash_rem() < 4 || hashed == 0 {
                StepTick::Pending
            } else {
                StepTick::Continue
            };
        }
        if added == 0 {
            return self.pending_or_fail(max_bytes, world, (budget, metrics));
        }
        StepTick::Continue
    }

    fn complete_reduce_done(
        &mut self,
        world: &mut InstallationWorld,
        out: &Value,
        expected_lines: u64,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let Some(hdr) = parse_done_header(out, (self.base_line, self.base_order, expected_lines))
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let ReducePhase::Reducing {
            delta, str_pool, ..
        } = mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return self.fail_and_close(world, (budget, metrics));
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
            self.mark_js_confirmed_absent();
            let Some(cl) = self.take_cl() else {
                return StepTick::Failed;
            };
            return StepTick::Done(Box::new(into_reduced_chunk(
                cl,
                full,
                str_pool,
                hdr.inline_changes,
            )));
        }
        if !hdr.inline_changes.is_empty() || hdr.change_count > MAX_PULL_CHUNKS {
            return self.fail_and_close(world, (budget, metrics));
        }
        let items = (0..hdr.change_count).map(|_| None).collect();
        self.phase = ReducePhase::Pulling {
            delta: full,
            str_pool,
            change_count: hdr.change_count,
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
        let req_bytes = base_req_bytes(route_meta)
            .saturating_add(192)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let max_bytes = budget
            .encode_rem()
            .saturating_sub(req_bytes)
            .saturating_sub(RESP_WIRE_OVERHEAD)
            .min(PULL_REPLY_CAP);
        if max_bytes < MIN_PAGE_ROOM {
            return StepTick::Pending;
        }
        let mut req = build_pull_req(&self.stage_id, self.base_line, max_bytes);
        let req_need = exact_req_cap(route_meta, "", &req);
        let want_resp = max_bytes.saturating_add(RESP_WIRE_OVERHEAD);
        let Some(caps) = split_caps(budget.encode_rem(), req_need, want_resp) else {
            return StepTick::Pending;
        };
        clamp_req_max_bytes(&mut req, caps.1);
        let Some(out) = call_staged_bounded(world, (route_meta, "", &req), caps, (budget, metrics))
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        self.apply_pull_reply(world, &out, max_bytes, (budget, metrics))
    }

    fn apply_pull_reply(
        &mut self,
        world: &mut InstallationWorld,
        out: &Value,
        max_bytes: usize,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("pull") {
            return self.fail_and_close(world, (budget, metrics));
        }
        let Some(done) = out.get("done").and_then(Value::as_bool) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let Some(chunks) = out.get("chunks").and_then(Value::as_array) else {
            return self.fail_and_close(world, (budget, metrics));
        };
        if !done && chunks.is_empty() {
            return self.pending_or_fail(max_bytes, world, (budget, metrics));
        }
        let ReducePhase::Pulling {
            items, str_pool, ..
        } = &mut self.phase
        else {
            return self.fail_and_close(world, (budget, metrics));
        };
        let pool_len = str_pool.len();
        for raw in chunks {
            if apply_pull_chunk(items, raw, pool_len).is_none() {
                return self.fail_and_close(world, (budget, metrics));
            }
        }
        if !done {
            return StepTick::Continue;
        }
        self.mark_js_confirmed_absent();
        self.finish_pull()
    }

    fn finish_pull(&mut self) -> StepTick {
        let ReducePhase::Pulling {
            delta,
            str_pool,
            change_count,
            items,
        } = mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return StepTick::Failed;
        };
        let Some(changes) = finalize_pulled_items(items, &str_pool) else {
            return StepTick::Failed;
        };
        if changes.len() != change_count {
            return StepTick::Failed;
        }
        let Some(cl) = self.cl.take() else {
            return StepTick::Failed;
        };
        StepTick::Done(Box::new(into_reduced_chunk(cl, delta, str_pool, changes)))
    }
}
