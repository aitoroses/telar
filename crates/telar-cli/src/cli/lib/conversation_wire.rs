use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe::{self, SeatGuard};
use super::conversation_delivery::{OwnedFrameTag, Peer, WitnessMode};
use super::conversation_endpoint::{ConversationEndpoint, Page};
use super::conversation_history_index::HistoryMetrics;
use super::conversation_json_writer::{JsonWriter, WriteStep};
use super::conversation_lifecycle::{PageKind, Stage, apply_offered_page};
use super::sdk::sdk_js_modules;
use core::mem;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
use telar_core::world::Clock;
use telar_js::{JsPlugin, Limits, VerifiedModule};

pub(super) const MAX_LINE: usize = 1_048_576;
const RESP_RESERVE: usize = 64;
const ENTRY: &str = concat!(
    "import { decodeConversationFrame } from \"telar/conversation.js\";\n",
    "const BUFS = new Map();\n",
    "const MAX_BUFS = 64;\n",
    "export const push = (chunk, meta) => {\n",
    "  const id = String(meta.id);\n",
    "  let prev = BUFS.get(id);\n",
    "  if (prev === undefined) {\n",
    "    if (BUFS.size >= MAX_BUFS) return { ok: false, code: \"INVALID_FRAME\" };\n",
    "    prev = \"\";\n",
    "  }\n",
    "  const next = prev + chunk;\n",
    "  if (next.length > meta.max) {\n",
    "    BUFS.delete(id);\n",
    "    return { ok: false, code: \"INVALID_FRAME\" };\n",
    "  }\n",
    "  if (!meta.final) {\n",
    "    BUFS.set(id, next);\n",
    "    return { ok: true, pending: true };\n",
    "  }\n",
    "  BUFS.delete(id);\n",
    "  const r = decodeConversationFrame(next, meta);\n",
    "  return r.ok ? { ok: true } : { ok: false, code: r.code };\n",
    "};\n",
    "export const dropBuf = (_unused, meta) => {\n",
    "  BUFS.delete(String(meta.id));\n",
    "  return { ok: true };\n",
    "};\n",
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WireDirection {
    ClientToHost,
    HostToClient,
}

impl WireDirection {
    const fn as_str(self) -> &'static str {
        match self {
            Self::ClientToHost => "client-to-host",
            Self::HostToClient => "host-to-client",
        }
    }
}

pub(super) struct WireValidateJob {
    id: u64,
    line: String,
    pos: usize,
    binding: Binding,
    direction: WireDirection,
    staged: bool,
}

impl WireValidateJob {
    pub(super) const fn new(
        id: u64,
        line: String,
        binding: Binding,
        direction: WireDirection,
    ) -> Self {
        Self {
            id,
            line,
            pos: 0,
            binding,
            direction,
            staged: false,
        }
    }

    pub(super) const fn line_len(&self) -> usize {
        self.line.len()
    }
}

pub(super) enum ValidateStep {
    Pending,
    Ok(String),
    Err(String),
}

pub(super) enum FrameEncodeJob {
    Encoding {
        id: u64,
        writer: JsonWriter,
        binding: Binding,
    },
    Validating(WireValidateJob),
}

impl FrameEncodeJob {
    pub(super) fn from_body(id: u64, binding: &Binding, kind: &str, body: &Value) -> Option<Self> {
        let mut frame = json!({ "format": "telar.conversation/1", "kind": kind });
        let head = serde_json::to_value(binding).ok()?;
        let fields = head.as_object()?.iter().chain(body.as_object()?.iter());
        let obj = frame.as_object_mut()?;
        obj.extend(fields.map(|(k, v)| (k.clone(), v.clone())));
        Some(Self::Encoding {
            id,
            writer: JsonWriter::new_value(frame, MAX_LINE),
            binding: binding.clone(),
        })
    }

    pub(super) const fn from_pre_encoded(id: u64, binding: Binding, line: String) -> Self {
        Self::Validating(WireValidateJob::new(
            id,
            line,
            binding,
            WireDirection::HostToClient,
        ))
    }
}

pub(super) struct PendingInbound {
    pub(super) job: WireValidateJob,
    pub(super) seen: u64,
}

