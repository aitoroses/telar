use super::conversation_auth::Binding;
use super::conversation_budget::TURN_ENCODE_CAP;
use super::conversation_delivery::Peer;
use super::conversation_endpoint::ConversationEndpoint;
use super::conversation_focus::run_ack;
use super::conversation_lifecycle::{ClientPhase, FocusPhase};
use super::conversation_packed_id::{PackedBlock, PackedChars, Packer};
use super::conversation_wire::{
    ChunkFinal, ClientPushOutcome, Decoder, FrameEncodeJob, MAX_LINE, client_status_overhead,
    step_pending_control,
};
use super::conversation_wire_frame::{WireFrame, json_escaped_body_len, push_json_escaped_str};
use core::mem;
use core::str::Chars;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::sync::Arc;
use telar_core::world::Clock;
use telar_powers::files::PrefixDrain;

const REQ_CHUNK_BYTES: usize = 16_384;
const STREAM_CHUNK_MAX: usize = 16_384;
const MAX_META_REPLY_BYTES: usize = 2_560;

#[derive(Debug, Clone)]
pub(super) enum ReqData {
    Text(Arc<str>),
    Packed(Arc<PackedBlock>),
}

pub(super) type ReqChunk = (ReqData, usize);

pub(super) enum ReqDataChars<'a> {
    Text(Chars<'a>),
    Packed(PackedChars<'a>),
}

impl Iterator for ReqDataChars<'_> {
    type Item = char;

    fn next(&mut self) -> Option<char> {
        match self {
            Self::Text(it) => it.next(),
            Self::Packed(it) => it.next(),
        }
    }
}

impl ReqData {
    fn utf8_len(&self) -> usize {
        match self {
            Self::Text(s) => s.len(),
            Self::Packed(b) => b.utf8_len(),
        }
    }

    fn chars(&self) -> ReqDataChars<'_> {
        match self {
            Self::Text(s) => ReqDataChars::Text(s.chars()),
            Self::Packed(b) => ReqDataChars::Packed(b.chars()),
        }
    }
}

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
        self.chars().eq(other.chars())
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
        let mut builder = ReqBuilder::new(None);
        builder.push_str(s);
        builder.finish()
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

    fn chars(&self) -> impl Iterator<Item = char> + '_ {
        self.0.chunks.iter().flat_map(|(data, _)| data.chars())
    }

    fn text_at(&self, idx: usize) -> Option<&Arc<str>> {
        match self.0.chunks.get(idx) {
            Some((ReqData::Text(text), _)) => Some(text),
            Some((ReqData::Packed(_), _)) | None => None,
        }
    }

    fn has_packed(&self) -> bool {
        self.0
            .chunks
            .iter()
            .any(|(data, _)| matches!(data, ReqData::Packed(_)))
    }

    pub(super) fn to_string_owned(&self) -> String {
        let mut out = String::with_capacity(self.0.byte_len);
        out.extend(self.chars());
        out
    }

    pub(super) fn eq_str(&self, other: &str) -> bool {
        self.0.byte_len == other.len() && self.chars().eq(other.chars())
    }
}

struct CandidateCursor {
    candidate: RequestId,
    chunk_idx: usize,
    byte_off: usize,
}

impl CandidateCursor {
    fn normalize(&mut self) {
        while let Some(chunk) = self.candidate.text_at(self.chunk_idx) {
            if self.byte_off >= chunk.len() {
                self.chunk_idx = self.chunk_idx.saturating_add(1);
                self.byte_off = 0;
            } else {
                break;
            }
        }
    }

    fn at_end(&mut self) -> bool {
        self.normalize();
        self.chunk_idx >= self.candidate.chunks().len() && self.byte_off == 0
    }
}

enum ReqSinkState {
    Matching(CandidateCursor),
    Building,
}

pub(super) struct ReqBuilder {
    state: ReqSinkState,
    chunks: Vec<ReqChunk>,
    cur: Vec<u8>,
    cur_esc: usize,
    byte_len: usize,
    escaped_len: usize,
    packer: Option<Packer>,
}

