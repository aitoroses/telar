use super::conversation_auth::Binding;
use super::conversation_delivery::{Peer, READ_BUDGET};
use super::conversation_endpoint::ConversationEndpoint;
use super::conversation_focus::run_ack;
use super::conversation_inbound_parse::StreamClientParser;
use super::conversation_lifecycle::Stage;
use super::conversation_wire::{
    Decoder, FrameEncodeJob, InboundEnd, MAX_LINE, PendingInbound, step_pending_control,
};
use super::conversation_wire_frame::{
    WireFrame, json_byte_escaped_len, json_escaped_body_len, push_json_escaped_str,
};
use core::mem;
use serde_json::Value;
use std::sync::Arc;
use telar_core::world::Clock;
use telar_powers::files::LinePiece;

const REQ_CHUNK_BYTES: usize = 16_384;
const STREAM_PIECE_MAX: usize = 8_192;
const UNKNOWN_LONG_EPOCH: &str = "\0unknown-long-epoch";

pub(super) struct SmallSink {
    buf: Vec<u8>,
    max: usize,
    overflow: bool,
}

impl SmallSink {
    pub(super) const fn new(max: usize) -> Self {
        Self {
            buf: Vec::new(),
            max,
            overflow: false,
        }
    }

    pub(super) fn push_bytes(&mut self, bytes: &[u8]) {
        if self.overflow {
            return;
        }
        if self.buf.len().saturating_add(bytes.len()) <= self.max {
            self.buf.extend_from_slice(bytes);
        } else {
            self.buf.clear();
            self.overflow = true;
        }
    }

    pub(super) fn into_string(self) -> Option<String> {
        if self.overflow {
            return Some(String::new());
        }
        String::from_utf8(self.buf).ok()
    }

    pub(super) fn into_epoch_string(self) -> Option<String> {
        if self.overflow {
            return Some(String::from(UNKNOWN_LONG_EPOCH));
        }
        String::from_utf8(self.buf).ok()
    }
}

pub(super) fn plain_run_len(bytes: &[u8]) -> usize {
    let mut n = 0_usize;
    for &b in bytes {
        if b < 0x20 || b == b'"' || b == b'\\' {
            break;
        }
        n = n.saturating_add(1);
    }
    n
}

pub(super) fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

pub(super) fn expect_ws_byte(input: &mut &[u8], want: u8) -> Result<bool, ()> {
    skip_ws_slice(input);
    let Some((&b, rest)) = input.split_first() else {
        return Ok(false);
    };
    if b != want {
        return Err(());
    }
    *input = rest;
    Ok(true)
}

pub(super) fn skip_ws_slice(input: &mut &[u8]) {
    let mut n = 0_usize;
    for &b in *input {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            n = n.saturating_add(1);
        } else {
            break;
        }
    }
    if n > 0 {
        *input = input.get(n..).unwrap_or_default();
    }
}

pub(super) type ReqChunk = (Arc<str>, usize);

#[derive(Debug)]
struct RequestIdInner {
    chunks: Vec<ReqChunk>,
    byte_len: usize,
    escaped_len: usize,
}

#[derive(Debug, Clone)]
pub struct RequestId(Arc<RequestIdInner>);

impl Default for RequestId {
    fn default() -> Self {
        Self::empty()
    }
}

impl PartialEq for RequestId {
    fn eq(&self, other: &Self) -> bool {
        if self.is_overflow() || other.is_overflow() {
            return false;
        }
        if Arc::ptr_eq(&self.0, &other.0) {
            return true;
        }
        if self.0.byte_len != other.0.byte_len {
            return false;
        }
        let mut ai = self.0.chunks.iter().flat_map(|(s, _)| s.as_bytes());
        let mut bi = other.0.chunks.iter().flat_map(|(s, _)| s.as_bytes());
        loop {
            match (ai.next(), bi.next()) {
                (Some(a), Some(b)) if a == b => {}
                (None, None) => return true,
                _ => return false,
            }
        }
    }
}

impl Eq for RequestId {}

impl RequestId {
    pub(super) fn empty() -> Self {
        Self(Arc::new(RequestIdInner {
            chunks: Vec::new(),
            byte_len: 0,
            escaped_len: 0,
        }))
    }

    pub(super) fn overflow(byte_len: usize) -> Self {
        Self(Arc::new(RequestIdInner {
            chunks: Vec::new(),
            byte_len,
            escaped_len: byte_len,
        }))
    }

    pub(super) fn is_overflow(&self) -> bool {
        self.0.byte_len > 0 && self.0.chunks.is_empty()
    }

