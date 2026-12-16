use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_history_compact::{
    AnchorPrefix, CompactHistoryItem, CompactItemId, CompactRole,
};
use super::conversation_history_index::HistoryMetrics;
use core::mem;
use core::str;
use std::collections::VecDeque;
use std::sync::Arc;

const ESC_VALIDATE_CAP: usize = 16_384;
const ESC_WRITE_CAP: usize = 8_192;
const INLINE_TEXT_THRESHOLD: usize = 512;
const INLINE_ANCHOR_THRESHOLD: usize = 64;

#[derive(Debug, Default, Clone)]
pub(super) struct ChunkBuf {
    chunks: VecDeque<Vec<u8>>,
    base: usize,
    total_len: usize,
}

impl ChunkBuf {
    pub(super) fn from_vec(bytes: Vec<u8>) -> Self {
        let total_len = bytes.len();
        let mut chunks = VecDeque::new();
        if !bytes.is_empty() {
            chunks.push_back(bytes);
        }
        Self {
            chunks,
            base: 0,
            total_len,
        }
    }

    pub(super) fn from_chunks(chunks: Vec<Vec<u8>>, total_len: usize) -> Self {
        let mut out = VecDeque::with_capacity(chunks.len());
        for c in chunks {
            if !c.is_empty() {
                out.push_back(c);
            }
        }
        Self {
            chunks: out,
            base: 0,
            total_len,
        }
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.chunks.iter().map(Vec::len).sum()
    }

    pub(super) fn clear(&mut self) {
        self.chunks.clear();
        self.chunks.shrink_to_fit();
        self.base = self.total_len;
    }

    pub(super) fn release_prefix(&mut self, pos: usize) {
        while let Some(front) = self.chunks.front() {
            let end = self.base.saturating_add(front.len());
            if end <= pos {
                self.base = end;
                drop(self.chunks.pop_front());
            } else {
                break;
            }
        }
    }

    pub(super) fn split_suffix(&self, commit_cut: usize, cut: usize) -> Option<Vec<u8>> {
        if self.base > commit_cut || commit_cut > cut || cut > self.total_len {
            return None;
        }
        let mut out = Vec::with_capacity(cut.saturating_sub(commit_cut));
        let mut cursor = self.base;
        for chunk in &self.chunks {
            let end = cursor.saturating_add(chunk.len());
            if end > commit_cut && cursor < cut {
                let lo = commit_cut.saturating_sub(cursor);
                let hi = cut.min(end).saturating_sub(cursor);
                out.extend_from_slice(chunk.get(lo..hi)?);
            }
            cursor = end;
            if cursor >= cut {
                break;
            }
        }
        Some(out)
    }

    pub(super) fn validate_utf8_prefix(&self, cut: usize) -> bool {
        if self.base > 0 || cut > self.total_len {
            return false;
        }
        let mut carry = [0_u8; 4];
        let mut carry_len = 0_usize;
        let mut seen = 0_usize;
        for chunk in &self.chunks {
            if seen >= cut {
                break;
            }
            let take = chunk.len().min(cut.saturating_sub(seen));
            let Some(mut slice) = chunk.get(..take) else {
                return false;
            };
            seen = seen.saturating_add(take);
            if !consume_utf8_carry(&mut carry, &mut carry_len, &mut slice) {
                return false;
            }
            if !validate_utf8_tail(slice, &mut carry, &mut carry_len) {
                return false;
            }
        }
        carry_len == 0 && seen == cut
    }