impl ReqBuilder {
    pub(super) fn new(candidate: Option<RequestId>) -> Self {
        let state =
            candidate
                .filter(|c| !c.has_packed())
                .map_or(ReqSinkState::Building, |candidate| {
                    ReqSinkState::Matching(CandidateCursor {
                        candidate,
                        chunk_idx: 0,
                        byte_off: 0,
                    })
                });
        Self {
            state,
            chunks: Vec::new(),
            cur: Vec::new(),
            cur_esc: 0,
            byte_len: 0,
            escaped_len: 0,
            packer: None,
        }
    }

    pub(super) fn push_str(&mut self, fragment: &str) {
        if fragment.is_empty() {
            return;
        }
        match &mut self.state {
            ReqSinkState::Building => self.push_building(fragment),
            ReqSinkState::Matching(_) => self.push_matching(fragment),
        }
    }

    fn push_matching(&mut self, fragment: &str) {
        let mut pos = 0_usize;
        while pos < fragment.len() {
            let ReqSinkState::Matching(cursor) = &mut self.state else {
                self.push_building(fragment.get(pos..).unwrap_or_default());
                return;
            };
            cursor.normalize();
            let Some(cand_chunk) = cursor.candidate.text_at(cursor.chunk_idx) else {
                self.diverge_at_candidate_end(fragment.get(pos..).unwrap_or_default());
                return;
            };
            let cand_rem = cand_chunk
                .as_bytes()
                .get(cursor.byte_off..)
                .unwrap_or_default();
            let frag_rem = fragment.as_bytes().get(pos..).unwrap_or_default();
            let cmp_len = cand_rem.len().min(frag_rem.len());
            if let Some(diff) = first_diff(cand_rem, frag_rem, cmp_len) {
                self.diverge_mid_chunk(fragment, pos, diff);
                return;
            }
            cursor.byte_off = cursor.byte_off.saturating_add(cmp_len);
            pos = pos.saturating_add(cmp_len);
        }
    }

    fn diverge_at_candidate_end(&mut self, tail: &str) {
        let ReqSinkState::Matching(cursor) = mem::replace(&mut self.state, ReqSinkState::Building)
        else {
            return;
        };
        self.retain_complete_chunks(&cursor.candidate, cursor.candidate.chunks().len());
        self.start_packing();
        self.push_building(tail);
    }

    fn diverge_mid_chunk(&mut self, fragment: &str, pos: usize, diff: usize) {
        let ReqSinkState::Matching(cursor) = mem::replace(&mut self.state, ReqSinkState::Building)
        else {
            return;
        };
        self.retain_complete_chunks(&cursor.candidate, cursor.chunk_idx);
        if let Some(cand_chunk) = cursor.candidate.text_at(cursor.chunk_idx) {
            let mut shared_end = cursor.byte_off.saturating_add(diff);
            while shared_end > 0 && !cand_chunk.is_char_boundary(shared_end) {
                shared_end = shared_end.saturating_sub(1);
            }
            let shared = cand_chunk.get(..shared_end).unwrap_or_default();
            self.push_building(shared);
        }
        self.start_packing();
        let mut frag_div = pos.saturating_add(diff);
        while frag_div > 0 && !fragment.is_char_boundary(frag_div) {
            frag_div = frag_div.saturating_sub(1);
        }
        self.push_building(fragment.get(frag_div..).unwrap_or_default());
    }

    fn retain_complete_chunks(&mut self, candidate: &RequestId, count: usize) {
        for (data, esc) in candidate.chunks().iter().take(count) {
            self.byte_len = self.byte_len.saturating_add(data.utf8_len());
            self.escaped_len = self.escaped_len.saturating_add(*esc);
            self.chunks.push((data.clone(), *esc));
        }
    }

    fn start_packing(&mut self) {
        self.flush();
        self.packer = Some(Packer::new());
    }

