use super::conversation_budget::TurnBudget;
use super::conversation_history_index::{
    AliasDelta, ChunkLines, HistoryIndex, HistoryMetrics, ItemDelta, json_u64, read_str_list,
};
use super::conversation_history_stage::{
    AccumDelta, InputEdge, KeysDone, MIN_LARGE_KEY_ROOM, MIN_PAGE_ROOM, PullItemBuilder,
    RESP_WIRE_OVERHEAD, ReduceBatch, ReducePick, RouteMeta, StageEdge, StagePick, StageSpan,
    StageTracker, apply_pull_chunk, base_req_bytes, call_staged, charge_js_digest_budget,
    finalize_pulled_items, flush_abandoned_budgeted, json_str_utf8_bytes, merge_delta_fields,
    pack_kv_batch, pack_reduce_inputs, pack_str_batch, parse_keys_page, pick_stage_span_from_rest,
    read_hashed_bytes, stage_fragment_hash_bytes,
};
use super::runner_impl::InstallationWorld;
use core::mem;
use core::sync::atomic::{AtomicU64, Ordering};
use serde_json::{Map, Value, json};

static NEXT_STAGE_ID: AtomicU64 = AtomicU64::new(1);

const PULL_REPLY_CAP: usize = 245_760;
const MAX_PULL_CHUNKS: usize = 16_384;

pub(super) struct ReducedChunk {
    pub(super) cl: ChunkLines,
    pub(super) next_line: u64,
    pub(super) next_order: u64,
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: AliasDelta,
    pub(super) item_delta: ItemDelta,
    pub(super) changes: Vec<Value>,
}

pub(super) type CommittedChunk = (ChunkLines, Vec<Value>);

impl ReducedChunk {
    pub(super) fn commit_index(self, index: &mut HistoryIndex) -> Option<CommittedChunk> {
        index.apply_validated(
            (self.next_line, self.next_order),
            self.seen_delta,
            self.alias_delta,
            self.item_delta,
        )?;
        Some((self.cl, self.changes))
    }
}

pub(super) enum ReduceStep {
    Pending,
    Done(Box<ReducedChunk>),
    Failed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StageMode {
    Reset,
    Append,
}

struct ReduceDelta {
    next_line: u64,
    next_order: u64,
    seen_delta: Vec<String>,
    alias_delta: AliasDelta,
    item_delta: ItemDelta,
}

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
        item_keys: Vec<String>,
    },
    Reducing {
        seen: Vec<String>,
        seen_pos: usize,
        aliases: Vec<(String, Value)>,
        alias_pos: usize,
        items: Vec<(String, Value)>,
        item_pos: usize,
        delta: AccumDelta,
    },
    Pulling {
        delta: ReduceDelta,
        change_count: usize,
        items: Vec<Option<PullItemBuilder>>,
    },
    Finished,
}

pub(super) struct ChunkReducerPass {
    cl: Option<ChunkLines>,
    stage_id: String,
    base_line: u64,
    base_order: u64,
    tracker: StageTracker,
    js_active: bool,
    js_bytes: usize,
    phase: ReducePhase,
}

impl Drop for ChunkReducerPass {
    fn drop(&mut self) {
        if self.js_active {
            self.js_active = false;
            self.tracker
                .abandon(mem::take(&mut self.stage_id), self.js_bytes);
        }
    }
}

enum StepTick {
    Continue,
    Pending,
    Done(Box<ReducedChunk>),
    Failed,
}

struct ItemsBatch {
    seen: Vec<String>,
    aliases: Map<String, Value>,
    next_seen: usize,
    next_alias: usize,
    input_edge: InputEdge,
    max_bytes: usize,
}

enum ItemsPick {
    Ready(ItemsBatch),
    Pending,
    Failed,
}

struct StageSend {
    frag_hash: usize,
    out: Option<Value>,
}

struct DoneHeader {
    next_line: u64,
    next_order: u64,
    inline_changes: Vec<Value>,
    change_count: usize,
}