    pub(super) fn extract_utf8_span(
        &self,
        pos: usize,
        cut: usize,
        max_bytes: usize,
    ) -> Option<String> {
        if pos < self.base || pos > cut || cut > self.total_len {
            return None;
        }
        let want = cut.saturating_sub(pos).min(max_bytes);
        if want == 0 {
            return Some(String::new());
        }
        let mut raw = Vec::with_capacity(want);
        let mut cursor = self.base;
        let end_limit = pos.saturating_add(want);
        for chunk in &self.chunks {
            let end = cursor.saturating_add(chunk.len());
            if end > pos && cursor < end_limit {
                let lo = pos.saturating_sub(cursor);
                let hi = end_limit.min(end).saturating_sub(cursor);
                raw.extend_from_slice(chunk.get(lo..hi)?);
            }
            cursor = end;
            if cursor >= end_limit {
                break;
            }
        }
        let valid_end = match str::from_utf8(&raw) {
            Ok(_) => raw.len(),
            Err(err) if err.error_len().is_none() => err.valid_up_to(),
            Err(_) => return None,
        };
        raw.truncate(valid_end);
        String::from_utf8(raw).ok()
    }
}

fn consume_utf8_carry(carry: &mut [u8; 4], carry_len: &mut usize, slice: &mut &[u8]) -> bool {
    if *carry_len == 0 {
        return true;
    }
    while *carry_len < 4 && !slice.is_empty() {
        let Some((&b, rest)) = slice.split_first() else {
            break;
        };
        if let Some(slot) = carry.get_mut(*carry_len) {
            *slot = b;
        }
        *carry_len = carry_len.saturating_add(1);
        *slice = rest;
        match str::from_utf8(carry.get(..*carry_len).unwrap_or_default()) {
            Ok(_) => {
                *carry_len = 0;
                return true;
            }
            Err(err) if err.error_len().is_none() => {}
            Err(_) => return false,
        }
    }
    *carry_len == 0 || slice.is_empty()
}

fn validate_utf8_tail(slice: &[u8], carry: &mut [u8; 4], carry_len: &mut usize) -> bool {
    match str::from_utf8(slice) {
        Ok(_) => true,
        Err(err) if err.error_len().is_none() => {
            let Some(tail) = slice.get(err.valid_up_to()..) else {
                return false;
            };
            if tail.len() >= 4 {
                return false;
            }
            if let Some(dst) = carry.get_mut(..tail.len()) {
                dst.copy_from_slice(tail);
            }
            *carry_len = tail.len();
            true
        }
        Err(_) => false,
    }
}

pub(super) const fn json_byte_escaped_len(b: u8) -> usize {
    match b {
        b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
        0x00..=0x1f => 6,
        _ => 1,
    }
}

pub(super) fn push_json_escaped_byte(out: &mut Vec<u8>, b: u8) {
    match b {
        b'"' => out.extend_from_slice(b"\\\""),
        b'\\' => out.extend_from_slice(b"\\\\"),
        b'\x08' => out.extend_from_slice(b"\\b"),
        b'\x0c' => out.extend_from_slice(b"\\f"),
        b'\n' => out.extend_from_slice(b"\\n"),
        b'\r' => out.extend_from_slice(b"\\r"),
        b'\t' => out.extend_from_slice(b"\\t"),
        0x00..=0x1f => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let hi = HEX.get(usize::from(b >> 4) & 0x0f).copied().unwrap_or(b'0');
            let lo = HEX.get(usize::from(b) & 0x0f).copied().unwrap_or(b'0');
            out.extend_from_slice(&[b'\\', b'u', b'0', b'0', hi, lo]);
        }
        _ => out.push(b),
    }
}

fn plain_json_prefix_len(s: &str, max_bytes: usize) -> usize {
    let cap = s.len().min(max_bytes);
    let prefix = s.as_bytes().get(..cap).unwrap_or_default();
    let mut end = prefix
        .iter()
        .position(|&b| b < 0x20 || b == b'"' || b == b'\\')
        .unwrap_or(prefix.len());
    while end > 0 && !s.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    end
}

fn push_escaped_bounded(out: &mut Vec<u8>, text: &str, pos: &mut usize, cap: usize) {
    let mut left = cap;
    while left > 0 {
        let rem = text.get(*pos..).unwrap_or_default();
        if rem.is_empty() {
            break;
        }
        let plain = plain_json_prefix_len(rem, left);
        if plain > 0 {
            let end = pos.saturating_add(plain);
            if let Some(slice) = text.as_bytes().get(*pos..end) {
                out.extend_from_slice(slice);
            }
            *pos = end;
            left = left.saturating_sub(plain);
            continue;
        }
        let Some(&b) = rem.as_bytes().first() else {
            break;
        };
        if b >= 0x80 {
            break;
        }
        let need = json_byte_escaped_len(b);
        if need > left {
            break;
        }
        push_json_escaped_byte(out, b);
        *pos = pos.saturating_add(1);
        left = left.saturating_sub(need);
    }
}