    pub(super) fn from_str(s: &str) -> Self {
        if s.is_empty() {
            return Self::empty();
        }
        let mut chunks = Vec::new();
        let mut escaped_len = 0_usize;
        let mut pos = 0_usize;
        while pos < s.len() {
            let mut end = pos.saturating_add(REQ_CHUNK_BYTES).min(s.len());
            while end > pos && !s.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            let part = s.get(pos..end).unwrap_or_default();
            let esc = json_escaped_body_len(part);
            let arc: Arc<str> = Arc::from(part);
            #[cfg(test)]
            super::conversation_allocation_test::identify_payload_slice(arc.as_bytes());
            escaped_len = escaped_len.saturating_add(esc);
            chunks.push((arc, esc));
            pos = end;
        }
        Self(Arc::new(RequestIdInner {
            chunks,
            byte_len: s.len(),
            escaped_len,
        }))
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.byte_len == 0
    }

    pub(super) fn byte_len(&self) -> usize {
        self.0.byte_len
    }

    pub(super) fn escaped_len(&self) -> usize {
        self.0.escaped_len
    }

    pub(super) fn chunks(&self) -> &[ReqChunk] {
        &self.0.chunks
    }

    pub(super) fn to_string_owned(&self) -> String {
        let mut out = String::with_capacity(self.0.byte_len);
        for (chunk, _) in &self.0.chunks {
            out.push_str(chunk);
        }
        out
    }

    pub(super) fn eq_str(&self, other: &str) -> bool {
        if self.is_overflow() || self.0.byte_len != other.len() {
            return false;
        }
        let mut pos = 0_usize;
        for (chunk, _) in &self.0.chunks {
            let end = pos.saturating_add(chunk.len());
            if other.as_bytes().get(pos..end) != Some(chunk.as_bytes()) {
                return false;
            }
            pos = end;
        }
        pos == other.len()
    }
}

pub(super) struct ParsedClientFrame {
    pub(super) kind: Option<String>,
    pub(super) request_id: RequestId,
    pub(super) cursor: Option<Value>,
    pub(super) code: Option<String>,
}

#[derive(Default)]
pub(super) struct ReqBuilder {
    chunks: Vec<ReqChunk>,
    cur: Vec<u8>,
    cur_esc: usize,
    byte_len: usize,
    escaped_len: usize,
}

fn utf8_prefix_fit(s: &str, room: usize) -> usize {
    let mut take = room.min(s.len());
    while take > 0 && !s.is_char_boundary(take) {
        take = take.saturating_sub(1);
    }
    take
}

impl ReqBuilder {
    pub(super) const fn pending_byte_len(&self) -> usize {
        self.byte_len.saturating_add(self.cur.len())
    }

    pub(super) fn push_bytes(&mut self, bytes: &[u8]) -> Option<()> {
        let mut rem = str::from_utf8(bytes).ok()?;
        while !rem.is_empty() {
            let room = REQ_CHUNK_BYTES.saturating_sub(self.cur.len());
            let mut take = utf8_prefix_fit(rem, room);
            if take == 0 && !self.cur.is_empty() {
                self.flush()?;
                continue;
            }
            if take == 0 {
                take = rem.chars().next().map_or(rem.len(), char::len_utf8);
            }
            let (head, rest) = rem.split_at(take);
            let before = self.cur.len();
            self.cur.extend_from_slice(head.as_bytes());
            self.charge_tail(before)?;
            rem = rest;
        }
        Some(())
    }

    fn charge_tail(&mut self, before: usize) -> Option<()> {
        let added: usize = self
            .cur
            .get(before..)
            .unwrap_or_default()
            .iter()
            .fold(0_usize, |acc, &b| {
                acc.saturating_add(json_byte_escaped_len(b))
            });
        self.cur_esc = self.cur_esc.saturating_add(added);
        if self.cur.len() >= REQ_CHUNK_BYTES {
            self.flush()?;
        }
        Some(())
    }

    fn flush(&mut self) -> Option<()> {
        if self.cur.is_empty() {
            return Some(());
        }
        let s = String::from_utf8(mem::take(&mut self.cur)).ok()?;
        let bytes = s.len();
        let arc: Arc<str> = Arc::from(s);
        #[cfg(test)]
        super::conversation_allocation_test::identify_payload_slice(arc.as_bytes());
        let esc = mem::take(&mut self.cur_esc);
        self.byte_len = self.byte_len.saturating_add(bytes);
        self.escaped_len = self.escaped_len.saturating_add(esc);
        self.chunks.push((arc, esc));
        Some(())
    }

