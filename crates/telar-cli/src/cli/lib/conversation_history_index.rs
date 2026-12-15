use super::attach_transcript::{StampedBytes, Transcript};
use super::conversation_auth::hex;
use super::conversation_budget::TurnBudget;
use super::js_transport::JsTransport;
use super::runner_impl::InstallationWorld;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use telar_powers::files::{FileIdentity, FileStamp};

pub(super) const PAGE_BYTES: usize = 524_288;
pub(super) const MAX_BYTES: u64 = 67_108_864;
pub(super) const CHUNK_LINES: usize = 64;
pub(super) const CHUNK_BYTES: usize = 262_144;
pub(super) const MAX_RECORD_BYTES: usize = 1_048_576;
pub(super) const HASH_CHUNK_BYTES: usize = 262_144;
const VERIFY_RETRIES: usize = 3;
const MAX_CHUNK_KEYS: usize = 512;
const MAX_KEY_BYTES: usize = 4_096;
const MAX_META_BYTES: usize = 16_777_216;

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

pub(super) fn item_id_order(item: &Value) -> Option<(String, usize)> {
    let id = item.get("id")?.as_str()?.to_owned();
    let order: usize = serde_json::from_value(item.get("order")?.clone()).ok()?;
    Some((id, order))
}

pub(super) fn fold_one_item(
    items: &mut Vec<Value>,
    item: &Value,
    id: &str,
    order: usize,
) -> Option<()> {
    let len = items.len();
    match items.get_mut(order) {
        Some(slot) if slot.get("id").and_then(Value::as_str) == Some(id) => *slot = item.clone(),
        None if order == len => items.push(item.clone()),
        Some(_) | None => return None,
    }
    Some(())
}