pub(super) fn push_json_escaped_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    let mut start = 0_usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if json_byte_escaped_len(b) > 1 {
            if start < idx
                && let Some(plain) = bytes.get(start..idx)
            {
                out.extend_from_slice(plain);
            }
            push_json_escaped_byte(out, b);
            start = idx.saturating_add(1);
        }
    }
    if start < bytes.len()
        && let Some(plain) = bytes.get(start..)
    {
        out.extend_from_slice(plain);
    }
}

pub(super) fn json_escaped_body_len(s: &str) -> usize {
    s.as_bytes().iter().fold(0_usize, |acc, &b| {
        acc.saturating_add(json_byte_escaped_len(b))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FrameChunk {
    Raw(Vec<u8>),
    JsonStr { text: String, escaped_len: usize },
    JsonArc { text: Arc<str>, escaped_len: usize },
}

impl FrameChunk {
    #[cfg(test)]
    const fn wire_len(&self) -> usize {
        match self {
            Self::Raw(b) => b.len(),
            Self::JsonStr { escaped_len, .. } | Self::JsonArc { escaped_len, .. } => *escaped_len,
        }
    }

    #[cfg(test)]
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Raw(b) => b.len(),
            Self::JsonStr { text, .. } => text.len(),
            Self::JsonArc { text, .. } => text.len(),
        }
    }

    #[cfg(test)]
    fn payload_ptr(&self) -> (usize, usize) {
        match self {
            Self::Raw(b) => (b.as_ptr().addr(), b.len()),
            Self::JsonStr { text, .. } => (text.as_ptr().addr(), text.len()),
            Self::JsonArc { text, .. } => (text.as_ptr().addr(), text.len()),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WireFrame {
    chunks: VecDeque<FrameChunk>,
    total_len: usize,
}

impl WireFrame {
    pub(super) fn from_string(line: String) -> Self {
        Self::from_raw(line.into_bytes())
    }

    pub(super) fn from_raw(bytes: Vec<u8>) -> Self {
        let total_len = bytes.len();
        let mut chunks = VecDeque::new();
        if !bytes.is_empty() {
            chunks.push_back(FrameChunk::Raw(bytes));
        }
        Self { chunks, total_len }
    }

    pub(super) const fn len(&self) -> usize {
        self.total_len
    }

    pub(super) fn push_raw(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.total_len = self.total_len.saturating_add(bytes.len());
        self.chunks.push_back(FrameChunk::Raw(bytes));
    }

    pub(super) fn push_json_str(&mut self, text: String, escaped_len: usize) {
        if text.is_empty() {
            return;
        }
        self.total_len = self.total_len.saturating_add(escaped_len);
        self.chunks
            .push_back(FrameChunk::JsonStr { text, escaped_len });
    }

    pub(super) fn push_json_arc(&mut self, text: Arc<str>, escaped_len: usize) {
        if text.is_empty() {
            return;
        }
        self.total_len = self.total_len.saturating_add(escaped_len);
        self.chunks
            .push_back(FrameChunk::JsonArc { text, escaped_len });
    }

    pub(super) fn prepend_raw(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        self.total_len = self.total_len.saturating_add(bytes.len());
        self.chunks.push_front(FrameChunk::Raw(bytes));
    }

    pub(super) fn append_frame(&mut self, mut other: Self) {
        self.total_len = self.total_len.saturating_add(other.total_len);
        self.chunks.append(&mut other.chunks);
        other.total_len = 0;
    }

    pub(super) fn push_lf(&mut self) {
        self.total_len = self.total_len.saturating_add(1);
        if let Some(FrameChunk::Raw(last)) = self.chunks.back_mut()
            && last.capacity() > last.len()
        {
            last.push(b'\n');
            return;
        }
        self.chunks.push_back(FrameChunk::Raw(vec![b'\n']));
    }

    pub(super) fn into_single_string(mut self) -> String {
        if self.chunks.len() == 1
            && let Some(FrameChunk::Raw(bytes)) = self.chunks.pop_front()
        {
            return String::from_utf8(bytes).unwrap_or_default();
        }
        let mut out = Vec::with_capacity(self.total_len);
        for chunk in self.chunks {
            match chunk {
                FrameChunk::Raw(b) => out.extend_from_slice(&b),
                FrameChunk::JsonStr { text, .. } => push_json_escaped_str(&mut out, &text),
                FrameChunk::JsonArc { text, .. } => push_json_escaped_str(&mut out, &text),
            }
        }
        String::from_utf8(out).unwrap_or_default()
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.chunks.iter().map(FrameChunk::retained_bytes).sum()
    }

    #[cfg(test)]
    pub(super) fn primary_payload_ptr(&self) -> usize {
        self.chunks
            .iter()
            .max_by_key(|c| c.wire_len())
            .map_or(0, |c| c.payload_ptr().0)
    }

    #[cfg(test)]
    pub(super) fn contains_ptr(&self, addr: usize) -> bool {
        self.chunks.iter().any(|c| c.payload_ptr().0 == addr)
    }

    #[cfg(test)]
    pub(super) fn ends_with_lf(&self) -> bool {
        match self.chunks.back() {
            Some(FrameChunk::Raw(b)) => b.last() == Some(&b'\n'),
            _ => false,
        }
    }

    #[cfg(test)]
    pub(super) fn to_string_for_test(&self) -> String {
        let mut out = Vec::with_capacity(self.total_len);
        for chunk in &self.chunks {
            match chunk {
                FrameChunk::Raw(b) => out.extend_from_slice(b),
                FrameChunk::JsonStr { text, .. } => push_json_escaped_str(&mut out, text),
                FrameChunk::JsonArc { text, .. } => push_json_escaped_str(&mut out, text),
            }
        }
        String::from_utf8(out).unwrap_or_default()
    }
}

#[derive(Debug, Default)]
pub(super) struct ValidateCursor {
    seg_idx: usize,
    byte_pos: usize,
    emitted: usize,
    esc_buf: Vec<u8>,
}

impl ValidateCursor {
    pub(super) const fn new() -> Self {
        Self {
            seg_idx: 0,
            byte_pos: 0,
            emitted: 0,
            esc_buf: Vec::new(),
        }
    }

    #[cfg(test)]
    pub(super) const fn emitted_len(&self) -> usize {
        self.emitted
    }

    pub(super) fn next_chunk<'a>(
        &'a mut self,
        frame: &'a WireFrame,
        max_bytes: usize,
    ) -> Option<(&'a str, bool)> {
        if max_bytes == 0 {
            return None;
        }
        self.skip_empty_chunks(frame);
        let Some(chunk) = frame.chunks.get(self.seg_idx) else {
            return Some(("", true));
        };
        let fast_min = max_bytes.min(ESC_VALIDATE_CAP);
        match chunk {
            FrameChunk::Raw(bytes) if bytes.len().saturating_sub(self.byte_pos) >= fast_min => {
                return self.next_raw_chunk(frame, bytes, max_bytes);
            }
            FrameChunk::JsonStr { text, .. } => {
                if let Some(plain) = text
                    .get(self.byte_pos..)
                    .map(|rem| plain_json_prefix_len(rem, max_bytes))
                    .filter(|&p| p >= fast_min)
                {
                    return self.next_plain_text_chunk(frame, text, plain);
                }
            }
            FrameChunk::JsonArc { text, .. } => {
                if let Some(plain) = text
                    .get(self.byte_pos..)
                    .map(|rem| plain_json_prefix_len(rem, max_bytes))
                    .filter(|&p| p >= fast_min)
                {
                    return self.next_plain_text_chunk(frame, text, plain);
                }
            }
            FrameChunk::Raw(_) => {}
        }
        self.fill_validate_batch(frame, fast_min)
    }

    fn next_plain_text_chunk<'a>(
        &mut self,
        frame: &WireFrame,
        text: &'a str,
        plain: usize,
    ) -> Option<(&'a str, bool)> {
        let end = self.byte_pos.saturating_add(plain);
        let slice = text.get(self.byte_pos..end)?;
        self.byte_pos = end;
        self.emitted = self.emitted.saturating_add(plain);
        if self.byte_pos >= text.len() {
            self.seg_idx = self.seg_idx.saturating_add(1);
            self.byte_pos = 0;
        }
        Some((slice, self.emitted >= frame.len()))
    }

    fn fill_validate_batch<'a>(
        &'a mut self,
        frame: &'a WireFrame,
        cap: usize,
    ) -> Option<(&'a str, bool)> {
        self.esc_buf.clear();
        if self.esc_buf.capacity() < cap {
            self.esc_buf
                .reserve(cap.saturating_sub(self.esc_buf.capacity()));
        }
        while self.esc_buf.len() < cap {
            self.skip_empty_chunks(frame);
            let Some(chunk) = frame.chunks.get(self.seg_idx) else {
                break;
            };
            let room = cap.saturating_sub(self.esc_buf.len());
            let before = self.esc_buf.len();
            match chunk {
                FrameChunk::Raw(bytes) => self.copy_raw_into_buf(bytes, room)?,
                FrameChunk::JsonStr { text, .. } => self.copy_escaped_into_buf(text, room),
                FrameChunk::JsonArc { text, .. } => self.copy_escaped_into_buf(text, room),
            }
            if self.esc_buf.len() == before {
                break;
            }
        }
        if self.esc_buf.is_empty() && self.emitted < frame.len() {
            return None;
        }
        self.emitted = self.emitted.saturating_add(self.esc_buf.len());
        let s = str::from_utf8(&self.esc_buf).ok()?;
        Some((s, self.emitted >= frame.len()))
    }

    fn copy_raw_into_buf(&mut self, bytes: &[u8], room: usize) -> Option<()> {
        let rem = bytes.get(self.byte_pos..)?;
        let slice = rem.get(..rem.len().min(room))?;
        let valid_len = match str::from_utf8(slice) {
            Ok(_) => slice.len(),
            Err(err) if err.error_len().is_none() => err.valid_up_to(),
            Err(_) => return None,
        };
        self.esc_buf.extend_from_slice(slice.get(..valid_len)?);
        self.byte_pos = self.byte_pos.saturating_add(valid_len);
        if self.byte_pos >= bytes.len() {
            self.seg_idx = self.seg_idx.saturating_add(1);
            self.byte_pos = 0;
        }
        Some(())
    }

    fn copy_escaped_into_buf(&mut self, text: &str, room: usize) {
        push_escaped_bounded(&mut self.esc_buf, text, &mut self.byte_pos, room);
        if self.byte_pos >= text.len() {
            self.seg_idx = self.seg_idx.saturating_add(1);
            self.byte_pos = 0;
        }
    }

    fn skip_empty_chunks(&mut self, frame: &WireFrame) {
        while let Some(chunk) = frame.chunks.get(self.seg_idx) {
            let chunk_len = match chunk {
                FrameChunk::Raw(b) => b.len(),
                FrameChunk::JsonStr { text, .. } => text.len(),
                FrameChunk::JsonArc { text, .. } => text.len(),
            };
            if self.byte_pos >= chunk_len {
                self.seg_idx = self.seg_idx.saturating_add(1);
                self.byte_pos = 0;
            } else {
                break;
            }
        }
    }

    fn next_raw_chunk<'a>(
        &mut self,
        frame: &WireFrame,
        bytes: &'a [u8],
        max_bytes: usize,
    ) -> Option<(&'a str, bool)> {
        let rem = bytes.get(self.byte_pos..)?;
        let cap = rem.len().min(max_bytes);
        let slice = rem.get(..cap)?;
        let valid = match str::from_utf8(slice) {
            Ok(s) => s,
            Err(err) if err.error_len().is_none() => {
                str::from_utf8(slice.get(..err.valid_up_to())?).ok()?
            }
            Err(_) => return None,
        };
        if valid.is_empty() && !rem.is_empty() {
            return None;
        }
        self.byte_pos = self.byte_pos.saturating_add(valid.len());
        self.emitted = self.emitted.saturating_add(valid.len());
        if self.byte_pos >= bytes.len() {
            self.seg_idx = self.seg_idx.saturating_add(1);
            self.byte_pos = 0;
        }
        Some((valid, self.emitted >= frame.len()))
    }
}

