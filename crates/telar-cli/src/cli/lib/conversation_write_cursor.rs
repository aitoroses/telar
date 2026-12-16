#[cfg(test)]
use super::super::conversation_budget::observe;
use super::super::conversation_budget::{SettleMode, TurnBudget};
use super::{FrameChunk, WireFrame, push_escaped_bounded};

const ESC_WRITE_CAP: usize = 16_384;

#[derive(Debug, Default)]
pub(in super::super) struct WriteCursor {
    byte_pos: usize,
    esc_buf: Vec<u8>,
    esc_pos: usize,
}

impl WriteCursor {
    pub(in super::super) const fn new() -> Self {
        Self {
            byte_pos: 0,
            esc_buf: Vec::new(),
            esc_pos: 0,
        }
    }

    pub(in super::super) fn peek_slice<'a>(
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
        if matches!(frame.chunks.front(), Some(FrameChunk::Raw(b)) if b.len().saturating_sub(self.byte_pos) >= cap || frame.chunks.len()==1)
        {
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
        self.esc_buf.reserve_exact(cap);
        while self.esc_buf.len().saturating_add(6) <= cap {
            match frame.chunks.front() {
                Some(FrameChunk::Raw(b)) => {
                    let end = self
                        .byte_pos
                        .saturating_add(cap.saturating_sub(self.esc_buf.len()))
                        .min(b.len());
                    self.esc_buf
                        .extend_from_slice(b.get(self.byte_pos..end).unwrap_or_default());
                    self.byte_pos = end;
                }
                Some(FrameChunk::JsonStr { text, .. }) => self.fill_write_escaped(text, cap),
                Some(FrameChunk::JsonArc { text, .. }) => self.fill_write_escaped(text, cap),
                None => break,
            }
            self.pop_finished_front(frame);
        }
        #[cfg(test)]
        observe::record_encode(self.esc_buf.len());
        budget.settle_encode(reservation, self.esc_buf.len(), SettleMode::Exact);
        self.esc_buf
            .get(..max_len.min(self.esc_buf.len()))
            .unwrap_or_default()
    }

    pub(in super::super) fn advance(&mut self, frame: &mut WireFrame, wrote: usize) {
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
        let room = cap.saturating_sub(self.esc_buf.len());
        push_escaped_bounded(&mut self.esc_buf, text, &mut self.byte_pos, room);
    }
}
