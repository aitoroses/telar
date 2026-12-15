use super::conversation_budget::{TURN_ENCODE_CAP, TURN_HASH_CAP, TurnBudget};
use super::conversation_history_index::{
    AliasDelta, HistoryMetrics, ItemDelta, json_u64, read_alias_delta, read_item_delta,
    read_str_list,
};
#[cfg(test)]
use super::conversation_history_reduce::ChunkReducerPass;
use super::js_transport::JsTransport;
use super::runner_impl::InstallationWorld;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub(super) const REQ_WIRE_OVERHEAD: usize = 192;
pub(super) const RESP_WIRE_OVERHEAD: usize = 96;
pub(super) const STAGE_ACK_RESP: usize = 160;
pub(super) const FINAL_MIN_RESP: usize = 1_024;
pub(super) const MIN_STAGE_ROOM: usize = 512;
pub(super) const MIN_PAGE_ROOM: usize = 1_024;
pub(super) const MIN_LARGE_KEY_ROOM: usize = 65_536;
pub(super) const STAGE_FRAG_CAP: usize = 262_144;
const DROP_BATCH_MAX: usize = 64;

pub(super) type RouteMeta<'a> = (&'a Value, &'a str, &'a str);
pub(super) type KvEntry = (String, Value);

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
    pub(super) aliases: Map<String, Value>,
    pub(super) items: Map<String, Value>,
    pub(super) next_seen: usize,
    pub(super) next_alias: usize,
    pub(super) next_item: usize,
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

pub(super) fn pick_stage_span_from_rest(
    (pos, total_len, raw_len): (usize, usize, usize),
    rest: &str,
    (req_fixed, avail, max_hash): (usize, usize, usize),
) -> StagePick {
    let max_json_final = avail
        .saturating_sub(FINAL_MIN_RESP)
        .saturating_sub(RESP_WIRE_OVERHEAD)
        .min(STAGE_FRAG_CAP);
    let (f_end, f_json) = slice_stage_fragment(rest, max_hash, max_json_final);
    if f_end == rest.len() && max_hash >= rest.len() {
        let max_bytes = avail
            .saturating_sub(f_json)
            .saturating_sub(RESP_WIRE_OVERHEAD);
        return StagePick::Ready(StageSpan {
            start: pos,
            end: total_len,
            edge: StageEdge::Final,
            raw_len,
            max_bytes: Some(max_bytes),
        });
    }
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
        .min(STAGE_FRAG_CAP);
    if max_json_more < MIN_STAGE_ROOM || max_hash < 4 {
        return StagePick::Pending;
    }
    let (frag_len, _) = slice_stage_fragment(rest, max_hash, max_json_more);
    let next_pos = pos.saturating_add(frag_len);
    if frag_len == 0 || next_pos >= total_len {
        return StagePick::Pending;
    }
    StagePick::Ready(StageSpan {
        start: pos,
        end: next_pos,
        edge: StageEdge::More,
        raw_len,
        max_bytes: None,
    })
}

pub(super) fn pack_reduce_inputs(
    (seen, seen_pos): (&[String], usize),
    (aliases, alias_pos): (&[KvEntry], usize),
    (items, item_pos): (&[KvEntry], usize),
    (avail, hash_cap, hashing_done): (usize, usize, bool),
) -> ReducePick {
    let has_inputs = seen_pos < seen.len() || alias_pos < aliases.len() || item_pos < items.len();
    let req_room = avail.saturating_sub(MIN_PAGE_ROOM);
    let (b_seen, n_seen, u_s) = pack_str_batch(seen, seen_pos, req_room);
    let ab = pack_kv_batch(aliases, alias_pos, req_room.saturating_sub(u_s));
    let ib = pack_kv_batch(
        items,
        item_pos,
        req_room.saturating_sub(u_s).saturating_sub(ab.used),
    );
    if has_inputs && n_seen == seen_pos && ab.next == alias_pos && ib.next == item_pos {
        return if req_room < MIN_LARGE_KEY_ROOM {
            ReducePick::Pending
        } else {
            ReducePick::Failed
        };
    }
    let input_edge = if n_seen < seen.len() || ab.next < aliases.len() || ib.next < items.len() {
        InputEdge::More
    } else {
        InputEdge::Done
    };
    if input_edge == InputEdge::Done && !hashing_done && hash_cap < 4 {
        return ReducePick::Pending;
    }
    let max_bytes = avail.saturating_sub(u_s.saturating_add(ab.used).saturating_add(ib.used));
    if max_bytes < MIN_PAGE_ROOM {
        return ReducePick::Pending;
    }
    ReducePick::Ready(ReduceBatch {
        seen: b_seen,
        aliases: ab.map,
        items: ib.map,
        next_seen: n_seen,
        next_alias: ab.next,
        next_item: ib.next,
        input_edge,
        hashing_done,
        hash_cap,
        max_bytes,
    })
}

