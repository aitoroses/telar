use super::attach_transcript::{RangeRead, Transcript};
use super::conversation_budget::TurnBudget;
use super::conversation_history_index::{
    CHUNK_BYTES, CHUNK_LINES, HistoryMetrics, MAX_BYTES, MAX_RECORD_BYTES, hash_update,
};
use super::conversation_source_view::{SOURCE_PAGE_BYTES, SourceCache};
use core::{mem, str};
use sha2::{Digest, Sha256};
use telar_powers::files::{FileIdentity, FileStamp};

pub(super) struct DeferredRangeSuffix {
    pub(super) stamp: FileStamp,
    pub(super) base_offset: u64,
    pub(super) end_offset: u64,
    pub(super) line_ends: Vec<usize>,
    pub(super) line_hashers: Vec<Sha256>,
    pub(super) has_more_before_limit: bool,
    pub(super) trailing_incomplete: Option<u64>,
}

impl DeferredRangeSuffix {
    pub(super) fn matches(&self, stamp: FileStamp, offset: u64) -> bool {
        self.stamp == stamp && self.base_offset == offset && !self.line_ends.is_empty()
    }

    #[cfg(test)]
    pub(super) const fn retained_bytes(&self) -> usize {
        self.line_ends
            .len()
            .saturating_mul(size_of::<usize>())
            .saturating_add(self.line_hashers.len().saturating_mul(112))
    }
}

pub(super) struct StreamChunkMeta {
    pub(super) stamp: FileStamp,
    pub(super) base_offset: u64,
    pub(super) cut: usize,
    pub(super) lines: u64,
    pub(super) new_end: u64,
    pub(super) new_hasher: Sha256,
    pub(super) line_ends: Vec<usize>,
    pub(super) line_hashers: Vec<Sha256>,
    pub(super) has_more_before_limit: bool,
    pub(super) trailing_incomplete: Option<u64>,
    pub(super) deferred: Option<Box<DeferredRangeSuffix>>,
}

impl StreamChunkMeta {
    pub(super) fn seal_prefix(&mut self, admitted_lines: u64) -> Option<()> {
        let keep = usize::try_from(admitted_lines).ok()?;
        if keep == 0 || keep > self.line_ends.len() {
            return None;
        }
        if keep == self.line_ends.len() {
            self.deferred = None;
            return Some(());
        }
        let commit_cut = *self.line_ends.get(keep.checked_sub(1)?)?;
        let commit_hasher = self.line_hashers.get(keep.checked_sub(1)?)?.clone();
        let commit_end = self
            .base_offset
            .saturating_add(u64::try_from(commit_cut).unwrap_or(u64::MAX));
        let mut suffix_ends = Vec::with_capacity(self.line_ends.len().saturating_sub(keep));
        for &end in self.line_ends.get(keep..)? {
            suffix_ends.push(end.checked_sub(commit_cut)?);
        }
        let suffix_hashers = self.line_hashers.get(keep..)?.to_vec();
        self.deferred = Some(Box::new(DeferredRangeSuffix {
            stamp: self.stamp,
            base_offset: commit_end,
            end_offset: self.new_end,
            line_ends: suffix_ends,
            line_hashers: suffix_hashers,
            has_more_before_limit: self.has_more_before_limit,
            trailing_incomplete: self.trailing_incomplete,
        }));
        self.cut = commit_cut;
        self.lines = admitted_lines;
        self.new_end = commit_end;
        self.new_hasher = commit_hasher;
        self.line_ends.truncate(keep);
        self.line_hashers.truncate(keep);
        self.has_more_before_limit = true;
        self.trailing_incomplete = None;
        Some(())
    }
}

pub(super) enum ReadSliceStep {
    Piece {
        bytes: Vec<u8>,
        is_final: bool,
        meta: Option<Box<StreamChunkMeta>>,
    },
    BudgetExhausted,
    StampChanged(FileStamp),
    Incomplete {
        end: u64,
        stamp: FileStamp,
    },
    Failed,
}

pub(super) struct StreamFileCursor {
    file_id: FileIdentity,
    stamp: FileStamp,
    base_offset: u64,
    cursor: u64,
    high_water: u64,
    precomputed: Option<Box<DeferredRangeSuffix>>,
    planned: Option<usize>,
    cur_hasher: Sha256,
    line_ends: Vec<usize>,
    line_hashers: Vec<Sha256>,
    chunk_cap: usize,
    done: bool,
}