impl ChunkReducerPass {
    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        let cl_b = self.cl.as_ref().map_or(0, |c| c.bytes.len());
        let pull_b = match &self.phase {
            ReducePhase::Pulling { items, .. } => items
                .iter()
                .flatten()
                .map(|b| b.text.len().saturating_add(b.id.len()))
                .sum(),
            ReducePhase::Staging { .. }
            | ReducePhase::DrainKeys { .. }
            | ReducePhase::NeedItems { .. }
            | ReducePhase::Reducing { .. }
            | ReducePhase::Finished => 0,
        };
        cl_b.saturating_add(pull_b)
    }

    pub(super) fn new(
        cl: ChunkLines,
        index: &HistoryIndex,
        owner_id: u64,
        tracker: StageTracker,
    ) -> Self {
        let id = NEXT_STAGE_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            cl: Some(cl),
            stage_id: format!("o{owner_id}-p{id}"),
            base_line: index.line,
            base_order: index.next_order,
            tracker,
            js_active: false,
            js_bytes: 0,
            phase: ReducePhase::Staging {
                pos: 0,
                mode: StageMode::Reset,
            },
        }
    }

    fn mark_js_closed(&mut self) {
        if self.js_active {
            self.js_active = false;
            self.js_bytes = 0;
            self.tracker.mark_done(&self.stage_id);
        }
    }

    fn pending_or_fail(&mut self, room: usize) -> StepTick {
        if room < MIN_LARGE_KEY_ROOM {
            StepTick::Pending
        } else {
            self.mark_js_closed();
            StepTick::Failed
        }
    }

    pub(super) fn step(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: (&Value, &str, &str),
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
                    self.step_items(world, route_meta, index, (budget, metrics))
                }
                ReducePhase::Reducing { .. } => {
                    self.step_reduce(world, route_meta, (budget, metrics))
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
        route_meta: (&Value, &str, &str),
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
            .saturating_add(128)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let avail = budget.encode_rem().saturating_sub(req_fixed);
        let max_hash = budget.hash_rem().saturating_sub(1);
        pick_stage_span_from_rest(
            (pos, transcript.len(), raw.len()),
            rest,
            (req_fixed, avail, max_hash),
        )
    }

    fn step_staging(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: (&Value, &str, &str),
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let ReducePhase::Staging { pos, mode } = self.phase else {
            return StepTick::Failed;
        };
        if self.tracker.has_abandoned()
            && !flush_abandoned_budgeted(world, route_meta, &self.tracker, (budget, metrics))
        {
            return StepTick::Pending;
        }
        let span = match self.pick_stage_span(pos, route_meta, budget) {
            StagePick::Ready(v) => v,
            StagePick::Pending => return StepTick::Pending,
            StagePick::Failed => return StepTick::Failed,
        };
        let mut req = json!({
            "phase": "stage",
            "stageId": self.stage_id,
            "line": self.base_line,
            "reset": mode == StageMode::Reset,
            "final": span.edge == StageEdge::Final,
        });
        if let (Some(mb), Some(obj)) = (span.max_bytes, req.as_object_mut()) {
            obj.insert(String::from("maxBytes"), json!(mb));
        }
        if mode == StageMode::Reset {
            metrics.proj_input_bytes = metrics.proj_input_bytes.saturating_add(span.raw_len);
            self.js_active = true;
            self.js_bytes = span.raw_len;
            self.tracker.mark_active(&self.stage_id, span.raw_len);
        }
        let Some(sent) = self.send_stage_span((world, route_meta), &span, &req, (budget, metrics))
        else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let Some(out) = sent.out else {
            self.mark_js_closed();
            charge_js_digest_budget(budget, metrics, sent.frag_hash);
            return StepTick::Failed;
        };
        self.finish_stage_reply(&out, (span.end, span.edge), index, (budget, metrics))
    }

    fn send_stage_span(
        &self,
        (world, route_meta): (&mut InstallationWorld, RouteMeta<'_>),
        span: &StageSpan,
        req: &Value,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> Option<StageSend> {
        let raw = self.cl.as_ref()?.bytes.get(span.start..span.end)?;
        let frag = str::from_utf8(raw).ok()?;
        let frag_hash = stage_fragment_hash_bytes(frag);
        let out = call_staged(world, route_meta, frag, req, (budget, metrics));
        Some(StageSend { frag_hash, out })
    }

    fn finish_stage_reply(
        &mut self,
        out: &Value,
        (next_pos, edge): (usize, StageEdge),
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("stage")
            || out.get("accepted").and_then(Value::as_bool) != Some(true)
        {
            self.mark_js_closed();
            return StepTick::Failed;
        }
        let Some(hashed) = read_hashed_bytes(out) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        charge_js_digest_budget(budget, metrics, hashed);
        if edge == StageEdge::More {
            self.phase = ReducePhase::Staging {
                pos: next_pos,
                mode: StageMode::Append,
            };
            return StepTick::Continue;
        }
        let Some(expected_lines) = self.cl.as_ref().map(|c| c.lines) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let Some(keys) = out
            .get("keys")
            .and_then(|v| parse_keys_page(v, expected_lines))
        else {
            self.mark_js_closed();
            return StepTick::Failed;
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
        route_meta: (&Value, &str, &str),
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let Some(expected_lines) = self.cl.as_ref().map(|c| c.lines) else {
            return StepTick::Failed;
        };
        let req_bytes = base_req_bytes(route_meta)
            .saturating_add(96)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let max_bytes = budget
            .encode_rem()
            .saturating_sub(req_bytes)
            .saturating_sub(RESP_WIRE_OVERHEAD);
        if max_bytes < MIN_PAGE_ROOM {
            return StepTick::Pending;
        }
        let req = json!({
            "phase": "keys",
            "stageId": self.stage_id,
            "line": self.base_line,
            "maxBytes": max_bytes,
        });
        let Some(out) = call_staged(world, route_meta, "", &req, (budget, metrics)) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        self.apply_drain_keys_reply(&out, (expected_lines, max_bytes), index, metrics)
    }

    fn apply_drain_keys_reply(
        &mut self,
        out: &Value,
        (expected_lines, max_bytes): (u64, usize),
        index: &HistoryIndex,
        metrics: &mut HistoryMetrics,
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("keys") {
            self.mark_js_closed();
            return StepTick::Failed;
        }
        let Some(page) = parse_keys_page(out, expected_lines) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let empty = page.replay_keys.is_empty() && page.alias_keys.is_empty();
        let ReducePhase::DrainKeys {
            lines,
            has_visible,
            replay_keys,
            alias_keys,
        } = &mut self.phase
        else {
            return StepTick::Failed;
        };
        replay_keys.extend(page.replay_keys);
        alias_keys.extend(page.alias_keys);
        if page.done == KeysDone::More {
            return if empty {
                self.pending_or_fail(max_bytes)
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
            return StepTick::Failed;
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
            self.mark_js_closed();
            let Some(cl) = self.take_cl() else {
                return StepTick::Failed;
            };
            return StepTick::Done(Box::new(ReducedChunk {
                cl,
                next_line: self.base_line.saturating_add(lines),
                next_order: self.base_order,
                seen_delta: Vec::new(),
                alias_delta: Vec::new(),
                item_delta: Vec::new(),
                changes: Vec::new(),
            }));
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
                item_keys: Vec::new(),
            }
        } else {
            ReducePhase::Reducing {
                seen,
                seen_pos: 0,
                aliases,
                alias_pos: 0,
                items: Vec::new(),
                item_pos: 0,
                delta: AccumDelta::default(),
            }
        };
        StepTick::Continue
    }

    fn pick_items_batch(&self, route_meta: (&Value, &str, &str), budget: &TurnBudget) -> ItemsPick {
        let req_fixed = base_req_bytes(route_meta)
            .saturating_add(128)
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
        let has_inputs = *seen_pos < seen.len() || *alias_pos < aliases.len();
        let req_room = avail.saturating_sub(MIN_PAGE_ROOM);
        let (b_seen, next_seen, u_s) = pack_str_batch(seen, *seen_pos, req_room);
        let ab = pack_kv_batch(aliases, *alias_pos, req_room.saturating_sub(u_s));
        if has_inputs && next_seen == *seen_pos && ab.next == *alias_pos {
            return if req_room < MIN_LARGE_KEY_ROOM {
                ItemsPick::Pending
            } else {
                ItemsPick::Failed
            };
        }
        let max_bytes = avail.saturating_sub(u_s.saturating_add(ab.used));
        if max_bytes < MIN_PAGE_ROOM {
            return ItemsPick::Pending;
        }
        let input_edge = if next_seen < seen.len() || ab.next < aliases.len() {
            InputEdge::More
        } else {
            InputEdge::Done
        };
        ItemsPick::Ready(ItemsBatch {
            seen: b_seen,
            aliases: ab.map,
            next_seen,
            next_alias: ab.next,
            input_edge,
            max_bytes,
        })
    }

    fn step_items(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: (&Value, &str, &str),
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let batch = match self.pick_items_batch(route_meta, budget) {
            ItemsPick::Ready(v) => v,
            ItemsPick::Pending => return StepTick::Pending,
            ItemsPick::Failed => {
                self.mark_js_closed();
                return StepTick::Failed;
            }
        };
        let req = json!({
            "phase": "items",
            "stageId": self.stage_id,
            "line": self.base_line,
            "seen": batch.seen,
            "aliases": batch.aliases,
            "moreInputs": batch.input_edge == InputEdge::More,
            "maxBytes": batch.max_bytes,
        });
        let Some(out) = call_staged(world, route_meta, "", &req, (budget, metrics)) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        self.finish_items_reply(&out, &batch, index, metrics)
    }

    fn finish_items_reply(
        &mut self,
        out: &Value,
        batch: &ItemsBatch,
        index: &HistoryIndex,
        metrics: &mut HistoryMetrics,
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("items") {
            self.mark_js_closed();
            return StepTick::Failed;
        }
        let Some(keys) = out.get("itemKeys").and_then(read_str_list) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let done = out.get("done").and_then(Value::as_bool).unwrap_or(true);
        let empty = keys.is_empty();
        let ReducePhase::NeedItems {
            seen_pos,
            alias_pos,
            item_keys,
            ..
        } = &mut self.phase
        else {
            return StepTick::Failed;
        };
        *seen_pos = batch.next_seen;
        *alias_pos = batch.next_alias;
        item_keys.extend(keys);
        if batch.input_edge == InputEdge::More {
            return StepTick::Continue;
        }
        if !done {
            return if empty {
                self.pending_or_fail(batch.max_bytes)
            } else {
                StepTick::Continue
            };
        }
        self.transition_items_to_reducing(index, metrics)
    }

    fn transition_items_to_reducing(
        &mut self,
        index: &HistoryIndex,
        metrics: &mut HistoryMetrics,
    ) -> StepTick {
        let ReducePhase::NeedItems { item_keys, .. } =
            mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return StepTick::Failed;
        };
        let items: Vec<_> = index
            .lookup_items(&item_keys, metrics)
            .into_iter()
            .collect();
        self.phase = ReducePhase::Reducing {
            seen: Vec::new(),
            seen_pos: 0,
            aliases: Vec::new(),
            alias_pos: 0,
            items,
            item_pos: 0,
            delta: AccumDelta::default(),
        };
        StepTick::Continue
    }

    fn pick_reduce_batch(
        &self,
        route_meta: (&Value, &str, &str),
        budget: &TurnBudget,
    ) -> ReducePick {
        let req_fixed = base_req_bytes(route_meta)
            .saturating_add(176)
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
            items,
            item_pos,
            delta,
        } = &self.phase
        else {
            return ReducePick::Failed;
        };
        pack_reduce_inputs(
            (seen, *seen_pos),
            (aliases, *alias_pos),
            (items, *item_pos),
            (avail, budget.hash_rem(), delta.hashing_done),
        )
    }

    fn step_reduce(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: (&Value, &str, &str),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let Some(lines) = self.cl.as_ref().map(|c| c.lines) else {
            return StepTick::Failed;
        };
        let batch = match self.pick_reduce_batch(route_meta, budget) {
            ReducePick::Ready(v) => v,
            ReducePick::Pending => return StepTick::Pending,
            ReducePick::Failed => {
                self.mark_js_closed();
                return StepTick::Failed;
            }
        };
        let req = json!({
            "phase": "reduce",
            "stageId": self.stage_id,
            "line": self.base_line,
            "nextOrder": self.base_order,
            "seen": batch.seen,
            "aliases": batch.aliases,
            "items": batch.items,
            "moreInputs": batch.input_edge == InputEdge::More,
            "hashCap": batch.hash_cap,
            "maxBytes": batch.max_bytes,
        });
        let Some(out) = call_staged(world, route_meta, "", &req, (budget, metrics)) else {
            self.mark_js_closed();
            if batch.input_edge == InputEdge::Done && !batch.hashing_done {
                charge_js_digest_budget(budget, metrics, batch.hash_cap);
            }
            return StepTick::Failed;
        };
        self.finish_reduce_reply(&out, lines, &batch, (budget, metrics))
    }

    fn finish_reduce_reply(
        &mut self,
        out: &Value,
        expected_lines: u64,
        batch: &ReduceBatch,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("reduce") {
            self.mark_js_closed();
            return StepTick::Failed;
        }
        let hashed = read_hashed_bytes(out).unwrap_or(0);
        if hashed > 0 {
            charge_js_digest_budget(budget, metrics, hashed);
        }
        let ReducePhase::Reducing {
            seen_pos,
            alias_pos,
            item_pos,
            delta,
            ..
        } = &mut self.phase
        else {
            return StepTick::Failed;
        };
        *seen_pos = batch.next_seen;
        *alias_pos = batch.next_alias;
        *item_pos = batch.next_item;
        let Some(added) = merge_delta_fields(out, delta) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let hashing_done = delta.hashing_done;
        if out.get("done").and_then(Value::as_bool) == Some(false) {
            return self.continue_incomplete_reduce(
                (batch.input_edge, hashing_done),
                (hashed, added, batch.max_bytes),
                budget,
            );
        }
        self.complete_reduce_done(out, expected_lines)
    }

    fn continue_incomplete_reduce(
        &mut self,
        (input_edge, hashing_done): (InputEdge, bool),
        (hashed, added, max_bytes): (usize, usize, usize),
        budget: &TurnBudget,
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
            return self.pending_or_fail(max_bytes);
        }
        StepTick::Continue
    }

    fn complete_reduce_done(&mut self, out: &Value, expected_lines: u64) -> StepTick {
        let Some(hdr) = self.parse_done_header(out, expected_lines) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let ReducePhase::Reducing { delta, .. } =
            mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let full = ReduceDelta {
            next_line: hdr.next_line,
            next_order: hdr.next_order,
            seen_delta: delta.seen_delta,
            alias_delta: delta.alias_delta,
            item_delta: delta.item_delta,
        };
        if hdr.inline_changes.len() == hdr.change_count {
            self.mark_js_closed();
            let Some(cl) = self.take_cl() else {
                return StepTick::Failed;
            };
            return StepTick::Done(Box::new(ReducedChunk {
                cl,
                next_line: full.next_line,
                next_order: full.next_order,
                seen_delta: full.seen_delta,
                alias_delta: full.alias_delta,
                item_delta: full.item_delta,
                changes: hdr.inline_changes,
            }));
        }
        if !hdr.inline_changes.is_empty() || hdr.change_count > MAX_PULL_CHUNKS {
            self.mark_js_closed();
            return StepTick::Failed;
        }
        let items = (0..hdr.change_count).map(|_| None).collect();
        self.phase = ReducePhase::Pulling {
            delta: full,
            change_count: hdr.change_count,
            items,
        };
        StepTick::Continue
    }

    fn parse_done_header(&self, out: &Value, expected_lines: u64) -> Option<DoneHeader> {
        let next_line = out.get("line").and_then(json_u64)?;
        if next_line != self.base_line.saturating_add(expected_lines) {
            return None;
        }
        let next_order = out.get("nextOrder").and_then(json_u64)?;
        if next_order < self.base_order {
            return None;
        }
        let inline_changes = out.get("changes").and_then(Value::as_array)?.clone();
        let change_count = out
            .get("changeCount")
            .and_then(json_u64)
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(inline_changes.len());
        Some(DoneHeader {
            next_line,
            next_order,
            inline_changes,
            change_count,
        })
    }

    fn step_pull(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: (&Value, &str, &str),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let req_bytes = base_req_bytes(route_meta)
            .saturating_add(96)
            .saturating_add(json_str_utf8_bytes(&self.stage_id));
        let max_bytes = budget
            .encode_rem()
            .saturating_sub(req_bytes)
            .saturating_sub(RESP_WIRE_OVERHEAD)
            .min(PULL_REPLY_CAP);
        if max_bytes < MIN_PAGE_ROOM {
            return StepTick::Pending;
        }
        let req = json!({
            "phase": "pull",
            "stageId": self.stage_id,
            "line": self.base_line,
            "maxBytes": max_bytes,
        });
        let Some(out) = call_staged(world, route_meta, "", &req, (budget, metrics)) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        self.apply_pull_reply(&out, max_bytes)
    }

    fn apply_pull_reply(&mut self, out: &Value, max_bytes: usize) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("pull") {
            self.mark_js_closed();
            return StepTick::Failed;
        }
        let Some(done) = out.get("done").and_then(Value::as_bool) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        let Some(chunks) = out.get("chunks").and_then(Value::as_array) else {
            self.mark_js_closed();
            return StepTick::Failed;
        };
        if !done && chunks.is_empty() {
            return self.pending_or_fail(max_bytes);
        }
        let ReducePhase::Pulling { items, .. } = &mut self.phase else {
            return StepTick::Failed;
        };
        for raw in chunks {
            if apply_pull_chunk(items, raw).is_none() {
                self.mark_js_closed();
                return StepTick::Failed;
            }
        }
        if !done {
            return StepTick::Continue;
        }
        self.mark_js_closed();
        self.finish_pull()
    }

    fn finish_pull(&mut self) -> StepTick {
        let ReducePhase::Pulling {
            delta,
            change_count,
            items,
        } = mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return StepTick::Failed;
        };
        let Some(changes) = finalize_pulled_items(items) else {
            return StepTick::Failed;
        };
        if changes.len() != change_count {
            return StepTick::Failed;
        }
        let Some(cl) = self.cl.take() else {
            return StepTick::Failed;
        };
        StepTick::Done(Box::new(ReducedChunk {
            cl,
            next_line: delta.next_line,
            next_order: delta.next_order,
            seen_delta: delta.seen_delta,
            alias_delta: delta.alias_delta,
            item_delta: delta.item_delta,
            changes,
        }))
    }
}
