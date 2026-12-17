#[cfg(test)]
use super::conversation_budget::observe;
use super::conversation_budget::{SettleMode, TurnBudget};
use super::conversation_inbound_frame::{ReqData, RequestId};
use super::conversation_packed_id::PackedBlock;
use std::collections::VecDeque;
use std::sync::Arc;

const ESC_VALIDATE_CAP: usize = 16_384;
const ESC_WRITE_CAP: usize = 16_384;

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
    let mut pos = 0_usize;
    push_escaped_bounded(out, s, &mut pos, usize::MAX);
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
    JsonPacked(Arc<PackedBlock>),
}

impl FrameChunk {
    fn source_len(&self) -> usize {
        match self {
            Self::Raw(b) => b.len(),
            Self::JsonStr { text, .. } => text.len(),
            Self::JsonArc { text, .. } => text.len(),
            Self::JsonPacked(block) => block.units(),
        }
    }

    fn as_text(&self) -> Option<&str> {
        match self {
            Self::Raw(_) | Self::JsonPacked(_) => None,
            Self::JsonStr { text, .. } => Some(text.as_str()),
            Self::JsonArc { text, .. } => Some(text.as_ref()),
        }
    }

    #[cfg(test)]
    fn wire_len(&self) -> usize {
        match self {
            Self::Raw(b) => b.len(),
            Self::JsonStr { escaped_len, .. } | Self::JsonArc { escaped_len, .. } => *escaped_len,
            Self::JsonPacked(block) => block.escaped_len(),
        }
    }

