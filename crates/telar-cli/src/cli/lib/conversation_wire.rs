use super::conversation_auth::Binding;
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe::{self, SeatGuard};
use super::conversation_delivery::{OwnedFrameTag, Peer, WitnessMode};
use super::conversation_endpoint::{ConversationEndpoint, Page};
use super::conversation_history_index::HistoryMetrics;
use super::conversation_inbound_frame::{PendingClientLine, RequestId};
use super::conversation_json_writer::{JsonWriter, WriteStep};
use super::conversation_lifecycle::{PageKind, Stage, apply_offered_page};
use super::conversation_wire_frame::{ValidateCursor, WireFrame};
use super::sdk::sdk_js_modules;
use core::mem;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use telar_core::protocol::{Sha256Hex, sha256_bytes_hex};
use telar_core::world::Clock;
use telar_js::{JsPlugin, Limits, RuntimeAllocator, VerifiedModule};

pub(super) const MAX_LINE: usize = 1_048_576;
const CALL_BYTES: usize = size_of::<u64>() + size_of::<i32>();
const ENTRY: &str = r#"
import { createConversationFrameStream } from "telar/conversation.js";
const JOBS = new Map();
const MAX_JOBS = 64;
const statusCode = code => {
  switch (code) {
    case "UNSUPPORTED_VERSION": return 2;
    case "WRONG_DIRECTION": return 3;
    case "STALE_BINDING": return 4;
    default: return 1;
  }
};
export const push = (id, chunk, instance, surface, seat, generation, direction, final, emit, expectedEpoch) => {
  let job = JOBS.get(id);
  if (job === undefined) {
    if (JOBS.size >= MAX_JOBS) return 1;
    const binding = { instance, surface, seat, generation };
    job = createConversationFrameStream({ binding, direction }, { emitRequestId: emit === "1", expectedEpoch });
    JOBS.set(id, job);
  }
  const isFinal = final === "1";
  const step = job.push(chunk, isFinal);
  if (isFinal) JOBS.delete(id);
  if (step.state === "err") {
    JOBS.delete(id);
    return statusCode(step.code);
  }
  if (step.state === "pending") {
    return step.reqChunk ? [0, step.reqChunk] : 0;
  }
  if (step.meta !== undefined) {
    return [0, step.reqChunk, JSON.stringify(step.meta)];
  }
  return step.reqChunk ? [0, step.reqChunk] : 0;
};
export const dropBuf = id => {
  JOBS.delete(id);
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

struct ValidateErr {
    #[cfg(test)]
    code: i32,
}

enum ValidateRaw {
    Pending,
    Ok(WireFrame),
    Err(ValidateErr),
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
pub(super) enum ChunkFinal {
    More,
    Final,
}

impl ChunkFinal {
    const fn as_str(self) -> &'static str {
        match self {
            Self::More => "0",
            Self::Final => "1",
        }
    }
}

pub(super) enum ClientPushOutcome {
    Pending,
    Ok(Option<String>),
    Err(&'static str),
    Fault,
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
    pub(super) inbound: Option<PendingClientLine>,
    pub(super) control: VecDeque<FrameEncodeJob>,
    pub(super) activities: VecDeque<(FrameEncodeJob, OwnedFrameTag)>,
    pub(super) offer: Option<Box<PendingOffer>>,
    pub(super) focus_lead: Option<Box<PendingFocusLead>>,
    #[cfg(test)]
    pub(super) closing_seat: Option<String>,
}

impl PeerWireState {
    pub(super) fn has_pending(&self) -> bool {
        !self.control.is_empty()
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

const DECODER_GC_HEADROOM: usize = 65_536;

pub(super) struct Decoder {
    plugin: JsPlugin,
    base_mem_bytes: usize,
    next_id: u64,
    pending_drops: VecDeque<WireDropObligation>,
}

fn status_overhead(b: &Binding, dir: &str, expected_epoch: &str) -> usize {
    [
        b.instance.len(),
        b.surface.len(),
        b.seat.len(),
        b.generation.len(),
        dir.len(),
        1,
        1,
        expected_epoch.len(),
    ]
    .into_iter()
    .fold(CALL_BYTES, usize::saturating_add)
}

pub(super) fn client_status_overhead(b: &Binding, expected_epoch: &str) -> usize {
    status_overhead(b, WireDirection::ClientToHost.as_str(), expected_epoch)
}

const fn map_error_code(code: i32) -> &'static str {
    match code {
        2 => "UNSUPPORTED_VERSION",
        3 => "WRONG_DIRECTION",
        4 => "STALE_BINDING",
        _ => "INVALID_FRAME",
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
        let plugin = JsPlugin::load_with_modules_and_allocator(
            &module,
            modules,
            Limits::standard(),
            RuntimeAllocator::Rust,
            || false,
        )
        .map_err(|e| unavailable(e.to_string()))?;
        plugin.run_gc();
        let base_mem_bytes = plugin.memory_usage_bytes();
        Ok(Self {
            plugin,
            base_mem_bytes,
            next_id: 0,
            pending_drops: VecDeque::new(),
        })
    }

    fn maybe_gc(&self) {
        if self.plugin.memory_usage_bytes()
            > self.base_mem_bytes.saturating_add(DECODER_GC_HEADROOM)
        {
            self.plugin.run_gc();
        }
    }

    pub(super) const fn next_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    pub(super) fn retire_id(&mut self, owner_id: u64, seat: &str, buf_id: u64) {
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
        self.retire_id(owner_id, seat, job.id);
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

    fn finish_client_push_reply(
        &mut self,
        owner_id: u64,
        pending: &mut PendingClientLine,
        finality: ChunkFinal,
        reply: telar_js::WireStatusReply,
    ) -> ClientPushOutcome {
        match reply.code {
            0 if finality == ChunkFinal::Final => {
                pending.staged = false;
                self.maybe_gc();
                ClientPushOutcome::Ok(reply.meta)
            }
            0 => {
                pending.staged = true;
                self.maybe_gc();
                ClientPushOutcome::Pending
            }
            code @ 1..=4 => {
                pending.staged = false;
                self.maybe_gc();
                ClientPushOutcome::Err(map_error_code(code))
            }
            _ => {
                pending.staged = false;
                self.retire_id(owner_id, &pending.binding.seat, pending.id);
                ClientPushOutcome::Fault
            }
        }
    }

    pub(super) fn push_client_chunk(
        &mut self,
        owner_id: u64,
        pending: &mut PendingClientLine,
        (chunk, finality): (&str, ChunkFinal),
        budget: &mut TurnBudget,
    ) -> ClientPushOutcome {
        let b = &pending.binding;
        let dir = WireDirection::ClientToHost.as_str();
        let req_bytes =
            status_overhead(b, dir, &pending.expected_epoch).saturating_add(chunk.len());
        budget.charge_encode(req_bytes);
        let reply_cap = budget.encode_rem();
        let fields = [
            chunk,
            &b.instance,
            &b.surface,
            &b.seat,
            &b.generation,
            dir,
            finality.as_str(),
            "1",
            &pending.expected_epoch,
        ];
        let Some(reply) = self.plugin.call_status_bounded(
            ("push", pending.id),
            (&fields, reply_cap),
            |frag| {
                pending.req_builder.push_str(frag);
                true
            },
            observe_transport,
        ) else {
            pending.staged = false;
            self.retire_id(owner_id, &pending.binding.seat, pending.id);
            return ClientPushOutcome::Fault;
        };
        budget.charge_encode(reply.reply_bytes.saturating_sub(size_of::<i32>()));
        self.finish_client_push_reply(owner_id, pending, finality, reply)
    }

    pub(super) fn step_validate(
        &mut self,
        owner_id: u64,
        job: &mut WireValidateJob,
        budget: &mut TurnBudget,
    ) -> ValidateStep {
        match self.step_validate_raw(owner_id, job, budget) {
            ValidateRaw::Pending => ValidateStep::Pending,
            ValidateRaw::Ok(frame) => ValidateStep::Ok(frame),
            ValidateRaw::Err(_) => ValidateStep::Err,
        }
    }

    fn step_validate_raw(
        &mut self,
        owner_id: u64,
        job: &mut WireValidateJob,
        budget: &mut TurnBudget,
    ) -> ValidateRaw {
        for _ in 0..64 {
            let before = budget.encode_rem();
            let step = self.validate_fragment(owner_id, job, budget);
            if !matches!(step, ValidateRaw::Pending) || budget.encode_rem() == before {
                return step;
            }
        }
        ValidateRaw::Pending
    }

    fn finish_validate_reply(
        &mut self,
        owner_id: u64,
        job: &mut WireValidateJob,
        reply: Option<i32>,
        finality: ChunkFinal,
    ) -> ValidateRaw {
        match reply {
            Some(0) if finality == ChunkFinal::Final => {
                self.maybe_gc();
                ValidateRaw::Ok(mem::take(&mut job.frame))
            }
            Some(0) => {
                self.maybe_gc();
                ValidateRaw::Pending
            }
            Some(code @ 1..=4) => {
                job.staged = false;
                self.maybe_gc();
                #[cfg(not(test))]
                let _ = code;
                ValidateRaw::Err(ValidateErr {
                    #[cfg(test)]
                    code,
                })
            }
            _ => {
                job.staged = true;
                let seat = job.binding.seat.clone();
                self.retire_job(owner_id, &seat, job);
                ValidateRaw::Err(ValidateErr {
                    #[cfg(test)]
                    code: 1,
                })
            }
        }
    }

    fn validate_fragment(
        &mut self,
        owner_id: u64,
        job: &mut WireValidateJob,
        budget: &mut TurnBudget,
    ) -> ValidateRaw {
        let b = &job.binding;
        let dir = job.direction.as_str();
        let fixed = status_overhead(b, dir, "");
        let room = budget.encode_rem().saturating_sub(fixed);
        let Some((chunk, done)) = job.cursor.next_chunk(&job.frame, room, budget) else {
            return ValidateRaw::Pending;
        };
        let finality = if done {
            ChunkFinal::Final
        } else {
            ChunkFinal::More
        };
        let fields = [
            chunk,
            &b.instance,
            &b.surface,
            &b.seat,
            &b.generation,
            dir,
            finality.as_str(),
            "0",
            "",
        ];
        budget.charge_encode(fixed.saturating_add(chunk.len()));
        let reply = self
            .plugin
            .call_status("push", job.id, &fields, observe_transport);
        job.staged = !done;
        self.finish_validate_reply(owner_id, job, reply, finality)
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
    if let Some(mut p) = peer.wire.inbound.take()
        && p.staged
    {
        p.staged = false;
        decoder.retire_id(owner_id, &seat, p.id);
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

#[path = "conversation_wire_steps.rs"]
mod steps;
pub(super) use steps::{
    PreStepWire, ReadyUpsert, UpsertQueueOutcome, queue_activity_frame, queue_focus_lead_frame,
    queue_initial_activity, queue_offer_frame, step_closing_peer, step_pending_control,
    step_ready_upsert_wire, step_wire_before_action,
};

#[cfg(test)]
#[path = "conversation_wire_test.rs"]
mod tests;
