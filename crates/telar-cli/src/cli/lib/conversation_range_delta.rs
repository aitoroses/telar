pub(super) type DeltaPool<'a> = (&'a mut Vec<Arc<str>>, &'a mut Vec<u32>, &'a PinnedPool);
type BatchInputs<'a> = (
    &'a mut StageInputs,
    &'a [Arc<str>],
    &'a [CompactItemRef],
    &'a mut usize,
);
type ReductionInput = (ReduceBatch, InputEdge);
type CommittedChunk = (StreamChunkMeta, Vec<ChangeRef>);

use super::conversation_history_batch::{PinnedPool, StageInputs, pack_stage_inputs_only};
use super::conversation_history_compact::{
    AnchorPrefix, CompactItemDelta, CompactItemRef, CompactLookupCursor, CompactRole,
    pack_compact_item_meta_batch,
};
use super::conversation_history_index::{
    HistoryIndex, MAX_KEY_BYTES, PackedAliasEntry, PackedDeltaApply, json_u64, read_str_list,
};
use super::conversation_history_stage::{InputEdge, ReduceBatch};
#[cfg(test)]
use super::conversation_live_ledger::live_ledger;
use super::conversation_source_view::{EMPTY_SOURCE_POS, SourceErr, SourceView};
use super::conversation_stream_reader::StreamChunkMeta;
use core::mem;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy)]
pub(super) struct ChangeRef {
    pub(super) order: u64,
    pub(super) revision: u64,
    pub(super) raw_start: u32,
    pub(super) raw_len: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PendingRevision {
    pub(super) offset: u64,
    pub(super) order: u32,
    pub(super) revision: u32,
    pub(super) raw_start: u32,
    pub(super) raw_len_minus_1: u32,
}

const _: () = assert!(size_of::<PendingRevision>() == 24);

impl PendingRevision {
    pub(super) fn from_change(offset: u64, ch: &ChangeRef) -> Option<Self> {
        let Ok(order) = u32::try_from(ch.order) else {
            return None;
        };
        let Ok(revision) = u32::try_from(ch.revision) else {
            return None;
        };
        Some(Self {
            offset,
            order,
            revision,
            raw_start: ch.raw_start,
            raw_len_minus_1: ch.raw_len.saturating_sub(1),
        })
    }

