type KeyMemo = [Option<(u32, String)>; 2];
type ReadSamples = [(u64, Vec<u8>); 2];

use super::attach_transcript::{RangeRead, Transcript};
use super::conversation_budget::TurnBudget;
use super::conversation_history_index::{HistoryMetrics, MAX_BYTES};
use core::cmp::Ordering;
use std::collections::VecDeque;
use telar_powers::files::FileStamp;

pub(super) const SOURCE_PAGE_BYTES: usize = 32_768;
pub(super) const SOURCE_CACHE_PAGES: usize = 16;
pub(super) const EMPTY_SOURCE_POS: u32 = 0x03FF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SourceErr {
    Budget,
    StampChanged(FileStamp),
    Invalid,
}

#[derive(Debug)]
struct CachedPage {
    offset: u64,
    len: usize,
    data: Box<[u8]>,
}

#[derive(Debug)]
pub(super) struct SourceCache {
    stamp: Option<FileStamp>,
    max_pages: usize,
    pages: VecDeque<CachedPage>,
}

impl Default for SourceCache {
    fn default() -> Self {
        Self::new(SOURCE_CACHE_PAGES)
    }
}

impl SourceCache {
    pub(super) const fn new(max_pages: usize) -> Self {
        Self {
            stamp: None,
            max_pages,
            pages: VecDeque::new(),
        }
    }

    #[cfg(test)]
    pub(super) fn allocated_bytes(&self) -> usize {
        self.pages.len().saturating_mul(SOURCE_PAGE_BYTES)
    }

    pub(super) fn clear(&mut self) {
        self.stamp = None;
        self.pages.clear();
        self.pages.shrink_to_fit();
    }

    pub(super) fn reset_for_stamp(&mut self, stamp: FileStamp) {
        if self.stamp != Some(stamp) {
            self.pages.clear();
            self.stamp = Some(stamp);
        }
    }

    pub(super) fn insert_range(&mut self, stamp: FileStamp, offset: u64, bytes: &[u8]) {
        self.reset_for_stamp(stamp);
        let mut pos = 0_usize;
        while pos < bytes.len() {
            let cur = offset.saturating_add(u64::try_from(pos).unwrap_or(u64::MAX));
            let page_off = cur
                .checked_div(u64::try_from(SOURCE_PAGE_BYTES).unwrap_or(1))
                .unwrap_or(0)
                .saturating_mul(u64::try_from(SOURCE_PAGE_BYTES).unwrap_or(1));
            let in_page = usize::try_from(cur.saturating_sub(page_off)).unwrap_or(0);
            let take = bytes
                .len()
                .saturating_sub(pos)
                .min(SOURCE_PAGE_BYTES.saturating_sub(in_page));
            if take == 0 {
                break;
            }
            if let Some(chunk) = bytes.get(pos..pos.saturating_add(take)) {
                self.write_into_page(page_off, in_page, chunk);
            }
            pos = pos.saturating_add(take);
        }
    }

    fn write_into_page(&mut self, page_off: u64, in_page: usize, chunk: &[u8]) {
        if let Some(existing) = self.pages.iter_mut().find(|p| p.offset == page_off) {
            if in_page > existing.len {
                return;
            }
            let end = in_page.saturating_add(chunk.len());
            if let Some(dst) = existing.data.get_mut(in_page..end) {
                dst.copy_from_slice(chunk);
                existing.len = existing.len.max(end);
            }
            return;
        }
        if in_page != 0 {
            return;
        }
        let mut page = self.alloc_page();
        page.offset = page_off;
        page.len = chunk.len();
        if let Some(dst) = page.data.get_mut(..chunk.len()) {
            dst.copy_from_slice(chunk);
        }
        self.pages.push_back(page);
    }

