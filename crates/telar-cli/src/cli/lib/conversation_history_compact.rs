use super::conversation_history_batch::PinnedPool;
#[cfg(test)]
use super::conversation_history_batch::parse_signed_handle;
use super::conversation_history_index::{
    HistoryIndex, ItemMeta, MAX_RECORD_BYTES, json_u64, u64_decimal_len,
};
#[cfg(test)]
pub(super) use super::conversation_history_retain_test::ArcByteTracker;
#[cfg(test)]
use super::conversation_history_stage::DoneHeaderCheck;
use super::conversation_history_stage::{ReduceLimits, json_str_utf8_bytes};
use super::conversation_source_view::{SourceErr, SourceView};
#[cfg(test)]
use serde_json::Map;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

pub(super) const LIVE_SIMULTANEOUS_BUDGET: usize = 1_400_000;
pub(super) const PULL_RAW_REPLY_RESERVE: usize = 32_768;
pub(super) const PULL_GROWTH_RESERVE: usize = 16_384;

pub(super) const fn incoming_room_for_budget(resident_bytes: usize) -> usize {
    LIVE_SIMULTANEOUS_BUDGET
        .saturating_sub(resident_bytes)
        .saturating_sub(PULL_RAW_REPLY_RESERVE)
        .saturating_sub(PULL_GROWTH_RESERVE)
}

#[cfg(test)]
pub(super) fn check_done_byte_limits(
    out: &Value,
    change_count: usize,
    limits: ReduceLimits,
) -> Result<usize, DoneHeaderCheck> {
    let incoming_bytes = match out.get("incomingBytes") {
        Some(v) => json_u64(v)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(DoneHeaderCheck::Invalid)?,
        None if change_count == 0 => 0,
        None => return Err(DoneHeaderCheck::Invalid),
    };
    let change_bytes = match out.get("changeBytes") {
        Some(v) => json_u64(v)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or(DoneHeaderCheck::Invalid)?,
        None if change_count == 0 => 0,
        None => return Err(DoneHeaderCheck::Invalid),
    };
    let wire_over = limits.max_change_bytes.is_some_and(|c| change_bytes > c);
    if change_count > limits.max_changes || incoming_bytes > limits.max_incoming_bytes || wire_over
    {
        return Err(DoneHeaderCheck::CapacityExceeded);
    }
    Ok(incoming_bytes)
}

#[cfg(test)]
pub(super) use super::conversation_history_pull::{
    parse_inline_changes_bounded, parse_inline_changes_moving,
};

#[derive(Debug, Default, Clone)]
pub(super) struct StringInterner {
    pool: BTreeSet<Arc<str>>,
    bytes: usize,
}