pub(super) struct PendingOffer {
    pub(super) job: FrameEncodeJob,
    pub(super) op_id: u64,
    pub(super) request: String,
    pub(super) kind: PageKind,
    pub(super) cursor: Value,
    pub(super) complete: bool,
    pub(super) deadline: i64,
}

pub(super) struct PendingFocusLead {
    pub(super) job: FrameEncodeJob,
    pub(super) tag: OwnedFrameTag,
    pub(super) op_id: u64,
    pub(super) request: String,
    pub(super) first: Page,
}

#[derive(Default)]
pub(super) struct PeerWireState {
    pub(super) owner_id: u64,
    pub(super) inbound: Option<PendingInbound>,
    pub(super) control: VecDeque<FrameEncodeJob>,
    pub(super) activities: VecDeque<(FrameEncodeJob, OwnedFrameTag)>,
    pub(super) offer: Option<Box<PendingOffer>>,
    pub(super) focus_lead: Option<Box<PendingFocusLead>>,
    #[cfg(test)]
    pub(super) closing_seat: Option<String>,
}

impl PeerWireState {
    pub(super) fn has_pending(&self) -> bool {
        self.inbound.is_some()
            || !self.control.is_empty()
            || !self.activities.is_empty()
            || self.offer.is_some()
            || self.focus_lead.is_some()
    }

    pub(super) fn has_pending_control(&self) -> bool {
        !self.control.is_empty()
    }
}

struct WireDropObligation {
    owner_id: u64,
    #[cfg(test)]
    seat: String,
    buf_id: u64,
}

pub(super) struct Decoder {
    plugin: JsPlugin,
    next_id: u64,
    pending_drops: VecDeque<WireDropObligation>,
}

const fn decimal_len(mut n: u64) -> usize {
    let mut digits = 1_usize;
    while n >= 10 {
        n /= 10;
        digits = digits.saturating_add(1);
    }
    digits
}

fn json_quoted_len(s: &str) -> usize {
    let mut len = 2_usize;
    for b in s.bytes() {
        let add = match b {
            b'"' | b'\\' | 0x08 | 0x0c | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
        len = len.saturating_add(add);
    }
    len
}

fn meta_json_len_upper(id: u64, max: usize, binding: &Binding, dir: WireDirection) -> usize {
    let max_u64 = u64::try_from(max).unwrap_or(u64::MAX);
    98_usize
        .saturating_add(json_quoted_len(&binding.generation))
        .saturating_add(json_quoted_len(&binding.instance))
        .saturating_add(json_quoted_len(&binding.seat))
        .saturating_add(json_quoted_len(&binding.surface))
        .saturating_add(json_quoted_len(dir.as_str()))
        .saturating_add(decimal_len(id))
        .saturating_add(decimal_len(max_u64))
}

const fn drop_meta_len(buf_id: u64) -> usize {
    8_usize.saturating_add(decimal_len(buf_id))
}

const fn utf8_floor_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    end
}

fn parse_validate_reply(reply: Result<String, telar_js::JsError>) -> (usize, Result<(), String>) {
    let resp_len = reply
        .as_ref()
        .map_or_else(|e| e.to_string().len(), String::len);
    let parsed: Value = reply
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or(Value::Null);
    if parsed.get("ok") == Some(&Value::Bool(true)) {
        (resp_len, Ok(()))
    } else {
        let code = parsed
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("INVALID_FRAME")
            .to_owned();
        (resp_len, Err(code))
    }
}

impl Decoder {
    pub(super) fn load() -> Result<Self, String> {
        Self::load_entry(ENTRY)
    }

    fn load_entry(entry: &str) -> Result<Self, String> {
        let unavailable = |e: String| format!("CONVERSATION_UNAVAILABLE: {e}");
        let hash = Sha256Hex::new(sha256_bytes_hex(entry.as_bytes()))
            .map_err(|e| unavailable(e.to_string()))?;
        let module = VerifiedModule::from_bytes(entry.as_bytes(), &hash)
            .map_err(|e| unavailable(e.to_string()))?;
        let modules = sdk_js_modules().map_err(unavailable)?;
        let plugin = JsPlugin::load_with_modules(&module, modules, Limits::standard(), || false)
            .map_err(|e| unavailable(e.to_string()))?;
        Ok(Self {
            plugin,
            next_id: 0,
            pending_drops: VecDeque::new(),
        })
    }