    fn alloc_page(&mut self) -> CachedPage {
        let capacity = self.max_pages.saturating_mul(SOURCE_PAGE_BYTES);
        let fits = self
            .stamp
            .is_some_and(|s| s.size() <= u64::try_from(capacity).unwrap_or_default());
        let cap = if fits {
            self.max_pages.max(1)
        } else {
            self.max_pages.clamp(1, 4)
        };
        if self.pages.len() >= cap
            && let Some(mut recycled) = self.pages.pop_front()
        {
            recycled.offset = 0;
            recycled.len = 0;
            return recycled;
        }
        let data = vec![0_u8; SOURCE_PAGE_BYTES].into_boxed_slice();
        #[cfg(test)]
        super::conversation_allocation_test::identify_scratch_slice(data.as_ref());
        CachedPage {
            offset: 0,
            len: 0,
            data,
        }
    }

    pub(super) fn slice_at(&self, stamp: FileStamp, offset: u64) -> Option<&[u8]> {
        if self.stamp != Some(stamp) {
            return None;
        }
        let page_size = u64::try_from(SOURCE_PAGE_BYTES).unwrap_or(1);
        let page_off = offset
            .checked_div(page_size)
            .unwrap_or(0)
            .saturating_mul(page_size);
        let in_page = usize::try_from(offset.saturating_sub(page_off)).unwrap_or(0);
        let page = self.pages.iter().find(|p| p.offset == page_off)?;
        if in_page >= page.len {
            return None;
        }
        page.data.get(in_page..page.len)
    }
}

pub(super) enum SourceBacking<'a> {
    File {
        at: &'a Transcript,
        stamp: FileStamp,
        cache: &'a mut SourceCache,
    },
    #[cfg(test)]
    Slice(&'a [u8]),
}

pub(super) struct SourceView<'a> {
    keys: KeyMemo,
    samples: ReadSamples,
    pub(super) backing: SourceBacking<'a>,
    pub(super) budget: &'a mut TurnBudget,
    pub(super) metrics: &'a mut HistoryMetrics,
}

impl<'a> SourceView<'a> {
    pub(super) const fn file(
        at: &'a Transcript,
        stamp: FileStamp,
        cache: &'a mut SourceCache,
        budget: &'a mut TurnBudget,
        metrics: &'a mut HistoryMetrics,
    ) -> Self {
        Self {
            keys: [None, None],
            samples: [const { (0, Vec::new()) }; 2],
            backing: SourceBacking::File { at, stamp, cache },
            budget,
            metrics,
        }
    }

    #[cfg(test)]
    pub(super) const fn slice(
        bytes: &'a [u8],
        budget: &'a mut TurnBudget,
        metrics: &'a mut HistoryMetrics,
    ) -> Self {
        Self {
            keys: [None, None],
            samples: [const { (0, Vec::new()) }; 2],
            backing: SourceBacking::Slice(bytes),
            budget,
            metrics,
        }
    }

    pub(super) fn read_chunk(&mut self, offset: u64) -> Result<&[u8], SourceErr> {
        match &mut self.backing {
            #[cfg(test)]
            SourceBacking::Slice(bytes) => {
                let idx = usize::try_from(offset).map_err(|_error| SourceErr::Invalid)?;
                let rem = bytes.get(idx..).ok_or(SourceErr::Invalid)?;
                if rem.is_empty() {
                    Err(SourceErr::Invalid)
                } else {
                    Ok(rem)
                }
            }
            SourceBacking::File { at, stamp, cache } => {
                read_cached_page(at, *stamp, cache, offset, (self.budget, self.metrics))
            }
        }
    }

    fn dense_probes(&self, offset: u64) -> bool {
        self.samples
            .iter()
            .all(|(start, bytes)| !bytes.is_empty() && offset.abs_diff(*start) <= 1_024)
    }