    fn push_building(&mut self, mut text: &str) {
        if let Some(packer) = &mut self.packer {
            packer.push_str(text);
            return;
        }
        while !text.is_empty() {
            if self.cur.len() >= REQ_CHUNK_BYTES {
                self.flush();
            }
            let room = REQ_CHUNK_BYTES.saturating_sub(self.cur.len());
            let take = floor_char_boundary(text, room);
            let step = if take == 0 {
                text.chars().next().map_or(text.len(), char::len_utf8)
            } else {
                take
            };
            let part = text.get(..step).unwrap_or_default();
            self.cur.extend_from_slice(part.as_bytes());
            self.cur_esc = self.cur_esc.saturating_add(json_escaped_body_len(part));
            if self.cur.len() >= REQ_CHUNK_BYTES {
                self.flush();
            }
            text = text.get(step..).unwrap_or_default();
        }
    }

    fn flush(&mut self) {
        if self.cur.is_empty() {
            return;
        }
        let Ok(s) = String::from_utf8(mem::take(&mut self.cur)) else {
            return;
        };
        let bytes = s.len();
        let arc: Arc<str> = Arc::from(s);
        #[cfg(test)]
        super::conversation_allocation_test::identify_payload_slice(arc.as_bytes());
        let esc = mem::take(&mut self.cur_esc);
        self.byte_len = self.byte_len.saturating_add(bytes);
        self.escaped_len = self.escaped_len.saturating_add(esc);
        self.chunks.push((ReqData::Text(arc), esc));
    }

    pub(super) fn finish(mut self) -> RequestId {
        if let ReqSinkState::Matching(mut cursor) =
            mem::replace(&mut self.state, ReqSinkState::Building)
        {
            if cursor.at_end() {
                return cursor.candidate;
            }
            self.retain_complete_chunks(&cursor.candidate, cursor.chunk_idx);
            if cursor.byte_off > 0
                && let Some(cand_chunk) = cursor.candidate.text_at(cursor.chunk_idx)
            {
                let prefix = cand_chunk.get(..cursor.byte_off).unwrap_or_default();
                self.push_building(prefix);
            }
        }
        self.flush();
        if let Some(packer) = self.packer.take() {
            for block in packer.finish() {
                self.byte_len = self.byte_len.saturating_add(block.utf8_len());
                self.escaped_len = self.escaped_len.saturating_add(block.escaped_len());
                self.chunks
                    .push((ReqData::Packed(Arc::clone(&block)), block.escaped_len()));
            }
        }
        RequestId(Arc::new(RequestIdInner {
            chunks: self.chunks,
            byte_len: self.byte_len,
            escaped_len: self.escaped_len,
        }))
    }
}

fn first_diff(a: &[u8], b: &[u8], len: usize) -> Option<usize> {
    let sa = a.get(..len)?;
    let sb = b.get(..len)?;
    sa.iter().zip(sb.iter()).position(|(x, y)| x != y)
}

fn floor_char_boundary(s: &str, max: usize) -> usize {
    let mut end = max.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    end
}

pub(super) struct ParsedClientFrame {
    pub(super) kind: String,
    pub(super) request_id: RequestId,
    pub(super) cursor: Option<Value>,
    pub(super) code: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InboundState {
    Streaming,
    EarlyInvalid,
}

pub(super) struct PendingClientLine {
    pub(super) id: u64,
    pub(super) binding: Binding,
    pub(super) expected_epoch: String,
    started_ms: i64,
    wire_bytes: usize,
    utf8_carry: [u8; 4],
    utf8_carry_len: usize,
    pub(super) req_builder: ReqBuilder,
    pub(super) staged: bool,
    state: InboundState,
}

impl PendingClientLine {
    fn new(
        id: u64,
        binding: Binding,
        expected_epoch: String,
        started_ms: i64,
        candidate: Option<RequestId>,
    ) -> Self {
        Self {
            id,
            binding,
            expected_epoch,
            started_ms,
            wire_bytes: 0,
            utf8_carry: [0; 4],
            utf8_carry_len: 0,
            req_builder: ReqBuilder::new(candidate),
            staged: false,
            state: InboundState::Streaming,
        }
    }

    pub(super) const fn stale(&self, now_ms: i64, limit_ms: i64) -> bool {
        now_ms.saturating_sub(self.started_ms) > limit_ms
    }

    #[cfg(test)]
    pub(super) const fn wire_bytes(&self) -> usize {
        self.wire_bytes
    }