    pub(super) const fn raw_len(self) -> u32 {
        if self.raw_start == EMPTY_SOURCE_POS {
            0
        } else {
            self.raw_len_minus_1.saturating_add(1)
        }
    }
}

pub(super) struct ReducedRangeChunk {
    pub(super) meta: StreamChunkMeta,
    pub(super) next_line: u64,
    pub(super) next_order: u64,
    pub(super) str_pool: Vec<Arc<str>>,
    pub(super) str_pool_pos: Vec<u32>,
    pub(super) pinned: PinnedPool,
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: Vec<PackedAliasEntry>,
    pub(super) item_delta_compact: Vec<CompactItemDelta>,
    pub(super) change_refs: Vec<ChangeRef>,
}

impl ReducedRangeChunk {
    #[cfg(test)]
    pub(super) fn commit_index(
        self,
        index: &mut HistoryIndex,
        view: &mut SourceView<'_>,
    ) -> Result<CommittedChunk, SourceErr> {
        self.resume_index(index, view, None)
    }
    pub(super) fn resume_index(
        mut self,
        index: &mut HistoryIndex,
        view: &mut SourceView<'_>,
        pass: Option<&mut super::conversation_range_reduce::RangeReducerPass>,
    ) -> Result<CommittedChunk, SourceErr> {
        let mut cursor = None;
        let mut pass = pass;
        if let Some(p) = pass.as_mut() {
            cursor = p.progress.take();
        }
        let mut cursor = cursor.unwrap_or_default();
        let mut body_ranges = BTreeMap::new();
        for c in &self.change_refs {
            let rev = u32::try_from(c.revision).map_err(|_error| SourceErr::Invalid)?;
            body_ranges.insert(c.order, (rev, c.raw_start, c.raw_len));
        }
        let delta = PackedDeltaApply {
            seen_delta: mem::take(&mut self.seen_delta),
            alias_delta: mem::take(&mut self.alias_delta),
            compact: mem::take(&mut self.item_delta_compact),
            body_ranges,
        };
        let res = index.apply_packed_validated(
            view,
            (self.next_line, self.next_order),
            (&self.str_pool, &self.str_pool_pos, &self.pinned),
            (&delta, &mut cursor),
        );
        if matches!(res, Err(SourceErr::Budget))
            && let Some(p) = pass
        {
            self.seen_delta = delta.seen_delta;
            self.alias_delta = delta.alias_delta;
            self.item_delta_compact = delta.compact;
            p.progress = Some(cursor);
            p.ready = Some(Box::new(self));
            return Err(SourceErr::Budget);
        }
        res?;
        #[cfg(test)]
        live_ledger::set_stream_index(index);
        Ok((self.meta, self.change_refs))
    }
}

#[derive(Default)]
pub(super) struct RangeAccumDelta {
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: Vec<PackedAliasEntry>,
    pub(super) item_delta_compact: Vec<CompactItemDelta>,
    pub(super) change_refs: Vec<ChangeRef>,
}

fn extend_delta_pool(
    out: &Value,
    str_pool: &mut Vec<Arc<str>>,
    str_pool_pos: &mut Vec<u32>,
) -> Option<()> {
    let Some(pool) = out.get("deltaPool").and_then(Value::as_array) else {
        return Some(());
    };
    let pos_arr = out.get("deltaPoolPos").and_then(Value::as_array);
    for (i, v) in pool.iter().enumerate() {
        let s = v.as_str()?;
        if s.len() > MAX_KEY_BYTES {
            return None;
        }
        let p = pos_arr
            .and_then(|a| a.get(i))
            .and_then(json_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(EMPTY_SOURCE_POS);
        str_pool.push(Arc::from(s));
        str_pool_pos.push(p);
    }
    Some(())
}

fn append_alias_entries(
    out: &Value,
    str_pool: &[Arc<str>],
    pinned: &PinnedPool,
    dst: &mut Vec<PackedAliasEntry>,
) -> Option<()> {
    let Some(aliases) = out.get("aliasDeltaCompact").and_then(Value::as_array) else {
        return Some(());
    };
    for entry in aliases {
        let arr = entry.as_array()?;
        if arr.len() != 4 {
            return None;
        }
        let key_prefix = arr.first()?.as_str()?.to_owned();
        let key_handle: i32 = serde_json::from_value(arr.get(1)?.clone()).ok()?;
        let val_prefix = arr.get(2)?.as_str()?.to_owned();
        let val_handle: i32 = serde_json::from_value(arr.get(3)?.clone()).ok()?;
        let _ = pinned.resolve(key_handle, str_pool)?;
        let _ = pinned.resolve(val_handle, str_pool)?;
        dst.push(PackedAliasEntry {
            key_prefix,
            key_handle,
            val_prefix,
            val_handle,
        });
    }
    Some(())
}

fn append_item_entries(
    out: &Value,
    str_pool: &[Arc<str>],
    pinned: &PinnedPool,
    dst: &mut Vec<CompactItemDelta>,
) -> Option<()> {
    let Some(items) = out.get("itemDeltaCompact").and_then(Value::as_array) else {
        return Some(());
    };
    for entry in items {
        let arr = entry.as_array()?;
        if arr.len() != 7 {
            return None;
        }
        let role = CompactRole::from_code(arr.first()?.as_str()?)?;
        let prefix = AnchorPrefix::from_code(arr.get(1)?.as_str()?)?;
        let anchor_idx: i32 = serde_json::from_value(arr.get(2)?.clone()).ok()?;
        let slot = json_u64(arr.get(3)?)?;
        let order = json_u64(arr.get(4)?)?;
        let hash = arr.get(5)?.as_str()?.to_owned();
        let owner_idx: i32 = serde_json::from_value(arr.get(6)?.clone()).ok()?;
        let _ = pinned.resolve(anchor_idx, str_pool)?;
        let _ = pinned.resolve(owner_idx, str_pool)?;
        dst.push(CompactItemDelta {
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
    Some(())
}

fn append_change_refs(
    out: &Value,
    str_pool: &[Arc<str>],
    pinned: &PinnedPool,
    dst: &mut Vec<ChangeRef>,
) -> Option<()> {
    let Some(refs) = out.get("changeRefs").and_then(Value::as_array) else {
        return Some(());
    };
    for entry in refs {
        let arr = entry.as_array()?;
        if arr.len() != 10 {
            return None;
        }
        let order = json_u64(arr.first()?)?;
        let revision = json_u64(arr.get(1)?)?;
        let _ = CompactRole::from_code(arr.get(2)?.as_str()?)?;
        let _ = AnchorPrefix::from_code(arr.get(3)?.as_str()?)?;
        let anchor_idx: i32 = serde_json::from_value(arr.get(4)?.clone()).ok()?;
        let _ = json_u64(arr.get(5)?)?;
        let raw_start = u32::try_from(json_u64(arr.get(6)?)?).ok()?;
        let raw_len = u32::try_from(json_u64(arr.get(7)?)?).ok()?;
        let _ = usize::try_from(json_u64(arr.get(8)?)?).ok()?;
        let owner_idx: i32 = serde_json::from_value(arr.get(9)?.clone()).ok()?;
        let _ = pinned.resolve(anchor_idx, str_pool)?;
        let _ = pinned.resolve(owner_idx, str_pool)?;
        dst.push(ChangeRef {
            order,
            revision,
            raw_start,
            raw_len,
        });
    }
    Some(())
}

pub(super) fn append_range_delta_page(
    out: &Value,
    (str_pool, str_pool_pos, pinned): DeltaPool<'_>,
    delta: &mut RangeAccumDelta,
) -> Option<()> {
    extend_delta_pool(out, str_pool, str_pool_pos)?;
    if let Some(seen) = out.get("seenDelta") {
        delta.seen_delta.extend(read_str_list(seen)?);
    }
    append_alias_entries(out, str_pool, pinned, &mut delta.alias_delta)?;
    append_item_entries(out, str_pool, pinned, &mut delta.item_delta_compact)?;
    append_change_refs(out, str_pool, pinned, &mut delta.change_refs)?;
    Some(())
}

pub(super) fn pack_range_reduce_batch(
    index: &HistoryIndex,
    view: &mut SourceView<'_>,
    (inputs, str_pool, item_refs, item_ref_pos): BatchInputs<'_>,
    pinned: &mut PinnedPool,
    req_room: usize,
) -> Result<Option<ReductionInput>, SourceErr> {
    let cursor = CompactLookupCursor {
        str_pool,
        item_refs,
        pos: *item_ref_pos,
    };
    let meta_batch = pack_compact_item_meta_batch(index, view, cursor, pinned, req_room)?;
    if meta_batch.failed {
        return Err(SourceErr::Invalid);
    }
    let input_room = req_room.saturating_sub(meta_batch.used);
    let (seen, alias_handles, local_links, next_s, next_a, next_l, head_used) =
        pack_stage_inputs_only(inputs, input_room);
    let head_unchanged =
        next_s == inputs.seen_pos && next_a == inputs.alias_pos && next_l == inputs.link_pos;
    if (inputs.has_remaining() || *item_ref_pos < item_refs.len())
        && head_unchanged
        && meta_batch.next == *item_ref_pos
    {
        return Ok(None);
    }
    let _ = head_used;
    *item_ref_pos = meta_batch.next;
    let done = *item_ref_pos >= item_refs.len()
        && next_s >= inputs.seen.len()
        && next_a >= inputs.alias_handles.len()
        && next_l >= inputs.local_links.len();
    let edge = if done {
        InputEdge::Done
    } else {
        InputEdge::More
    };
    Ok(Some((
        ReduceBatch {
            seen,
            alias_handles,
            local_ext_links: local_links,
            owner_pool: meta_batch.owner_pool,
            item_meta: meta_batch.item_meta,
            next_seen: next_s,
            next_alias: next_a,
            next_link: next_l,
            input_edge: edge,
            max_bytes: 0,
        },
        edge,
    )))
}