    pub(super) const fn next_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    pub(super) fn retire_job(&mut self, owner_id: u64, seat: &str, job: &mut WireValidateJob) {
        if !job.staged {
            return;
        }
        job.staged = false;
        #[cfg(not(test))]
        let _ = seat;
        self.pending_drops.push_back(WireDropObligation {
            owner_id,
            #[cfg(test)]
            seat: seat.to_owned(),
            buf_id: job.id,
        });
    }

    pub(super) fn retire_encode_job(
        &mut self,
        owner_id: u64,
        seat: &str,
        job: &mut FrameEncodeJob,
    ) {
        if let FrameEncodeJob::Validating(v) = job {
            self.retire_job(owner_id, seat, v);
        }
    }

    fn attempt_drop_buf(&mut self, buf_id: u64, budget: &mut TurnBudget) -> Option<bool> {
        let need = drop_meta_len(buf_id).saturating_add(RESP_RESERVE);
        if budget.encode_rem() < need {
            return None;
        }
        let meta = json!({ "id": buf_id }).to_string();
        let reply = self.plugin.call_raw_str("dropBuf", "", &meta, || false);
        let (resp_bytes, outcome) = parse_validate_reply(reply);
        let total = meta.len().saturating_add(resp_bytes);
        budget.charge_encode(total);
        #[cfg(test)]
        observe::record_encode(total);
        Some(outcome.is_ok())
    }

    pub(super) fn step_owner_drops(&mut self, owner_id: u64, budget: &mut TurnBudget) -> usize {
        let mut work = 0_usize;
        let count = self.pending_drops.len();
        for _ in 0..count {
            let Some(ob) = self.pending_drops.pop_front() else {
                break;
            };
            if ob.owner_id != owner_id {
                self.pending_drops.push_back(ob);
                continue;
            }
            match self.attempt_drop_buf(ob.buf_id, budget) {
                Some(true) => work = work.saturating_add(1),
                Some(false) => {
                    work = work.saturating_add(1);
                    self.pending_drops.push_back(ob);
                    break;
                }
                None => {
                    self.pending_drops.push_front(ob);
                    break;
                }
            }
        }
        work
    }

    pub(super) fn service_retired_drops(&mut self, active_peers: &BTreeSet<u64>) -> usize {
        let mut budgets: BTreeMap<u64, TurnBudget> = BTreeMap::new();
        let mut stalled: BTreeSet<u64> = BTreeSet::new();
        let mut work = 0_usize;
        let count = self.pending_drops.len();
        for _ in 0..count {
            let Some(ob) = self.pending_drops.pop_front() else {
                break;
            };
            if active_peers.contains(&ob.owner_id) || stalled.contains(&ob.owner_id) {
                self.pending_drops.push_back(ob);
                continue;
            }
            let budget = budgets.entry(ob.owner_id).or_insert_with(TurnBudget::fresh);
            #[cfg(test)]
            let seat_key = format!("{}:wire-{}", ob.seat, ob.owner_id);
            #[cfg(test)]
            let _guard = SeatGuard::enter(Some(seat_key.as_str()));
            match self.attempt_drop_buf(ob.buf_id, budget) {
                Some(true) => work = work.saturating_add(1),
                Some(false) => {
                    work = work.saturating_add(1);
                    stalled.insert(ob.owner_id);
                    self.pending_drops.push_back(ob);
                }
                None => {
                    stalled.insert(ob.owner_id);
                    self.pending_drops.push_back(ob);
                }
            }
        }
        work
    }

