use super::conversation_history_batch::{PinnedPool, parse_signed_handle};
use super::conversation_history_index::{
    HistoryIndex, HistoryMetrics, ItemMeta, MAX_CHUNK_KEYS, MAX_KEY_BYTES, MAX_RECORD_BYTES,
    PAGE_BYTES, json_u64, read_str_list, u64_decimal_len,
};
#[cfg(test)]
pub(super) use super::conversation_history_retain_test::{
    ArcByteTracker, need_items_retained_bytes, pulling_retained_bytes, reducing_retained_bytes,
    str_slice_bytes,
};
use super::conversation_history_stage::{
    AccumDelta, DoneHeaderCheck, ReduceLimits, json_str_utf8_bytes,
};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

pub(super) const MAX_POOL_STRINGS: usize = 1_024;
pub(super) const MAX_PENDING_ITEMS: usize = 1_024;
pub(super) const LIVE_SIMULTANEOUS_BUDGET: usize = 1_400_000;
pub(super) const PULL_RAW_REPLY_RESERVE: usize = 32_768;
pub(super) const PULL_GROWTH_RESERVE: usize = 16_384;
pub(super) const MIN_LIVE_INCOMING_ROOM: usize = 65_536;
pub(super) type PendingItem = (u64, Arc<CompactHistoryItem>);

pub(super) const fn incoming_room_for_budget(resident_bytes: usize) -> usize {
    LIVE_SIMULTANEOUS_BUDGET
        .saturating_sub(resident_bytes)
        .saturating_sub(PULL_RAW_REPLY_RESERVE)
        .saturating_sub(PULL_GROWTH_RESERVE)
}

pub(super) fn pending_payload_bytes(pending: &VecDeque<PendingItem>) -> usize {
    pending.iter().fold(0_usize, |acc, (_, item)| {
        acc.saturating_add(item.text.len())
            .saturating_add(item.id.expanded_len())
    })
}

pub(super) fn stage_pools_bytes(
    str_pool: &[Arc<str>],
    pinned: &PinnedPool,
    delta: &AccumDelta,
) -> usize {
    let mut total = str_pool
        .iter()
        .chain(pinned.strings().iter())
        .fold(0_usize, |acc, s| acc.saturating_add(s.len()));
    for s in &delta.seen_delta {
        total = total.saturating_add(s.len());
    }
    for (k, v) in &delta.alias_delta {
        total = total.saturating_add(k.len()).saturating_add(v.len());
    }
    for (k, m) in &delta.item_delta {
        total = total
            .saturating_add(k.len())
            .saturating_add(m.hash.len())
            .saturating_add(m.owner.len());
    }
    for d in &delta.item_delta_compact {
        total = total.saturating_add(d.hash.len());
    }
    total
}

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

pub(super) fn clamp_incoming_after_pools(limit: usize, pools_bytes: usize) -> usize {
    limit.saturating_sub(pools_bytes).min(MAX_RECORD_BYTES)
}

pub(super) fn live_tail_limits(pending: &VecDeque<PendingItem>) -> Option<ReduceLimits> {
    let queue_rem = MAX_PENDING_ITEMS.saturating_sub(pending.len());
    let incoming_room = incoming_room_for_budget(pending_payload_bytes(pending));
    if !pending.is_empty() && (queue_rem < MAX_CHUNK_KEYS || incoming_room < MIN_LIVE_INCOMING_ROOM)
    {
        return None;
    }
    Some(ReduceLimits {
        item_max_changes: Some(queue_rem),
        ..ReduceLimits::bounded(queue_rem, incoming_room)
    })
}

#[cfg(test)]
pub(super) use super::conversation_history_pull::parse_inline_changes_bounded;
pub(super) use super::conversation_history_pull::{open_chunk_limits, parse_inline_changes_moving};