#[derive(Debug, Default)]
pub(super) struct WriteCursor {
    byte_pos: usize,
    esc_buf: Vec<u8>,
    esc_pos: usize,
}

impl WriteCursor {
    pub(super) const fn new() -> Self {
        Self {
            byte_pos: 0,
            esc_buf: Vec::new(),
            esc_pos: 0,
        }
    }

    pub(super) fn peek_slice<'a>(
        &'a mut self,
        frame: &'a mut WireFrame,
        max_len: usize,
    ) -> &'a [u8] {
        if self.esc_pos < self.esc_buf.len() {
            let end = self.esc_pos.saturating_add(max_len).min(self.esc_buf.len());
            return self.esc_buf.get(self.esc_pos..end).unwrap_or_default();
        }
        self.esc_buf.clear();
        self.esc_pos = 0;
        self.pop_finished_front(frame);
        let Some(front) = frame.chunks.front() else {
            return &[];
        };
        match front {
            FrameChunk::Raw(bytes) => {
                let end = self.byte_pos.saturating_add(max_len).min(bytes.len());
                bytes.get(self.byte_pos..end).unwrap_or_default()
            }
            FrameChunk::JsonStr { text, .. } => self.peek_text_slice(text, max_len),
            FrameChunk::JsonArc { text, .. } => self.peek_text_slice(text, max_len),
        }
    }

    fn peek_text_slice<'a>(&'a mut self, text: &'a str, max_len: usize) -> &'a [u8] {
        let rem = text.get(self.byte_pos..).unwrap_or_default();
        let plain = plain_json_prefix_len(rem, max_len);
        if plain > 0 {
            let end = self.byte_pos.saturating_add(plain);
            return text.as_bytes().get(self.byte_pos..end).unwrap_or_default();
        }
        self.fill_write_escaped(text, max_len.min(ESC_WRITE_CAP));
        let end = self.esc_pos.saturating_add(max_len).min(self.esc_buf.len());
        self.esc_buf.get(self.esc_pos..end).unwrap_or_default()
    }

    pub(super) fn advance(&mut self, frame: &mut WireFrame, wrote: usize) {
        if self.esc_pos < self.esc_buf.len() {
            self.esc_pos = self.esc_pos.saturating_add(wrote).min(self.esc_buf.len());
            if self.esc_pos >= self.esc_buf.len() {
                self.esc_buf.clear();
                self.esc_pos = 0;
                self.pop_finished_front(frame);
            }
            return;
        }
        self.byte_pos = self.byte_pos.saturating_add(wrote);
        self.pop_finished_front(frame);
    }

    fn pop_finished_front(&mut self, frame: &mut WireFrame) {
        while let Some(front) = frame.chunks.front() {
            let done = match front {
                FrameChunk::Raw(b) => self.byte_pos >= b.len(),
                FrameChunk::JsonStr { text, .. } => self.byte_pos >= text.len(),
                FrameChunk::JsonArc { text, .. } => self.byte_pos >= text.len(),
            };
            if done {
                drop(frame.chunks.pop_front());
                self.byte_pos = 0;
            } else {
                break;
            }
        }
    }

    fn fill_write_escaped(&mut self, text: &str, cap: usize) {
        let cap = cap.max(6);
        if self.esc_buf.capacity() < cap {
            self.esc_buf
                .reserve(cap.saturating_sub(self.esc_buf.capacity()));
        }
        push_escaped_bounded(&mut self.esc_buf, text, &mut self.byte_pos, cap);
    }
}