    pub(super) fn read_byte(&mut self, offset: u64) -> Result<u8, SourceErr> {
        match &self.backing {
            #[cfg(test)]
            SourceBacking::Slice(_) => self
                .read_chunk(offset)?
                .first()
                .copied()
                .ok_or(SourceErr::Invalid),
            SourceBacking::File { at, stamp, cache } => {
                if let Some(b) = cache
                    .slice_at(*stamp, offset)
                    .and_then(|s| s.first())
                    .copied()
                {
                    return Ok(b);
                }
                if let Some(b) = self.samples.iter().find_map(|(start, bytes)| {
                    offset
                        .checked_sub(*start)
                        .and_then(|n| usize::try_from(n).ok())
                        .and_then(|i| bytes.get(i))
                }) {
                    return Ok(*b);
                }
                if self.budget.read_rem() >= SOURCE_PAGE_BYTES && self.dense_probes(offset) {
                    return self
                        .read_chunk(offset)?
                        .first()
                        .copied()
                        .ok_or(SourceErr::Invalid);
                }
                let rem = usize::try_from(stamp.size().saturating_sub(offset))
                    .unwrap_or(usize::MAX)
                    .min(256);
                if rem == 0 {
                    return Err(SourceErr::Invalid);
                }
                let bytes = read_stamped(at, *stamp, offset, rem, (self.budget, self.metrics))?;
                let b = bytes.first().copied().ok_or(SourceErr::Invalid)?;
                self.samples.rotate_right(1);
                *self.samples.first_mut().ok_or(SourceErr::Invalid)? = (offset, bytes);
                Ok(b)
            }
        }
    }
}

fn read_stamped(
    at: &Transcript,
    stamp: FileStamp,
    page_off: u64,
    rem_file: usize,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Result<Vec<u8>, SourceErr> {
    if budget.read_rem() < rem_file {
        return Err(SourceErr::Budget);
    }
    let chunk = match at.read_range_outcome(page_off, rem_file, MAX_BYTES) {
        RangeRead::Stable(c) => c,
        RangeRead::Changed { post, read_bytes } => {
            budget.charge_read(read_bytes);
            metrics.read_bytes = metrics.read_bytes.saturating_add(read_bytes);
            return Err(SourceErr::StampChanged(post));
        }
        RangeRead::Error { reserved } => {
            budget.charge_read(reserved);
            metrics.read_bytes = metrics.read_bytes.saturating_add(reserved);
            return Err(SourceErr::Invalid);
        }
    };
    let got = chunk.bytes.len();
    budget.charge_read(got);
    metrics.read_bytes = metrics.read_bytes.saturating_add(got);
    if chunk.stamp != stamp {
        return Err(SourceErr::StampChanged(chunk.stamp));
    }
    if got == 0 {
        return Err(SourceErr::Invalid);
    }
    Ok(chunk.bytes)
}

fn read_cached_page<'a>(
    at: &Transcript,
    stamp: FileStamp,
    cache: &'a mut SourceCache,
    offset: u64,
    (budget, metrics): (&mut TurnBudget, &mut HistoryMetrics),
) -> Result<&'a [u8], SourceErr> {
    if offset >= stamp.size() {
        return Err(SourceErr::Invalid);
    }
    if cache.slice_at(stamp, offset).is_some() {
        return cache.slice_at(stamp, offset).ok_or(SourceErr::Invalid);
    }
    let page_size = u64::try_from(SOURCE_PAGE_BYTES).unwrap_or(1);
    let page_off = offset
        .checked_div(page_size)
        .unwrap_or(0)
        .saturating_mul(page_size);
    let rem_file = usize::try_from(stamp.size().saturating_sub(page_off))
        .unwrap_or(SOURCE_PAGE_BYTES)
        .min(SOURCE_PAGE_BYTES);
    if rem_file == 0 {
        return Err(SourceErr::Invalid);
    }
    let bytes = read_stamped(at, stamp, page_off, rem_file, (budget, metrics))?;
    cache.insert_range(stamp, page_off, &bytes);
    cache.slice_at(stamp, offset).ok_or(SourceErr::Invalid)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct JsonTokenCursor {
    pos: u64,
    done: bool,
    buf: [u8; 4],
    buf_pos: usize,
    buf_len: usize,
}

impl JsonTokenCursor {
    pub(super) fn open(view: &mut SourceView<'_>, token_pos: u32) -> Result<Self, SourceErr> {
        if token_pos == EMPTY_SOURCE_POS {
            return Ok(Self {
                pos: 0,
                done: true,
                buf: [0; 4],
                buf_pos: 0,
                buf_len: 0,
            });
        }
        let pos = u64::from(token_pos);
        if view.read_byte(pos)? != b'"' {
            return Err(SourceErr::Invalid);
        }
        Ok(Self {
            pos: pos.saturating_add(1),
            done: false,
            buf: [0; 4],
            buf_pos: 0,
            buf_len: 0,
        })
    }

