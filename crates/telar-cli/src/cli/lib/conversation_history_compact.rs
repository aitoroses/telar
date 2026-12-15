use super::conversation_history_index::{
    HistoryIndex, HistoryMetrics, ItemDelta, ItemMeta, MAX_CHUNK_KEYS, MAX_KEY_BYTES, json_u64,
    read_str_list, u64_decimal_len,
};
use super::conversation_history_stage::json_str_utf8_bytes;
use core::fmt::Write as _;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) const MAX_POOL_STRINGS: usize = 1_024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactRole {
    User,
    Assistant,
}

impl CompactRole {
    pub(super) fn from_code(s: &str) -> Option<Self> {
        match s {
            "u" => Some(Self::User),
            "a" => Some(Self::Assistant),
            _ => None,
        }
    }

    pub(super) fn from_name(s: &str) -> Option<Self> {
        match s {
            "user" => Some(Self::User),
            "assistant" => Some(Self::Assistant),
            _ => None,
        }
    }

    pub(super) const fn code(self) -> &'static str {
        match self {
            Self::User => "u",
            Self::Assistant => "a",
        }
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AnchorPrefix {
    None,
    Uuid,
    Msg,
}

impl AnchorPrefix {
    pub(super) fn from_code(s: &str) -> Option<Self> {
        match s {
            "" => Some(Self::None),
            "u" => Some(Self::Uuid),
            "m" => Some(Self::Msg),
            _ => None,
        }
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Uuid => "u",
            Self::Msg => "m",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct CompactItemRef {
    pub(super) role: CompactRole,
    pub(super) prefix: AnchorPrefix,
    pub(super) anchor_idx: u32,
    pub(super) slot: u64,
}

pub(super) struct CompactItemDelta {
    pub(super) item_ref: CompactItemRef,
    pub(super) order: u64,
    pub(super) hash: String,
    pub(super) owner_idx: u32,
}

#[derive(PartialEq, Eq)]
pub(super) enum PullItemId {
    Full(String),
    Compact(CompactItemRef),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StageMode {
    Reset,
    Append,
}

#[derive(Clone, Copy)]
pub(super) struct CompactLookupCursor<'a> {
    pub(super) str_pool: &'a [String],
    pub(super) item_refs: &'a [CompactItemRef],
    pub(super) pos: usize,
}

pub(super) struct CompactMetaBatch {
    pub(super) owner_pool: Vec<String>,
    pub(super) item_meta: Vec<Value>,
    pub(super) next: usize,
    pub(super) used: usize,
    pub(super) failed: bool,
}

pub(super) fn write_compact_id(
    out: &mut String,
    item: CompactItemRef,
    str_pool: &[String],
) -> Option<()> {
    let idx = usize::try_from(item.anchor_idx).ok()?;
    let body = str_pool.get(idx)?;
    out.clear();
    out.push_str(item.role.as_str());
    out.push(':');
    let prefix = item.prefix.as_str();
    if !prefix.is_empty() {
        out.push_str(prefix);
        out.push(':');
    }
    out.push_str(body);
    out.push(':');
    write!(out, "{}", item.slot).ok()?;
    Some(())
}

pub(super) fn format_compact_id(item: CompactItemRef, str_pool: &[String]) -> Option<String> {
    let mut out = String::new();
    write_compact_id(&mut out, item, str_pool)?;
    Some(out)
}

pub(super) fn extend_str_pool(pool: &mut Vec<String>, v: &Value) -> Option<usize> {
    let list = read_str_list(v)?;
    if pool.len().saturating_add(list.len()) > MAX_POOL_STRINGS {
        return None;
    }
    let added = list.len();
    pool.extend(list);
    Some(added)
}

fn parse_pool_index(v: &Value, pool_len: usize) -> Option<u32> {
    let raw = json_u64(v)?;
    let idx = usize::try_from(raw).ok()?;
    if idx >= pool_len {
        return None;
    }
    u32::try_from(idx).ok()
}

pub(super) fn read_compact_item_refs(v: &Value, pool_len: usize) -> Option<Vec<CompactItemRef>> {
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
        let role = CompactRole::from_code(tuple.first()?.as_str()?)?;
        let prefix = AnchorPrefix::from_code(tuple.get(1)?.as_str()?)?;
        let anchor_idx = parse_pool_index(tuple.get(2)?, pool_len)?;
        let slot = json_u64(tuple.get(3)?)?;
        out.push(CompactItemRef {
            role,
            prefix,
            anchor_idx,
            slot,
        });
    }
    Some(out)
}

pub(super) fn read_compact_item_deltas(
    v: &Value,
    pool_len: usize,
) -> Option<Vec<CompactItemDelta>> {
    let arr = v.as_array()?;
    if arr.len() > MAX_CHUNK_KEYS {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let tuple = entry.as_array()?;
        if tuple.len() != 7 {
            return None;
        }
        let role = CompactRole::from_code(tuple.first()?.as_str()?)?;
        let prefix = AnchorPrefix::from_code(tuple.get(1)?.as_str()?)?;
        let anchor_idx = parse_pool_index(tuple.get(2)?, pool_len)?;
        let slot = json_u64(tuple.get(3)?)?;
        let order = json_u64(tuple.get(4)?)?;
        let hash = tuple.get(5)?.as_str()?.to_owned();
        if hash.len() > MAX_KEY_BYTES {
            return None;
        }
        let owner_idx = parse_pool_index(tuple.get(6)?, pool_len)?;
        out.push(CompactItemDelta {
            item_ref: CompactItemRef {
                role,
                prefix,
                anchor_idx,
                slot,
            },
            order,
            hash,
            owner_idx,
        });
    }
    Some(out)
}

fn compact_meta_tuple_bytes(item: CompactItemRef, meta: &ItemMeta, owner_idx: usize) -> usize {
    let anchor_digits = u64_decimal_len(u64::from(item.anchor_idx));
    let slot_digits = u64_decimal_len(item.slot);
    let order_digits = u64_decimal_len(meta.order);
    let owner_digits = u64_decimal_len(u64::try_from(owner_idx).unwrap_or(u64::MAX));
    20_usize
        .saturating_add(item.role.code().len())
        .saturating_add(item.prefix.as_str().len())
        .saturating_add(anchor_digits)
        .saturating_add(slot_digits)
        .saturating_add(order_digits)
        .saturating_add(json_str_utf8_bytes(&meta.hash))
        .saturating_add(owner_digits)
}

fn resolve_owner_slot(
    owner: &str,
    pool_len: usize,
    owner_map: &BTreeMap<&str, usize>,
) -> (usize, usize) {
    match owner_map.get(owner) {
        Some(&existing) => (existing, 0_usize),
        None => (pool_len, json_str_utf8_bytes(owner).saturating_add(1)),
    }
}

fn compact_meta_json(item: CompactItemRef, meta: &ItemMeta, owner_idx: usize) -> Value {
    json!([
        item.role.code(),
        item.prefix.as_str(),
        item.anchor_idx,
        item.slot,
        meta.order,
        meta.hash,
        owner_idx,
    ])
}

pub(super) fn pack_compact_item_meta_batch(
    index: &HistoryIndex,
    cursor: CompactLookupCursor<'_>,
    room: usize,
    metrics: &mut HistoryMetrics,
) -> CompactMetaBatch {
    let mut owner_pool: Vec<String> = Vec::new();
    let mut owner_map: BTreeMap<&str, usize> = BTreeMap::new();
    let mut item_meta: Vec<Value> = Vec::new();
    let mut key_buf = String::new();
    let mut next = cursor.pos;
    let mut used = 0_usize;
    while let Some(&item) = cursor.item_refs.get(next) {
        if write_compact_id(&mut key_buf, item, cursor.str_pool).is_none() {
            return CompactMetaBatch {
                owner_pool,
                item_meta,
                next,
                used,
                failed: true,
            };
        }
        let Some(meta) = index.items.get(key_buf.as_str()) else {
            metrics.key_visits = metrics.key_visits.saturating_add(1);
            next = next.saturating_add(1);
            continue;
        };
        let (owner_idx, owner_cost) =
            resolve_owner_slot(meta.owner.as_str(), owner_pool.len(), &owner_map);
        let add = owner_cost.saturating_add(compact_meta_tuple_bytes(item, meta, owner_idx));
        if used.saturating_add(add) > room {
            break;
        }
        if owner_cost > 0 {
            owner_map.insert(meta.owner.as_str(), owner_idx);
            owner_pool.push(meta.owner.clone());
        }
        item_meta.push(compact_meta_json(item, meta, owner_idx));
        metrics.key_visits = metrics.key_visits.saturating_add(1);
        used = used.saturating_add(add);
        next = next.saturating_add(1);
    }
    CompactMetaBatch {
        owner_pool,
        item_meta,
        next,
        used,
        failed: false,
    }
}

pub(super) fn resolve_compact_item_deltas(
    str_pool: &[String],
    compact: Vec<CompactItemDelta>,
    out: &mut ItemDelta,
) -> Option<()> {
    out.reserve(compact.len());
    for d in compact {
        let id = format_compact_id(d.item_ref, str_pool)?;
        let owner_idx = usize::try_from(d.owner_idx).ok()?;
        let owner = str_pool.get(owner_idx)?.clone();
        out.push((
            id,
            ItemMeta {
                order: d.order,
                hash: d.hash,
                owner,
            },
        ));
    }
    Some(())
}

pub(super) fn clear_if_consumed<T>(vec: &mut Vec<T>, pos: &mut usize) {
    if *pos >= vec.len() && !vec.is_empty() {
        vec.clear();
        vec.shrink_to_fit();
        *pos = 0;
    }
}

pub(super) fn parse_items_compact_reply(
    out: &Value,
    str_pool: &mut Vec<String>,
    item_refs: &mut Vec<CompactItemRef>,
) -> Option<bool> {
    let pool_added = match out.get("itemPool") {
        Some(v) => extend_str_pool(str_pool, v)?,
        None => 0,
    };
    let refs = match out.get("itemRefs") {
        Some(v) => read_compact_item_refs(v, str_pool.len())?,
        None => Vec::new(),
    };
    let empty = pool_added == 0 && refs.is_empty();
    item_refs.extend(refs);
    Some(empty)
}

pub(super) const fn empty_reduced_chunk(
    cl: super::conversation_history_index::ChunkLines,
    next_line: u64,
    next_order: u64,
) -> super::conversation_history_stage::ReducedChunk {
    super::conversation_history_stage::ReducedChunk {
        cl,
        next_line,
        next_order,
        str_pool: Vec::new(),
        seen_delta: Vec::new(),
        alias_delta: Vec::new(),
        item_delta: Vec::new(),
        item_delta_compact: Vec::new(),
        changes: Vec::new(),
    }
}

pub(super) fn into_reduced_chunk(
    cl: super::conversation_history_index::ChunkLines,
    delta: super::conversation_history_stage::ReduceDelta,
    str_pool: Vec<String>,
    changes: Vec<Value>,
) -> super::conversation_history_stage::ReducedChunk {
    super::conversation_history_stage::ReducedChunk {
        cl,
        next_line: delta.next_line,
        next_order: delta.next_order,
        str_pool,
        seen_delta: delta.seen_delta,
        alias_delta: delta.alias_delta,
        item_delta: delta.item_delta,
        item_delta_compact: delta.item_delta_compact,
        changes,
    }
}

pub(super) fn build_stage_req(
    (stage_id, base_line): (&str, u64),
    mode: StageMode,
    span: &super::conversation_history_stage::StageSpan,
    hash_cap: usize,
) -> Value {
    use super::conversation_history_stage::StageEdge;
    let mut req = json!({
        "phase": "stage",
        "stageId": stage_id,
        "line": base_line,
        "reset": mode == StageMode::Reset,
        "final": span.edge == StageEdge::Final,
        "hashCap": hash_cap,
    });
    if let (Some(mb), Some(obj)) = (span.max_bytes, req.as_object_mut()) {
        obj.insert(String::from("maxBytes"), json!(mb));
    }
    req
}

pub(super) fn build_keys_req(stage_id: &str, base_line: u64, max_bytes: usize) -> Value {
    json!({
        "phase": "keys",
        "stageId": stage_id,
        "line": base_line,
        "maxBytes": max_bytes,
    })
}

pub(super) fn build_pull_req(stage_id: &str, base_line: u64, max_bytes: usize) -> Value {
    json!({
        "phase": "pull",
        "stageId": stage_id,
        "line": base_line,
        "maxBytes": max_bytes,
    })
}

pub(super) fn build_reduce_req(
    (stage_id, base_line, base_order): (&str, u64, u64),
    batch: &super::conversation_history_stage::ReduceBatch,
    hash_need: usize,
) -> Value {
    use super::conversation_history_stage::InputEdge;
    json!({
        "phase": "reduce",
        "stageId": stage_id,
        "line": base_line,
        "nextOrder": base_order,
        "seen": batch.seen,
        "aliases": batch.aliases,
        "items": {},
        "ownerPool": batch.owner_pool,
        "itemMeta": batch.item_meta,
        "moreInputs": batch.input_edge == InputEdge::More,
        "hashCap": hash_need,
        "maxBytes": batch.max_bytes,
    })
}

pub(super) fn build_items_req(
    (stage_id, base_line): (&str, u64),
    batch: &super::conversation_history_stage::ItemsBatch,
) -> Value {
    use super::conversation_history_stage::InputEdge;
    json!({
        "phase": "items",
        "stageId": stage_id,
        "line": base_line,
        "seen": batch.seen,
        "aliases": batch.aliases,
        "moreInputs": batch.input_edge == InputEdge::More,
        "maxBytes": batch.max_bytes,
    })
}

pub(super) fn parse_pull_chunk_id(
    obj: &Map<String, Value>,
    role: CompactRole,
    pool_len: usize,
) -> Option<PullItemId> {
    let raw_id = obj.get("id")?.as_str()?;
    if !raw_id.is_empty() {
        return Some(PullItemId::Full(raw_id.to_owned()));
    }
    let prefix = AnchorPrefix::from_code(obj.get("anchorPrefix")?.as_str()?)?;
    let anchor_idx = parse_pool_index(obj.get("anchorIdx")?, pool_len)?;
    let slot = json_u64(obj.get("slot")?)?;
    Some(PullItemId::Compact(CompactItemRef {
        role,
        prefix,
        anchor_idx,
        slot,
    }))
}

#[cfg(test)]
pub(super) fn str_slice_bytes(list: &[String]) -> usize {
    list.iter().map(String::len).sum()
}

#[cfg(test)]
pub(super) fn kv_slice_bytes(list: &[(String, Value)]) -> usize {
    list.iter()
        .map(|(k, v)| k.len().saturating_add(v.as_str().map_or(0, str::len)))
        .sum()
}

#[cfg(test)]
pub(super) const fn compact_refs_bytes(refs: &[CompactItemRef]) -> usize {
    refs.len().saturating_mul(size_of::<CompactItemRef>())
}

#[cfg(test)]
pub(super) fn delta_retained_bytes(
    seen: &[String],
    aliases: &[(String, String)],
    compact: &[CompactItemDelta],
    legacy: &ItemDelta,
) -> usize {
    let seen_b = str_slice_bytes(seen);
    let alias_b: usize = aliases
        .iter()
        .map(|(k, v)| k.len().saturating_add(v.len()))
        .sum();
    let compact_b: usize = compact.iter().map(|d| d.hash.len()).sum();
    let legacy_b: usize = legacy
        .iter()
        .map(|(k, m)| {
            k.len()
                .saturating_add(m.hash.len())
                .saturating_add(m.owner.len())
        })
        .sum();
    seen_b
        .saturating_add(alias_b)
        .saturating_add(compact_b)
        .saturating_add(legacy_b)
}

#[cfg(test)]
pub(super) fn pull_items_retained_bytes(
    items: &[Option<super::conversation_history_stage::PullItemBuilder>],
) -> usize {
    items
        .iter()
        .flatten()
        .map(|b| {
            let id_b = match &b.id {
                PullItemId::Full(s) => s.len(),
                PullItemId::Compact(_) => 0,
            };
            b.text.len().saturating_add(id_b)
        })
        .sum()
}

#[cfg(test)]
fn spill_and_reduce_bytes(
    spill: Option<&super::conversation_history_index::LineSpill>,
    reduce: Option<&super::conversation_history_reduce::ChunkReducerPass>,
) -> usize {
    use super::conversation_history_index::LineSpill;
    use super::conversation_history_reduce::ChunkReducerPass;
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
pub(super) fn need_items_retained_bytes(
    seen: &[String],
    aliases: &[(String, Value)],
    str_pool: &[String],
    item_refs: &[CompactItemRef],
) -> usize {
    str_slice_bytes(seen)
        .saturating_add(kv_slice_bytes(aliases))
        .saturating_add(str_slice_bytes(str_pool))
        .saturating_add(compact_refs_bytes(item_refs))
}

#[cfg(test)]
pub(super) fn reducing_retained_bytes(
    seen: &[String],
    aliases: &[(String, Value)],
    str_pool: &[String],
    item_refs: &[CompactItemRef],
    delta: &super::conversation_history_stage::AccumDelta,
) -> usize {
    need_items_retained_bytes(seen, aliases, str_pool, item_refs).saturating_add(
        delta_retained_bytes(
            &delta.seen_delta,
            &delta.alias_delta,
            &delta.item_delta_compact,
            &delta.item_delta,
        ),
    )
}

#[cfg(test)]
pub(super) fn pulling_retained_bytes(
    delta: &super::conversation_history_stage::ReduceDelta,
    str_pool: &[String],
    items: &[Option<super::conversation_history_stage::PullItemBuilder>],
) -> usize {
    delta_retained_bytes(
        &delta.seen_delta,
        &delta.alias_delta,
        &delta.item_delta_compact,
        &delta.item_delta,
    )
    .saturating_add(str_slice_bytes(str_pool))
    .saturating_add(pull_items_retained_bytes(items))
}

#[cfg(test)]
impl super::conversation_history_state::Stream {
    pub(super) fn reducer_retained_bytes(&self) -> usize {
        use super::conversation_history_reduce::ChunkReducerPass;
        use super::conversation_history_state::StreamPhase;
        let phase_r = match &self.phase {
            StreamPhase::Opening(o) => o
                .pending_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
            StreamPhase::Resuming(r) => r
                .pending_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
            StreamPhase::Rebuilding(rb) => rb
                .pending_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
            StreamPhase::Live | StreamPhase::Detached => 0,
        };
        phase_r.saturating_add(
            self.tail_reduce
                .as_ref()
                .map_or(0, ChunkReducerPass::retained_bytes),
        )
    }

    pub(super) fn retained_bytes(&self) -> usize {
        use super::conversation_history_index::LineSpill;
        use super::conversation_history_reduce::ChunkReducerPass;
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