#[derive(Debug, Clone)]
pub(super) enum ItemEncodeStep {
    Pending,
    SoftLimit,
    Done(WireFrame),
    Overflow,
}

#[derive(Debug, Clone)]
pub(super) struct ItemFrameEncoder {
    id_head: Vec<u8>,
    id_anchor: Arc<str>,
    id_anchor_esc_len: usize,
    id_tail: Vec<u8>,
    prefix_len: usize,
    prefix_charged: usize,
    text: String,
    scan_pos: usize,
    escaped_len: usize,
    max_len: usize,
    soft_limit: Option<usize>,
}

type EncodedIdParts = (Vec<u8>, Arc<str>, usize, Vec<u8>);

fn encode_item_parts(
    id: &CompactItemId,
    order: u64,
    revision: u64,
    role: CompactRole,
) -> EncodedIdParts {
    let mut head = Vec::with_capacity(32);
    head.extend_from_slice(b"{\"id\":\"");
    let (anchor, slot) = match id {
        CompactItemId::Full(a) => (Arc::clone(a), None),
        CompactItemId::Pooled {
            role: id_role,
            prefix,
            anchor,
            slot,
        } => {
            head.extend_from_slice(id_role.as_str().as_bytes());
            head.push(b':');
            match prefix {
                AnchorPrefix::Uuid => head.extend_from_slice(b"u:"),
                AnchorPrefix::Msg => head.extend_from_slice(b"m:"),
                AnchorPrefix::None => {}
            }
            (Arc::clone(anchor), Some(*slot))
        }
    };
    let anchor_esc_len = json_escaped_body_len(&anchor);
    let role_str = role.as_str();
    let mut tail = Vec::with_capacity(96_usize.saturating_add(role_str.len()));
    if let Some(s) = slot {
        tail.push(b':');
        tail.extend_from_slice(s.to_string().as_bytes());
    }
    tail.extend_from_slice(b"\",\"order\":");
    tail.extend_from_slice(order.to_string().as_bytes());
    tail.extend_from_slice(b",\"revision\":");
    tail.extend_from_slice(revision.to_string().as_bytes());
    tail.extend_from_slice(b",\"role\":\"");
    tail.extend_from_slice(role_str.as_bytes());
    tail.extend_from_slice(b"\",\"text\":\"");
    (head, anchor, anchor_esc_len, tail)
}