    fn mark_early_invalid(&mut self) {
        self.state = InboundState::EarlyInvalid;
        self.utf8_carry_len = 0;
        self.req_builder = ReqBuilder::new(None);
    }

    fn decode_utf8_chunk<'a>(
        &mut self,
        raw: &'a [u8],
        finality: ChunkFinal,
    ) -> Option<Cow<'a, str>> {
        if self.utf8_carry_len == 0 {
            return self.decode_utf8_direct(raw, finality);
        }
        let mut combined = Vec::with_capacity(self.utf8_carry_len.saturating_add(raw.len()));
        combined.extend_from_slice(self.utf8_carry.get(..self.utf8_carry_len)?);
        combined.extend_from_slice(raw);
        self.utf8_carry_len = 0;
        let valid_len = self.split_utf8_tail(&combined, finality)?;
        combined.truncate(valid_len);
        String::from_utf8(combined).ok().map(Cow::Owned)
    }

    fn decode_utf8_direct<'a>(
        &mut self,
        raw: &'a [u8],
        finality: ChunkFinal,
    ) -> Option<Cow<'a, str>> {
        let valid_len = self.split_utf8_tail(raw, finality)?;
        str::from_utf8(raw.get(..valid_len)?)
            .ok()
            .map(Cow::Borrowed)
    }

    fn split_utf8_tail(&mut self, bytes: &[u8], finality: ChunkFinal) -> Option<usize> {
        match str::from_utf8(bytes) {
            Ok(_) => Some(bytes.len()),
            Err(err) if err.error_len().is_none() && finality == ChunkFinal::More => {
                let valid = err.valid_up_to();
                let tail = bytes.get(valid..)?;
                if tail.len() >= 4 {
                    return None;
                }
                self.utf8_carry.get_mut(..tail.len())?.copy_from_slice(tail);
                self.utf8_carry_len = tail.len();
                Some(valid)
            }
            Err(_) => None,
        }
    }
}