    pub(super) fn step_validate(
        &mut self,
        job: &mut WireValidateJob,
        budget: &mut TurnBudget,
    ) -> ValidateStep {
        let meta_upper = meta_json_len_upper(job.id, MAX_LINE, &job.binding, job.direction);
        let fixed = meta_upper.saturating_add(RESP_RESERVE);
        let avail = budget.encode_rem();
        if avail <= fixed {
            return ValidateStep::Pending;
        }
        let max_chunk = avail.saturating_sub(fixed);
        let rem_str = job.line.get(job.pos..).unwrap_or_default();
        let take = utf8_floor_boundary(rem_str, max_chunk);
        if take == 0 && !rem_str.is_empty() {
            return ValidateStep::Pending;
        }
        let end = job.pos.saturating_add(take);
        let is_final = end >= job.line.len();
        let chunk = job.line.get(job.pos..end).unwrap_or_default();
        let meta = json!({
            "id": job.id,
            "max": MAX_LINE,
            "final": is_final,
            "binding": &job.binding,
            "direction": job.direction.as_str(),
        })
        .to_string();
        let req_bytes = chunk.len().saturating_add(meta.len());
        let reply = self.plugin.call_raw_str("push", chunk, &meta, || false);
        let (resp_bytes, outcome) = parse_validate_reply(reply);
        budget.charge_encode(req_bytes.saturating_add(resp_bytes));
        #[cfg(test)]
        observe::record_encode(req_bytes.saturating_add(resp_bytes));
        job.pos = end;
        job.staged = !is_final;
        match outcome {
            Ok(()) if is_final => ValidateStep::Ok(mem::take(&mut job.line)),
            Ok(()) => ValidateStep::Pending,
            Err(code) => {
                job.staged = false;
                ValidateStep::Err(code)
            }
        }
    }

    fn step_encoding_phase(
        job: &mut FrameEncodeJob,
        budget: &mut TurnBudget,
    ) -> Option<ValidateStep> {
        let FrameEncodeJob::Encoding {
            id,
            writer,
            binding,
        } = job
        else {
            return None;
        };
        let mut metrics = HistoryMetrics::default();
        let bytes = match writer.step(budget, &mut metrics) {
            WriteStep::Pending => return Some(ValidateStep::Pending),
            WriteStep::Overflow | WriteStep::SoftLimit => {
                return Some(ValidateStep::Err(String::from("INVALID_FRAME")));
            }
            WriteStep::Done(bytes) => bytes,
        };
        let Ok(line) = String::from_utf8(bytes) else {
            return Some(ValidateStep::Err(String::from("INVALID_FRAME")));
        };
        let val = WireValidateJob::new(*id, line, binding.clone(), WireDirection::HostToClient);
        *job = FrameEncodeJob::Validating(val);
        None
    }

    pub(super) fn step_encode(
        &mut self,
        job: &mut FrameEncodeJob,
        budget: &mut TurnBudget,
    ) -> ValidateStep {
        if let Some(early) = Self::step_encoding_phase(job, budget) {
            return early;
        }
        match job {
            FrameEncodeJob::Validating(v) => self.step_validate(v, budget),
            FrameEncodeJob::Encoding { .. } => ValidateStep::Pending,
        }
    }

    #[cfg(test)]
    pub(super) fn encode(&mut self, binding: &Binding, kind: &str, body: &Value) -> Option<String> {
        let id = self.next_id();
        let mut job = FrameEncodeJob::from_body(id, binding, kind, body)?;
        for _ in 0..32 {
            let mut budget = TurnBudget::fresh();
            match self.step_encode(&mut job, &mut budget) {
                ValidateStep::Ok(line) => return Some(line),
                ValidateStep::Err(_) => return None,
                ValidateStep::Pending => {}
            }
        }
        None
    }
}

fn peer_wire_seat(peer: &Peer) -> String {
    if let Some(c) = peer.stage.client() {
        return c.binding.seat.clone();
    }
    #[cfg(test)]
    if let Some(seat) = &peer.wire.closing_seat {
        return seat.clone();
    }
    format!("peer-{}", peer.wire.owner_id)
}

pub(super) fn retire_peer_ready_upsert(decoder: &mut Decoder, peer: &mut Peer) {
    let owner_id = peer.wire.owner_id;
    let seat = peer_wire_seat(peer);
    if let Stage::Client(c) = &mut peer.stage
        && let Some(ReadyUpsert::Validating(mut u)) = c.ready_upsert.take()
    {
        decoder.retire_job(owner_id, &seat, &mut u);
    }
}

pub(super) fn clear_peer_non_control_wire(decoder: &mut Decoder, peer: &mut Peer) {
    let owner_id = peer.wire.owner_id;
    let seat = peer_wire_seat(peer);
    if let Some(mut p) = peer.wire.inbound.take() {
        decoder.retire_job(owner_id, &seat, &mut p.job);
    }
    while let Some((mut j, _)) = peer.wire.activities.pop_front() {
        decoder.retire_encode_job(owner_id, &seat, &mut j);
    }
    if let Some(mut o) = peer.wire.offer.take() {
        decoder.retire_encode_job(owner_id, &seat, &mut o.job);
    }
    if let Some(mut f) = peer.wire.focus_lead.take() {
        decoder.retire_encode_job(owner_id, &seat, &mut f.job);
    }
    retire_peer_ready_upsert(decoder, peer);
}