impl StreamFileCursor {
    pub(super) fn new(
        file_id: FileIdentity,
        stamp: FileStamp,
        (base_offset, high_water): (u64, u64),
        base_hasher: &Sha256,
    ) -> Self {
        Self::new_with_cap(
            file_id,
            stamp,
            (base_offset, high_water),
            base_hasher,
            CHUNK_BYTES,
        )
    }

    pub(super) fn new_with_cap(
        file_id: FileIdentity,
        stamp: FileStamp,
        (base_offset, high_water): (u64, u64),
        base_hasher: &Sha256,
        chunk_cap: usize,
    ) -> Self {
        Self {
            file_id,
            stamp,
            base_offset,
            cursor: base_offset,
            high_water,
            precomputed: None,
            planned: None,
            cur_hasher: base_hasher.clone(),
            line_ends: Vec::new(),
            line_hashers: Vec::new(),
            chunk_cap: chunk_cap.clamp(1, CHUNK_BYTES),
            done: false,
        }
    }

    pub(super) fn from_deferred(file_id: FileIdentity, suffix: Box<DeferredRangeSuffix>) -> Self {
        let stamp = suffix.stamp;
        let base_offset = suffix.base_offset;
        let high_water = suffix.end_offset;
        Self {
            file_id,
            stamp,
            base_offset,
            cursor: base_offset,
            high_water,
            precomputed: Some(suffix),
            planned: None,
            cur_hasher: Sha256::new(),
            line_ends: Vec::new(),
            line_hashers: Vec::new(),
            chunk_cap: CHUNK_BYTES,
            done: false,
        }
    }

    pub(super) const fn base_offset(&self) -> u64 {
        self.base_offset
    }

    pub(super) const fn stamp(&self) -> FileStamp {
        self.stamp
    }