    pub(super) fn read_plain_ascii<'a>(
        &mut self,
        view: &'a mut SourceView<'_>,
        max_len: usize,
    ) -> Result<&'a [u8], SourceErr> {
        if self.done || self.buf_pos < self.buf_len || max_len == 0 {
            return Ok(&[]);
        }
        let chunk = view.read_chunk(self.pos)?;
        let cap = chunk.len().min(max_len);
        let mut take = 0_usize;
        for &b in chunk.get(..cap).unwrap_or(&[]) {
            if b < 0x20 || b == b'"' || b == b'\\' {
                break;
            }
            take = take.saturating_add(1);
        }
        self.pos = self
            .pos
            .saturating_add(u64::try_from(take).unwrap_or(u64::MAX));
        Ok(chunk.get(..take).unwrap_or(&[]))
    }

    pub(super) fn next_byte(&mut self, view: &mut SourceView<'_>) -> Result<Option<u8>, SourceErr> {
        if self.buf_pos < self.buf_len {
            let b = self
                .buf
                .get(self.buf_pos)
                .copied()
                .ok_or(SourceErr::Invalid)?;
            self.buf_pos = self.buf_pos.saturating_add(1);
            return Ok(Some(b));
        }
        if self.done {
            return Ok(None);
        }
        let mut next = *self;
        let b = view.read_byte(next.pos)?;
        next.pos = next.pos.saturating_add(1);
        let res = match b {
            b'"' => {
                next.done = true;
                Ok(None)
            }
            b'\\' => next.decode_escape(view),
            0x00..=0x1F => Err(SourceErr::Invalid),
            other => Ok(Some(other)),
        }?;
        *self = next;
        Ok(res)
    }

    fn decode_escape(&mut self, view: &mut SourceView<'_>) -> Result<Option<u8>, SourceErr> {
        let esc = view.read_byte(self.pos)?;
        self.pos = self.pos.saturating_add(1);
        let simple = match esc {
            b'"' => Some(b'"'),
            b'\\' => Some(b'\\'),
            b'/' => Some(b'/'),
            b'b' => Some(0x08),
            b'f' => Some(0x0C),
            b'n' => Some(b'\n'),
            b'r' => Some(b'\r'),
            b't' => Some(b'\t'),
            b'u' => None,
            _ => return Err(SourceErr::Invalid),
        };
        if let Some(ch) = simple {
            return Ok(Some(ch));
        }
        self.decode_unicode_escape(view)
    }

    fn decode_unicode_escape(
        &mut self,
        view: &mut SourceView<'_>,
    ) -> Result<Option<u8>, SourceErr> {
        let first = read_hex4(view, &mut self.pos)?;
        let ch = if (0xD800..=0xDBFF).contains(&first) {
            if view.read_byte(self.pos)? != b'\\' {
                return Err(SourceErr::Invalid);
            }
            self.pos = self.pos.saturating_add(1);
            if view.read_byte(self.pos)? != b'u' {
                return Err(SourceErr::Invalid);
            }
            self.pos = self.pos.saturating_add(1);
            let second = read_hex4(view, &mut self.pos)?;
            if !(0xDC00..=0xDFFF).contains(&second) {
                return Err(SourceErr::Invalid);
            }
            let hi = u32::from(first.saturating_sub(0xD800));
            let lo = u32::from(second.saturating_sub(0xDC00));
            let cp = 0x1_0000_u32.saturating_add(hi << 10).saturating_add(lo);
            char::from_u32(cp).ok_or(SourceErr::Invalid)?
        } else if (0xDC00..=0xDFFF).contains(&first) {
            return Err(SourceErr::Invalid);
        } else {
            char::from_u32(u32::from(first)).ok_or(SourceErr::Invalid)?
        };
        let encoded = ch.encode_utf8(&mut self.buf);
        self.buf_len = encoded.len();
        self.buf_pos = 1;
        Ok(self.buf.first().copied())
    }
}

