use super::attach_transcript::{RangeRead, StampedBytes, Transcript};
use super::conversation_auth::hex;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_history_compact::{CompactItemDelta, CompactItemId, StringInterner};
#[cfg(test)]
use core::sync::atomic::{AtomicBool, Ordering};
use serde_json::{Map, Value};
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

#[derive(Debug, Clone)]
pub(super) struct LineSpill {
    pub(super) stamp: FileStamp,
    pub(super) base: u64,
    pub(super) next: u64,
    pub(super) buf: Vec<u8>,
    pub(super) hasher: Sha256,
}

impl LineSpill {
    pub(super) fn matches(&self, stamp: FileStamp, base: u64) -> bool {
        self.stamp == stamp && self.base == base
    }

    #[cfg(test)]
    pub(super) const fn retained_bytes(&self) -> usize {
        self.buf.len()
    }
}

pub(super) struct ChunkLines {
    pub(super) bytes: Vec<u8>,
    pub(super) cut: usize,
    pub(super) lines: u64,
    pub(super) stamp: FileStamp,
    pub(super) new_end: u64,
    pub(super) new_hasher: Sha256,
    pub(super) has_more_before_limit: bool,
    pub(super) trailing_incomplete: Option<u64>,
}

pub(super) enum ChunkStep {
    Lines(ChunkLines),
    Spilled,
    Incomplete { end: u64, stamp: FileStamp },
    StampChanged(FileStamp),
    BudgetExhausted,
    Invalid,
}

#[derive(Clone, Copy)]
struct SpillFinish<'a> {
    stamp: FileStamp,
    bytes: &'a [u8],
    pos: usize,
    limit: u64,
}

fn finish_spilled_lf(
    mut sp: LineSpill,
    fin: SpillFinish<'_>,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> ChunkStep {
    let take = fin.pos.saturating_add(1);
    let Some(seg) = fin.bytes.get(..take) else {
        return ChunkStep::Invalid;
    };
    if sp.buf.len().saturating_add(seg.len()) > MAX_RECORD_BYTES {
        return ChunkStep::Invalid;
    }
    sp.buf.extend_from_slice(seg);
    hash_update(&mut sp.hasher, seg);
    budget.charge_hash(seg.len());
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(seg.len());
    let new_end = sp
        .next
        .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
    let cut = sp.buf.len();
    ChunkStep::Lines(ChunkLines {
        bytes: sp.buf,
        cut,
        lines: 1,
        stamp: fin.stamp,
        new_end,
        new_hasher: sp.hasher,
        has_more_before_limit: new_end < fin.limit,
        trailing_incomplete: None,
    })
}

fn finish_spilled_tail(
    mut sp: LineSpill,
    (stamp, bytes, want, limit): (FileStamp, Vec<u8>, usize, u64),
    spill: &mut Option<LineSpill>,
    budget: &mut TurnBudget,
    metrics: &mut HistoryMetrics,
) -> ChunkStep {
    let end = sp
        .next
        .saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
    if end >= limit || bytes.len() < want {
        return ChunkStep::Incomplete { end, stamp };
    }
    if sp.buf.len().saturating_add(bytes.len()) >= MAX_RECORD_BYTES {
        return ChunkStep::Invalid;
    }
    sp.buf.extend_from_slice(&bytes);
    hash_update(&mut sp.hasher, &bytes);
    budget.charge_hash(bytes.len());
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(bytes.len());
    sp.next = end;
    *spill = Some(sp);
    ChunkStep::Spilled
}

enum ReadChecked {
    Ok(StampedBytes),
    StampChanged(FileStamp),
    Invalid,
}