    pub(super) fn finish(mut self) -> Option<RequestId> {
        self.flush()?;
        Some(RequestId(Arc::new(RequestIdInner {
            chunks: self.chunks,
            byte_len: self.byte_len,
            escaped_len: self.escaped_len,
        })))
    }
}

fn push_quoted(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    push_json_escaped_str(out, s);
    out.push(b'"');
}

pub(super) fn build_error_frame(
    binding: &Binding,
    code: &str,
    request: Option<&RequestId>,
) -> WireFrame {
    let mut head = Vec::new();
    head.extend_from_slice(b"{\"code\":");
    push_quoted(&mut head, code);
    head.extend_from_slice(b",\"format\":\"telar.conversation/1\",\"generation\":");
    push_quoted(&mut head, &binding.generation);
    head.extend_from_slice(b",\"instance\":");
    push_quoted(&mut head, &binding.instance);
    head.extend_from_slice(b",\"kind\":\"error\"");

    let mut tail = Vec::new();
    tail.extend_from_slice(b",\"seat\":");
    push_quoted(&mut tail, &binding.seat);
    tail.extend_from_slice(b",\"surface\":");
    push_quoted(&mut tail, &binding.surface);
    tail.push(b'}');

    let mut frame = WireFrame::default();
    let req_overhead = 15_usize;
    let include_req = request.filter(|r| {
        !r.is_empty()
            && !r.is_overflow()
            && head
                .len()
                .saturating_add(req_overhead)
                .saturating_add(r.escaped_len())
                .saturating_add(tail.len())
                <= MAX_LINE
    });
    if let Some(req) = include_req {
        head.extend_from_slice(b",\"requestId\":\"");
        frame.push_raw(head);
        frame.push_request_id(req);
        tail.insert(0, b'"');
        frame.push_raw(tail);
    } else {
        head.extend_from_slice(&tail);
        frame.push_raw(head);
    }
    frame
}

pub(super) enum InboundStep {
    None,
    Pending,
    NeedBytes,
    Ready {
        seen: u64,
        parsed: ParsedClientFrame,
    },
    Failed {
        seen: u64,
        code: &'static str,
    },
}

fn take_or_start_inbound(
    decoder: &mut Decoder,
    peer: &mut Peer,
    now: i64,
) -> Option<PendingInbound> {
    if let Some(pending) = peer.wire.inbound.take() {
        return Some(pending);
    }
    if peer.lines.buffered() == 0 {
        return None;
    }
    let Stage::Client(c) = &peer.stage else {
        return None;
    };
    let expected = c.expected_ack_request();
    let retained = c.register_request().map_or(0, RequestId::byte_len);
    Some(PendingInbound {
        id: decoder.next_id(),
        binding: c.binding.clone(),
        staged: false,
        total_bytes: 0,
        started_ms: now,
        parser: StreamClientParser::new(expected, retained),
    })
}

fn fail_inbound(
    decoder: &mut Decoder,
    peer: &mut Peer,
    pending: &PendingInbound,
    code: &'static str,
) -> InboundStep {
    if pending.staged {
        decoder.retire_buf(peer.wire.owner_id, &pending.binding.seat, pending.id);
    }
    let seen = peer.in_marks.pop_front().or(peer.partial_mark).unwrap_or(0);
    InboundStep::Failed { seen, code }
}

pub(super) fn step_pending_inbound(
    decoder: &mut Decoder,
    peer: &mut Peer,
    now: i64,
) -> InboundStep {
    let _ = decoder.step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    if decoder.has_pending_drops_for(peer.wire.owner_id) {
        return InboundStep::Pending;
    }
    if !matches!(peer.stage, Stage::Client(_)) {
        return InboundStep::None;
    }
    let Some(pending) = take_or_start_inbound(decoder, peer, now) else {
        return InboundStep::None;
    };
    step_streaming_pieces(decoder, peer, pending, now)
}

