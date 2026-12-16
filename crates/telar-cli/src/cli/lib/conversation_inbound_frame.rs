use super::conversation_auth::Binding;
use super::conversation_delivery::Peer;
use super::conversation_endpoint::ConversationEndpoint;
use super::conversation_focus::run_ack;
use super::conversation_lifecycle::Stage;
use super::conversation_wire::{
    Decoder, FrameEncodeJob, MAX_LINE, ValidateStep, step_pending_control,
};
use super::conversation_wire_frame::{
    WireFrame, json_byte_escaped_len, json_escaped_body_len, push_json_escaped_str,
};
use core::mem;
use serde_json::Value;
use std::sync::Arc;
use telar_core::world::Clock;

const REQ_CHUNK_BYTES: usize = 16_384;
const SMALL_FIELD_MAX: usize = 256;
const CURSOR_FIELD_MAX: usize = 4_096;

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
        if self.0.byte_len != other.len() {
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

struct ChunkReader {
    frame: WireFrame,
    cur: Vec<u8>,
    pos: usize,
}

impl ChunkReader {
    const fn new(frame: WireFrame) -> Self {
        Self {
            frame,
            cur: Vec::new(),
            pos: 0,
        }
    }

    fn refill(&mut self) -> bool {
        while self.pos >= self.cur.len() {
            let Some(next) = self.frame.pop_raw_front() else {
                self.cur.clear();
                self.pos = 0;
                return false;
            };
            self.cur = next;
            self.pos = 0;
        }
        true
    }

    fn peek(&mut self) -> Option<u8> {
        if !self.refill() {
            return None;
        }
        self.cur.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                let _ = self.next();
            } else {
                break;
            }
        }
    }

    fn read_hex4(&mut self) -> Option<u16> {
        let mut val = 0_u16;
        for _ in 0..4 {
            let b = self.next()?;
            let d = match b {
                b'0'..=b'9' => u16::from(b.saturating_sub(b'0')),
                b'a'..=b'f' => u16::from(b.saturating_sub(b'a').saturating_add(10)),
                b'A'..=b'F' => u16::from(b.saturating_sub(b'A').saturating_add(10)),
                _ => return None,
            };
            val = (val << 4) | d;
        }
        Some(val)
    }

    fn read_escape(&mut self) -> Option<char> {
        let ch = match self.next()? {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'b' => '\x08',
            b'f' => '\x0c',
            b'n' => '\n',
            b'r' => '\r',
            b't' => '\t',
            b'u' => return self.read_unicode_escape(),
            _ => return None,
        };
        Some(ch)
    }

    fn read_unicode_escape(&mut self) -> Option<char> {
        let first = self.read_hex4()?;
        if (0xD800..=0xDBFF).contains(&first) {
            if self.next()? != b'\\' || self.next()? != b'u' {
                return None;
            }
            let second = self.read_hex4()?;
            if !(0xDC00..=0xDFFF).contains(&second) {
                return None;
            }
            let hi = u32::from(first.saturating_sub(0xD800));
            let lo = u32::from(second.saturating_sub(0xDC00));
            return char::from_u32(0x10000_u32.saturating_add((hi << 10) | lo));
        }
        char::from_u32(u32::from(first))
    }

    fn read_utf8_scalar(&mut self, first: u8, out: &mut Vec<u8>) -> Option<()> {
        let len = match first {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return None,
        };
        let mut buf = [first, 0, 0, 0];
        for slot in buf.get_mut(1..len)? {
            *slot = self.next()?;
        }
        let slice = buf.get(..len)?;
        let _ = str::from_utf8(slice).ok()?;
        out.extend_from_slice(slice);
        Some(())
    }

    fn read_small_string(&mut self, max_len: usize) -> Option<String> {
        if self.next()? != b'"' {
            return None;
        }
        let mut out = Vec::new();
        let mut overflow = false;
        let mut tmp = Vec::with_capacity(4);
        loop {
            tmp.clear();
            match self.next()? {
                b'"' => break,
                b'\\' => {
                    let ch = self.read_escape()?;
                    let mut enc = [0_u8; 4];
                    tmp.extend_from_slice(ch.encode_utf8(&mut enc).as_bytes());
                }
                b if b < 0x20 => return None,
                b => self.read_utf8_scalar(b, &mut tmp)?,
            }
            append_capped(&mut out, &tmp, max_len, &mut overflow);
        }
        if overflow {
            return Some(String::new());
        }
        String::from_utf8(out).ok()
    }

    fn read_plain_run(&mut self, dst: &mut Vec<u8>, max_take: usize) -> usize {
        if !self.refill() || max_take == 0 {
            return 0;
        }
        let rem = self.cur.get(self.pos..).unwrap_or_default();
        let cap = rem.len().min(max_take);
        let mut take = 0_usize;
        for &b in rem.get(..cap).unwrap_or_default() {
            if !(0x20..0x80).contains(&b) || b == b'"' || b == b'\\' {
                break;
            }
            take = take.saturating_add(1);
        }
        if take > 0 {
            dst.extend_from_slice(rem.get(..take).unwrap_or_default());
            self.pos = self.pos.saturating_add(take);
        }
        take
    }

    fn read_request_id(&mut self) -> Option<RequestId> {
        if self.next()? != b'"' {
            return None;
        }
        let mut builder = ReqBuilder::default();
        loop {
            let room = REQ_CHUNK_BYTES.saturating_sub(builder.cur.len());
            let fast = self.read_plain_run(&mut builder.cur, room);
            if fast > 0 {
                builder.advance_plain(fast)?;
                continue;
            }
            match self.next()? {
                b'"' => break,
                b'\\' => builder.push_char(self.read_escape()?)?,
                b if b < 0x20 => return None,
                b => {
                    let before = builder.cur.len();
                    self.read_utf8_scalar(b, &mut builder.cur)?;
                    builder.charge_tail(before)?;
                }
            }
        }
        builder.finish()
    }

    fn skip_string(&mut self) -> Option<()> {
        if self.next()? != b'"' {
            return None;
        }
        loop {
            match self.next()? {
                b'"' => return Some(()),
                b'\\' => {
                    let _ = self.read_escape()?;
                }
                b if b < 0x20 => return None,
                _ => {}
            }
        }
    }

    fn skip_primitive(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                break;
            }
            let _ = self.next();
        }
    }

    fn skip_value(&mut self) -> Option<()> {
        self.skip_ws();
        match self.peek()? {
            b'"' => self.skip_string(),
            b'{' => self.skip_container(b'{', b'}'),
            b'[' => self.skip_container(b'[', b']'),
            _ => {
                self.skip_primitive();
                Some(())
            }
        }
    }

    fn skip_container(&mut self, open: u8, close: u8) -> Option<()> {
        let mut depth = 0_usize;
        loop {
            let b = self.peek()?;
            if b == b'"' {
                self.skip_string()?;
                continue;
            }
            let _ = self.next();
            depth = match b {
                c if c == open => depth.saturating_add(1),
                c if c == close => depth.saturating_sub(1),
                _ => depth,
            };
            if depth == 0 {
                return Some(());
            }
        }
    }

    fn capture_small_value(&mut self, max_len: usize) -> Option<Value> {
        self.skip_ws();
        let mut raw = Vec::new();
        let mut state = CaptureState::default();
        while let Some(b) = self.peek() {
            if state.at_end(b) {
                break;
            }
            let _ = self.next();
            if raw.len() >= max_len {
                return None;
            }
            raw.push(b);
            state.step(b);
        }
        serde_json::from_slice(&raw).ok()
    }
}