fn read_chunk_checked(
    at: &Transcript,
    (file_id, expected_stamp, min_size): (FileIdentity, FileStamp, u64),
    (read_at, want): (u64, usize),
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> ReadChecked {
    let stamped = match at.read_range_outcome(read_at, want, MAX_BYTES) {
        RangeRead::Stable(c) => c,
        RangeRead::Changed { read_bytes, post } => {
            budget.charge_read(read_bytes);
            metrics.read_bytes = metrics.read_bytes.saturating_add(read_bytes);
            if post.id() != file_id || post.size() < min_size {
                return ReadChecked::Invalid;
            }
            return ReadChecked::StampChanged(post);
        }
        RangeRead::Error { reserved } => {
            budget.charge_read(reserved);
            metrics.read_bytes = metrics.read_bytes.saturating_add(reserved);
            return ReadChecked::Invalid;
        }
    };
    budget.charge_read(stamped.bytes.len());
    metrics.read_bytes = metrics.read_bytes.saturating_add(stamped.bytes.len());
    if stamped.stamp.id() != file_id || stamped.stamp.size() < min_size {
        return ReadChecked::Invalid;
    }
    if stamped.stamp != expected_stamp {
        return ReadChecked::StampChanged(stamped.stamp);
    }
    ReadChecked::Ok(stamped)
}

fn step_spilled_chunk(
    at: &Transcript,
    (file_id, expected_stamp, offset, limit): (FileIdentity, FileStamp, u64, u64),
    sp: LineSpill,
    spill: &mut Option<LineSpill>,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> ChunkStep {
    if !sp.matches(expected_stamp, offset) {
        return ChunkStep::StampChanged(expected_stamp);
    }
    let rem = usize::try_from(limit.saturating_sub(sp.next)).unwrap_or(CHUNK_BYTES);
    if rem == 0 {
        let Some(stamp) = at.stamp().filter(|st| st.id() == file_id) else {
            return ChunkStep::Invalid;
        };
        if stamp != sp.stamp {
            return ChunkStep::StampChanged(stamp);
        }
        return ChunkStep::Incomplete {
            end: sp.next,
            stamp,
        };
    }
    let want = budget.max_read_hash(rem.min(CHUNK_BYTES));
    if want == 0 {
        *spill = Some(sp);
        return ChunkStep::BudgetExhausted;
    }
    let StampedBytes { stamp, bytes } = match read_chunk_checked(
        at,
        (file_id, sp.stamp, offset),
        (sp.next, want),
        (budget, metrics),
    ) {
        ReadChecked::Ok(c) => c,
        ReadChecked::StampChanged(st) => return ChunkStep::StampChanged(st),
        ReadChecked::Invalid => return ChunkStep::Invalid,
    };
    if let Some(pos) = bytes.iter().position(|b| *b == b'\n') {
        return finish_spilled_lf(
            sp,
            SpillFinish {
                stamp,
                bytes: &bytes,
                pos,
                limit,
            },
            budget,
            metrics,
        );
    }
    finish_spilled_tail(sp, (stamp, bytes, want, limit), spill, budget, metrics)
}

fn finish_fresh_lines(
    StampedBytes { stamp, bytes }: StampedBytes,
    (offset, limit, read_end, reached_end): (u64, u64, u64, bool),
    (cut, lines): (usize, u64),
    base_hasher: &Sha256,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> ChunkStep {
    let Some(slice) = bytes.get(..cut) else {
        return ChunkStep::Invalid;
    };
    let mut new_hasher = base_hasher.clone();
    hash_update(&mut new_hasher, slice);
    budget.charge_hash(slice.len());
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(slice.len());
    let new_end = offset.saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
    let tail = bytes.get(cut..).unwrap_or(&[]);
    let tail_has_nl = tail.contains(&b'\n');
    let trailing_incomplete = (!tail_has_nl && reached_end && !tail.is_empty()).then_some(read_end);
    ChunkStep::Lines(ChunkLines {
        bytes,
        cut,
        lines,
        stamp,
        new_end,
        new_hasher,
        has_more_before_limit: new_end < limit && (tail_has_nl || !reached_end),
        trailing_incomplete,
    })
}

fn step_fresh_chunk(
    at: &Transcript,
    (file_id, expected_stamp): (FileIdentity, FileStamp),
    (offset, limit): (u64, u64),
    (spill, base_hasher): (&mut Option<LineSpill>, &Sha256),
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> ChunkStep {
    let rem = usize::try_from(limit.saturating_sub(offset)).unwrap_or(CHUNK_BYTES);
    let want = budget.max_read_hash(rem.min(CHUNK_BYTES));
    if want == 0 {
        return ChunkStep::BudgetExhausted;
    }
    let stamped = match read_chunk_checked(
        at,
        (file_id, expected_stamp, offset),
        (offset, want),
        (budget, metrics),
    ) {
        ReadChecked::Ok(c) => c,
        ReadChecked::StampChanged(st) => return ChunkStep::StampChanged(st),
        ReadChecked::Invalid => return ChunkStep::Invalid,
    };
    let read_end = offset.saturating_add(u64::try_from(stamped.bytes.len()).unwrap_or(u64::MAX));
    let reached_end = read_end >= limit || stamped.bytes.len() < want;
    if let Some((cut, lines)) = complete_chunk_cut(&stamped.bytes) {
        return finish_fresh_lines(
            stamped,
            (offset, limit, read_end, reached_end),
            (cut, lines),
            base_hasher,
            (budget, metrics),
        );
    }
    if reached_end {
        return ChunkStep::Incomplete {
            end: read_end,
            stamp: stamped.stamp,
        };
    }
    if stamped.bytes.len() >= MAX_RECORD_BYTES {
        return ChunkStep::Invalid;
    }
    let mut hasher = base_hasher.clone();
    hash_update(&mut hasher, &stamped.bytes);
    budget.charge_hash(stamped.bytes.len());
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(stamped.bytes.len());
    let stamp = stamped.stamp;
    *spill = Some(LineSpill {
        stamp,
        base: offset,
        next: read_end,
        buf: stamped.bytes,
        hasher,
    });
    ChunkStep::Spilled
}

pub(super) fn read_chunk_step(
    at: &Transcript,
    (file_id, expected_stamp): (FileIdentity, FileStamp),
    (offset, limit): (u64, u64),
    (spill, base_hasher): (&mut Option<LineSpill>, &Sha256),
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> ChunkStep {
    if let Some(sp) = spill.take() {
        step_spilled_chunk(
            at,
            (file_id, expected_stamp, offset, limit),
            sp,
            spill,
            (budget, metrics),
        )
    } else {
        step_fresh_chunk(
            at,
            (file_id, expected_stamp),
            (offset, limit),
            (spill, base_hasher),
            (budget, metrics),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ItemMeta {
    pub(super) order: u64,
    pub(super) hash: String,
    pub(super) owner: Arc<str>,
}

pub(super) type AliasDelta = Vec<(String, String)>;
pub(super) type ItemDelta = Vec<(String, ItemMeta)>;

pub(super) struct CompactDeltaApply {
    pub(super) seen_delta: Vec<String>,
    pub(super) alias_delta: AliasDelta,
    pub(super) compact: Vec<CompactItemDelta>,
    pub(super) legacy: ItemDelta,
}

pub(super) fn json_u64(v: &Value) -> Option<u64> {
    serde_json::from_value(v.clone()).ok()
}

impl ItemMeta {
    const fn fixed_byte_len(&self) -> usize {
        self.hash.len().saturating_add(16)
    }

    fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let order = json_u64(obj.get("order")?)?;
        let hash = obj.get("hash")?.as_str()?.to_owned();
        let owner = obj.get("owner")?.as_str()?;
        if hash.len() > MAX_KEY_BYTES || owner.len() > MAX_KEY_BYTES {
            return None;
        }
        Some(Self {
            order,
            hash,
            owner: Arc::from(owner),
        })
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct HistoryIndex {
    pub(super) line: u64,
    pub(super) next_order: u64,
    pub(super) interner: StringInterner,
    pub(super) seen: BTreeSet<String>,
    pub(super) aliases: BTreeMap<String, String>,
    pub(super) items: BTreeMap<CompactItemId, ItemMeta>,
    pub(super) meta_bytes: usize,
}

fn add_new_intern_bytes<'a>(
    interner: &StringInterner,
    counted: &mut BTreeSet<&'a str>,
    s: &'a str,
) -> usize {
    if !interner.contains(s) && counted.insert(s) {
        s.len()
    } else {
        0
    }
}

impl HistoryIndex {
    pub(super) fn clear_metadata(&mut self) {
        self.line = 0;
        self.next_order = 0;
        self.interner.clear();
        self.seen.clear();
        self.aliases.clear();
        self.items.clear();
        self.meta_bytes = 0;
    }

    pub(super) fn lookup_seen(&self, keys: &[String], metrics: &mut HistoryMetrics) -> Vec<String> {
        let mut out = Vec::new();
        for k in keys {
            metrics.key_visits = metrics.key_visits.saturating_add(1);
            if self.seen.contains(k) {
                out.push(k.clone());
            }
        }
        out
    }

    pub(super) fn lookup_aliases(
        &self,
        keys: &[String],
        metrics: &mut HistoryMetrics,
    ) -> Map<String, Value> {
        let mut out = Map::new();
        for k in keys {
            metrics.key_visits = metrics.key_visits.saturating_add(1);
            if let Some(v) = self.aliases.get(k) {
                out.insert(k.clone(), Value::String(v.clone()));
            }
        }
        out
    }

    fn count_compact_added<'a>(
        &self,
        str_pool: &'a [Arc<str>],
        compact: &[CompactItemDelta],
        legacy: &'a [(String, ItemMeta)],
        counted: &mut BTreeSet<&'a str>,
    ) -> Option<usize> {
        let mut added = 0_usize;
        for d in compact {
            let anchor = str_pool.get(usize::try_from(d.item_ref.anchor_idx).ok()?)?;
            let key = CompactItemId::from_compact_ref(d.item_ref, str_pool)?;
            let owner = str_pool.get(usize::try_from(d.owner_idx).ok()?)?;
            added = added
                .saturating_add(add_new_intern_bytes(&self.interner, counted, anchor))
                .saturating_add(add_new_intern_bytes(&self.interner, counted, owner));
            let prev = self.items.get(&key).map_or(0, ItemMeta::fixed_byte_len);
            let next = d.hash.len().saturating_add(16);
            added = added.saturating_add(next.saturating_sub(prev));
        }
        for (k, m) in legacy {
            added = added
                .saturating_add(add_new_intern_bytes(&self.interner, counted, k))
                .saturating_add(add_new_intern_bytes(&self.interner, counted, &m.owner))
                .saturating_add(m.fixed_byte_len());
        }
        Some(added)
    }

    fn count_delta_added(&self, str_pool: &[Arc<str>], delta: &CompactDeltaApply) -> Option<usize> {
        let mut added = 0_usize;
        for k in &delta.seen_delta {
            if !self.seen.contains(k) {
                added = added.saturating_add(k.len());
            }
        }
        for (k, v) in &delta.alias_delta {
            let prev = self
                .aliases
                .get(k)
                .map_or(0, |old| k.len().saturating_add(old.len()));
            let next = k.len().saturating_add(v.len());
            added = added.saturating_add(next.saturating_sub(prev));
        }
        let mut counted = BTreeSet::new();
        let item_added =
            self.count_compact_added(str_pool, &delta.compact, &delta.legacy, &mut counted)?;
        Some(added.saturating_add(item_added))
    }

    fn intern_and_count(&mut self, s: &Arc<str>) -> Arc<str> {
        let was_new = !self.interner.contains(s);
        let arc = self.interner.intern_arc(s);
        if was_new {
            self.meta_bytes = self.meta_bytes.saturating_add(arc.len());
        }
        arc
    }

    fn insert_compact_item(&mut self, key: CompactItemId, meta: ItemMeta) {
        let next = meta.fixed_byte_len();
        let prev = self
            .items
            .insert(key, meta)
            .map_or(0, |old| old.fixed_byte_len());
        self.meta_bytes = self.meta_bytes.saturating_sub(prev).saturating_add(next);
    }

    fn apply_compact_items(
        &mut self,
        str_pool: &[Arc<str>],
        compact: Vec<CompactItemDelta>,
        legacy: Vec<(String, ItemMeta)>,
    ) -> Option<()> {
        for d in compact {
            let raw_key = CompactItemId::from_compact_ref(d.item_ref, str_pool)?;
            let anchor = self.intern_and_count(raw_key.anchor_arc());
            let raw_owner = str_pool.get(usize::try_from(d.owner_idx).ok()?)?;
            let owner = self.intern_and_count(raw_owner);
            let key = CompactItemId::Pooled {
                role: d.item_ref.role,
                prefix: d.item_ref.prefix,
                anchor,
                slot: d.item_ref.slot,
            };
            self.insert_compact_item(
                key,
                ItemMeta {
                    order: d.order,
                    hash: d.hash,
                    owner,
                },
            );
        }
        for (k, mut m) in legacy {
            let before = self.interner.bytes();
            let key = CompactItemId::parse_interned(&k, &mut self.interner);
            self.meta_bytes = self
                .meta_bytes
                .saturating_add(self.interner.bytes().saturating_sub(before));
            m.owner = self.intern_and_count(&m.owner);
            self.insert_compact_item(key, m);
        }
        Some(())
    }

    pub(super) fn apply_compact_validated(
        &mut self,
        (next_line, next_order): (u64, u64),
        str_pool: &[Arc<str>],
        delta: CompactDeltaApply,
    ) -> Option<()> {
        let added = self.count_delta_added(str_pool, &delta)?;
        if self.meta_bytes.saturating_add(added) > MAX_META_BYTES {
            return None;
        }
        self.line = next_line;
        self.next_order = next_order;
        for k in delta.seen_delta {
            let len = k.len();
            if self.seen.insert(k) {
                self.meta_bytes = self.meta_bytes.saturating_add(len);
            }
        }
        for (k, v) in delta.alias_delta {
            let next = k.len().saturating_add(v.len());
            let prev = self
                .aliases
                .insert(k.clone(), v)
                .map_or(0, |old| k.len().saturating_add(old.len()));
            self.meta_bytes = self.meta_bytes.saturating_sub(prev).saturating_add(next);
        }
        self.apply_compact_items(str_pool, delta.compact, delta.legacy)?;
        #[cfg(test)]
        observe::record_rust_index_peak(self.meta_bytes);
        Some(())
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
    pub(super) worst_pump_bytes: usize,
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
    }

    pub(super) const fn record_pump(&mut self, bytes: usize) {
        if bytes > self.worst_pump_bytes {
            self.worst_pump_bytes = bytes;
        }
    }
}

pub(super) fn complete_chunk_cut(bytes: &[u8]) -> Option<(usize, u64)> {
    let mut lines = 0_u64;
    let mut cut = None;
    for (idx, b) in bytes.iter().enumerate() {
        if *b == b'\n' {
            lines = lines.saturating_add(1);
            let next = idx.saturating_add(1);
            cut = Some((next, lines));
            if usize::try_from(lines).unwrap_or(usize::MAX) >= CHUNK_LINES || next >= CHUNK_BYTES {
                break;
            }
        }
    }
    cut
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

pub(super) fn read_alias_delta(v: &Value) -> Option<AliasDelta> {
    let obj = v.as_object()?;
    if obj.len() > MAX_CHUNK_KEYS {
        return None;
    }
    let mut out = Vec::with_capacity(obj.len());
    for (k, val) in obj {
        let s = val.as_str()?;
        if k.len() > MAX_KEY_BYTES || s.len() > MAX_KEY_BYTES {
            return None;
        }
        out.push((k.clone(), s.to_owned()));
    }
    Some(out)
}

pub(super) fn read_item_delta(v: &Value) -> Option<ItemDelta> {
    let obj = v.as_object()?;
    if obj.len() > MAX_CHUNK_KEYS {
        return None;
    }
    let mut out = Vec::with_capacity(obj.len());
    for (k, val) in obj {
        if k.len() > MAX_KEY_BYTES {
            return None;
        }
        out.push((k.clone(), ItemMeta::from_json(val)?));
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
