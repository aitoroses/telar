use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe::{self, SeatGuard};
use super::conversation_delivery::{OwnedFrameTag, Peer, WitnessMode};
use super::conversation_endpoint::{ConversationEndpoint, Page};
use super::conversation_history_index::HistoryMetrics;
use super::conversation_inbound_frame::RequestId;
use super::conversation_inbound_parse::StreamClientParser;
use super::conversation_json_writer::{JsonWriter, WriteStep};
use super::conversation_lifecycle::{PageKind, Stage, apply_offered_page};
use super::conversation_wire_frame::{ValidateCursor, WireFrame};
use super::sdk::sdk_js_modules;
use core::mem;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
use telar_core::world::Clock;
use telar_js::{JsPlugin, Limits, VerifiedModule};

pub(super) const MAX_LINE: usize = 1_048_576;
const CALL_BYTES: usize = size_of::<u64>() + size_of::<i32>();
const ENTRY: &str = r#"
import { decodeConversationFrame } from "telar/conversation.js";
const BUFS = new Map();
const MAX_BUFS = 64;
export const push = (id, chunk, instance, surface, seat, generation, direction, final) => {
  const prev = BUFS.get(id);
  if (prev === undefined && BUFS.size >= MAX_BUFS) return 1;
  const next = (prev ?? "") + chunk;
  if (next.length > 1048576) {
    BUFS.delete(id);
    return 1;
  }
  if (final === "0") {
    BUFS.set(id, next);
    return 0;
  }
  BUFS.delete(id);
  const binding = { instance, surface, seat, generation };
  const r = decodeConversationFrame(next, {binding, direction});
  if (r.ok) return 0;
  switch (r.code) {
    case "UNSUPPORTED_VERSION": return 2;
    case "WRONG_DIRECTION": return 3;
    case "STALE_BINDING": return 4;
    default: return 1;
  }
};
export const dropBuf = id => {
  BUFS.delete(id);
  return 0;
};
"#;

#[cfg(test)]
use observe::record_encode as observe_transport;

#[cfg(not(test))]
const fn observe_transport(_: usize) {}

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
    frame: WireFrame,
    cursor: ValidateCursor,
    binding: Binding,
    direction: WireDirection,
    staged: bool,
}

impl WireValidateJob {
    pub(super) fn new(id: u64, line: String, binding: Binding, direction: WireDirection) -> Self {
        Self::from_frame(id, WireFrame::from_string(line), binding, direction)
    }

    pub(super) const fn from_frame(
        id: u64,
        frame: WireFrame,
        binding: Binding,
        direction: WireDirection,
    ) -> Self {
        Self {
            id,
            frame,
            cursor: ValidateCursor::new(),
            binding,
            direction,
            staged: false,
        }
    }

    pub(super) const fn line_len(&self) -> usize {
        self.frame.len()
    }
}

pub(super) enum ValidateStep {
    Pending,
    Ok(WireFrame),
    Err,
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