pub(super) fn clear_peer_all_wire(decoder: &mut Decoder, peer: &mut Peer) {
    let owner_id = peer.wire.owner_id;
    let seat = peer_wire_seat(peer);
    clear_peer_non_control_wire(decoder, peer);
    while let Some(mut c) = peer.wire.control.pop_front() {
        decoder.retire_encode_job(owner_id, &seat, &mut c);
    }
}

pub(super) fn clear_peer_focus_wire(decoder: &mut Decoder, peer: &mut Peer, request: &str) {
    let owner_id = peer.wire.owner_id;
    let seat = peer_wire_seat(peer);
    if peer
        .wire
        .focus_lead
        .as_ref()
        .is_some_and(|f| f.request == request)
        && let Some(mut f) = peer.wire.focus_lead.take()
    {
        decoder.retire_encode_job(owner_id, &seat, &mut f.job);
    }
    if peer
        .wire
        .offer
        .as_ref()
        .is_some_and(|o| o.kind == PageKind::Focus && o.request == request)
        && let Some(mut o) = peer.wire.offer.take()
    {
        decoder.retire_encode_job(owner_id, &seat, &mut o.job);
    }
}

pub(super) fn step_pending_control(ep: &mut ConversationEndpoint, peer: &mut Peer) -> usize {
    let mut work = 0_usize;
    while !peer.dead {
        let Some(mut job) = peer.wire.control.pop_front() else {
            break;
        };
        work = work.saturating_add(1);
        match ep.decoder.step_encode(&mut job, &mut peer.budget) {
            ValidateStep::Pending => {
                peer.wire.control.push_front(job);
                break;
            }
            ValidateStep::Ok(line) => {
                let _ = peer.queue_control(&line);
            }
            ValidateStep::Err(_) => {}
        }
    }
    work
}

pub(super) fn queue_error_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    binding: &Binding,
    body: &Value,
) {
    let id = ep.decoder.next_id();
    if let Some(job) = FrameEncodeJob::from_body(id, binding, "error", body) {
        peer.wire.control.push_back(job);
        let _ = step_pending_control(ep, peer);
    }
}

pub(super) fn queue_activity_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    binding: &Binding,
    activity: &Value,
    tag: OwnedFrameTag,
) {
    let id = ep.decoder.next_id();
    if let Some(job) = FrameEncodeJob::from_body(id, binding, "activity", activity) {
        peer.wire.activities.push_back((job, tag));
    }
}

pub(super) fn step_pending_activities(ep: &mut ConversationEndpoint, peer: &mut Peer) -> usize {
    let mut work = 0_usize;
    while !peer.dead {
        let Some((mut job, tag)) = peer.wire.activities.pop_front() else {
            break;
        };
        work = work.saturating_add(1);
        match ep.decoder.step_encode(&mut job, &mut peer.budget) {
            ValidateStep::Pending => {
                peer.wire.activities.push_front((job, tag));
                break;
            }
            ValidateStep::Ok(line) => {
                let _ = peer.queue_owned(&line, tag);
            }
            ValidateStep::Err(_) => {}
        }
    }
    work
}

pub(super) fn queue_offer_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (op_id, request, kind): (u64, &str, PageKind),
    page: Page,
    deadline: i64,
) -> usize {
    let Some((binding, _owner)) = peer
        .stage
        .client()
        .and_then(|c| Some((c.binding.clone(), c.owner()?)))
    else {
        return 0;
    };
    let id = ep.decoder.next_id();
    let job = if let Some(pre) = page.encoded_line {
        FrameEncodeJob::from_pre_encoded(id, binding, pre)
    } else {
        let body = json!({
            "requestId": request,
            "cursor": page.cursor,
            "items": page.items,
            "complete": page.complete
        });
        let Some(job) = FrameEncodeJob::from_body(id, &binding, "snapshot", &body) else {
            ep.gap(peer, request);
            return 1;
        };
        job
    };
    peer.wire.offer = Some(Box::new(PendingOffer {
        job,
        op_id,
        request: request.to_owned(),
        kind,
        cursor: page.cursor,
        complete: page.complete,
        deadline,
    }));
    step_pending_offer(ep, peer, None)
}