    pub(super) fn next_piece(
        &mut self,
        at: &Transcript,
        cache: &mut SourceCache,
        max_bytes: usize,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReadSliceStep {
        if self.done {
            return ReadSliceStep::Failed;
        }
        if self.precomputed.is_some() {
            return self.next_deferred_piece(at, cache, max_bytes, (budget, metrics));
        }
        self.next_fresh_piece(at, cache, max_bytes, (budget, metrics))
    }

    fn next_deferred_piece(
        &mut self,
        at: &Transcript,
        cache: &mut SourceCache,
        max_bytes: usize,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReadSliceStep {
        let rem = usize::try_from(self.high_water.saturating_sub(self.cursor)).unwrap_or(0);
        if rem == 0 {
            return ReadSliceStep::Failed;
        }
        let cap = max_bytes.min(SOURCE_PAGE_BYTES).min(rem);
        if cap < 4 && rem > cap {
            return ReadSliceStep::BudgetExhausted;
        }
        let raw = match read_window(
            at,
            cache,
            (self.file_id, self.stamp),
            (self.cursor, cap),
            (budget, metrics),
        ) {
            Ok(b) => b,
            Err(step) => return step,
        };
        let valid = match utf8_valid_prefix(&raw, self.high_water.saturating_sub(self.cursor)) {
            Some(n) if n > 0 => n,
            _ => return ReadSliceStep::Failed,
        };
        self.cursor = self
            .cursor
            .saturating_add(u64::try_from(valid).unwrap_or(u64::MAX));
        let is_final = self.cursor >= self.high_water;
        let meta = if is_final {
            self.done = true;
            self.finish_deferred_meta().map(Box::new)
        } else {
            None
        };
        let bytes = raw.get(..valid).unwrap_or(&[]).to_vec();
        ReadSliceStep::Piece {
            bytes,
            is_final,
            meta,
        }
    }

    fn finish_deferred_meta(&mut self) -> Option<StreamChunkMeta> {
        let s = self.precomputed.take()?;
        let cut = *s.line_ends.last()?;
        let new_hasher = s.line_hashers.last()?.clone();
        let lines = u64::try_from(s.line_ends.len()).ok()?;
        let new_end = s
            .base_offset
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        Some(StreamChunkMeta {
            stamp: s.stamp,
            base_offset: s.base_offset,
            cut,
            lines,
            new_end,
            new_hasher,
            line_ends: s.line_ends,
            line_hashers: s.line_hashers,
            has_more_before_limit: s.has_more_before_limit,
            trailing_incomplete: s.trailing_incomplete,
            deferred: None,
        })
    }

    const fn chunk_room(&self, already: usize) -> usize {
        if self.line_ends.is_empty() {
            MAX_RECORD_BYTES.saturating_add(1).saturating_sub(already)
        } else {
            self.chunk_cap.saturating_sub(already)
        }
    }
    fn next_fresh_piece(
        &mut self,
        at: &Transcript,
        cache: &mut SourceCache,
        max_bytes: usize,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReadSliceStep {
        let rem = usize::try_from(self.high_water.saturating_sub(self.cursor)).unwrap_or(0);
        if rem == 0 {
            return ReadSliceStep::Incomplete {
                end: self.high_water,
                stamp: self.stamp,
            };
        }
        let already = usize::try_from(self.cursor.saturating_sub(self.base_offset)).unwrap_or(0);
        let hard_cap = self.chunk_room(already);
        if hard_cap == 0 {
            return if self.line_ends.is_empty() {
                ReadSliceStep::Failed
            } else {
                self.finish_fresh_empty()
            };
        }
        let page_cap = self.chunk_cap.min(SOURCE_PAGE_BYTES);
        if already == 0
            && self.planned.is_none()
            && rem > page_cap
            && let Err(step) = self.plan_cut(at, cache, rem, (budget, metrics))
        {
            return step;
        }

        let until_cut = if let Some(n @ 1..) = self.planned {
            n.saturating_sub(already)
        } else {
            page_cap
        };
        let want = max_bytes
            .min(until_cut)
            .min(rem)
            .min(hard_cap)
            .min(budget.hash_rem());
        if want == 0 || (want < 4 && rem.min(until_cut) > want) {
            return ReadSliceStep::BudgetExhausted;
        }
        let raw = match read_window(
            at,
            cache,
            (self.file_id, self.stamp),
            (self.cursor, want),
            (budget, metrics),
        ) {
            Ok(b) => b,
            Err(step) => return step,
        };
        self.consume_fresh_slice(&raw, (budget, metrics))
    }

    fn plan_cut(
        &mut self,
        at: &Transcript,
        cache: &mut SourceCache,
        rem: usize,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> Result<(), ReadSliceStep> {
        self.planned = Some(0);
        let limit = rem.min(self.chunk_cap);
        let mut scanned = 0_usize;
        let mut lines = 0_usize;
        while scanned < limit && lines < CHUNK_LINES {
            let next = self
                .cursor
                .saturating_add(u64::try_from(scanned).unwrap_or(u64::MAX));
            let page = match read_page(
                at,
                cache,
                (self.file_id, self.stamp),
                (next, limit.saturating_sub(scanned)),
                (budget, metrics),
            ) {
                Ok(bytes) => bytes,
                Err(ReadSliceStep::BudgetExhausted) => break,
                Err(step) => return Err(step),
            };
            for (i, _) in page
                .iter()
                .enumerate()
                .filter(|(_, b)| **b == b'\n')
                .take(CHUNK_LINES.saturating_sub(lines))
            {
                lines = lines.saturating_add(1);
                self.planned = Some(scanned.saturating_add(i).saturating_add(1));
            }
            if scanned < SOURCE_PAGE_BYTES && lines > 0 {
                self.planned = Some(0);
                break;
            }
            scanned = scanned.saturating_add(page.len());
            if lines == 0 && scanned >= SOURCE_PAGE_BYTES.saturating_mul(2) {
                break;
            }
        }
        Ok(())
    }
    fn finish_fresh_empty(&mut self) -> ReadSliceStep {
        self.done = true;
        let Some(meta) = self.build_fresh_meta(None) else {
            return ReadSliceStep::Failed;
        };
        ReadSliceStep::Piece {
            bytes: Vec::new(),
            is_final: true,
            meta: Some(Box::new(meta)),
        }
    }

    fn consume_fresh_slice(
        &mut self,
        raw: &[u8],
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReadSliceStep {
        let already = usize::try_from(self.cursor.saturating_sub(self.base_offset)).unwrap_or(0);
        let at_eof = self
            .cursor
            .saturating_add(u64::try_from(raw.len()).unwrap_or(u64::MAX))
            >= self.high_water;
        let last_lf = scan_chunk_lfs(
            raw,
            already,
            &mut self.cur_hasher,
            &mut self.line_ends,
            &mut self.line_hashers,
        );
        if already.saturating_add(raw.len()) < self.planned.unwrap_or_default() {
            return self.continue_slice(raw, last_lf.unwrap_or(0), (budget, metrics));
        }
        if let Some(take) = last_lf {
            return self.finish_slice(
                raw,
                take,
                self.cursor
                    .saturating_add(u64::try_from(raw.len()).unwrap_or_default()),
                (budget, metrics),
            );
        }
        if !self.line_ends.is_empty() {
            return self.finish_fresh_empty();
        }
        if already.saturating_add(raw.len()) > MAX_RECORD_BYTES {
            return ReadSliceStep::Failed;
        }
        if at_eof {
            return ReadSliceStep::Incomplete {
                end: self.high_water,
                stamp: self.stamp,
            };
        }
        self.continue_slice(raw, 0, (budget, metrics))
    }
    fn continue_slice(
        &mut self,
        raw: &[u8],
        hashed: usize,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReadSliceStep {
        let Some(valid) = utf8_valid_prefix(raw, u64::MAX) else {
            return ReadSliceStep::Failed;
        };
        if valid == 0 {
            return ReadSliceStep::Failed;
        }
        let chunk = raw.get(..valid).unwrap_or(&[]);
        hash_update(
            &mut self.cur_hasher,
            chunk.get(hashed..).unwrap_or_default(),
        );
        charge_rust_hash(chunk.len(), budget, metrics);
        self.cursor = self
            .cursor
            .saturating_add(u64::try_from(valid).unwrap_or(u64::MAX));
        ReadSliceStep::Piece {
            bytes: chunk.to_vec(),
            is_final: false,
            meta: None,
        }
    }

    fn finish_slice(
        &mut self,
        raw: &[u8],
        take: usize,
        end: u64,
        (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
    ) -> ReadSliceStep {
        let chunk = raw.get(..take).unwrap_or(&[]);
        if str::from_utf8(chunk).is_err() {
            return ReadSliceStep::Failed;
        }
        charge_rust_hash(chunk.len(), budget, metrics);
        self.cursor = self
            .cursor
            .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
        let hit_eof_tail = end == self.high_water
            && raw
                .get(take..)
                .is_some_and(|tail| !tail.is_empty() && !tail.contains(&b'\n'));
        let trailing = hit_eof_tail.then_some(self.high_water);
        self.done = true;
        let Some(meta) = self.build_fresh_meta(trailing) else {
            return ReadSliceStep::Failed;
        };
        ReadSliceStep::Piece {
            bytes: chunk.to_vec(),
            is_final: true,
            meta: Some(Box::new(meta)),
        }
    }
    fn build_fresh_meta(&mut self, trailing_incomplete: Option<u64>) -> Option<StreamChunkMeta> {
        let cut = *self.line_ends.last()?;
        let new_hasher = self.line_hashers.last()?.clone();
        let lines = u64::try_from(self.line_ends.len()).ok()?;
        let new_end = self
            .base_offset
            .saturating_add(u64::try_from(cut).unwrap_or(u64::MAX));
        let has_more_before_limit = trailing_incomplete.is_none() && new_end < self.high_water;
        Some(StreamChunkMeta {
            stamp: self.stamp,
            base_offset: self.base_offset,
            cut,
            lines,
            new_end,
            new_hasher,
            line_ends: mem::take(&mut self.line_ends),
            line_hashers: mem::take(&mut self.line_hashers),
            has_more_before_limit,
            trailing_incomplete,
            deferred: None,
        })
    }
}

fn scan_chunk_lfs(
    raw: &[u8],
    already: usize,
    hasher: &mut Sha256,
    line_ends: &mut Vec<usize>,
    line_hashers: &mut Vec<Sha256>,
) -> Option<usize> {
    let mut prev = 0_usize;
    let mut last_take = None;
    for (idx, &b) in raw.iter().enumerate() {
        if b == b'\n' {
            let take = idx.saturating_add(1);
            let total_rel = already.saturating_add(take);
            if line_ends.is_empty() && total_rel > MAX_RECORD_BYTES.saturating_add(1) {
                return None;
            }
            if !line_ends.is_empty() && (line_ends.len() >= CHUNK_LINES || total_rel > CHUNK_BYTES)
            {
                break;
            }
            if let Some(seg) = raw.get(prev..take) {
                hash_update(hasher, seg);
            }
            line_ends.push(total_rel);
            line_hashers.push(hasher.clone());
            prev = take;
            last_take = Some(take);
            if line_ends.len() >= CHUNK_LINES || total_rel >= CHUNK_BYTES {
                break;
            }
        }
    }
    last_take
}

const fn charge_rust_hash(bytes: usize, budget: &mut TurnBudget, metrics: &mut HistoryMetrics) {
    budget.charge_hash(bytes);
    metrics.hash_bytes = metrics.hash_bytes.saturating_add(bytes);
}

fn utf8_valid_prefix(bytes: &[u8], remaining: u64) -> Option<usize> {
    match str::from_utf8(bytes) {
        Ok(_) => Some(bytes.len()),
        Err(e) => {
            if e.error_len().is_some() || u64::try_from(bytes.len()).ok() == Some(remaining) {
                None
            } else {
                Some(e.valid_up_to())
            }
        }
    }
}

fn read_window(
    at: &Transcript,
    cache: &mut SourceCache,
    source: (FileIdentity, FileStamp),
    (offset, want): (u64, usize),
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Result<Vec<u8>, ReadSliceStep> {
    let mut bytes = read_page(at, cache, source, (offset, want), (budget, metrics))?;
    while bytes.len() < want
        && (bytes.len() < 4
            || bytes
                .iter()
                .filter(|b| **b == b'\n')
                .take(CHUNK_LINES)
                .count()
                < CHUNK_LINES)
    {
        let next = offset.saturating_add(u64::try_from(bytes.len()).unwrap_or(u64::MAX));
        let more = match read_page(
            at,
            cache,
            source,
            (next, want.saturating_sub(bytes.len())),
            (budget, metrics),
        ) {
            Err(ReadSliceStep::BudgetExhausted) if bytes.len() >= 4 => break,
            result => result?,
        };
        bytes.extend_from_slice(&more);
    }
    Ok(bytes)
}

fn read_page(
    at: &Transcript,
    cache: &mut SourceCache,
    (file_id, stamp): (FileIdentity, FileStamp),
    (offset, want): (u64, usize),
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Result<Vec<u8>, ReadSliceStep> {
    if let Some(cached) = cache.slice_at(stamp, offset) {
        let take = cached.len().min(want);
        return Ok(cached.get(..take).unwrap_or(&[]).to_vec());
    }
    let page_size = u64::try_from(SOURCE_PAGE_BYTES).unwrap_or(1);
    let page_end = offset
        .checked_div(page_size)
        .unwrap_or(0)
        .saturating_add(1)
        .saturating_mul(page_size)
        .min(stamp.size());
    let rem_page = usize::try_from(page_end.saturating_sub(offset)).unwrap_or(0);
    let read_want = rem_page.min(budget.read_rem());
    if read_want == 0 {
        return Err(ReadSliceStep::BudgetExhausted);
    }
    let chunk = match at.read_range_outcome(offset, read_want, MAX_BYTES) {
        RangeRead::Stable(c) => c,
        RangeRead::Changed {
            post: next,
            read_bytes,
        } => {
            budget.charge_read(read_bytes);
            metrics.read_bytes = metrics.read_bytes.saturating_add(read_bytes);
            return Err(ReadSliceStep::StampChanged(next));
        }
        RangeRead::Error { reserved } => {
            budget.charge_read(reserved);
            metrics.read_bytes = metrics.read_bytes.saturating_add(reserved);
            return Err(ReadSliceStep::Failed);
        }
    };
    let got = chunk.bytes.len();
    budget.charge_read(got);
    metrics.read_bytes = metrics.read_bytes.saturating_add(got);
    if chunk.stamp != stamp || chunk.stamp.id() != file_id {
        return Err(ReadSliceStep::StampChanged(chunk.stamp));
    }
    if got == 0 {
        return Err(ReadSliceStep::Failed);
    }
    cache.insert_range(stamp, offset, &chunk.bytes);
    let take = got.min(want);
    Ok(chunk.bytes.get(..take).unwrap_or(&[]).to_vec())
}