    pub(super) const fn from_pre_encoded(id: u64, binding: Binding, frame: WireFrame) -> Self {
        Self::Validating(WireValidateJob::from_frame(
            id,
            frame,
            binding,
            WireDirection::HostToClient,
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InboundEnd {
    More,
    Final,
}

pub(super) struct PendingInbound {
    pub(super) id: u64,
    pub(super) binding: Binding,
    pub(super) staged: bool,
    pub(super) total_bytes: usize,
    pub(super) started_ms: i64,
    pub(super) parser: StreamClientParser,
}

pub(super) struct PendingOffer {
    #[cfg(test)]
    lease: Option<super::conversation_delivery::handoff::FrameLease>,
    pub(super) job: FrameEncodeJob,
    pub(super) op_id: u64,
    pub(super) request: RequestId,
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
    pub(super) drain_before_next: bool,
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
    pub(super) fn has_pending_work(&self, buffered: usize) -> bool {
        (self.inbound.is_some() && buffered > 0)
            || !self.control.is_empty()
            || !self.activities.is_empty()
            || self.offer.is_some()
            || self.focus_lead.is_some()
    }

    pub(super) fn inbound_stale(&self, now_ms: i64, limit_ms: i64) -> bool {
        self.inbound
            .as_ref()
            .is_some_and(|p| now_ms.saturating_sub(p.started_ms) > limit_ms)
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

fn status_overhead(b: &Binding, dir: &str) -> usize {
    [
        b.instance.len(),
        b.surface.len(),
        b.seat.len(),
        b.generation.len(),
        dir.len(),
        1,
    ]
    .into_iter()
    .fold(CALL_BYTES, usize::saturating_add)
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

    pub(super) fn retire_buf(&mut self, owner_id: u64, seat: &str, buf_id: u64) {
        #[cfg(not(test))]
        let _ = seat;
        self.pending_drops.push_back(WireDropObligation {
            owner_id,
            #[cfg(test)]
            seat: seat.to_owned(),
            buf_id,
        });
    }

    pub(super) fn retire_job(&mut self, owner_id: u64, seat: &str, job: &mut WireValidateJob) {
        if !job.staged {
            return;
        }
        job.staged = false;
        self.retire_buf(owner_id, seat, job.id);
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
        if budget.encode_rem() < CALL_BYTES {
            return None;
        }
        budget.charge_encode(CALL_BYTES);
        Some(
            self.plugin
                .call_status("dropBuf", buf_id, &[], observe_transport)
                == Some(0),
        )
    }

    pub(super) fn has_pending_drops_for(&self, owner_id: u64) -> bool {
        self.pending_drops.iter().any(|ob| ob.owner_id == owner_id)
    }

    pub(super) fn has_any_pending_drops(&self) -> bool {
        !self.pending_drops.is_empty()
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
            let _guard = SeatGuard::enter(Some(&ob.seat));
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

    pub(super) fn inbound_chunk_room(b: &Binding, budget: &TurnBudget) -> usize {
        let fixed = status_overhead(b, WireDirection::ClientToHost.as_str());
        budget.encode_rem().saturating_sub(fixed)
    }

    pub(super) fn push_inbound_fragment(
        &mut self,
        owner_id: u64,
        pending: &mut PendingInbound,
        (chunk, end): (&str, InboundEnd),
        budget: &mut TurnBudget,
    ) -> Result<InboundEnd, &'static str> {
        let b = &pending.binding;
        let dir = WireDirection::ClientToHost.as_str();
        let fixed = status_overhead(b, dir);
        let done = end == InboundEnd::Final;
        let fields = [
            chunk,
            &b.instance,
            &b.surface,
            &b.seat,
            &b.generation,
            dir,
            if done { "1" } else { "0" },
        ];
        budget.charge_encode(fixed.saturating_add(chunk.len()));
        let reply = self
            .plugin
            .call_status("push", pending.id, &fields, observe_transport);
        pending.staged = !done;
        match reply {
            Some(0) => Ok(end),
            Some(code @ 1..=4) => {
                pending.staged = false;
                Err(match code {
                    2 => "UNSUPPORTED_VERSION",
                    3 => "WRONG_DIRECTION",
                    4 => "STALE_BINDING",
                    _ => "INVALID_FRAME",
                })
            }
            _ => {
                pending.staged = true;
                self.retire_buf(owner_id, &pending.binding.seat, pending.id);
                pending.staged = false;
                Err("INVALID_FRAME")
            }
        }
    }

    pub(super) fn step_validate(
        &mut self,
        owner_id: u64,
        job: &mut WireValidateJob,
        budget: &mut TurnBudget,
    ) -> ValidateStep {
        for _ in 0..64 {
            let before = budget.encode_rem();
            let step = self.validate_fragment(owner_id, job, budget);
            if !matches!(step, ValidateStep::Pending) || budget.encode_rem() == before {
                return step;
            }
        }
        ValidateStep::Pending
    }

    fn validate_fragment(
        &mut self,
        owner_id: u64,
        job: &mut WireValidateJob,
        budget: &mut TurnBudget,
    ) -> ValidateStep {
        let b = &job.binding;
        let dir = job.direction.as_str();
        let fixed = status_overhead(b, dir);
        let room = budget.encode_rem().saturating_sub(fixed);
        let Some((chunk, done)) = job.cursor.next_chunk(&job.frame, room, budget) else {
            return ValidateStep::Pending;
        };
        let take = chunk.len();
        let fields = [
            chunk,
            &b.instance,
            &b.surface,
            &b.seat,
            &b.generation,
            dir,
            if done { "1" } else { "0" },
        ];
        budget.charge_encode(fixed.saturating_add(take));
        let reply = self
            .plugin
            .call_status("push", job.id, &fields, observe_transport);
        job.staged = !done;
        match reply {
            Some(0) if done => ValidateStep::Ok(mem::take(&mut job.frame)),
            Some(0) => ValidateStep::Pending,
            Some(1..=4) => {
                job.staged = false;
                ValidateStep::Err
            }
            _ => {
                job.staged = true;
                let seat = job.binding.seat.clone();
                self.retire_job(owner_id, &seat, job);
                ValidateStep::Err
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
                return Some(ValidateStep::Err);
            }
            WriteStep::Done(bytes) => bytes,
        };
        let Ok(line) = String::from_utf8(bytes) else {
            return Some(ValidateStep::Err);
        };
        let val = WireValidateJob::new(*id, line, binding.clone(), WireDirection::HostToClient);
        *job = FrameEncodeJob::Validating(val);
        None
    }

    pub(super) fn step_encode(
        &mut self,
        owner_id: u64,
        job: &mut FrameEncodeJob,
        budget: &mut TurnBudget,
    ) -> ValidateStep {
        if let Some(early) = Self::step_encoding_phase(job, budget) {
            return early;
        }
        match job {
            FrameEncodeJob::Validating(v) => self.step_validate(owner_id, v, budget),
            FrameEncodeJob::Encoding { .. } => ValidateStep::Pending,
        }
    }

    #[cfg(test)]
    pub(super) fn encode(&mut self, binding: &Binding, kind: &str, body: &Value) -> Option<String> {
        let id = self.next_id();
        let mut job = FrameEncodeJob::from_body(id, binding, kind, body)?;
        for _ in 0..32 {
            let mut budget = TurnBudget::fresh();
            match self.step_encode(0, &mut job, &mut budget) {
                ValidateStep::Ok(frame) => return Some(frame.into_single_string()),
                ValidateStep::Err => return None,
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
    if let Some(p) = peer.wire.inbound.take()
        && p.staged
    {
        decoder.retire_buf(owner_id, &seat, p.id);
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
        .is_some_and(|o| o.kind == PageKind::Focus && o.request.eq_str(request))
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
        match ep
            .decoder
            .step_encode(peer.wire.owner_id, &mut job, &mut peer.budget)
        {
            ValidateStep::Pending => {
                peer.wire.control.push_front(job);
                break;
            }
            ValidateStep::Ok(frame) => {
                let _ = peer.queue_control_frame(frame);
            }
            ValidateStep::Err => {}
        }
    }
    work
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
        match ep
            .decoder
            .step_encode(peer.wire.owner_id, &mut job, &mut peer.budget)
        {
            ValidateStep::Pending => {
                peer.wire.activities.push_front((job, tag));
                break;
            }
            ValidateStep::Ok(line) => {
                let _ = peer.queue_owned(line, tag);
            }
            ValidateStep::Err => {}
        }
    }
    work
}

pub(super) fn queue_offer_frame(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (op_id, request, kind): (u64, &RequestId, PageKind),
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
    peer.wire.drain_before_next = page.encoded_line.is_some() && !page.complete;
    let job = if let Some(pre) = page.encoded_line {
        FrameEncodeJob::from_pre_encoded(id, binding, *pre)
    } else {
        let req_str = request.to_string_owned();
        let body = json!({
            "requestId": req_str,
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
        #[cfg(test)]
        lease: page.lease,
        job,
        op_id,
        request: request.clone(),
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
    #[cfg(test)]
    if let (Some(lease), FrameEncodeJob::Validating(job)) = (&offer.lease, &offer.job) {
        lease.validating(&job.frame);
    }
    match ep
        .decoder
        .step_encode(peer.wire.owner_id, &mut offer.job, &mut peer.budget)
    {
        ValidateStep::Pending => {
            peer.wire.offer = Some(offer);
        }
        ValidateStep::Err => {
            ep.gap(peer, &offer.request);
        }
        ValidateStep::Ok(line) => {
            let finish = || finish_validated_offer(ep, peer, &mut offer, line);
            #[cfg(test)]
            super::conversation_live_ledger::live_ledger::measure_loop_alloc(finish);
            #[cfg(not(test))]
            finish();
        }
    }
    1
}

fn finish_validated_offer(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    offer: &mut PendingOffer,
    frame: WireFrame,
) {
    if !ep.peer_authorized(peer) {
        peer.clear_out();
        peer.dead = true;
        ep.release_peer(peer);
        return;
    }
    let focus =
        (offer.kind == PageKind::Focus).then(|| (offer.op_id, offer.request.to_string_owned()));
    let Some(tag) = peer.client_frame_tag(Some(offer.request.clone()), focus, WitnessMode::Check)
    else {
        return;
    };
    let end = if offer.complete {
        let Some(end) = peer.queue_boundary_owned(frame, tag) else {
            return;
        };
        Some(end)
    } else {
        if !peer.queue_owned(frame, tag) {
            return;
        }
        None
    };
    #[cfg(test)]
    if let Some(lease) = offer.lease.take() {
        lease.queued(peer);
    }
    apply_offered_page(
        peer,
        (offer.op_id, &offer.request, offer.kind),
        mem::take(&mut offer.cursor),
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
    Validated(WireFrame),
}

pub(super) enum UpsertQueueOutcome {
    Queued,
    Deferred,
    Failed,
}

pub(super) fn step_ready_upsert_wire(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    request: &RequestId,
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
            match ep
                .decoder
                .step_validate(peer.wire.owner_id, &mut job, &mut peer.budget)
            {
                ValidateStep::Pending => {
                    if let Stage::Client(c) = &mut peer.stage {
                        c.ready_upsert = Some(ReadyUpsert::Validating(job));
                    }
                    return (UpsertQueueOutcome::Deferred, 0);
                }
                ValidateStep::Err => {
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
    let _ = peer.queue_owned(line, tag);
    #[cfg(test)]
    observe::record_live_upsert_queued(len);
    (UpsertQueueOutcome::Queued, len)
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
    let more = !peer.dead
        && (peer.wire.has_pending_control()
            || ep.decoder.has_pending_drops_for(peer.wire.owner_id));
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
    if ep.decoder.has_pending_drops_for(peer.wire.owner_id) {
        return PreStepWire::Stop(drop_work);
    }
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
    match ep
        .decoder
        .step_encode(peer.wire.owner_id, &mut lead.job, &mut peer.budget)
    {
        ValidateStep::Pending => {
            peer.wire.focus_lead = Some(lead);
            1
        }
        ValidateStep::Err => 1,
        ValidateStep::Ok(line) => {
            if peer.queue_owned(line, lead.tag) {
                let req = RequestId::from_str(&lead.request);
                let _ =
                    queue_offer_frame(ep, peer, (lead.op_id, &req, PageKind::Focus), lead.first, 0);
            }
            1
        }
    }
}

#[cfg(test)]
#[path = "conversation_wire_test.rs"]
mod tests;