pub(super) fn step_pending_offer(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    clock: Option<&dyn Clock>,
) -> usize {
    let Some(mut offer) = peer.wire.offer.take() else {
        return 0;
    };
    if let Some(clk) = clock
        && offer.deadline > 0
        && clk.now_utc_ms().as_i64() > offer.deadline
    {
        let seat = peer_wire_seat(peer);
        ep.decoder
            .retire_encode_job(peer.wire.owner_id, &seat, &mut offer.job);
        ep.gap(peer, &offer.request);
        return 1;
    }
    match ep.decoder.step_encode(&mut offer.job, &mut peer.budget) {
        ValidateStep::Pending => {
            peer.wire.offer = Some(offer);
        }
        ValidateStep::Err(_) => {
            ep.gap(peer, &offer.request);
        }
        ValidateStep::Ok(line) => {
            finish_validated_offer(ep, peer, &offer, &line);
        }
    }
    1
}

fn finish_validated_offer(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    offer: &PendingOffer,
    line: &str,
) {
    if !ep.peer_authorized(peer) {
        peer.clear_out();
        peer.dead = true;
        ep.release_peer(peer);
        return;
    }
    let focus = (offer.kind == PageKind::Focus).then(|| (offer.op_id, offer.request.clone()));
    let Some(tag) = peer.client_frame_tag(Some(offer.request.clone()), focus, WitnessMode::Check)
    else {
        return;
    };
    let end = if offer.complete {
        let Some(end) = peer.queue_boundary_owned(line, tag) else {
            return;
        };
        Some(end)
    } else {
        if !peer.queue_owned(line, tag) {
            return;
        }
        None
    };
    apply_offered_page(
        peer,
        (offer.op_id, &offer.request, offer.kind),
        offer.cursor.clone(),
        end,
        offer.deadline,
    );
}

pub(super) fn queue_focus_lead_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (op_id, binding, request): (u64, &Binding, &str),
    tag: OwnedFrameTag,
    first: Page,
) {
    let id = ep.decoder.next_id();
    let body = json!({ "requestId": request });
    let Some(job) = FrameEncodeJob::from_body(id, binding, "focus", &body) else {
        return;
    };
    peer.wire.focus_lead = Some(Box::new(PendingFocusLead {
        job,
        tag,
        op_id,
        request: request.to_owned(),
        first,
    }));
    let _ = step_pending_focus_lead(ep, peer);
}

pub(super) enum ReadyUpsert {
    Validating(WireValidateJob),
    Validated(String),
}

pub(super) enum UpsertQueueOutcome {
    Queued,
    Deferred,
    Failed,
}

pub(super) fn step_ready_upsert_wire(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    request: &str,
    ready: ReadyUpsert,
    (items_rem, bytes_rem, out_limit, turn_items): (usize, usize, usize, usize),
) -> (UpsertQueueOutcome, usize) {
    let line = match ready {
        ReadyUpsert::Validated(line) => line,
        ReadyUpsert::Validating(mut job) => {
            if peer.out_len().saturating_add(job.line_len()) >= out_limit {
                let seat = peer_wire_seat(peer);
                ep.decoder.retire_job(peer.wire.owner_id, &seat, &mut job);
                ep.gap(peer, request);
                return (UpsertQueueOutcome::Failed, 0);
            }
            match ep.decoder.step_validate(&mut job, &mut peer.budget) {
                ValidateStep::Pending => {
                    if let Stage::Client(c) = &mut peer.stage {
                        c.ready_upsert = Some(ReadyUpsert::Validating(job));
                    }
                    return (UpsertQueueOutcome::Deferred, 0);
                }
                ValidateStep::Err(_) => {
                    ep.gap(peer, request);
                    return (UpsertQueueOutcome::Failed, 0);
                }
                ValidateStep::Ok(line) => line,
            }
        }
    };
    let len = line.len();
    if len > bytes_rem && items_rem < turn_items {
        if let Stage::Client(c) = &mut peer.stage {
            c.ready_upsert = Some(ReadyUpsert::Validated(line));
        }
        return (UpsertQueueOutcome::Deferred, 0);
    }
    if peer.out_len().saturating_add(len) >= out_limit {
        ep.gap(peer, request);
        return (UpsertQueueOutcome::Failed, 0);
    }
    let Some(tag) = peer.client_frame_tag(None, None, WitnessMode::Check) else {
        return (UpsertQueueOutcome::Deferred, 0);
    };
    let _ = peer.queue_owned(&line, tag);
    #[cfg(test)]
    observe::record_live_upsert_queued(len);
    (UpsertQueueOutcome::Queued, len)
}