impl StringInterner {
    pub(super) fn intern(&mut self, s: &str) -> Arc<str> {
        if let Some(existing) = self.pool.get(s) {
            return Arc::clone(existing);
        }
        let arc: Arc<str> = Arc::from(s);
        self.bytes = self.bytes.saturating_add(arc.len());
        self.pool.insert(Arc::clone(&arc));
        arc
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CompactItemRef {
    pub(super) role: CompactRole,
    pub(super) prefix: AnchorPrefix,
    pub(super) anchor_idx: i32,
    pub(super) slot: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum CompactItemId {
    Full(Arc<str>),
    Pooled {
        role: CompactRole,
        prefix: AnchorPrefix,
        anchor: Arc<str>,
        slot: u64,
    },
}

fn parse_role_rest(raw: &str) -> Option<(CompactRole, &str)> {
    raw.strip_prefix("user:")
        .map(|rest| (CompactRole::User, rest))
        .or_else(|| {
            raw.strip_prefix("assistant:")
                .map(|rest| (CompactRole::Assistant, rest))
        })
}

fn parse_prefix_rest(rest: &str) -> (AnchorPrefix, &str) {
    rest.strip_prefix("u:").map_or_else(
        || {
            rest.strip_prefix("m:")
                .map_or((AnchorPrefix::None, rest), |body| (AnchorPrefix::Msg, body))
        },
        |body| (AnchorPrefix::Uuid, body),
    )
}

impl CompactItemId {
    pub(super) fn from_compact_ref(
        item: CompactItemRef,
        pool: &[Arc<str>],
        pinned: &PinnedPool,
    ) -> Option<Self> {
        let anchor = Arc::clone(pinned.resolve(item.anchor_idx, pool)?);
        Some(Self::Pooled {
            role: item.role,
            prefix: item.prefix,
            anchor,
            slot: item.slot,
        })
    }

    pub(super) fn parse_interned(raw: &str, interner: &mut StringInterner) -> Self {
        if let Some((role, rest)) = parse_role_rest(raw) {
            let (prefix, after_prefix) = parse_prefix_rest(rest);
            if let Some((anchor_str, slot_str)) = after_prefix.rsplit_once(':')
                && let Ok(slot) = slot_str.parse::<u64>()
                && (slot == 0 || !slot_str.starts_with('0'))
                && u64_decimal_len(slot) == slot_str.len()
            {
                return Self::Pooled {
                    role,
                    prefix,
                    anchor: interner.intern(anchor_str),
                    slot,
                };
            }
        }
        Self::Full(interner.intern(raw))
    }

    pub(super) fn expanded_len(&self) -> usize {
        match self {
            Self::Full(s) => s.len(),
            Self::Pooled {
                role,
                prefix,
                anchor,
                slot,
            } => {
                let p_len = if prefix.as_str().is_empty() {
                    0
                } else {
                    prefix.as_str().len().saturating_add(1)
                };
                role.as_str()
                    .len()
                    .saturating_add(1)
                    .saturating_add(p_len)
                    .saturating_add(anchor.len())
                    .saturating_add(1)
                    .saturating_add(u64_decimal_len(*slot))
            }
        }
    }

    #[cfg(test)]
    pub(super) fn to_string_id(&self) -> String {
        match self {
            Self::Full(s) => s.as_ref().to_owned(),
            Self::Pooled {
                role,
                prefix,
                anchor,
                slot,
            } => {
                let mut out = String::with_capacity(self.expanded_len());
                out.push_str(role.as_str());
                out.push(':');
                let p = prefix.as_str();
                if !p.is_empty() {
                    out.push_str(p);
                    out.push(':');
                }
                out.push_str(anchor);
                out.push(':');
                out.push_str(&slot.to_string());
                out
            }
        }
    }

    pub(super) const fn anchor_arc(&self) -> &Arc<str> {
        match self {
            Self::Full(s) => s,
            Self::Pooled { anchor, .. } => anchor,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompactHistoryItem {
    pub(super) id: CompactItemId,
    pub(super) order: u64,
    pub(super) revision: u64,
    pub(super) role: CompactRole,
    pub(super) text: String,
}

impl CompactHistoryItem {
    #[cfg(test)]
    pub(super) fn to_value(&self) -> Value {
        self.clone().into_value()
    }

    #[cfg(test)]
    fn into_value(self) -> Value {
        Value::Object(Map::from_iter([
            ("id".to_owned(), Value::String(self.id.to_string_id())),
            ("order".to_owned(), Value::from(self.order)),
            ("revision".to_owned(), Value::from(self.revision)),
            ("role".to_owned(), Value::from(self.role.as_str())),
            ("text".to_owned(), Value::String(self.text)),
        ]))
    }

    #[cfg(test)]
    pub(super) fn from_value(v: &Value, interner: &mut StringInterner) -> Option<Self> {
        let obj = v.as_object()?;
        let id = CompactItemId::parse_interned(obj.get("id")?.as_str()?, interner);
        let order = json_u64(obj.get("order")?)?;
        let revision = json_u64(obj.get("revision")?)?;
        let role = CompactRole::from_name(obj.get("role")?.as_str()?)?;
        let text = obj.get("text")?.as_str()?.to_owned();
        Some(Self {
            id,
            order,
            revision,
            role,
            text,
        })
    }

    pub(super) fn take_from_value(v: &mut Value, interner: &mut StringInterner) -> Option<Self> {
        let obj = v.as_object_mut()?;
        let id = CompactItemId::parse_interned(obj.get("id")?.as_str()?, interner);
        let order = json_u64(obj.get("order")?)?;
        let revision = json_u64(obj.get("revision")?)?;
        let role = CompactRole::from_name(obj.get("role")?.as_str()?)?;
        let Value::String(text) = obj.remove("text")? else {
            return None;
        };
        Some(Self {
            id,
            order,
            revision,
            role,
            text,
        })
    }

    pub(super) fn without_text(&self) -> Self {
        Self {
            id: self.id.clone(),
            order: self.order,
            revision: self.revision,
            role: self.role,
            text: String::new(),
        }
    }
}

pub(super) struct CompactItemDelta {
    pub(super) item_ref: CompactItemRef,
    pub(super) order: u64,
    pub(super) hash: String,
    pub(super) owner_idx: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StageMode {
    Reset,
    Append,
}

#[derive(Clone, Copy)]
pub(super) struct CompactLookupCursor<'a> {
    pub(super) str_pool: &'a [Arc<str>],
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

fn handle_decimal_len(h: i32) -> usize {
    if h < 0 {
        1_usize.saturating_add(u64_decimal_len(u64::from(h.unsigned_abs())))
    } else {
        u64_decimal_len(u64::from(h.unsigned_abs()))
    }
}

fn compact_meta_tuple_bytes(item: CompactItemRef, meta: &ItemMeta, owner_handle: i32) -> usize {
    let anchor_digits = handle_decimal_len(item.anchor_idx);
    let slot_digits = u64_decimal_len(item.slot);
    let order_digits = u64_decimal_len(meta.order);
    let owner_digits = handle_decimal_len(owner_handle);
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
    (owner, owner_pos): (&Arc<str>, u32),
    str_pool: &[Arc<str>],
    pinned: &mut PinnedPool,
    owner_pool_len: usize,
    owner_map: &BTreeMap<Arc<str>, i32>,
) -> Option<(i32, usize, bool)> {
    if let Some(ext) = pinned.lookup(owner.as_ref()) {
        return Some((ext, 0, false));
    }
    if str_pool.iter().any(|s| s.as_ref() == owner.as_ref()) {
        if let Some(&existing) = owner_map.get(owner.as_ref()) {
            return Some((existing, 0, false));
        }
        let slot = i32::try_from(owner_pool_len).ok()?;
        return Some((
            slot,
            json_str_utf8_bytes(owner.as_ref()).saturating_add(1),
            true,
        ));
    }
    let ext = pinned.pin_with_pos(Arc::clone(owner), owner_pos)?;
    Some((ext, 0, false))
}

fn compact_meta_json(item: CompactItemRef, meta: &ItemMeta, owner_handle: i32) -> Value {
    json!([
        item.role.code(),
        item.prefix.as_str(),
        item.anchor_idx,
        item.slot,
        meta.order,
        meta.hash,
        owner_handle,
    ])
}

const fn failed_meta_batch(
    owner_pool: Vec<String>,
    item_meta: Vec<Value>,
    next: usize,
    used: usize,
) -> CompactMetaBatch {
    CompactMetaBatch {
        owner_pool,
        item_meta,
        next,
        used,
        failed: true,
    }
}

const fn completed_meta_batch(
    owner_pool: Vec<String>,
    item_meta: Vec<Value>,
    next: usize,
    used: usize,
) -> CompactMetaBatch {
    CompactMetaBatch {
        owner_pool,
        item_meta,
        next,
        used,
        failed: false,
    }
}
pub(super) fn pack_compact_item_meta_batch(
    index: &HistoryIndex,
    view: &mut SourceView<'_>,
    cursor: CompactLookupCursor<'_>,
    pinned: &mut PinnedPool,
    room: usize,
) -> Result<CompactMetaBatch, SourceErr> {
    let mut owner_pool: Vec<String> = Vec::new();
    let mut owner_map: BTreeMap<Arc<str>, i32> = BTreeMap::new();
    let mut item_meta: Vec<Value> = Vec::new();
    let mut next = cursor.pos;
    let mut used = 0_usize;
    while item_meta.len() < 64
        && let Some(&item) = cursor.item_refs.get(next)
    {
        let Some(key) = CompactItemId::from_compact_ref(item, cursor.str_pool, pinned) else {
            return Ok(failed_meta_batch(owner_pool, item_meta, next, used));
        };
        let lookup = match index.lookup_item(view, &key) {
            Err(SourceErr::Budget) if next > cursor.pos => break,
            result => result?,
        };
        let Some((order, hash, owner_str, owner_pos)) = lookup else {
            view.metrics.key_visits = view.metrics.key_visits.saturating_add(1);
            next = next.saturating_add(1);
            continue;
        };
        let owner: Arc<str> = Arc::from(owner_str);
        let meta = ItemMeta {
            order,
            hash,
            owner: Arc::clone(&owner),
        };
        let Some((owner_handle, owner_cost, add_pool)) = resolve_owner_slot(
            (&owner, owner_pos),
            cursor.str_pool,
            pinned,
            owner_pool.len(),
            &owner_map,
        ) else {
            return Ok(failed_meta_batch(owner_pool, item_meta, next, used));
        };
        let add = owner_cost.saturating_add(compact_meta_tuple_bytes(item, &meta, owner_handle));
        if used.saturating_add(add) > room {
            break;
        }
        if add_pool {
            owner_map.insert(Arc::clone(&owner), owner_handle);
            owner_pool.push(owner.as_ref().to_owned());
        }
        item_meta.push(compact_meta_json(item, &meta, owner_handle));
        view.metrics.key_visits = view.metrics.key_visits.saturating_add(1);
        used = used.saturating_add(add);
        next = next.saturating_add(1);
    }
    Ok(completed_meta_batch(owner_pool, item_meta, next, used))
}

pub(super) fn clear_if_consumed<T>(vec: &mut Vec<T>, pos: &mut usize) {
    if *pos >= vec.len() && !vec.is_empty() {
        vec.clear();
        vec.shrink_to_fit();
        *pos = 0;
    }
}

pub(super) fn build_keys_req(stage_id: &str, base_line: u64, max_bytes: usize) -> Value {
    json!({
        "phase": "keys",
        "stageId": stage_id,
        "line": base_line,
        "maxBytes": max_bytes,
    })
}

pub(super) fn build_reduce_req(
    (stage_id, base_line, base_order): (&str, u64, u64),
    batch: &super::conversation_history_stage::ReduceBatch,
    (hash_need, limits): (usize, ReduceLimits),
) -> Value {
    use super::conversation_history_stage::InputEdge;
    let mut req = json!({
        "phase": "reduce",
        "stageId": stage_id,
        "line": base_line,
        "nextOrder": base_order,
        "seen": batch.seen,
        "aliases": {},
        "items": {},
        "ownerPool": batch.owner_pool,
        "itemMeta": batch.item_meta,
        "moreInputs": batch.input_edge == InputEdge::More,
        "hashCap": hash_need,
        "maxBytes": batch.max_bytes,
    });
    if let Some(obj) = req.as_object_mut() {
        if limits.max_changes < usize::MAX {
            obj.insert(String::from("maxChanges"), json!(limits.max_changes));
        }
        if limits.max_incoming_bytes < usize::MAX {
            obj.insert(
                String::from("maxIncomingBytes"),
                json!(limits.max_incoming_bytes.min(MAX_RECORD_BYTES)),
            );
        }
        if let Some(cap) = limits.max_change_bytes {
            obj.insert(String::from("maxChangeBytes"), json!(cap));
        }
        if !limits.inline_changes {
            obj.insert(String::from("inlineChanges"), json!(false));
        }
        if !batch.alias_handles.is_empty() {
            obj.insert(String::from("aliasHandles"), json!(batch.alias_handles));
        }
        if !batch.local_ext_links.is_empty() {
            obj.insert(String::from("localExtLinks"), json!(batch.local_ext_links));
        }
    }
    req
}

pub(super) fn build_items_req(
    (stage_id, base_line): (&str, u64),
    batch: &super::conversation_history_stage::ItemsBatch,
    limits: ReduceLimits,
) -> Value {
    use super::conversation_history_stage::InputEdge;
    let mut req = json!({
        "phase": "items",
        "stageId": stage_id,
        "line": base_line,
        "seen": batch.seen,
        "aliases": {},
        "moreInputs": batch.input_edge == InputEdge::More,
        "maxBytes": batch.max_bytes,
    });
    if let Some(obj) = req.as_object_mut() {
        if let Some(limit) = limits.item_max_changes {
            obj.insert(String::from("maxChanges"), json!(limit));
        }
        if let Some(limit) = limits.item_max_incoming_bytes {
            obj.insert(
                String::from("maxIncomingBytes"),
                json!(limit.min(MAX_RECORD_BYTES)),
            );
        }
        if !batch.alias_handles.is_empty() {
            obj.insert(String::from("aliasHandles"), json!(batch.alias_handles));
        }
        if !batch.local_ext_links.is_empty() {
            obj.insert(String::from("localExtLinks"), json!(batch.local_ext_links));
        }
    }
    req
}

#[cfg(test)]
pub(super) fn parse_pull_chunk_id(
    obj: &Map<String, Value>,
    role: CompactRole,
    str_pool: &[Arc<str>],
    pinned: &PinnedPool,
) -> Option<CompactItemId> {
    let raw_id = obj.get("id")?.as_str()?;
    if !raw_id.is_empty() {
        let mut temp = StringInterner::default();
        return Some(CompactItemId::parse_interned(raw_id, &mut temp));
    }
    let prefix = AnchorPrefix::from_code(obj.get("anchorPrefix")?.as_str()?)?;
    let anchor_idx = parse_signed_handle(obj.get("anchorIdx")?, str_pool.len(), pinned.len())?;
    let slot = json_u64(obj.get("slot")?)?;
    CompactItemId::from_compact_ref(
        CompactItemRef {
            role,
            prefix,
            anchor_idx,
            slot,
        },
        str_pool,
        pinned,
    )
}
