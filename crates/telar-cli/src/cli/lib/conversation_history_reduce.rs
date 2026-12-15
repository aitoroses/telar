#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{TURN_ENCODE_CAP, TurnBudget};
use super::conversation_history_index::{
    AliasDelta, ChunkLines, HistoryIndex, HistoryMetrics, ItemDelta, json_u64, read_alias_delta,
    read_item_delta, read_str_list,
};
use super::js_transport::JsTransport;
use super::runner_impl::InstallationWorld;
use core::mem;
use core::sync::atomic::{AtomicU64, Ordering};
use serde_json::{Map, Value, json};

static NEXT_STAGE_ID: AtomicU64 = AtomicU64::new(1);

const STAGE_FRAG_CAP: usize = 65_536;
const PULL_REPLY_CAP: usize = 131_072;
const MIN_STAGE_ROOM: usize = 256;
const MIN_PULL_ROOM: usize = 1_024;
const MAX_PULL_CHUNKS: usize = 1_024;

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum StageEdge {
    More,
    Final,
}

struct ReduceDelta {
    next_line: u64,
    next_order: u64,
    seen_delta: Vec<String>,
    alias_delta: AliasDelta,
    item_delta: ItemDelta,
}

struct PullItemBuilder {
    id: String,
    order: u64,
    revision: u64,
    role: String,
    text: String,
    complete: bool,
}