#[derive(Default)]
struct StageTrackerState {
    active_bytes: BTreeMap<String, usize>,
    abandoned: Vec<(String, usize)>,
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

    pub(super) fn mark_active(&self, id: &str, bytes: usize) {
        self.lock().active_bytes.insert(id.to_owned(), bytes);
    }

    pub(super) fn mark_done(&self, id: &str) {
        self.lock().active_bytes.remove(id);
    }

    pub(super) fn abandon(&self, id: String, bytes: usize) {
        if id.is_empty() {
            return;
        }
        let mut st = self.lock();
        let tracked = st.active_bytes.remove(&id).unwrap_or(bytes);
        st.abandoned.push((id, tracked));
    }

    pub(super) fn clear_all(&self) {
        let mut st = self.lock();
        st.active_bytes.clear();
        st.abandoned.clear();
    }

    pub(super) fn has_abandoned(&self) -> bool {
        !self.lock().abandoned.is_empty()
    }

    fn peek_abandoned_batch(&self) -> Vec<String> {
        let st = self.lock();
        st.abandoned
            .iter()
            .take(DROP_BATCH_MAX)
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn remove_abandoned_batch(&self, count: usize) {
        let mut st = self.lock();
        let n = count.min(st.abandoned.len());
        drop(st.abandoned.drain(..n));
    }

    #[cfg(test)]
    pub(super) fn retained_js_bytes(&self) -> usize {
        let st = self.lock();
        let active: usize = st.active_bytes.values().copied().sum();
        let pend: usize = st.abandoned.iter().map(|(_, b)| *b).sum();
        drop(st);
        active.saturating_add(pend)
    }
}

pub(super) fn flush_abandoned_unbudgeted(
    world: &mut InstallationWorld,
    route_meta: (&Value, &str, &str),
    tracker: &StageTracker,
) {
    loop {
        let ids = tracker.peek_abandoned_batch();
        if ids.is_empty() {
            return;
        }
        let count = ids.len();
        let req = json!({ "phase": "drop", "stageIds": ids, "line": 0 });
        let args = build_history_args(route_meta, "", &req);
        drop(world.exchange("runtime:history", args));
        tracker.remove_abandoned_batch(count);
    }
}

pub(super) fn flush_abandoned_budgeted(
    world: &mut InstallationWorld,
    route_meta: (&Value, &str, &str),
    tracker: &StageTracker,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> bool {
    let base = base_req_bytes(route_meta);
    loop {
        let ids = tracker.peek_abandoned_batch();
        if ids.is_empty() {
            return true;
        }
        let ids_bytes: usize = ids
            .iter()
            .map(|id| json_str_utf8_bytes(id).saturating_add(1))
            .sum();
        let need = base
            .saturating_add(64)
            .saturating_add(ids_bytes)
            .saturating_add(RESP_WIRE_OVERHEAD)
            .saturating_add(64);
        if budget.encode_rem() < need {
            return false;
        }
        let count = ids.len();
        let req = json!({ "phase": "drop", "stageIds": ids, "line": 0 });
        drop(call_staged(world, route_meta, "", &req, (budget, metrics)));
        tracker.remove_abandoned_batch(count);
    }
}

#[derive(Default)]
pub(super) struct AccumDelta {
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: AliasDelta,
    pub(super) item_delta: ItemDelta,
    pub(super) hashing_done: bool,
}

pub(super) struct PullItemBuilder {
    pub(super) id: String,
    pub(super) order: u64,
    pub(super) revision: u64,
    pub(super) role: String,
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

pub(super) struct KvBatch {
    pub(super) map: Map<String, Value>,
    pub(super) next: usize,
    pub(super) used: usize,
}

fn json_char_escaped_len(ch: char) -> usize {
    match ch {
        '"' | '\\' | '\x08' | '\x0c' | '\n' | '\r' | '\t' => 2,
        c if u32::from(c) < 0x20 => 6,
        c => c.len_utf8(),
    }
}

pub(super) fn json_str_utf8_bytes(s: &str) -> usize {
    let mut bytes = 2_usize;
    for ch in s.chars() {
        bytes = bytes.saturating_add(json_char_escaped_len(ch));
    }
    bytes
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
    if end < rest.len() && end > 1 && rest.as_bytes().get(end.saturating_sub(1)) == Some(&b'\r') {
        end = end.saturating_sub(1);
        json_used = json_used.saturating_sub(2);
    }
    (end, json_used)
}

pub(super) fn stage_fragment_hash_bytes(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut total = 0_usize;
    let mut idx = 0_usize;
    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        if b == b'\n' {
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'\r' && bytes.get(idx.saturating_add(1)) == Some(&b'\n') {
            idx = idx.saturating_add(2);
            continue;
        }
        total = total.saturating_add(1);
        idx = idx.saturating_add(1);
    }
    total
}

fn build_history_args(
    (profile, session, cwd): (&Value, &str, &str),
    transcript: &str,
    reducer: &Value,
) -> Value {
    json!({
        "runtime": profile.get("runtime"),
        "profile": profile,
        "session": session,
        "context": { "cwd": cwd, "reducer": reducer },
        "transcript": transcript
    })
}

pub(super) fn call_staged(
    world: &mut InstallationWorld,
    route_meta: (&Value, &str, &str),
    transcript: &str,
    reducer: &Value,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Option<Value> {
    let args = build_history_args(route_meta, transcript, reducer);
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

pub(super) const fn charge_js_digest_budget(
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
    hashed: usize,
) {
    budget.charge_hash(hashed);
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

pub(super) fn pack_kv_batch(list: &[(String, Value)], pos: usize, room: usize) -> KvBatch {
    let mut map = Map::new();
    let mut next = pos;
    let mut used = 0_usize;
    while let Some((k, v)) = list.get(next) {
        let cost = json_str_utf8_bytes(k)
            .saturating_add(json_value_utf8_bytes(v))
            .saturating_add(2);
        if used.saturating_add(cost) > room {
            break;
        }
        map.insert(k.clone(), v.clone());
        used = used.saturating_add(cost);
        next = next.saturating_add(1);
    }
    KvBatch { map, next, used }
}

pub(super) fn apply_pull_chunk(items: &mut [Option<PullItemBuilder>], raw: &Value) -> Option<()> {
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

pub(super) fn finalize_pulled_items(items: Vec<Option<PullItemBuilder>>) -> Option<Vec<Value>> {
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

pub(super) fn merge_delta_fields(out: &Value, delta: &mut AccumDelta) -> Option<usize> {
    let mut added = 0_usize;
    if let Some(v) = out.get("seenDelta") {
        let list = read_str_list(v)?;
        added = added.saturating_add(list.len());
        delta.seen_delta.extend(list);
        delta.hashing_done = true;
    }
    if let Some(v) = out.get("aliasDelta") {
        let list = read_alias_delta(v)?;
        added = added.saturating_add(list.len());
        delta.alias_delta.extend(list);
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