fn step_streaming_pieces(
    decoder: &mut Decoder,
    peer: &mut Peer,
    mut pending: PendingInbound,
    now: i64,
) -> InboundStep {
    for _ in 0..64 {
        let room = Decoder::inbound_chunk_room(&pending.binding, &peer.budget);
        if room == 0 {
            peer.wire.inbound = Some(pending);
            return InboundStep::Pending;
        }
        let (chunk, end) = match peer.lines.take_utf8_piece(room.min(STREAM_PIECE_MAX), now) {
            LinePiece::Empty => {
                peer.wire.inbound = Some(pending);
                return InboundStep::NeedBytes;
            }
            LinePiece::NeedCredit => {
                peer.wire.inbound = Some(pending);
                return InboundStep::Pending;
            }
            LinePiece::InvalidUtf8 => {
                return fail_inbound(decoder, peer, &pending, "INVALID_FRAME");
            }
            LinePiece::Partial(c) => (c, InboundEnd::More),
            LinePiece::Final(c) => (c, InboundEnd::Final),
        };
        if let Some(step) = feed_inbound_piece(decoder, peer, &mut pending, chunk, end) {
            return step;
        }
    }
    peer.wire.inbound = Some(pending);
    InboundStep::Pending
}

fn feed_inbound_piece(
    decoder: &mut Decoder,
    peer: &mut Peer,
    pending: &mut PendingInbound,
    chunk: Vec<u8>,
    end: InboundEnd,
) -> Option<InboundStep> {
    pending.total_bytes = pending.total_bytes.saturating_add(chunk.len());
    if pending.total_bytes > MAX_LINE {
        return Some(fail_inbound(decoder, peer, pending, "INVALID_FRAME"));
    }
    let Ok(text) = str::from_utf8(&chunk) else {
        return Some(fail_inbound(decoder, peer, pending, "INVALID_FRAME"));
    };
    if let Err(code) =
        decoder.push_inbound_fragment(peer.wire.owner_id, pending, (text, end), &mut peer.budget)
    {
        let seen = peer.in_marks.pop_front().or(peer.partial_mark).unwrap_or(0);
        return Some(InboundStep::Failed { seen, code });
    }
    let _ = pending.parser.feed(&chunk);
    drop(chunk);
    if end == InboundEnd::More {
        return None;
    }
    let seen = peer.in_marks.pop_front().unwrap_or(0);
    let parser = mem::replace(&mut pending.parser, StreamClientParser::new(None, 0));
    Some(parser.finish().map_or(
        InboundStep::Failed {
            seen,
            code: "INVALID_FRAME",
        },
        |parsed| InboundStep::Ready { seen, parsed },
    ))
}

pub(super) fn queue_error_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    binding: &Binding,
    code: &str,
    request: Option<&RequestId>,
) {
    let id = ep.decoder.next_id();
    let frame = build_error_frame(binding, code, request);
    peer.wire
        .control
        .push_back(FrameEncodeJob::from_pre_encoded(id, binding.clone(), frame));
    let _ = step_pending_control(ep, peer);
}

pub(super) enum NextLineInput {
    None,
    Invalid,
    ControlLine(String),
}

pub(super) fn read_peer(peer: &mut Peer, now: i64) -> usize {
    if matches!(peer.stage, Stage::Closing) {
        return 0;
    }
    if matches!(peer.stage, Stage::Client(_)) {
        let room = READ_BUDGET.saturating_sub(peer.lines.buffered());
        if room > 0 {
            peer.read_up_to(room, now)
        } else {
            0
        }
    } else if peer.lines.buffered() <= peer.max_line() {
        peer.read(now)
    } else {
        0
    }
}

pub(super) fn take_next_peer_input(peer: &mut Peer, now: i64) -> NextLineInput {
    if matches!(peer.stage, Stage::Client(_)) {
        return NextLineInput::None;
    }
    match peer.lines.next_line(peer.max_line(), now) {
        None => NextLineInput::None,
        Some(Err(_)) => {
            peer.in_marks.pop_front();
            NextLineInput::Invalid
        }
        Some(Ok(line)) => {
            peer.seen = peer.in_marks.pop_front().unwrap_or(0);
            NextLineInput::ControlLine(line)
        }
    }
}

pub(super) fn dispatch_client_frame(
    ep: &mut ConversationEndpoint,
    (id, clock): (u64, &dyn Clock),
    peer: &mut Peer,
    parsed: ParsedClientFrame,
) {
    match parsed.kind.as_deref() {
        Some("register") => {
            ep.register((peer, clock), parsed.request_id, parsed.cursor.as_ref());
        }
        Some("ack") => {
            run_ack(
                ep,
                (id, clock),
                peer,
                &parsed.request_id,
                parsed.cursor.as_ref(),
            );
        }
        Some("error") => {
            let code = parsed.code.as_deref().unwrap_or("");
            ep.client_error(peer, &parsed.request_id, code);
        }
        _ => ep.reply_error(peer, &parsed.request_id, "CAPABILITY_UNAVAILABLE"),
    }
}