pub(super) enum ClientInboundStep {
    Idle,
    Progress,
    Ready(ParsedClientFrame),
    Failed(&'static str),
}

struct PeerCandidate {
    binding: Binding,
    candidate: Option<RequestId>,
    epoch: String,
}

fn capture_peer_candidate(peer: &Peer) -> Option<PeerCandidate> {
    let c = peer.stage.client()?;
    let (candidate, epoch) = match &c.phase {
        ClientPhase::AwaitAck {
            request, cursor, ..
        } => (Some(request.clone()), extract_epoch(cursor)),
        ClientPhase::Ready {
            focus: Some(FocusPhase::AwaitAck {
                request, cursor, ..
            }),
            ..
        } => (Some(RequestId::from_str(request)), extract_epoch(cursor)),
        ClientPhase::Unregistered
        | ClientPhase::PendingRoute { .. }
        | ClientPhase::Paging { .. }
        | ClientPhase::VerifyingAck { .. }
        | ClientPhase::Ready { .. } => (c.register_request().cloned(), String::new()),
    };
    Some(PeerCandidate {
        binding: c.binding.clone(),
        candidate,
        epoch,
    })
}

fn extract_epoch(cursor: &Value) -> String {
    cursor
        .get("epoch")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn drain_limit_for_budget(pending: &PendingClientLine, peer: &Peer) -> usize {
    if pending.state == InboundState::EarlyInvalid {
        return STREAM_CHUNK_MAX;
    }
    let fixed = client_status_overhead(&pending.binding, &pending.expected_epoch);
    let rem = peer.budget.encode_rem();
    let meta_reserve = if peer.lines.has_line() {
        MAX_META_REPLY_BYTES
    } else {
        0
    };
    let min_need = fixed.saturating_add(8).saturating_add(meta_reserve);
    if rem < min_need {
        return 0;
    }
    let avail = rem
        .saturating_sub(fixed)
        .saturating_sub(meta_reserve)
        .saturating_sub(4);
    (avail / 2).min(STREAM_CHUNK_MAX)
}

fn parse_client_meta(
    meta_json: Option<&str>,
    expected_epoch: &str,
    request_id: RequestId,
) -> Option<ParsedClientFrame> {
    let val: Value = serde_json::from_str(meta_json?).ok()?;
    let kind = val.get("kind")?.as_str()?.to_owned();
    let code = val
        .get("code")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let cursor = val
        .get("cursor")
        .and_then(|c| decode_meta_cursor(c, expected_epoch));
    Some(ParsedClientFrame {
        kind,
        request_id,
        cursor,
        code,
    })
}

fn decode_meta_cursor(cursor: &Value, expected_epoch: &str) -> Option<Value> {
    let offset = cursor.get("offset")?.clone();
    if cursor.get("matched").and_then(Value::as_bool) == Some(true) {
        return Some(json!({ "epoch": expected_epoch, "offset": offset }));
    }
    let epoch = cursor.get("epoch")?.as_str()?;
    Some(json!({ "epoch": epoch, "offset": offset }))
}

fn step_early_invalid_drain(
    pending: &mut PendingClientLine,
    peer: &mut Peer,
    now: i64,
) -> Option<ClientInboundStep> {
    let drain = peer.lines.drain_prefix(STREAM_CHUNK_MAX, now)?;
    let (raw, finality) = match drain {
        PrefixDrain::Chunk(b) => (b, ChunkFinal::More),
        PrefixDrain::LineEnd(b) => (b, ChunkFinal::Final),
    };
    pending.wire_bytes = pending.wire_bytes.saturating_add(raw.len());
    if pending.wire_bytes > MAX_LINE {
        return Some(ClientInboundStep::Failed("INVALID_FRAME"));
    }
    if finality == ChunkFinal::Final {
        peer.seen = peer.in_marks.pop_front().unwrap_or(0);
        return Some(ClientInboundStep::Failed("INVALID_FRAME"));
    }
    None
}

fn handle_utf8_failure(
    decoder: &mut Decoder,
    peer: &mut Peer,
    pending: &mut PendingClientLine,
    finality: ChunkFinal,
) -> Option<ClientInboundStep> {
    if pending.staged {
        pending.staged = false;
        decoder.retire_id(peer.wire.owner_id, &pending.binding.seat, pending.id);
    }
    if finality == ChunkFinal::Final {
        peer.seen = peer.in_marks.pop_front().unwrap_or(0);
        return Some(ClientInboundStep::Failed("INVALID_FRAME"));
    }
    pending.mark_early_invalid();
    None
}

fn apply_client_push_outcome(
    peer: &mut Peer,
    pending: &mut PendingClientLine,
    finality: ChunkFinal,
    outcome: ClientPushOutcome,
) -> Option<ClientInboundStep> {
    match outcome {
        ClientPushOutcome::Pending => None,
        ClientPushOutcome::Ok(meta) => {
            peer.seen = peer.in_marks.pop_front().unwrap_or(0);
            let req = mem::replace(&mut pending.req_builder, ReqBuilder::new(None)).finish();
            parse_client_meta(meta.as_deref(), &pending.expected_epoch, req)
                .map_or(Some(ClientInboundStep::Failed("INVALID_FRAME")), |parsed| {
                    Some(ClientInboundStep::Ready(parsed))
                })
        }
        ClientPushOutcome::Err(code) => {
            if finality == ChunkFinal::Final {
                peer.seen = peer.in_marks.pop_front().unwrap_or(0);
                return Some(ClientInboundStep::Failed(code));
            }
            pending.mark_early_invalid();
            None
        }
        ClientPushOutcome::Fault => {
            if finality == ChunkFinal::Final {
                peer.seen = peer.in_marks.pop_front().unwrap_or(0);
            }
            Some(ClientInboundStep::Failed("INVALID_FRAME"))
        }
    }
}

fn step_one_client_chunk(
    decoder: &mut Decoder,
    peer: &mut Peer,
    pending: &mut PendingClientLine,
    now: i64,
) -> Option<ClientInboundStep> {
    if pending.state == InboundState::EarlyInvalid {
        return step_early_invalid_drain(pending, peer, now);
    }
    let max_take = drain_limit_for_budget(pending, peer);
    if max_take == 0 {
        let retry_fresh = peer.budget.encode_rem() < TURN_ENCODE_CAP;
        return Some(if retry_fresh {
            ClientInboundStep::Progress
        } else {
            ClientInboundStep::Failed("INVALID_FRAME")
        });
    }
    let drain = peer.lines.drain_prefix(max_take, now)?;
    let (raw, finality) = match drain {
        PrefixDrain::Chunk(b) => (b, ChunkFinal::More),
        PrefixDrain::LineEnd(b) => (b, ChunkFinal::Final),
    };
    pending.wire_bytes = pending.wire_bytes.saturating_add(raw.len());
    if pending.wire_bytes > MAX_LINE || (finality == ChunkFinal::Final && pending.wire_bytes == 0) {
        if pending.staged {
            pending.staged = false;
            decoder.retire_id(peer.wire.owner_id, &pending.binding.seat, pending.id);
        }
        if finality == ChunkFinal::Final {
            peer.seen = peer.in_marks.pop_front().unwrap_or(0);
        }
        return Some(ClientInboundStep::Failed("INVALID_FRAME"));
    }
    let Some(text) = pending.decode_utf8_chunk(&raw, finality) else {
        return handle_utf8_failure(decoder, peer, pending, finality);
    };
    if finality == ChunkFinal::More && text.is_empty() {
        return None;
    }
    let outcome = decoder.push_client_chunk(
        peer.wire.owner_id,
        pending,
        (&text, finality),
        &mut peer.budget,
    );
    apply_client_push_outcome(peer, pending, finality, outcome)
}

pub(super) fn step_client_inbound(
    decoder: &mut Decoder,
    peer: &mut Peer,
    now: i64,
) -> ClientInboundStep {
    let _ = decoder.step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    if decoder.has_pending_drops_for(peer.wire.owner_id) {
        return ClientInboundStep::Progress;
    }
    let mut pending = if let Some(p) = peer.wire.inbound.take() {
        p
    } else {
        if peer.lines.buffered() == 0 {
            return ClientInboundStep::Idle;
        }
        let Some(cand) = capture_peer_candidate(peer) else {
            return ClientInboundStep::Idle;
        };
        let started = peer.lines.started_ms().unwrap_or(now);
        PendingClientLine::new(
            decoder.next_id(),
            cand.binding,
            cand.epoch,
            started,
            cand.candidate,
        )
    };
    let mut progressed = false;
    for _ in 0..64 {
        if peer.lines.buffered() == 0 {
            peer.wire.inbound = Some(pending);
            return if progressed {
                ClientInboundStep::Progress
            } else {
                ClientInboundStep::Idle
            };
        }
        progressed = true;
        if let Some(done) = step_one_client_chunk(decoder, peer, &mut pending, now) {
            if matches!(done, ClientInboundStep::Progress) {
                peer.wire.inbound = Some(pending);
            }
            return done;
        }
    }
    peer.wire.inbound = Some(pending);
    ClientInboundStep::Progress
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

pub(super) enum ControlLineInput {
    None,
    Invalid,
    Line(String),
}

pub(super) fn take_control_line(peer: &mut Peer, now: i64) -> ControlLineInput {
    match peer.lines.next_line(peer.max_line(), now) {
        None => ControlLineInput::None,
        Some(Err(_)) => {
            peer.in_marks.pop_front();
            ControlLineInput::Invalid
        }
        Some(Ok(line)) => {
            peer.seen = peer.in_marks.pop_front().unwrap_or(0);
            ControlLineInput::Line(line)
        }
    }
}

pub(super) fn dispatch_client_frame(
    ep: &mut ConversationEndpoint,
    (id, clock): (u64, &dyn Clock),
    peer: &mut Peer,
    parsed: ParsedClientFrame,
) {
    match parsed.kind.as_str() {
        "register" => {
            ep.register((peer, clock), parsed.request_id, parsed.cursor.as_ref());
        }
        "ack" => {
            run_ack(
                ep,
                (id, clock),
                peer,
                &parsed.request_id,
                parsed.cursor.as_ref(),
            );
        }
        "error" => {
            let code = parsed.code.as_deref().unwrap_or("");
            ep.client_error(peer, &parsed.request_id, code);
        }
        _ => ep.reply_error(peer, &parsed.request_id, "CAPABILITY_UNAVAILABLE"),
    }
}