fn append_capped(out: &mut Vec<u8>, bytes: &[u8], max_len: usize, overflow: &mut bool) {
    if out.len().saturating_add(bytes.len()) <= max_len {
        out.extend_from_slice(bytes);
    } else {
        *overflow = true;
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum StrScan {
    #[default]
    Outside,
    Inside,
    Escaped,
}

#[derive(Default)]
struct CaptureState {
    depth: usize,
    scan: StrScan,
}

impl CaptureState {
    const fn at_end(&self, b: u8) -> bool {
        matches!(self.scan, StrScan::Outside) && self.depth == 0 && matches!(b, b',' | b'}' | b']')
    }

    const fn step(&mut self, b: u8) {
        match self.scan {
            StrScan::Escaped => self.scan = StrScan::Inside,
            StrScan::Inside if b == b'\\' => self.scan = StrScan::Escaped,
            StrScan::Inside if b == b'"' => self.scan = StrScan::Outside,
            StrScan::Inside => {}
            StrScan::Outside => match b {
                b'"' => self.scan = StrScan::Inside,
                b'{' | b'[' => self.depth = self.depth.saturating_add(1),
                b'}' | b']' => self.depth = self.depth.saturating_sub(1),
                _ => {}
            },
        }
    }
}

#[derive(Default)]
struct ReqBuilder {
    chunks: Vec<ReqChunk>,
    cur: Vec<u8>,
    cur_esc: usize,
    byte_len: usize,
    escaped_len: usize,
}

impl ReqBuilder {
    fn advance_plain(&mut self, count: usize) -> Option<()> {
        self.cur_esc = self.cur_esc.saturating_add(count);
        if self.cur.len() >= REQ_CHUNK_BYTES {
            self.flush()?;
        }
        Some(())
    }

    fn push_char(&mut self, ch: char) -> Option<()> {
        let mut enc = [0_u8; 4];
        let s = ch.encode_utf8(&mut enc);
        let before = self.cur.len();
        self.cur.extend_from_slice(s.as_bytes());
        self.charge_tail(before)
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

    fn finish(mut self) -> Option<RequestId> {
        self.flush()?;
        Some(RequestId(Arc::new(RequestIdInner {
            chunks: self.chunks,
            byte_len: self.byte_len,
            escaped_len: self.escaped_len,
        })))
    }
}

pub(super) fn parse_client_frame(frame: WireFrame) -> Option<ParsedClientFrame> {
    let mut r = ChunkReader::new(frame);
    r.skip_ws();
    if r.next()? != b'{' {
        return None;
    }
    let mut out = ParsedClientFrame {
        kind: None,
        request_id: RequestId::empty(),
        cursor: None,
        code: None,
    };
    loop {
        r.skip_ws();
        if r.peek() == Some(b'}') {
            let _ = r.next();
            return Some(out);
        }
        let key = r.read_small_string(SMALL_FIELD_MAX)?;
        r.skip_ws();
        if r.next()? != b':' {
            return None;
        }
        r.skip_ws();
        parse_client_field(&mut r, &key, &mut out)?;
        r.skip_ws();
        match r.next()? {
            b',' => {}
            b'}' => return Some(out),
            _ => return None,
        }
    }
}

fn parse_client_field(r: &mut ChunkReader, key: &str, out: &mut ParsedClientFrame) -> Option<()> {
    match key {
        "kind" if r.peek() == Some(b'"') => out.kind = Some(r.read_small_string(SMALL_FIELD_MAX)?),
        "code" if r.peek() == Some(b'"') => out.code = Some(r.read_small_string(SMALL_FIELD_MAX)?),
        "requestId" if r.peek() == Some(b'"') => out.request_id = r.read_request_id()?,
        "cursor" => out.cursor = Some(r.capture_small_value(CURSOR_FIELD_MAX)?),
        _ => r.skip_value()?,
    }
    Some(())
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
    Ready { seen: u64, frame: WireFrame },
    Failed { seen: u64, code: &'static str },
}

pub(super) fn step_pending_inbound(decoder: &mut Decoder, peer: &mut Peer) -> InboundStep {
    let _ = decoder.step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    if decoder.has_pending_drops_for(peer.wire.owner_id) {
        return InboundStep::Pending;
    }
    let Some(mut pending) = peer.wire.inbound.take() else {
        return InboundStep::None;
    };
    match decoder.step_validate(peer.wire.owner_id, &mut pending.job, &mut peer.budget) {
        ValidateStep::Pending => {
            peer.wire.inbound = Some(pending);
            InboundStep::Pending
        }
        ValidateStep::Err(code) => InboundStep::Failed {
            seen: pending.seen,
            code,
        },
        ValidateStep::Ok(frame) => InboundStep::Ready {
            seen: pending.seen,
            frame,
        },
    }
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
    ClientFrame(WireFrame),
    ControlLine(String),
}

pub(super) fn take_next_peer_input(peer: &mut Peer, now: i64) -> NextLineInput {
    if matches!(peer.stage, Stage::Client(_)) {
        match peer.lines.next_line_chunks(peer.max_line(), now) {
            None => NextLineInput::None,
            Some(Err(_)) => {
                peer.in_marks.pop_front();
                NextLineInput::Invalid
            }
            Some(Ok(chunks)) => {
                peer.seen = peer.in_marks.pop_front().unwrap_or(0);
                NextLineInput::ClientFrame(WireFrame::from_chunks(chunks))
            }
        }
    } else {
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
}

pub(super) fn dispatch_client_frame(
    ep: &mut ConversationEndpoint,
    (id, clock): (u64, &dyn Clock),
    peer: &mut Peer,
    frame: WireFrame,
) {
    let Some(parsed) = parse_client_frame(frame) else {
        return ep.malformed(id, peer, "INVALID_FRAME");
    };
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
