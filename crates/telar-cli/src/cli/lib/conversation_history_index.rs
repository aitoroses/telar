type BodyRanges = BTreeMap<u64, (u32, u32, u32)>;
type ResolvedAlias = (String, u32);
type ItemMetadata = (u64, String, String, u32);
type ItemDescriptor = (CompactHistoryItem, u32, u32);
type PositionedPool<'a> = (&'a [Arc<str>], &'a [u32], &'a PinnedPool);
type PoolView<'a> = (&'a [Arc<str>], &'a PinnedPool);

use super::attach_transcript::{RangeRead, Transcript};
use super::conversation_auth::hex;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_history_avl::{ItemLookupKey, PackedIndex};
use super::conversation_history_batch::PinnedPool;
use super::conversation_history_compact::{
    AnchorPrefix, CompactHistoryItem, CompactItemDelta, CompactItemId, CompactRole,
};
use super::conversation_history_packed::{ITEM_NONE, PackedItem};
use super::conversation_source_view::{
    EMPTY_SOURCE_POS, SourceErr, SourceView, decode_token_bounded,
};
use core::cmp::Ordering as CmpOrdering;
#[cfg(test)]
use core::sync::atomic::{AtomicBool, Ordering};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use telar_powers::files::{FileDirty, FileIdentity, FileStamp};

pub(super) const PAGE_BYTES: usize = 524_288;
pub(super) const MAX_BYTES: u64 = 67_108_864;
pub(super) const CHUNK_LINES: usize = 64;
pub(super) const CHUNK_BYTES: usize = 262_144;
pub(super) const MAX_RECORD_BYTES: usize = 1_048_576;
pub(super) const HASH_CHUNK_BYTES: usize = 262_144;
const VERIFY_RETRIES: usize = 3;
pub(super) const MAX_CHUNK_KEYS: usize = 512;
pub(super) const MAX_KEY_BYTES: usize = 4_096;
const MAX_META_BYTES: usize = 16_777_216;

pub(super) fn hash_update(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update(bytes);
    #[cfg(test)]
    observe::record_hash(bytes.len());
}

pub(super) fn digest_hex(hasher: &Sha256) -> String {
    hex(&hasher.clone().finalize())
}