pub(super) enum InboundStep {
    None,
    Pending,
    Ready { seen: u64, line: String },
    Failed { seen: u64, code: String },
}

pub(super) fn step_pending_inbound(decoder: &mut Decoder, peer: &mut Peer) -> InboundStep {
    let _ = decoder.step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    let Some(mut pending) = peer.wire.inbound.take() else {
        return InboundStep::None;
    };
    match decoder.step_validate(&mut pending.job, &mut peer.budget) {
        ValidateStep::Pending => {
            peer.wire.inbound = Some(pending);
            InboundStep::Pending
        }
        ValidateStep::Err(code) => InboundStep::Failed {
            seen: pending.seen,
            code,
        },
        ValidateStep::Ok(line) => InboundStep::Ready {
            seen: pending.seen,
            line,
        },
    }
}

pub(super) fn queue_initial_activity(ep: &mut ConversationEndpoint, peer: &mut Peer) {
    let Some(tag) = peer.client_frame_tag(None, None, WitnessMode::Skip) else {
        return;
    };
    let (binding, shown) = {
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        let shown = ep
            .perms
            .activity
            .get(&c.binding.seat)
            .cloned()
            .unwrap_or_else(|| json!({ "state": "idle" }));
        if c.activity.replace(shown.clone()).as_ref() == Some(&shown) {
            return;
        }
        (c.binding.clone(), shown)
    };
    queue_activity_frame(ep, peer, &binding, &shown, tag);
}

pub(super) fn step_closing_peer(ep: &mut ConversationEndpoint, peer: &mut Peer) -> usize {
    let drop_work = ep
        .decoder
        .step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    let mut work = drop_work.saturating_add(step_pending_control(ep, peer));
    let fl = ep.flush_control(peer);
    work = work.saturating_add(fl.sent);
    let more = !peer.dead && peer.wire.has_pending_control();
    work.saturating_add(usize::from(more))
}

pub(super) enum PreStepWire {
    Stop(usize),
    Continue(usize),
}

pub(super) fn step_wire_before_action(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    clock: &dyn Clock,
) -> PreStepWire {
    let drop_work = ep
        .decoder
        .step_owner_drops(peer.wire.owner_id, &mut peer.budget);
    let work = drop_work.saturating_add(step_pending_activities(ep, peer));
    if !peer.wire.activities.is_empty() || peer.dead {
        return PreStepWire::Stop(work);
    }
    if peer.wire.focus_lead.is_some() {
        return PreStepWire::Stop(work.saturating_add(step_pending_focus_lead(ep, peer)));
    }
    if peer.wire.offer.is_some() {
        return PreStepWire::Stop(work.saturating_add(step_pending_offer(ep, peer, Some(clock))));
    }
    PreStepWire::Continue(work)
}

pub(super) fn step_pending_focus_lead(ep: &mut ConversationEndpoint, peer: &mut Peer) -> usize {
    let Some(mut lead) = peer.wire.focus_lead.take() else {
        return 0;
    };
    match ep.decoder.step_encode(&mut lead.job, &mut peer.budget) {
        ValidateStep::Pending => {
            peer.wire.focus_lead = Some(lead);
            1
        }
        ValidateStep::Err(_) => 1,
        ValidateStep::Ok(line) => {
            if peer.queue_owned(&line, lead.tag) {
                let _ = queue_offer_frame(
                    ep,
                    peer,
                    (lead.op_id, &lead.request, PageKind::Focus),
                    lead.first,
                    0,
                );
            }
            1
        }
    }
}

#[cfg(test)]
#[path = "conversation_wire_test.rs"]
mod tests;