    #[cfg(test)]
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Raw(b) => b.len(),
            Self::JsonStr { text, .. } => text.len(),
            Self::JsonArc { text, .. } => text.len(),
            Self::JsonPacked(block) => block.utf8_len(),
        }
    }

    #[cfg(test)]
    fn payload_ptr(&self) -> (usize, usize) {
        match self {
            Self::Raw(b) => (b.as_ptr().addr(), b.len()),
            Self::JsonStr { text, .. } => (text.as_ptr().addr(), text.len()),
            Self::JsonArc { text, .. } => (text.as_ptr().addr(), text.len()),
            Self::JsonPacked(block) => (block.storage().as_ptr().addr(), block.storage().len()),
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
            #[cfg(test)]
            super::conversation_allocation_test::identify_payload_slice(&bytes);
            chunks.push_back(FrameChunk::Raw(bytes));
        }
        Self { chunks, total_len }
    }

    pub(super) fn push_request_id(&mut self, req: &RequestId) {
        for (data, escaped_len) in req.chunks() {
            match data {
                ReqData::Text(text) => self.push_json_arc(Arc::clone(text), *escaped_len),
                ReqData::Packed(block) => self.push_json_packed(Arc::clone(block)),
            }
        }
    }

    pub(super) const fn len(&self) -> usize {
        self.total_len
    }

    pub(super) fn push_raw(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        #[cfg(test)]
        super::conversation_allocation_test::identify_payload_slice(&bytes);
        self.total_len = self.total_len.saturating_add(bytes.len());
        self.chunks.push_back(FrameChunk::Raw(bytes));
    }

    pub(super) fn push_json_str(&mut self, text: String, escaped_len: usize) {
        if text.is_empty() {
            return;
        }
        if text.len() == escaped_len {
            self.push_raw(text.into_bytes());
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

    pub(super) fn push_json_packed(&mut self, block: Arc<PackedBlock>) {
        if block.units() == 0 {
            return;
        }
        self.total_len = self.total_len.saturating_add(block.escaped_len());
        self.chunks.push_back(FrameChunk::JsonPacked(block));
    }

    pub(super) fn prepend_raw(&mut self, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        #[cfg(test)]
        super::conversation_allocation_test::identify_payload_slice(&bytes);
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

    #[cfg(test)]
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
                FrameChunk::JsonPacked(block) => {
                    let mut pos = 0;
                    block.push_escaped_bounded(&mut out, &mut pos, usize::MAX);
                }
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
                FrameChunk::JsonPacked(block) => {
                    let mut pos = 0;
                    block.push_escaped_bounded(&mut out, &mut pos, usize::MAX);
                }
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
        budget: &mut TurnBudget,
    ) -> Option<(&'a str, bool)> {
        if max_bytes == 0 {
            return None;
        }
        self.skip_empty_chunks(frame);
        let Some(chunk) = frame.chunks.get(self.seg_idx) else {
            return Some(("", true));
        };
        let fast_min = max_bytes.min(ESC_VALIDATE_CAP);
        if let FrameChunk::Raw(bytes) = chunk {
            if bytes.len().saturating_sub(self.byte_pos) >= fast_min {
                return self.next_raw_chunk(frame, bytes, max_bytes);
            }
        } else if let Some(text) = chunk.as_text()
            && let Some(plain) = text
                .get(self.byte_pos..)
                .map(|rem| plain_json_prefix_len(rem, max_bytes))
                .filter(|&p| p >= fast_min)
        {
            return self.next_plain_text_chunk(frame, text, plain);
        }
        let cap = ESC_VALIDATE_CAP.min(max_bytes / 2);
        let reservation = budget.reserve_encode(cap)?;
        let result = self.fill_validate_batch(frame, cap)?;
        budget.settle_encode(reservation, result.0.len(), SettleMode::Exact);
        Some(result)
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
        self.esc_buf.reserve_exact(cap);
        while self.esc_buf.len() < cap {
            self.skip_empty_chunks(frame);
            let Some(chunk) = frame.chunks.get(self.seg_idx) else {
                break;
            };
            let room = cap.saturating_sub(self.esc_buf.len());
            let before = self.esc_buf.len();
            if before > 0
                && self.byte_pos == 0
                && matches!(chunk, FrameChunk::Raw(bytes) if bytes.len()>=ESC_VALIDATE_CAP)
            {
                break;
            }
            if let FrameChunk::Raw(bytes) = chunk {
                self.copy_raw_into_buf(frame, bytes, room)?;
            } else if let Some(text) = chunk.as_text() {
                self.copy_escaped_into_buf(text, room);
            } else if let FrameChunk::JsonPacked(block) = chunk {
                self.copy_packed_into_buf(block, room);
            }
            if self.esc_buf.len() == before {
                break;
            }
        }
        #[cfg(test)]
        observe::record_encode(self.esc_buf.len());
        if self.esc_buf.is_empty() && self.emitted < frame.len() {
            return None;
        }
        self.emitted = self.emitted.saturating_add(self.esc_buf.len());
        let s = str::from_utf8(&self.esc_buf).ok()?;
        Some((s, self.emitted >= frame.len()))
    }

    fn copy_split_scalar(&mut self, frame: &WireFrame, room: usize) -> Option<()> {
        let mut buf = [0_u8; 4];
        let mut segment = self.seg_idx;
        let mut offset = self.byte_pos;
        for len in 1..=4_usize.min(room) {
            let FrameChunk::Raw(bytes) = frame.chunks.get(segment)? else {
                return None;
            };
            *buf.get_mut(len.saturating_sub(1))? = *bytes.get(offset)?;
            offset = offset.saturating_add(1);
            if offset == bytes.len() {
                segment = segment.saturating_add(1);
                offset = 0;
            }
            let scalar = buf.get(..len)?;
            match str::from_utf8(scalar) {
                Ok(_) => {
                    self.esc_buf.extend_from_slice(scalar);
                    self.seg_idx = segment;
                    self.byte_pos = offset;
                    return Some(());
                }
                Err(err) if err.error_len().is_none() => {}
                Err(_) => return None,
            }
        }
        Some(())
    }

    fn copy_raw_into_buf(&mut self, frame: &WireFrame, bytes: &[u8], room: usize) -> Option<()> {
        let rem = bytes.get(self.byte_pos..)?;
        let slice = rem.get(..rem.len().min(room))?;
        let valid_len = match str::from_utf8(slice) {
            Ok(_) => slice.len(),
            Err(err) if err.error_len().is_none() => err.valid_up_to(),
            Err(_) => return None,
        };
        if valid_len == 0 && rem.len() < room {
            return self.copy_split_scalar(frame, room);
        }
        self.esc_buf.extend_from_slice(slice.get(..valid_len)?);
        self.byte_pos = self.byte_pos.saturating_add(valid_len);
        if self.byte_pos >= bytes.len() {
            self.seg_idx = self.seg_idx.saturating_add(1);
            self.byte_pos = 0;
        }
        Some(())
    }

    fn copy_packed_into_buf(&mut self, block: &PackedBlock, room: usize) {
        block.push_escaped_bounded(&mut self.esc_buf, &mut self.byte_pos, room);
        if self.byte_pos >= block.units() {
            self.seg_idx = self.seg_idx.saturating_add(1);
            self.byte_pos = 0;
        }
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
            if self.byte_pos >= chunk.source_len() {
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
        budget: &mut TurnBudget,
    ) -> &'a [u8] {
        if self.esc_pos < self.esc_buf.len() {
            let end = self.esc_pos.saturating_add(max_len).min(self.esc_buf.len());
            return self.esc_buf.get(self.esc_pos..end).unwrap_or_default();
        }
        self.esc_buf.clear();
        self.esc_pos = 0;
        self.pop_finished_front(frame);
        let cap = max_len.clamp(6, ESC_WRITE_CAP);
        if matches!(
            frame.chunks.front(),
            Some(FrameChunk::Raw(b)) if b.len().saturating_sub(self.byte_pos) >= cap || frame.chunks.len() == 1
        ) {
            let Some(FrameChunk::Raw(bytes)) = frame.chunks.front() else {
                return &[];
            };
            let end = self.byte_pos.saturating_add(max_len).min(bytes.len());
            return bytes.get(self.byte_pos..end).unwrap_or_default();
        }
        let cap = budget.max_encode(cap);
        if cap < 6 || max_len == 0 {
            return &[];
        }
        let Some(reservation) = budget.reserve_encode(cap) else {
            return &[];
        };
        self.fill_write_batch(frame, cap);
        #[cfg(test)]
        {
            observe::record_encode(self.esc_buf.len());
            observe::record_write_scratch(self.esc_buf.len());
        }
        budget.settle_encode(reservation, self.esc_buf.len(), SettleMode::Exact);
        self.esc_buf
            .get(..max_len.min(self.esc_buf.len()))
            .unwrap_or_default()
    }

    fn fill_write_batch(&mut self, frame: &mut WireFrame, cap: usize) {
        if self.esc_buf.capacity() < cap {
            self.esc_buf.reserve_exact(cap);
        }
        while self.esc_buf.len().saturating_add(6) <= cap {
            let before = self.esc_buf.len();
            let room = cap.saturating_sub(before);
            let Some(front) = frame.chunks.front() else {
                break;
            };
            if let FrameChunk::Raw(b) = front {
                let end = self.byte_pos.saturating_add(room).min(b.len());
                self.esc_buf
                    .extend_from_slice(b.get(self.byte_pos..end).unwrap_or_default());
                self.byte_pos = end;
            } else if let Some(text) = front.as_text() {
                push_escaped_bounded(&mut self.esc_buf, text, &mut self.byte_pos, room);
            } else if let FrameChunk::JsonPacked(block) = front {
                block.push_escaped_bounded(&mut self.esc_buf, &mut self.byte_pos, room);
            }
            self.pop_finished_front(frame);
            if self.esc_buf.len() == before {
                break;
            }
        }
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
            if self.byte_pos >= front.source_len() {
                drop(frame.chunks.pop_front());
                self.byte_pos = 0;
            } else {
                break;
            }
        }
    }
}