pub(super) fn fold_snapshot_items(items: &mut Vec<Value>, changes: Vec<Value>) -> Option<()> {
    for item in changes {
        let (id, order) = item_id_order(&item)?;
        fold_one_item(items, &item, &id, order)?;
    }
    Some(())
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
        let Some(chunk) = at.read_range(self.offset, want, MAX_BYTES) else {
            return self.restart_or_fail(at, file_id);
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
        self.hasher.update(&chunk.bytes);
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
    sp.hasher.update(seg);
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
    sp.hasher.update(&bytes);
    budget.charge_hash(bytes.len());
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(bytes.len());
    sp.next = end;
    *spill = Some(sp);
    ChunkStep::Spilled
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
    let Some(StampedBytes { stamp, bytes }) = at.read_range(sp.next, want, MAX_BYTES) else {
        return ChunkStep::Invalid;
    };
    budget.charge_read(bytes.len());
    metrics.read_bytes = metrics.read_bytes.saturating_add(bytes.len());
    if stamp.id() != file_id || stamp.size() < offset {
        return ChunkStep::Invalid;
    }
    if stamp != sp.stamp {
        return ChunkStep::StampChanged(stamp);
    }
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
    new_hasher.update(slice);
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
    let Some(stamped) = at.read_range(offset, want, MAX_BYTES) else {
        return ChunkStep::Invalid;
    };
    budget.charge_read(stamped.bytes.len());
    metrics.read_bytes = metrics.read_bytes.saturating_add(stamped.bytes.len());
    if stamped.stamp.id() != file_id || stamped.stamp.size() < offset {
        return ChunkStep::Invalid;
    }
    if stamped.stamp != expected_stamp {
        return ChunkStep::StampChanged(stamped.stamp);
    }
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
    hasher.update(&stamped.bytes);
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
    pub(super) owner: String,
}

type AliasDelta = Vec<(String, String)>;
type ItemDelta = Vec<(String, ItemMeta)>;
type JsonMap = Map<String, Value>;

fn json_u64(v: &Value) -> Option<u64> {
    serde_json::from_value(v.clone()).ok()
}

impl ItemMeta {
    const fn byte_len(&self) -> usize {
        self.hash
            .len()
            .saturating_add(self.owner.len())
            .saturating_add(16)
    }

    fn to_json(&self) -> Value {
        json!({ "order": self.order, "hash": self.hash, "owner": self.owner })
    }

    fn from_json(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        let order = json_u64(obj.get("order")?)?;
        let hash = obj.get("hash")?.as_str()?.to_owned();
        let owner = obj.get("owner")?.as_str()?.to_owned();
        if hash.len() > MAX_KEY_BYTES || owner.len() > MAX_KEY_BYTES {
            return None;
        }
        Some(Self { order, hash, owner })
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct HistoryIndex {
    pub(super) line: u64,
    pub(super) next_order: u64,
    pub(super) seen: BTreeSet<String>,
    pub(super) aliases: BTreeMap<String, String>,
    pub(super) items: BTreeMap<String, ItemMeta>,
    pub(super) meta_bytes: usize,
}

impl HistoryIndex {
    pub(super) fn clear_metadata(&mut self) {
        self.line = 0;
        self.next_order = 0;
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

    pub(super) fn lookup_items(
        &self,
        keys: &[String],
        metrics: &mut HistoryMetrics,
    ) -> Map<String, Value> {
        let mut out = Map::new();
        for k in keys {
            metrics.key_visits = metrics.key_visits.saturating_add(1);
            if let Some(m) = self.items.get(k) {
                out.insert(k.clone(), m.to_json());
            }
        }
        out
    }

    fn apply_validated(
        &mut self,
        (next_line, next_order): (u64, u64),
        seen_delta: Vec<String>,
        alias_delta: Vec<(String, String)>,
        item_delta: Vec<(String, ItemMeta)>,
    ) -> Option<()> {
        let mut added = 0_usize;
        for k in &seen_delta {
            if !self.seen.contains(k) {
                added = added.saturating_add(k.len());
            }
        }
        for (k, v) in &alias_delta {
            let prev = self
                .aliases
                .get(k)
                .map_or(0, |old| k.len().saturating_add(old.len()));
            let next = k.len().saturating_add(v.len());
            added = added.saturating_add(next.saturating_sub(prev));
        }
        for (k, m) in &item_delta {
            let prev = self
                .items
                .get(k)
                .map_or(0, |old| k.len().saturating_add(old.byte_len()));
            let next = k.len().saturating_add(m.byte_len());
            added = added.saturating_add(next.saturating_sub(prev));
        }
        if self.meta_bytes.saturating_add(added) > MAX_META_BYTES {
            return None;
        }
        self.line = next_line;
        self.next_order = next_order;
        for k in seen_delta {
            if self.seen.insert(k.clone()) {
                self.meta_bytes = self.meta_bytes.saturating_add(k.len());
            }
        }
        for (k, v) in alias_delta {
            let next = k.len().saturating_add(v.len());
            let prev = self
                .aliases
                .insert(k.clone(), v)
                .map_or(0, |old| k.len().saturating_add(old.len()));
            self.meta_bytes = self.meta_bytes.saturating_sub(prev).saturating_add(next);
        }
        for (k, m) in item_delta {
            let next = k.len().saturating_add(m.byte_len());
            let prev = self
                .items
                .insert(k.clone(), m)
                .map_or(0, |old| k.len().saturating_add(old.byte_len()));
            self.meta_bytes = self.meta_bytes.saturating_sub(prev).saturating_add(next);
        }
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

fn read_str_list(v: &Value) -> Option<Vec<String>> {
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

fn read_alias_delta(v: &Value) -> Option<AliasDelta> {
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

fn read_item_delta(v: &Value) -> Option<ItemDelta> {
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

fn call_reducer(
    world: &mut InstallationWorld,
    (profile, session, cwd): (&Value, &str, &str),
    transcript: &str,
    reducer: &Value,
    metrics: &mut HistoryMetrics,
) -> Option<(Value, usize)> {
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
    let state_in = req_bytes.saturating_sub(transcript.len());
    metrics.charge_exchange(req_bytes, resp_bytes, state_in.saturating_add(resp_bytes));
    let out = res.ok()?;
    Some((out, req_bytes.saturating_add(resp_bytes)))
}

struct KeysReply {
    lines: u64,
    has_visible: bool,
    replay_keys: Vec<String>,
    alias_keys: Vec<String>,
}

fn parse_keys_reply(out: &Value, expected_lines: u64) -> Option<KeysReply> {
    if out.get("phase")?.as_str()? != "keys" {
        return None;
    }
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

#[derive(Clone, Copy)]
struct ItemsQuery<'a> {
    line: u64,
    seen: &'a [String],
    aliases: &'a JsonMap,
}

fn fetch_touched_items(
    world: &mut InstallationWorld,
    (profile, session, cwd, transcript): (&Value, &str, &str, &str),
    query: ItemsQuery<'_>,
    index: &HistoryIndex,
    metrics: &mut HistoryMetrics,
) -> Option<JsonMap> {
    let req = json!({
        "phase": "items",
        "line": query.line,
        "seen": query.seen,
        "aliases": query.aliases
    });
    let (items_out, _) = call_reducer(world, (profile, session, cwd), transcript, &req, metrics)?;
    if items_out.get("phase")?.as_str()? != "items" {
        return None;
    }
    let item_keys = read_str_list(items_out.get("itemKeys")?)?;
    Some(index.lookup_items(&item_keys, metrics))
}

pub(super) fn reduce_chunk(
    world: &mut InstallationWorld,
    route_meta: (&Value, &str, &str),
    (chunk, expected_lines): (&[u8], u64),
    index: &mut HistoryIndex,
    metrics: &mut HistoryMetrics,
) -> Option<Vec<Value>> {
    let transcript = str::from_utf8(chunk).ok()?;
    metrics.proj_input_bytes = metrics.proj_input_bytes.saturating_add(chunk.len());
    let keys_req = json!({ "phase": "keys", "line": index.line });
    let (keys_out, _) = call_reducer(world, route_meta, transcript, &keys_req, metrics)?;
    let keys = parse_keys_reply(&keys_out, expected_lines)?;
    if !keys.has_visible && keys.alias_keys.is_empty() {
        index.line = index.line.saturating_add(keys.lines);
        return Some(Vec::new());
    }
    let seen = index.lookup_seen(&keys.replay_keys, metrics);
    let aliases = index.lookup_aliases(&keys.alias_keys, metrics);
    let items = if keys.has_visible {
        fetch_touched_items(
            world,
            (route_meta.0, route_meta.1, route_meta.2, transcript),
            ItemsQuery {
                line: index.line,
                seen: &seen,
                aliases: &aliases,
            },
            index,
            metrics,
        )?
    } else {
        Map::new()
    };
    let req = json!({
        "phase": "reduce",
        "line": index.line,
        "nextOrder": index.next_order,
        "seen": seen,
        "aliases": aliases,
        "items": items
    });
    let (red_out, _) = call_reducer(world, route_meta, transcript, &req, metrics)?;
    apply_reduce_reply(index, &red_out, expected_lines)
}

fn apply_reduce_reply(
    index: &mut HistoryIndex,
    out: &Value,
    expected_lines: u64,
) -> Option<Vec<Value>> {
    if out.get("phase")?.as_str()? != "reduce" {
        return None;
    }
    let next_line = json_u64(out.get("line")?)?;
    if next_line != index.line.saturating_add(expected_lines) {
        return None;
    }
    let next_order = json_u64(out.get("nextOrder")?)?;
    if next_order < index.next_order {
        return None;
    }
    let seen_delta = read_str_list(out.get("seenDelta")?)?;
    let alias_delta = read_alias_delta(out.get("aliasDelta")?)?;
    let item_delta = read_item_delta(out.get("itemDelta")?)?;
    let changes = out.get("changes")?.as_array()?.clone();
    index.apply_validated((next_line, next_order), seen_delta, alias_delta, item_delta)?;
    Some(changes)
}