impl ItemFrameEncoder {
    pub(super) fn new(
        item: &CompactHistoryItem,
        text: String,
        max_len: usize,
        soft_limit: Option<usize>,
    ) -> Self {
        let (id_head, id_anchor, id_anchor_esc_len, id_tail) =
            encode_item_parts(&item.id, item.order, item.revision, item.role);
        let prefix_len = id_head
            .len()
            .saturating_add(id_anchor_esc_len)
            .saturating_add(id_tail.len());
        Self {
            id_head,
            id_anchor,
            id_anchor_esc_len,
            id_tail,
            prefix_len,
            prefix_charged: 0,
            text,
            scan_pos: 0,
            escaped_len: 0,
            max_len,
            soft_limit,
        }
    }

    pub(super) const fn set_soft_limit(&mut self, limit: Option<usize>) {
        self.soft_limit = limit;
    }

    #[cfg(test)]
    pub(super) const fn payload_bytes(&self) -> usize {
        self.id_head
            .len()
            .saturating_add(self.id_tail.len())
            .saturating_add(self.text.len())
    }

    const fn current_len(&self) -> usize {
        self.prefix_len
            .saturating_add(self.escaped_len)
            .saturating_add(2)
    }

    fn charge_prefix(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<ItemEncodeStep> {
        let base_min = self.prefix_len.saturating_add(2);
        if base_min > self.max_len {
            return Some(ItemEncodeStep::Overflow);
        }
        if self.soft_limit.is_some_and(|lim| base_min > lim) {
            return Some(ItemEncodeStep::SoftLimit);
        }
        let rem = self.prefix_len.saturating_sub(self.prefix_charged);
        if rem == 0 {
            return None;
        }
        let take = budget.max_encode(rem);
        if take == 0 {
            return Some(ItemEncodeStep::Pending);
        }
        budget.charge_encode(take);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(take);
        #[cfg(test)]
        observe::record_encode(take);
        self.prefix_charged = self.prefix_charged.saturating_add(take);
        if self.prefix_charged < self.prefix_len {
            return Some(ItemEncodeStep::Pending);
        }
        None
    }

    pub(super) fn step(
        &mut self,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> ItemEncodeStep {
        if let Some(early) = self.charge_prefix(budget, metrics) {
            return early;
        }
        while self.scan_pos < self.text.len() {
            let cap = budget.encode_rem();
            if cap == 0 {
                return ItemEncodeStep::Pending;
            }
            let Some(step) = self.scan_chunk(cap, budget, metrics) else {
                continue;
            };
            return step;
        }
        if self.current_len() > self.max_len {
            return ItemEncodeStep::Overflow;
        }
        if self.soft_limit.is_some_and(|lim| self.current_len() > lim) {
            return ItemEncodeStep::SoftLimit;
        }
        ItemEncodeStep::Done(self.finish_frame())
    }

    fn scan_chunk(
        &mut self,
        cap: usize,
        budget: &mut TurnBudget,
        metrics: &mut HistoryMetrics,
    ) -> Option<ItemEncodeStep> {
        let bytes = self.text.as_bytes();
        let rem = bytes.get(self.scan_pos..)?;
        let mut consumed = 0_usize;
        let mut added = 0_usize;
        for &b in rem {
            let n = json_byte_escaped_len(b);
            if added.saturating_add(n) > cap {
                break;
            }
            added = added.saturating_add(n);
            consumed = consumed.saturating_add(1);
            let total = self
                .prefix_len
                .saturating_add(self.escaped_len)
                .saturating_add(added)
                .saturating_add(2);
            if total > self.max_len {
                return Some(ItemEncodeStep::Overflow);
            }
            if self.soft_limit.is_some_and(|lim| total > lim) {
                return Some(ItemEncodeStep::SoftLimit);
            }
        }
        if consumed == 0 {
            return Some(ItemEncodeStep::Pending);
        }
        self.scan_pos = self.scan_pos.saturating_add(consumed);
        self.escaped_len = self.escaped_len.saturating_add(added);
        budget.charge_encode(added);
        metrics.page_encode_bytes = metrics.page_encode_bytes.saturating_add(added);
        #[cfg(test)]
        observe::record_encode(added);
        None
    }

    fn finish_frame(&mut self) -> WireFrame {
        let mut head = mem::take(&mut self.id_head);
        let anchor = Arc::clone(&self.id_anchor);
        let mut tail = mem::take(&mut self.id_tail);
        let text = mem::take(&mut self.text);
        if anchor.len() <= INLINE_ANCHOR_THRESHOLD && text.len() <= INLINE_TEXT_THRESHOLD {
            let need = self
                .id_anchor_esc_len
                .saturating_add(tail.len())
                .saturating_add(self.escaped_len)
                .saturating_add(2);
            head.reserve_exact(need);
            push_json_escaped_str(&mut head, &anchor);
            head.extend_from_slice(&tail);
            push_json_escaped_str(&mut head, &text);
            head.extend_from_slice(b"\"}");
            return WireFrame::from_raw(head);
        }
        let mut frame = WireFrame::from_raw(head);
        frame.push_json_arc(anchor, self.id_anchor_esc_len);
        if text.len() <= INLINE_TEXT_THRESHOLD {
            tail.reserve_exact(self.escaped_len.saturating_add(2));
            push_json_escaped_str(&mut tail, &text);
            tail.extend_from_slice(b"\"}");
            frame.push_raw(tail);
            return frame;
        }
        frame.push_raw(tail);
        frame.push_json_str(text, self.escaped_len);
        frame.push_raw(b"\"}".to_vec());
        frame
    }
}