pub(super) fn pop_bounded_pending(
    pending: &mut VecDeque<PendingItem>,
    epoch: &str,
    max_items: usize,
) -> Vec<(Value, Value)> {
    let mut out = Vec::new();
    let mut est_bytes = 0_usize;
    while out.len() < max_items {
        let Some((_, item)) = pending.front() else {
            break;
        };
        let need = item.estimated_json_bytes();
        if !out.is_empty() && est_bytes.saturating_add(need) > PAGE_BYTES {
            break;
        }
        let Some((offset, compact)) = pending.pop_front() else {
            break;
        };
        est_bytes = est_bytes.saturating_add(need);
        out.push((
            json!({ "epoch": epoch, "offset": offset }),
            Arc::unwrap_or_clone(compact).into_value(),
        ));
    }
    out
}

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

    pub(super) fn intern_arc(&mut self, s: &Arc<str>) -> Arc<str> {
        if let Some(existing) = self.pool.get(s.as_ref()) {
            return Arc::clone(existing);
        }
        self.bytes = self.bytes.saturating_add(s.len());
        self.pool.insert(Arc::clone(s));
        Arc::clone(s)
    }

    pub(super) fn contains(&self, s: &str) -> bool {
        self.pool.contains(s)
    }

    pub(super) fn get_arc(&self, s: &str) -> Option<Arc<str>> {
        self.pool.get(s).map(Arc::clone)
    }

    pub(super) const fn bytes(&self) -> usize {
        self.bytes
    }

    pub(super) fn clear(&mut self) {
        self.pool.clear();
        self.bytes = 0;
    }

    #[cfg(test)]
    pub(super) fn iter(&self) -> impl Iterator<Item = &Arc<str>> {
        self.pool.iter()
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

    pub(super) fn re_intern(&self, interner: &mut StringInterner) -> Self {
        match self {
            Self::Full(s) => Self::Full(interner.intern_arc(s)),
            Self::Pooled {
                role,
                prefix,
                anchor,
                slot,
            } => Self::Pooled {
                role: *role,
                prefix: *prefix,
                anchor: interner.intern_arc(anchor),
                slot: *slot,
            },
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

    pub(super) fn re_intern_id(mut self, interner: &mut StringInterner) -> Arc<Self> {
        self.id = self.id.re_intern(interner);
        Arc::new(self)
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

    pub(super) fn estimated_json_bytes(&self) -> usize {
        96_usize
            .saturating_add(self.id.expanded_len())
            .saturating_add(self.text.len())
            .saturating_add(u64_decimal_len(self.order))
            .saturating_add(u64_decimal_len(self.revision))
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

pub(super) fn extend_str_pool(pool: &mut Vec<Arc<str>>, v: &Value) -> Option<usize> {
    let list = read_str_list(v)?;
    if pool.len().saturating_add(list.len()) > MAX_POOL_STRINGS {
        return None;
    }
    let added = list.len();
    for s in list {
        if let Some(existing) = pool.iter().find(|p| p.as_ref() == s.as_str()) {
            pool.push(Arc::clone(existing));
        } else {
            pool.push(Arc::from(s));
        }
    }
    Some(added)
}

pub(super) fn read_compact_item_refs(
    v: &Value,
    pool_len: usize,
    pinned_len: usize,
) -> Option<Vec<CompactItemRef>> {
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
        let anchor_idx = parse_signed_handle(tuple.get(2)?, pool_len, pinned_len)?;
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
    pinned_len: usize,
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
        let anchor_idx = parse_signed_handle(tuple.get(2)?, pool_len, pinned_len)?;
        let slot = json_u64(tuple.get(3)?)?;
        let order = json_u64(tuple.get(4)?)?;
        let hash = tuple.get(5)?.as_str()?.to_owned();
        if hash.len() > MAX_KEY_BYTES {
            return None;
        }
        let owner_idx = parse_signed_handle(tuple.get(6)?, pool_len, pinned_len)?;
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
    owner: &Arc<str>,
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
    let ext = pinned.pin(Arc::clone(owner))?;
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

pub(super) fn pack_compact_item_meta_batch(
    index: &HistoryIndex,
    cursor: CompactLookupCursor<'_>,
    pinned: &mut PinnedPool,
    room: usize,
    metrics: &mut HistoryMetrics,
) -> CompactMetaBatch {
    let mut owner_pool: Vec<String> = Vec::new();
    let mut owner_map: BTreeMap<Arc<str>, i32> = BTreeMap::new();
    let mut item_meta: Vec<Value> = Vec::new();
    let mut next = cursor.pos;
    let mut used = 0_usize;
    while let Some(&item) = cursor.item_refs.get(next) {
        let Some(key) = CompactItemId::from_compact_ref(item, cursor.str_pool, pinned) else {
            return failed_meta_batch(owner_pool, item_meta, next, used);
        };
        let Some(meta) = index.items.get(&key) else {
            metrics.key_visits = metrics.key_visits.saturating_add(1);
            next = next.saturating_add(1);
            continue;
        };
        let Some((owner_handle, owner_cost, add_pool)) = resolve_owner_slot(
            &meta.owner,
            cursor.str_pool,
            pinned,
            owner_pool.len(),
            &owner_map,
        ) else {
            return failed_meta_batch(owner_pool, item_meta, next, used);
        };
        let add = owner_cost.saturating_add(compact_meta_tuple_bytes(item, meta, owner_handle));
        if used.saturating_add(add) > room {
            break;
        }
        if add_pool {
            owner_map.insert(Arc::clone(&meta.owner), owner_handle);
            owner_pool.push(meta.owner.as_ref().to_owned());
        }
        item_meta.push(compact_meta_json(item, meta, owner_handle));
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

pub(super) fn validate_fold_compact_items(
    existing: &[Arc<CompactHistoryItem>],
    changes: &[CompactHistoryItem],
) -> Option<()> {
    let mut appended: Vec<&CompactItemId> = Vec::new();
    for item in changes {
        let order = usize::try_from(item.order).ok()?;
        let total = existing.len().saturating_add(appended.len());
        if let Some(slot) = existing.get(order) {
            if slot.id != item.id {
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

pub(super) fn fold_one_compact_item(
    items: &mut Vec<Arc<CompactHistoryItem>>,
    item: Arc<CompactHistoryItem>,
) -> Option<usize> {
    let order = usize::try_from(item.order).ok()?;
    let len = items.len();
    match items.get_mut(order) {
        Some(slot) if slot.id == item.id => *slot = item,
        None if order == len => items.push(item),
        Some(_) | None => return None,
    }
    Some(order)
}

pub(super) fn fold_compact_items(
    items: &mut Vec<Arc<CompactHistoryItem>>,
    changes: Vec<CompactHistoryItem>,
    interner: &mut StringInterner,
    text_bytes: &mut usize,
) -> Option<()> {
    for item in changes {
        let order = usize::try_from(item.order).ok()?;
        let old = items.get(order).map_or(0, |previous| previous.text.len());
        *text_bytes = text_bytes.checked_sub(old)?.checked_add(item.text.len())?;
        let shared = item.re_intern_id(interner);
        let _ = fold_one_compact_item(items, shared)?;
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
    str_pool: &mut Vec<Arc<str>>,
    pinned_len: usize,
    item_refs: &mut Vec<CompactItemRef>,
) -> Option<bool> {
    let pool_added = match out.get("itemPool") {
        Some(v) => extend_str_pool(str_pool, v)?,
        None => 0,
    };
    let refs = match out.get("itemRefs") {
        Some(v) => read_compact_item_refs(v, str_pool.len(), pinned_len)?,
        None => Vec::new(),
    };
    let empty = pool_added == 0 && refs.is_empty();
    item_refs.extend(refs);
    Some(empty)
}

pub(super) fn empty_reduced_chunk(
    cl: super::conversation_history_index::ChunkLines,
    next_line: u64,
    next_order: u64,
) -> super::conversation_history_stage::ReducedChunk {
    super::conversation_history_stage::ReducedChunk {
        cl,
        next_line,
        next_order,
        str_pool: Vec::new(),
        pinned: PinnedPool::default(),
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
    (str_pool, pinned): (Vec<Arc<str>>, PinnedPool),
    changes: Vec<CompactHistoryItem>,
) -> super::conversation_history_stage::ReducedChunk {
    super::conversation_history_stage::ReducedChunk {
        cl,
        next_line: delta.next_line,
        next_order: delta.next_order,
        str_pool,
        pinned,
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
        "maxChanges": limits.max_changes,
        "maxIncomingBytes": limits.max_incoming_bytes.min(MAX_RECORD_BYTES),
    });
    if let Some(obj) = req.as_object_mut() {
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