pub(super) const fn u64_decimal_len(mut n: u64) -> usize {
    if n == 0 {
        return 1;
    }
    let mut digits = 0_usize;
    while n > 0 {
        n /= 10;
        digits = digits.saturating_add(1);
    }
    digits
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PageEnd {
    Partial,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VerifyOutcome {
    Pending,
    Verified(FileStamp),
    Failed,
}

pub(super) struct VerifyPass {
    start_stamp: FileStamp,
    target_end: u64,
    offset: u64,
    hasher: Sha256,
    retries: usize,
}

impl VerifyPass {
    pub(super) fn new(start_stamp: FileStamp, target_end: u64) -> Self {
        Self {
            start_stamp,
            target_end,
            offset: 0,
            hasher: Sha256::new(),
            retries: 0,
        }
    }

    pub(super) fn matches(&self, stamp: FileStamp, target_end: u64) -> bool {
        self.start_stamp == stamp && self.target_end == target_end
    }

    pub(super) fn reset_for_stamp(&mut self, stamp: FileStamp, target_end: u64) -> bool {
        if self.retries.saturating_add(1) >= VERIFY_RETRIES {
            return false;
        }
        self.start_stamp = stamp;
        self.target_end = target_end;
        self.offset = 0;
        self.hasher = Sha256::new();
        self.retries = self.retries.saturating_add(1);
        true
    }

    pub(super) fn step(
        &mut self,
        at: &Transcript,
        file_id: FileIdentity,
        expected_digest: &str,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> VerifyOutcome {
        if self.target_end == 0 {
            return VerifyOutcome::Verified(self.start_stamp);
        }
        let rem = usize::try_from(self.target_end.saturating_sub(self.offset))
            .unwrap_or(HASH_CHUNK_BYTES);
        let want = budget.max_read_hash(rem.min(HASH_CHUNK_BYTES));
        if want == 0 {
            return VerifyOutcome::Pending;
        }
        let chunk = match at.read_range_outcome(self.offset, want, MAX_BYTES) {
            RangeRead::Stable(c) => c,
            RangeRead::Changed { read_bytes, .. } => {
                budget.charge_read(read_bytes);
                metrics.read_bytes = metrics.read_bytes.saturating_add(read_bytes);
                return self.restart_or_fail(at, file_id);
            }
            RangeRead::Error { reserved } => {
                budget.charge_read(reserved);
                metrics.read_bytes = metrics.read_bytes.saturating_add(reserved);
                return self.restart_or_fail(at, file_id);
            }
        };
        let got = chunk.bytes.len();
        budget.charge_read(got);
        metrics.read_bytes = metrics.read_bytes.saturating_add(got);
        let same_stamp = chunk.stamp == self.start_stamp;
        if !same_stamp || got != want {
            return self.restart_or_fail(at, file_id);
        }
        budget.charge_hash(got);
        metrics.hash_bytes = metrics.hash_bytes.saturating_add(got);
        hash_update(&mut self.hasher, &chunk.bytes);
        self.offset = self
            .offset
            .saturating_add(u64::try_from(got).unwrap_or(u64::MAX));
        if self.offset < self.target_end {
            return VerifyOutcome::Pending;
        }
        if digest_hex(&self.hasher) == expected_digest {
            VerifyOutcome::Verified(self.start_stamp)
        } else {
            VerifyOutcome::Failed
        }
    }

    fn restart_or_fail(&mut self, at: &Transcript, file_id: FileIdentity) -> VerifyOutcome {
        if self.retries.saturating_add(1) >= VERIFY_RETRIES {
            return VerifyOutcome::Failed;
        }
        let Some(next) = at.stamp() else {
            return VerifyOutcome::Failed;
        };
        if next.id() != file_id || next.size() < self.target_end || next.size() > MAX_BYTES {
            return VerifyOutcome::Failed;
        }
        self.start_stamp = next;
        self.offset = 0;
        self.hasher = Sha256::new();
        self.retries = self.retries.saturating_add(1);
        VerifyOutcome::Pending
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ItemMeta {
    pub(super) order: u64,
    pub(super) hash: String,
    pub(super) owner: Arc<str>,
}

pub(super) fn json_u64(v: &Value) -> Option<u64> {
    serde_json::from_value(v.clone()).ok()
}

pub(super) struct PackedAliasEntry {
    pub(super) key_prefix: String,
    pub(super) key_handle: i32,
    pub(super) val_prefix: String,
    pub(super) val_handle: i32,
}

#[derive(Clone)]
enum AliasPref {
    Empty,
    U,
    Um,
    M,
    Other(Box<str>),
}

impl AliasPref {
    fn from_str(s: &str) -> Self {
        match s {
            "" => Self::Empty,
            "u" => Self::U,
            "um" => Self::Um,
            "m" => Self::M,
            other => Self::Other(Box::from(other)),
        }
    }

    fn as_str(&self) -> &str {
        match self {
            Self::Empty => "",
            Self::U => "u",
            Self::Um => "um",
            Self::M => "m",
            Self::Other(s) => s,
        }
    }
}

#[derive(Clone)]
struct AliasRef {
    prefix: AliasPref,
    body: Arc<str>,
}

impl AliasRef {
    fn new(prefix: &str, body: &Arc<str>) -> Self {
        Self {
            prefix: AliasPref::from_str(prefix),
            body: Arc::clone(body),
        }
    }

    fn byte_len(&self) -> usize {
        let p = self.prefix.as_str();
        if p.is_empty() {
            self.body.len()
        } else {
            p.len().saturating_add(1).saturating_add(self.body.len())
        }
    }

    fn write_into(&self, dst: &mut String) {
        dst.clear();
        let p = self.prefix.as_str();
        if !p.is_empty() {
            dst.push_str(p);
            dst.push(':');
        }
        dst.push_str(&self.body);
    }

    fn eq_str(&self, other: &str) -> bool {
        if self.byte_len() != other.len() {
            return false;
        }
        let p = self.prefix.as_str();
        if p.is_empty() {
            return self.body.as_ref() == other;
        }
        other
            .strip_prefix(p)
            .and_then(|rest| rest.strip_prefix(':'))
            .is_some_and(|rest| rest == self.body.as_ref())
    }

    fn bytes(&self) -> impl Iterator<Item = u8> + '_ {
        let p = self.prefix.as_str();
        let sep: &[u8] = if p.is_empty() { b"" } else { b":" };
        p.as_bytes()
            .iter()
            .chain(sep.iter())
            .chain(self.body.as_bytes().iter())
            .copied()
    }
}

impl PartialEq for AliasRef {
    fn eq(&self, other: &Self) -> bool {
        self.byte_len() == other.byte_len() && self.bytes().eq(other.bytes())
    }
}

impl Eq for AliasRef {}

impl PartialOrd for AliasRef {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

impl Ord for AliasRef {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        self.bytes().cmp(other.bytes())
    }
}

#[derive(Default)]
struct Preflight {
    alias: usize,
    item: usize,
    aliases: BTreeMap<AliasRef, AliasRef>,
    counted: BTreeSet<Arc<str>>,
    bytes: usize,
}
impl Preflight {
    fn add_alias(&mut self, k: AliasRef, v: AliasRef) {
        self.bytes = self
            .bytes
            .saturating_add(k.byte_len().saturating_add(v.byte_len()));
        self.aliases.insert(k, v);
    }
}
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum ItemWrite {
    #[default]
    Anchor,
    Owner,
    Body,
}
#[cfg(test)]
use core::cell::Cell;
#[cfg(test)]
thread_local! {
    pub(super) static FORCE_COMMIT_YIELD: Cell<Option<usize>> = const { Cell::new(None) };
}
#[derive(Default)]
pub(super) struct CommitCursor {
    preflight: Preflight,
    checked: bool,
    alias: usize,
    item: usize,
    write: ItemWrite,
    merge: super::conversation_history_packed::InPlaceMergeState,
}
pub(super) struct PackedDeltaApply {
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: Vec<PackedAliasEntry>,
    pub(super) compact: Vec<CompactItemDelta>,
    pub(super) body_ranges: BodyRanges,
}

pub(super) fn parse_digest_hex_16(s: &str) -> Option<[u8; 16]> {
    let bytes = s.as_bytes();
    if bytes.len() != 32 {
        return None;
    }
    let mut out = [0_u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(*bytes.get(i.saturating_mul(2))?)?;
        let lo = hex_nibble(*bytes.get(i.saturating_mul(2).saturating_add(1))?)?;
        *slot = (hi << 4) | lo;
    }
    Some(out)
}

const fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b.saturating_sub(b'0')),
        b'a'..=b'f' => Some(b.saturating_sub(b'a').saturating_add(10)),
        b'A'..=b'F' => Some(b.saturating_sub(b'A').saturating_add(10)),
        _ => None,
    }
}

pub(super) const fn role_to_u8(role: CompactRole) -> u8 {
    match role {
        CompactRole::User => 0,
        CompactRole::Assistant => 1,
    }
}

pub(super) const fn u8_to_role(v: u8) -> CompactRole {
    if v == 0 {
        CompactRole::User
    } else {
        CompactRole::Assistant
    }
}

pub(super) const fn prefix_to_u8(prefix: AnchorPrefix) -> u8 {
    match prefix {
        AnchorPrefix::None => 0,
        AnchorPrefix::Uuid => 1,
        AnchorPrefix::Msg => 2,
    }
}

pub(super) const fn u8_to_prefix(v: u8) -> AnchorPrefix {
    match v {
        1 => AnchorPrefix::Uuid,
        2 => AnchorPrefix::Msg,
        _ => AnchorPrefix::None,
    }
}

fn format_prefixed_str(prefix: &str, body: &str) -> String {
    if prefix.is_empty() {
        body.to_owned()
    } else {
        format!("{prefix}:{body}")
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct HistoryIndex {
    pub(super) line: u64,
    pub(super) next_order: u64,
    pub(super) packed: PackedIndex,
    pub(super) meta_bytes: usize,
    pub(super) dirty: bool,
}

impl HistoryIndex {
    #[cfg(test)]
    #[cfg(test)]
    pub(super) fn visit_alloc_addrs(&self, visit: &mut impl FnMut(usize)) {
        self.packed.visit_alloc_addrs(visit);
    }

    pub(super) const fn item_count(&self) -> usize {
        self.packed.items.len()
    }

    #[cfg(test)]
    pub(super) const fn allocated_bytes(&self) -> usize {
        self.packed.allocated_bytes()
    }

    pub(super) fn clear_metadata(&mut self) {
        self.line = 0;
        self.next_order = 0;
        self.packed.clear();
        self.meta_bytes = 0;
        self.dirty = false;
    }

    pub(super) fn lookup_seen(&self, keys: &[String], metrics: &mut HistoryMetrics) -> Vec<String> {
        let mut out = Vec::new();
        for k in keys {
            metrics.key_visits = metrics.key_visits.saturating_add(1);
            if let Some(d) = parse_digest_hex_16(k)
                && self.packed.lookup_seen(d)
            {
                out.push(k.clone());
            }
        }
        out
    }

    pub(super) fn lookup_alias(
        &self,
        view: &mut SourceView<'_>,
        key: &str,
    ) -> Result<Option<ResolvedAlias>, SourceErr> {
        let Some(found) = self.packed.lookup_alias(view, key)? else {
            return Ok(None);
        };
        let resolved = found.resolve_value(view, MAX_KEY_BYTES)?;
        Ok(Some((resolved, found.val_pos)))
    }

    pub(super) fn lookup_item(
        &self,
        view: &mut SourceView<'_>,
        key: &CompactItemId,
    ) -> Result<Option<ItemMetadata>, SourceErr> {
        let CompactItemId::Pooled {
            role,
            prefix,
            anchor,
            slot,
        } = key
        else {
            return Ok(None);
        };
        let lk = ItemLookupKey {
            role: role_to_u8(*role),
            anchor_prefix: prefix_to_u8(*prefix),
            anchor: anchor.as_ref(),
            slot: *slot,
        };
        let Some((order, item)) = self.packed.lookup_item(view, lk)? else {
            return Ok(None);
        };
        let owner = if item.owner_absent == 1 {
            String::new()
        } else {
            decode_token_bounded(view, item.owner_pos, MAX_KEY_BYTES)?
        };
        let owner_pos = if item.owner_absent == 1 {
            EMPTY_SOURCE_POS
        } else {
            item.owner_pos
        };
        Ok(Some((
            u64::from(order),
            hex(&item.digest),
            owner,
            owner_pos,
        )))
    }

    pub(super) fn item_descriptor(
        &self,
        view: &mut SourceView<'_>,
        order: usize,
    ) -> Result<Option<ItemDescriptor>, SourceErr> {
        let Some(item) = self.packed.item_by_order(order) else {
            return Ok(None);
        };
        let anchor = decode_token_bounded(view, item.anchor_pos, MAX_KEY_BYTES)?;
        let role = u8_to_role(item.role);
        let prefix = u8_to_prefix(item.anchor_prefix);
        let id = CompactItemId::Pooled {
            role,
            prefix,
            anchor: Arc::from(anchor),
            slot: item.slot,
        };
        let meta = CompactHistoryItem {
            id,
            order: u64::try_from(order).map_err(|_error| SourceErr::Invalid)?,
            revision: u64::from(item.revision),
            role,
            text: String::new(),
        };
        let raw_len = item.raw_len_minus_1.saturating_add(1);
        Ok(Some((meta, item.raw_start, raw_len)))
    }

    pub(super) fn apply_packed_validated(
        &mut self,
        view: &mut SourceView<'_>,
        (next_line, next_order): (u64, u64),
        (str_pool, str_pool_pos, pinned): PositionedPool<'_>,
        (delta, cursor): (&PackedDeltaApply, &mut CommitCursor),
    ) -> Result<(), SourceErr> {
        if !cursor.checked {
            let added = self.preflight_packed_delta(
                view,
                (str_pool, pinned),
                delta,
                &mut cursor.preflight,
            )?;
            cursor.preflight = Preflight::default();
            if self.meta_bytes.saturating_add(added) > MAX_META_BYTES {
                return Err(SourceErr::Invalid);
            }
            cursor.checked = true;
            self.dirty = true;
        }
        self.commit_packed_aliases(
            view,
            (str_pool, str_pool_pos, pinned),
            &delta.alias_delta,
            cursor,
        )?;
        self.commit_packed_items(view, (str_pool, str_pool_pos, pinned), delta, cursor)?;
        self.commit_seen(&delta.seen_delta)?;
        self.line = next_line;
        self.next_order = next_order;
        self.dirty = false;
        #[cfg(test)]
        observe::record_rust_index_peak(self.allocated_bytes());
        Ok(())
    }

    fn commit_seen(&mut self, keys: &[String]) -> Result<(), SourceErr> {
        for k in keys {
            let d = parse_digest_hex_16(k).ok_or(SourceErr::Invalid)?;
            if self.packed.insert_seen(d).ok_or(SourceErr::Invalid)? {
                self.meta_bytes = self.meta_bytes.saturating_add(k.len());
            }
        }
        Ok(())
    }
    fn preflight_packed_delta(
        &self,
        view: &mut SourceView<'_>,
        (str_pool, pinned): PoolView<'_>,
        delta: &PackedDeltaApply,
        pre: &mut Preflight,
    ) -> Result<usize, SourceErr> {
        let mut added = 0_usize;
        let mut new_seen = BTreeSet::new();
        for k in &delta.seen_delta {
            let d = parse_digest_hex_16(k).ok_or(SourceErr::Invalid)?;
            if !self.packed.lookup_seen(d) && new_seen.insert(d) {
                added = added.saturating_add(k.len());
            }
        }
        let mut key_scratch = String::new();
        while let Some(a) = delta.alias_delta.get(pre.alias) {
            let kb = pinned
                .resolve(a.key_handle, str_pool)
                .ok_or(SourceErr::Invalid)?;
            let vb = pinned
                .resolve(a.val_handle, str_pool)
                .ok_or(SourceErr::Invalid)?;
            let k = AliasRef::new(&a.key_prefix, kb);
            let v = AliasRef::new(&a.val_prefix, vb);
            if k.byte_len() > MAX_KEY_BYTES || v.byte_len() > MAX_KEY_BYTES {
                return Err(SourceErr::Invalid);
            }
            k.write_into(&mut key_scratch);
            let existing = self.lookup_alias(view, &key_scratch)?;
            match existing {
                Some((prior, _)) if !v.eq_str(&prior) => return Err(SourceErr::Invalid),
                Some(_) => {}
                None => match pre.aliases.get(&k) {
                    Some(prior) if *prior != v => return Err(SourceErr::Invalid),
                    Some(_) => {}
                    None => pre.add_alias(k, v),
                },
            }
            if self
                .meta_bytes
                .saturating_add(added)
                .saturating_add(pre.bytes)
                > MAX_META_BYTES
            {
                return Err(SourceErr::Invalid);
            }
            pre.alias = pre.alias.saturating_add(1);
        }
        pre.aliases.clear();
        self.preflight_packed_items(view, (str_pool, pinned), &delta.compact, pre)?;
        Ok(added.saturating_add(pre.bytes))
    }

    fn preflight_packed_items(
        &self,
        view: &mut SourceView<'_>,
        (str_pool, pinned): PoolView<'_>,
        compact: &[CompactItemDelta],
        pre: &mut Preflight,
    ) -> Result<(), SourceErr> {
        while let Some(d) = compact.get(pre.item) {
            let anchor = pinned
                .resolve(d.item_ref.anchor_idx, str_pool)
                .ok_or(SourceErr::Invalid)?;
            let owner = pinned
                .resolve(d.owner_idx, str_pool)
                .ok_or(SourceErr::Invalid)?;
            if !self.packed.contains_intern(view, anchor)? && pre.counted.insert(Arc::clone(anchor))
            {
                pre.bytes = pre.bytes.saturating_add(anchor.len());
            }
            if !self.packed.contains_intern(view, owner)? && pre.counted.insert(Arc::clone(owner)) {
                pre.bytes = pre.bytes.saturating_add(owner.len());
            }
            let lk = ItemLookupKey {
                role: role_to_u8(d.item_ref.role),
                anchor_prefix: prefix_to_u8(d.item_ref.prefix),
                anchor: anchor.as_ref(),
                slot: d.item_ref.slot,
            };
            if self.packed.lookup_item(view, lk)?.is_none() {
                pre.bytes = pre.bytes.saturating_add(d.hash.len().saturating_add(16));
            }
            pre.item = pre.item.saturating_add(1);
        }
        Ok(())
    }

    fn commit_packed_aliases(
        &mut self,
        view: &mut SourceView<'_>,
        (str_pool, str_pool_pos, pinned): PositionedPool<'_>,
        aliases: &[PackedAliasEntry],
        cursor: &mut CommitCursor,
    ) -> Result<(), SourceErr> {
        while let Some(a) = aliases.get(cursor.alias) {
            let kb = pinned
                .resolve(a.key_handle, str_pool)
                .ok_or(SourceErr::Invalid)?;
            let vb = pinned
                .resolve(a.val_handle, str_pool)
                .ok_or(SourceErr::Invalid)?;
            let k = format_prefixed_str(&a.key_prefix, kb);
            let v = format_prefixed_str(&a.val_prefix, vb);
            let kpos = pinned.resolve_pos(a.key_handle, str_pool_pos);
            let vpos = pinned.resolve_pos(a.val_handle, str_pool_pos);
            if self
                .packed
                .insert_alias(view, (&k, &v), (kpos, vpos), &mut cursor.merge)?
            {
                self.meta_bytes = self
                    .meta_bytes
                    .saturating_add(k.len().saturating_add(v.len()));
            }
            cursor.alias = cursor.alias.saturating_add(1);
        }
        Ok(())
    }

    fn build_packed_item(
        d: &CompactItemDelta,
        delta: &PackedDeltaApply,
        anchor_pos: u32,
        owner: &str,
        owner_pos: u32,
    ) -> Result<PackedItem, SourceErr> {
        let digest = parse_digest_hex_16(&d.hash).ok_or(SourceErr::Invalid)?;
        let (revision, raw_start, raw_len) = delta
            .body_ranges
            .get(&d.order)
            .copied()
            .ok_or(SourceErr::Invalid)?;
        let raw_len_minus_1 = raw_len.checked_sub(1).ok_or(SourceErr::Invalid)?;
        Ok(PackedItem {
            digest,
            slot: d.item_ref.slot,
            left: ITEM_NONE,
            right: ITEM_NONE,
            balance: 0,
            revision,
            role: role_to_u8(d.item_ref.role),
            anchor_prefix: prefix_to_u8(d.item_ref.prefix),
            raw_start,
            raw_len_minus_1,
            owner_absent: u8::from(owner.is_empty()),
            sort_hint: 0,
            anchor_pos,
            owner_pos: if owner.is_empty() { 0 } else { owner_pos },
        })
    }

    fn commit_packed_items(
        &mut self,
        view: &mut SourceView<'_>,
        (str_pool, str_pool_pos, pinned): PositionedPool<'_>,
        delta: &PackedDeltaApply,
        cursor: &mut CommitCursor,
    ) -> Result<(), SourceErr> {
        while let Some(d) = delta.compact.get(cursor.item) {
            let anchor = pinned
                .resolve(d.item_ref.anchor_idx, str_pool)
                .ok_or(SourceErr::Invalid)?;
            let owner = pinned
                .resolve(d.owner_idx, str_pool)
                .ok_or(SourceErr::Invalid)?;
            let anchor_pos = pinned.resolve_pos(d.item_ref.anchor_idx, str_pool_pos);
            let owner_pos = pinned.resolve_pos(d.owner_idx, str_pool_pos);
            if anchor_pos == EMPTY_SOURCE_POS
                || (!owner.is_empty() && owner_pos == EMPTY_SOURCE_POS)
            {
                return Err(SourceErr::Invalid);
            }
            self.commit_strings(view, (anchor, anchor_pos), (owner, owner_pos), cursor)?;
            let prev_len = self.packed.items.len();
            let item = Self::build_packed_item(d, delta, anchor_pos, owner, owner_pos)?;
            let _ = self.packed.upsert_item(view, anchor, item)?;
            cursor.write = ItemWrite::Anchor;
            cursor.item = cursor.item.saturating_add(1);
            #[cfg(test)]
            if FORCE_COMMIT_YIELD.get() == Some(self.packed.items.len()) {
                FORCE_COMMIT_YIELD.set(None);
                return Err(SourceErr::Budget);
            }
            if self.packed.items.len() > prev_len {
                self.meta_bytes = self
                    .meta_bytes
                    .saturating_add(d.hash.len().saturating_add(16));
            }
        }
        Ok(())
    }

    fn commit_strings(
        &mut self,
        view: &mut SourceView<'_>,
        (anchor, anchor_pos): (&str, u32),
        (owner, owner_pos): (&str, u32),
        cursor: &mut CommitCursor,
    ) -> Result<(), SourceErr> {
        if cursor.write == ItemWrite::Anchor
            && self
                .packed
                .insert_intern(view, anchor, anchor_pos, &mut cursor.merge)?
        {
            self.meta_bytes = self.meta_bytes.saturating_add(anchor.len());
        }
        if cursor.write == ItemWrite::Anchor {
            cursor.write = ItemWrite::Owner;
        }
        if cursor.write == ItemWrite::Owner
            && self
                .packed
                .insert_intern(view, owner, owner_pos, &mut cursor.merge)?
        {
            self.meta_bytes = self.meta_bytes.saturating_add(owner.len());
        }
        cursor.write = ItemWrite::Body;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct HistoryMetrics {
    pub(super) proj_calls: usize,
    pub(super) proj_input_bytes: usize,
    pub(super) proj_state_bytes: usize,
    pub(super) proj_wire_bytes: usize,
    pub(super) key_visits: usize,
    pub(super) read_bytes: usize,
    pub(super) hash_bytes: usize,
    pub(super) page_encode_bytes: usize,
    pub(super) page_assembly_bytes: usize,
    pub(super) worst_pump_bytes: usize,
    #[cfg(test)]
    pub(super) pull_calls: usize,
    #[cfg(test)]
    pub(super) suffix_pulls: usize,
}

impl HistoryMetrics {
    pub(super) const fn charge_exchange(
        &mut self,
        req_bytes: usize,
        resp_bytes: usize,
        state_bytes: usize,
    ) {
        let total = req_bytes.saturating_add(resp_bytes);
        self.proj_calls = self.proj_calls.saturating_add(1);
        self.proj_wire_bytes = self.proj_wire_bytes.saturating_add(total);
        self.proj_state_bytes = self.proj_state_bytes.saturating_add(state_bytes);
    }

    pub(super) const fn total_work_bytes(&self) -> usize {
        self.read_bytes
            .saturating_add(self.hash_bytes)
            .saturating_add(self.proj_wire_bytes)
            .saturating_add(self.page_encode_bytes)
            .saturating_add(self.page_assembly_bytes)
    }

    pub(super) const fn record_pump(&mut self, bytes: usize) {
        if bytes > self.worst_pump_bytes {
            self.worst_pump_bytes = bytes;
        }
    }
}

pub(super) fn read_str_list(v: &Value) -> Option<Vec<String>> {
    let arr = v.as_array()?;
    if arr.len() > MAX_CHUNK_KEYS {
        return None;
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let s = entry.as_str()?;
        if s.len() > MAX_KEY_BYTES {
            return None;
        }
        out.push(s.to_owned());
    }
    Some(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WatchMode {
    Real,
    #[cfg(test)]
    Manual,
}

enum WatchKind {
    Real(FileDirty),
    #[cfg(test)]
    Manual,
}

pub(super) struct WatchSource {
    kind: WatchKind,
    #[cfg(test)]
    injected: AtomicBool,
}

impl WatchSource {
    pub(super) const fn real(watch: FileDirty) -> Self {
        Self {
            kind: WatchKind::Real(watch),
            #[cfg(test)]
            injected: AtomicBool::new(false),
        }
    }

    #[cfg(test)]
    pub(super) const fn manual() -> Self {
        Self {
            kind: WatchKind::Manual,
            injected: AtomicBool::new(false),
        }
    }

    pub(super) fn is_dirty(&self) -> bool {
        #[cfg(test)]
        if self.injected.load(Ordering::Acquire) {
            return true;
        }
        match &self.kind {
            WatchKind::Real(w) => w.is_dirty(),
            #[cfg(test)]
            WatchKind::Manual => false,
        }
    }

    pub(super) fn take(&self) -> bool {
        #[cfg(test)]
        let inj = self.injected.swap(false, Ordering::AcqRel);
        #[cfg(not(test))]
        let inj = false;
        let real = match &self.kind {
            WatchKind::Real(w) => w.take(),
            #[cfg(test)]
            WatchKind::Manual => false,
        };
        inj || real
    }

    #[cfg(test)]
    pub(super) fn inject_dirty(&self) {
        self.injected.store(true, Ordering::Release);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RebuildMode {
    HashOnly,
    RebuildIndex,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PrefixCheck {
    Pending,
    Verified,
}

#[derive(Debug, Clone)]
pub(super) struct PageCursor {
    pub(super) expected_cursor: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IncompleteRecheck {
    Idle,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeedPhase {
    Pending,
    Draining,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct IncompleteWitness {
    pub(super) end: u64,
    pub(super) stamp: FileStamp,
}

pub(super) enum StampCheck {
    Clean,
    Pending,
    Failed,
}