fn hex_nibble(b: u8) -> Option<u16> {
    match b {
        b'0'..=b'9' => Some(u16::from(b.saturating_sub(b'0'))),
        b'a'..=b'f' => Some(u16::from(b.saturating_sub(b'a')).saturating_add(10)),
        b'A'..=b'F' => Some(u16::from(b.saturating_sub(b'A')).saturating_add(10)),
        _ => None,
    }
}

fn read_hex4(view: &mut SourceView<'_>, pos: &mut u64) -> Result<u16, SourceErr> {
    let mut val = 0_u16;
    for _ in 0..4 {
        let b = view.read_byte(*pos)?;
        *pos = pos.saturating_add(1);
        let nib = hex_nibble(b).ok_or(SourceErr::Invalid)?;
        val = (val << 4) | nib;
    }
    Ok(val)
}

pub(super) fn compare_token_to_str(
    view: &mut SourceView<'_>,
    token_pos: u32,
    target: &str,
) -> Result<Ordering, SourceErr> {
    for (pos, key) in view.keys.iter().flatten() {
        if *pos == token_pos {
            return Ok(key.as_str().cmp(target));
        }
    }
    let mut cur = JsonTokenCursor::open(view, token_pos)?;
    let mut idx = 0_usize;
    let bytes = target.as_bytes();
    loop {
        let rem = bytes.len().saturating_sub(idx);
        if bytes.len() > 256
            && rem > 0
            && let plain @ [_, ..] = cur.read_plain_ascii(view, rem)?
        {
            let Some(slice) = bytes.get(idx..idx.saturating_add(plain.len())) else {
                return Ok(Ordering::Greater);
            };
            if plain != slice {
                return Ok(plain.cmp(slice));
            }
            idx = idx.saturating_add(plain.len());
            continue;
        }
        let next = cur.next_byte(view)?;
        match (next, bytes.get(idx).copied()) {
            (Some(a), Some(b)) if a == b => idx = idx.saturating_add(1),
            (Some(a), Some(b)) => return Ok(a.cmp(&b)),
            (Some(_), None) => return Ok(Ordering::Greater),
            (None, Some(_)) => return Ok(Ordering::Less),
            (None, None) => {
                if target.len() >= 128
                    && target.len() <= super::conversation_history_index::MAX_KEY_BYTES
                {
                    view.keys.rotate_right(1);
                    *view.keys.first_mut().ok_or(SourceErr::Invalid)? =
                        Some((token_pos, target.to_owned()));
                }
                return Ok(Ordering::Equal);
            }
        }
    }
}

pub(super) fn compare_tokens(
    view: &mut SourceView<'_>,
    pos_a: u32,
    pos_b: u32,
) -> Result<Ordering, SourceErr> {
    if pos_a == pos_b {
        return Ok(Ordering::Equal);
    }
    let mut a = JsonTokenCursor::open(view, pos_a)?;
    let mut b = JsonTokenCursor::open(view, pos_b)?;
    loop {
        match (a.next_byte(view)?, b.next_byte(view)?) {
            (Some(x), Some(y)) if x == y => {}
            (Some(x), Some(y)) => return Ok(x.cmp(&y)),
            (Some(_), None) => return Ok(Ordering::Greater),
            (None, Some(_)) => return Ok(Ordering::Less),
            (None, None) => return Ok(Ordering::Equal),
        }
    }
}

pub(super) fn decode_token_bounded(
    view: &mut SourceView<'_>,
    token_pos: u32,
    max_bytes: usize,
) -> Result<String, SourceErr> {
    for (pos, key) in view.keys.iter().flatten() {
        if *pos == token_pos && key.len() <= max_bytes {
            return Ok(key.clone());
        }
    }
    let mut cur = JsonTokenCursor::open(view, token_pos)?;
    let mut out = Vec::new();
    loop {
        let room = max_bytes.saturating_sub(out.len());
        if out.len() >= 128 && room > 0 {
            let plain = cur.read_plain_ascii(view, room)?;
            if !plain.is_empty() {
                out.extend_from_slice(plain);
                continue;
            }
        }
        let Some(b) = cur.next_byte(view)? else {
            break;
        };
        if out.len() >= max_bytes {
            return Err(SourceErr::Invalid);
        }
        out.push(b);
    }
    String::from_utf8(out).map_err(|_error| SourceErr::Invalid)
}