enum ReducePhase {
    Staging {
        pos: usize,
        mode: StageMode,
    },
    NeedItems {
        seen: Vec<String>,
        aliases: Map<String, Value>,
    },
    Reducing {
        seen: Vec<String>,
        aliases: Map<String, Value>,
        items: Map<String, Value>,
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
    phase: ReducePhase,
}

struct KeysReply {
    lines: u64,
    has_visible: bool,
    replay_keys: Vec<String>,
    alias_keys: Vec<String>,
}

fn json_char_escaped_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if u32::from(c) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

fn slice_stage_fragment(rest: &str, max_hash: usize, max_json: usize) -> usize {
    let mut end = 0_usize;
    let mut json_used = 0_usize;
    for (idx, ch) in rest.char_indices() {
        let raw_next = idx.saturating_add(ch.len_utf8());
        let json_next = json_used.saturating_add(json_char_escaped_len(ch));
        if raw_next > max_hash || json_next > max_json {
            break;
        }
        end = raw_next;
        json_used = json_next;
    }
    end
}

fn base_req_overhead((profile, session, cwd): (&Value, &str, &str)) -> usize {
    let sample = json!({
        "runtime": profile.get("runtime"),
        "profile": profile,
        "session": session,
        "context": { "cwd": cwd },
    });
    serde_json::to_string(&sample)
        .map_or(1_024, |s| s.len())
        .saturating_add(512)
}

fn wire_req_estimate(args: &Value) -> usize {
    serde_json::to_string(args)
        .map_or(4_096, |s| s.len())
        .saturating_add(128)
}

fn keys_resp_reserve(lines: u64) -> usize {
    let n = usize::try_from(lines).unwrap_or(64);
    n.saturating_mul(320).saturating_add(512)
}

fn reduce_resp_reserve(lines: u64) -> usize {
    let n = usize::try_from(lines).unwrap_or(64);
    n.saturating_mul(512).saturating_add(1_024)
}

fn call_staged(
    world: &mut InstallationWorld,
    (profile, session, cwd): (&Value, &str, &str),
    transcript: &str,
    reducer: &Value,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<Value> {
    let args = json!({
        "runtime": profile.get("runtime"),
        "profile": profile,
        "session": session,
        "context": { "cwd": cwd, "reducer": reducer },
        "transcript": transcript
    });
    let res = world.exchange("runtime:history", args);
    let (req_bytes, resp_bytes) = world
        .transport
        .as_ref()
        .map_or((0, 0), JsTransport::last_wire_bytes);
    let wire = req_bytes.saturating_add(resp_bytes);
    budget.charge_encode(wire);
    let state_in = req_bytes.saturating_sub(transcript.len());
    metrics.charge_exchange(req_bytes, resp_bytes, state_in.saturating_add(resp_bytes));
    res.ok()
}

const fn charge_js_digest_budget(
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
    hashed: usize,
) {
    budget.charge_hash(hashed);
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(hashed);
}

fn parse_keys_body(out: &Value, expected_lines: u64) -> Option<KeysReply> {
    let lines = json_u64(out.get("lines")?)?;
    if lines != expected_lines {
        return None;
    }
    let has_visible = out.get("hasVisible")?.as_bool()?;
    let replay_keys = read_str_list(out.get("replayKeys")?)?;
    let alias_keys = read_str_list(out.get("aliasKeys")?)?;
    Some(KeysReply {
        lines,
        has_visible,
        replay_keys,
        alias_keys,
    })
}

fn read_hashed_bytes(out: &Value) -> Option<usize> {
    let raw = json_u64(out.get("hashedBytes")?)?;
    usize::try_from(raw).ok()
}

const fn can_afford_call(budget: &TurnBudget, req_est: usize, resp_est: usize) -> bool {
    let need = req_est.saturating_add(resp_est);
    budget.encode_rem() >= need || budget.encode_rem() >= TURN_ENCODE_CAP
}

fn apply_pull_chunk(items: &mut [Option<PullItemBuilder>], raw: &Value) -> Option<()> {
    let obj = raw.as_object()?;
    let idx = usize::try_from(json_u64(obj.get("index")?)?).ok()?;
    let id = obj.get("id")?.as_str()?;
    let order = json_u64(obj.get("order")?)?;
    let revision = json_u64(obj.get("revision")?)?;
    let role = obj.get("role")?.as_str()?;
    let text = obj.get("text")?.as_str()?;
    let complete = obj.get("complete")?.as_bool()?;
    let slot = items.get_mut(idx)?;
    match slot {
        Some(existing) => {
            if existing.complete
                || existing.id != id
                || existing.order != order
                || existing.revision != revision
                || existing.role != role
            {
                return None;
            }
            existing.text.push_str(text);
            existing.complete = complete;
        }
        None => {
            *slot = Some(PullItemBuilder {
                id: id.to_owned(),
                order,
                revision,
                role: role.to_owned(),
                text: text.to_owned(),
                complete,
            });
        }
    }
    Some(())
}

fn finalize_pulled_items(items: Vec<Option<PullItemBuilder>>) -> Option<Vec<Value>> {
    let mut out = Vec::with_capacity(items.len());
    for slot in items {
        let b = slot?;
        if !b.complete {
            return None;
        }
        out.push(json!({
            "id": b.id,
            "order": b.order,
            "revision": b.revision,
            "role": b.role,
            "text": b.text,
        }));
    }
    Some(out)
}

enum StepTick {
    Continue,
    Pending,
    Done(Box<ReducedChunk>),
    Failed,
}

struct StageFragment<'a> {
    frag: &'a str,
    next_pos: usize,
    edge: StageEdge,
    raw_len: usize,
}

enum StagePick<'a> {
    Ready(StageFragment<'a>),
    Pending,
    Failed,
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
            | ReducePhase::NeedItems { .. }
            | ReducePhase::Reducing { .. }
            | ReducePhase::Finished => 0,
        };
        cl_b.saturating_add(pull_b)
    }

    pub(super) fn new(cl: ChunkLines, index: &HistoryIndex) -> Self {
        let id = NEXT_STAGE_ID.fetch_add(1, Ordering::Relaxed);
        Self {
            cl: Some(cl),
            stage_id: format!("s{id}"),
            base_line: index.line,
            base_order: index.next_order,
            phase: ReducePhase::Staging {
                pos: 0,
                mode: StageMode::Reset,
            },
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

    fn next_stage_fragment<'a>(
        &'a self,
        pos: usize,
        route_meta: (&Value, &str, &str),
        budget: &TurnBudget,
    ) -> StagePick<'a> {
        let Some(cl) = self.cl.as_ref() else {
            return StagePick::Failed;
        };
        let Some(raw_slice) = cl.bytes.get(..cl.cut) else {
            return StagePick::Failed;
        };
        let Ok(transcript) = str::from_utf8(raw_slice) else {
            return StagePick::Failed;
        };
        let Some(rest) = transcript.get(pos..) else {
            return StagePick::Failed;
        };
        let reserve = base_req_overhead(route_meta).saturating_add(keys_resp_reserve(cl.lines));
        let max_json = budget
            .encode_rem()
            .saturating_sub(reserve)
            .min(STAGE_FRAG_CAP);
        let max_hash = budget.hash_rem().saturating_sub(1);
        if max_json < MIN_STAGE_ROOM || max_hash == 0 {
            return StagePick::Pending;
        }
        let frag_len = slice_stage_fragment(rest, max_hash, max_json);
        if frag_len == 0 {
            return StagePick::Pending;
        }
        let Some(frag) = rest.get(..frag_len) else {
            return StagePick::Failed;
        };
        let next_pos = pos.saturating_add(frag_len);
        let edge = if next_pos >= transcript.len() {
            StageEdge::Final
        } else {
            StageEdge::More
        };
        StagePick::Ready(StageFragment {
            frag,
            next_pos,
            edge,
            raw_len: raw_slice.len(),
        })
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
        let StageFragment {
            frag,
            next_pos,
            edge,
            raw_len,
        } = match self.next_stage_fragment(pos, route_meta, budget) {
            StagePick::Ready(v) => v,
            StagePick::Pending => return StepTick::Pending,
            StagePick::Failed => return StepTick::Failed,
        };
        let req = json!({
            "phase": "stage",
            "stageId": self.stage_id,
            "line": self.base_line,
            "reset": mode == StageMode::Reset,
            "final": edge == StageEdge::Final,
        });
        if mode == StageMode::Reset {
            metrics.proj_input_bytes = metrics.proj_input_bytes.saturating_add(raw_len);
        }
        let Some(out) = call_staged(world, route_meta, frag, &req, (budget, metrics)) else {
            return StepTick::Failed;
        };
        self.finish_stage_reply(&out, (next_pos, edge), index, (budget, metrics))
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
            return StepTick::Failed;
        }
        let Some(hashed) = read_hashed_bytes(out) else {
            return StepTick::Failed;
        };
        charge_js_digest_budget(budget, metrics, hashed);
        #[cfg(test)]
        observe::record_js_digest(hashed);
        if edge == StageEdge::More {
            self.phase = ReducePhase::Staging {
                pos: next_pos,
                mode: StageMode::Append,
            };
            return StepTick::Continue;
        }
        let Some(expected_lines) = self.cl.as_ref().map(|c| c.lines) else {
            return StepTick::Failed;
        };
        let Some(keys) = out
            .get("keys")
            .and_then(|v| parse_keys_body(v, expected_lines))
        else {
            return StepTick::Failed;
        };
        self.advance_after_keys(&keys, index, metrics)
    }

    fn advance_after_keys(
        &mut self,
        keys: &KeysReply,
        index: &HistoryIndex,
        metrics: &mut HistoryMetrics,
    ) -> StepTick {
        if !keys.has_visible && keys.alias_keys.is_empty() {
            let Some(cl) = self.take_cl() else {
                return StepTick::Failed;
            };
            return StepTick::Done(Box::new(ReducedChunk {
                cl,
                next_line: self.base_line.saturating_add(keys.lines),
                next_order: self.base_order,
                seen_delta: Vec::new(),
                alias_delta: Vec::new(),
                item_delta: Vec::new(),
                changes: Vec::new(),
            }));
        }
        let seen = index.lookup_seen(&keys.replay_keys, metrics);
        let aliases = index.lookup_aliases(&keys.alias_keys, metrics);
        self.phase = if keys.has_visible {
            ReducePhase::NeedItems { seen, aliases }
        } else {
            ReducePhase::Reducing {
                seen,
                aliases,
                items: Map::new(),
            }
        };
        StepTick::Continue
    }

    fn step_items(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: (&Value, &str, &str),
        index: &HistoryIndex,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let Some(lines) = self.cl.as_ref().map(|c| c.lines) else {
            return StepTick::Failed;
        };
        let ReducePhase::NeedItems { seen, aliases } = &self.phase else {
            return StepTick::Failed;
        };
        let req = json!({
            "phase": "items",
            "stageId": self.stage_id,
            "line": self.base_line,
            "seen": seen,
            "aliases": aliases,
        });
        let req_est = base_req_overhead(route_meta).saturating_add(wire_req_estimate(&req));
        if !can_afford_call(budget, req_est, keys_resp_reserve(lines)) {
            return StepTick::Pending;
        }
        let Some(out) = call_staged(world, route_meta, "", &req, (budget, metrics)) else {
            return StepTick::Failed;
        };
        if out.get("phase").and_then(Value::as_str) != Some("items") {
            return StepTick::Failed;
        }
        let Some(item_keys) = out.get("itemKeys").and_then(read_str_list) else {
            return StepTick::Failed;
        };
        let items = index.lookup_items(&item_keys, metrics);
        let ReducePhase::NeedItems { seen, aliases } =
            mem::replace(&mut self.phase, ReducePhase::Finished)
        else {
            return StepTick::Failed;
        };
        self.phase = ReducePhase::Reducing {
            seen,
            aliases,
            items,
        };
        StepTick::Continue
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
        let ReducePhase::Reducing {
            seen,
            aliases,
            items,
        } = &self.phase
        else {
            return StepTick::Failed;
        };
        let hash_cap = budget.hash_rem();
        if hash_cap == 0 {
            return StepTick::Pending;
        }
        let req = json!({
            "phase": "reduce",
            "stageId": self.stage_id,
            "line": self.base_line,
            "nextOrder": self.base_order,
            "seen": seen,
            "aliases": aliases,
            "items": items,
            "hashCap": hash_cap,
        });
        let req_est = base_req_overhead(route_meta).saturating_add(wire_req_estimate(&req));
        if !can_afford_call(budget, req_est, reduce_resp_reserve(lines)) {
            return StepTick::Pending;
        }
        let Some(out) = call_staged(world, route_meta, "", &req, (budget, metrics)) else {
            return StepTick::Failed;
        };
        self.finish_reduce_reply(&out, lines, (budget, metrics))
    }

    fn parse_reduce_delta(&self, out: &Value, expected_lines: u64) -> Option<(ReduceDelta, usize)> {
        let next_line = json_u64(out.get("line")?)?;
        if next_line != self.base_line.saturating_add(expected_lines) {
            return None;
        }
        let next_order = json_u64(out.get("nextOrder")?)?;
        if next_order < self.base_order {
            return None;
        }
        let seen_delta = read_str_list(out.get("seenDelta")?)?;
        let alias_delta = read_alias_delta(out.get("aliasDelta")?)?;
        let item_delta = read_item_delta(out.get("itemDelta")?)?;
        let change_count = usize::try_from(json_u64(out.get("changeCount")?)?).ok()?;
        Some((
            ReduceDelta {
                next_line,
                next_order,
                seen_delta,
                alias_delta,
                item_delta,
            },
            change_count,
        ))
    }

    fn finish_reduce_reply(
        &mut self,
        out: &Value,
        expected_lines: u64,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        if out.get("phase").and_then(Value::as_str) != Some("reduce") {
            return StepTick::Failed;
        }
        if let Some(hashed) = read_hashed_bytes(out) {
            charge_js_digest_budget(budget, metrics, hashed);
            #[cfg(test)]
            observe::record_js_digest(hashed);
        }
        if out.get("done").and_then(Value::as_bool) == Some(false) {
            return StepTick::Pending;
        }
        let Some((delta, change_count)) = self.parse_reduce_delta(out, expected_lines) else {
            return StepTick::Failed;
        };
        if change_count == 0 {
            let Some(cl) = self.take_cl() else {
                return StepTick::Failed;
            };
            return StepTick::Done(Box::new(ReducedChunk {
                cl,
                next_line: delta.next_line,
                next_order: delta.next_order,
                seen_delta: delta.seen_delta,
                alias_delta: delta.alias_delta,
                item_delta: delta.item_delta,
                changes: Vec::new(),
            }));
        }
        if change_count > MAX_PULL_CHUNKS {
            return StepTick::Failed;
        }
        let items = (0..change_count).map(|_| None).collect();
        self.phase = ReducePhase::Pulling {
            delta,
            change_count,
            items,
        };
        StepTick::Continue
    }

    fn step_pull(
        &mut self,
        world: &mut InstallationWorld,
        route_meta: (&Value, &str, &str),
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> StepTick {
        let req_reserve = base_req_overhead(route_meta).saturating_add(256);
        let max_bytes = budget
            .encode_rem()
            .saturating_sub(req_reserve)
            .min(PULL_REPLY_CAP);
        if max_bytes < MIN_PULL_ROOM {
            return StepTick::Pending;
        }
        let req = json!({
            "phase": "pull",
            "stageId": self.stage_id,
            "line": self.base_line,
            "maxBytes": max_bytes,
        });
        let Some(out) = call_staged(world, route_meta, "", &req, (budget, metrics)) else {
            return StepTick::Failed;
        };
        if out.get("phase").and_then(Value::as_str) != Some("pull") {
            return StepTick::Failed;
        }
        let Some(done) = out.get("done").and_then(Value::as_bool) else {
            return StepTick::Failed;
        };
        let Some(chunks) = out.get("chunks").and_then(Value::as_array) else {
            return StepTick::Failed;
        };
        let ReducePhase::Pulling { items, .. } = &mut self.phase else {
            return StepTick::Failed;
        };
        if !done && chunks.is_empty() {
            return StepTick::Failed;
        }
        for raw in chunks {
            if apply_pull_chunk(items, raw).is_none() {
                return StepTick::Failed;
            }
        }
        if !done {
            return StepTick::Continue;
        }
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

#[cfg(test)]
fn spill_and_reduce_bytes(
    spill: Option<&super::conversation_history_index::LineSpill>,
    reduce: Option<&ChunkReducerPass>,
) -> usize {
    use super::conversation_history_index::LineSpill;
    spill
        .map_or(0, LineSpill::retained_bytes)
        .saturating_add(reduce.map_or(0, ChunkReducerPass::retained_bytes))
}

#[cfg(test)]
fn phase_retained_bytes(phase: &super::conversation_history_state::StreamPhase) -> usize {
    use super::conversation_history_state::StreamPhase;
    use super::conversation_page_writer::{EnvelopeBuilder, PageBuilder, SnapshotEnvelope};

    match phase {
        StreamPhase::Opening(o) => {
            spill_and_reduce_bytes(o.spill.as_ref(), o.pending_reduce.as_ref()).saturating_add(
                o.page_builder
                    .as_ref()
                    .map_or(0, PageBuilder::retained_bytes),
            )
        }
        StreamPhase::Resuming(r) => {
            let sp = spill_and_reduce_bytes(r.spill.as_ref(), r.pending_reduce.as_ref());
            let act = r
                .active_encode
                .as_ref()
                .map_or(0, |(_, w)| w.retained_bytes());
            let env = r
                .env_builder
                .as_ref()
                .map_or(0, EnvelopeBuilder::retained_bytes)
                .saturating_add(r.env.as_ref().map_or(0, SnapshotEnvelope::retained_bytes));
            sp.saturating_add(r.delta_total_bytes)
                .saturating_add(act)
                .saturating_add(env)
        }
        StreamPhase::Rebuilding(rb) => {
            spill_and_reduce_bytes(rb.spill.as_ref(), rb.pending_reduce.as_ref())
        }
        StreamPhase::Live | StreamPhase::Detached => 0,
    }
}

#[cfg(test)]
impl super::conversation_history_state::Stream {
    pub(super) fn retained_bytes(&self) -> usize {
        use super::conversation_history_index::LineSpill;
        use super::conversation_page_writer::PageBuilder;

        let items_b: usize = self.items.iter().map(|v| v.to_string().len()).sum();
        let spill_b = self
            .tail_spill
            .as_ref()
            .map_or(0, LineSpill::retained_bytes)
            .saturating_add(
                self.tail_reduce
                    .as_ref()
                    .map_or(0, ChunkReducerPass::retained_bytes),
            );
        let page_b = self
            .page_builder
            .as_ref()
            .map_or(0, PageBuilder::retained_bytes);
        self.index
            .meta_bytes
            .saturating_add(items_b)
            .saturating_add(spill_b)
            .saturating_add(page_b)
            .saturating_add(phase_retained_bytes(&self.phase))
    }
}
