use super::conversation_auth::{Binding, PREFACE_BYTES, Purpose};
use super::conversation_budget::TurnBudget;
use super::conversation_endpoint::{ConversationEndpoint, WitnessStatus};
use super::conversation_history_index::{HistoryMetrics, PAGE_BYTES};
use super::conversation_history_state::UPSERT_TURN_ITEMS;
#[cfg(test)]
use super::conversation_lifecycle::DeliverySeamPoint;
use super::conversation_lifecycle::{
    AuthorityStamp, Permissions, Scoped, Stage, StreamOwner, lock_perms, retire_peer_focus,
};
use super::conversation_upsert_encoder::{UpsertEncodeStep, UpsertEncoder};
use super::conversation_wire::{
    MAX_LINE, PeerWireState, ReadyUpsert, UpsertQueueOutcome, WireDirection, WireValidateJob,
    step_ready_upsert_wire,
};
use super::conversation_wire_frame::{WireFrame, WriteCursor};
use serde_json::json;
use std::collections::VecDeque;
use telar_core::world::Clock;
use telar_powers::files::{Lines, PeerProbe, PeerRead, PeerWrite, UnixPeer};

pub(super) const MAX_PEERS: usize = 16;
pub(super) const MAX_HANDSHAKES: usize = 4;
pub(super) const HANDSHAKE_MS: i64 = 5_000;
pub(super) const LINE_MS: i64 = 10_000;
pub(super) const FOCUS_MS: i64 = 10_000;
const LIVE_QUEUE_LOW_WATER: usize = 16_384;
pub(super) const OUT_BYTES: usize = 4_194_304;
pub(super) const READ_BUDGET: usize = 65_536;
pub(super) const FRAMES_PER_TURN: usize = 32;
pub(super) const ACCEPTS_PER_TURN: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct FlushOutcome {
    pub(super) sent: usize,
    pub(super) held: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WitnessMode {
    Check,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyValidity {
    Valid,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct OwnedFrameTag {
    pub(super) binding: Binding,
    pub(super) stamp: AuthorityStamp,
    pub(super) owner: StreamOwner,
    pub(super) purpose: Purpose,
    pub(super) request: Option<String>,
    pub(super) focus: Option<(u64, String)>,
    pub(super) witness: WitnessMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FrameOwner {
    Control,
    Owned(Box<OwnedFrameTag>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeliveryGate {
    Plain,
    Boundary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WriteAttempt {
    Wrote(usize),
    Pending,
    Closed,
}

#[cfg(test)]
#[path = "conversation_handoff_test.rs"]
pub(super) mod handoff;

struct OutFrame {
    #[cfg(test)]
    lease: Option<handoff::FrameLease>,
    frame: WireFrame,
    cursor: WriteCursor,
    total_len: usize,
    sent: usize,
    owner: FrameOwner,
    gate: DeliveryGate,
}

impl OutFrame {
    const fn remaining(&self) -> usize {
        self.total_len.saturating_sub(self.sent)
    }

    fn is_focus(&self, owner: StreamOwner, request: &str) -> bool {
        matches!(&self.owner, FrameOwner::Owned(t) if t.owner == owner && t.focus.as_ref().is_some_and(|(_, r)| r == request))
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum WriteBlock {
    #[default]
    Open,
    BlockAlways,
}

pub(super) struct Peer {
    pub(super) io: UnixPeer,
    pub(super) lines: Lines,
    pub(super) in_marks: VecDeque<u64>,
    pub(super) partial_mark: Option<u64>,
    pub(super) seen: u64,
    out: VecDeque<OutFrame>,
    out_bytes: usize,
    pub(super) written: u64,
    pub(super) queued: u64,
    pub(super) opened: i64,
    pub(super) dead: bool,
    pub(super) stage: Stage,
    pub(super) budget: TurnBudget,
    pub(super) wire: PeerWireState,
    #[cfg(test)]
    write_cap: Option<usize>,
    #[cfg(test)]
    write_block: WriteBlock,
}

pub(super) struct FrontView<'a> {
    pub(super) owner: &'a FrameOwner,
    pub(super) gate: DeliveryGate,
    pub(super) sent: usize,
    pub(super) remaining: usize,
}

impl Peer {
    pub(super) fn new(io: UnixPeer, opened: i64) -> Self {
        Self {
            io,
            lines: Lines::default(),
            in_marks: VecDeque::new(),
            partial_mark: None,
            seen: 0,
            out: VecDeque::new(),
            out_bytes: 0,
            written: 0,
            queued: 0,
            opened,
            dead: false,
            stage: Stage::Hello,
            budget: TurnBudget::fresh(),
            wire: PeerWireState::default(),
            #[cfg(test)]
            write_cap: None,
            #[cfg(test)]
            write_block: WriteBlock::Open,
        }
    }

    pub(super) const fn out_len(&self) -> usize {
        self.out_bytes
    }

    pub(super) fn out_empty(&self) -> bool {
        self.out.is_empty()
    }

    pub(super) fn has_only_control_out(&self) -> bool {
        self.out
            .iter()
            .all(|f| matches!(f.owner, FrameOwner::Control))
    }

    pub(super) fn front_frame(&self) -> Option<FrontView<'_>> {
        let f = self.out.front()?;
        Some(FrontView {
            owner: &f.owner,
            gate: f.gate,
            sent: f.sent,
            remaining: f.remaining(),
        })
    }

    pub(super) fn client_frame_tag(
        &self,
        request: Option<String>,
        focus: Option<(u64, String)>,
        witness: WitnessMode,
    ) -> Option<OwnedFrameTag> {
        let c = self.stage.client()?;
        let owner = c.owner()?;
        Some(OwnedFrameTag {
            binding: c.binding.clone(),
            stamp: c.stamp,
            owner,
            purpose: Purpose::Surface,
            request,
            focus,
            witness,
        })
    }

    pub(super) fn queue_control(&mut self, line: String) -> bool {
        self.push_frame(
            WireFrame::from_string(line),
            FrameOwner::Control,
            DeliveryGate::Plain,
        )
    }

    pub(super) fn queue_owned(&mut self, frame: WireFrame, tag: OwnedFrameTag) -> bool {
        self.push_frame(frame, FrameOwner::Owned(Box::new(tag)), DeliveryGate::Plain)
    }

    pub(super) fn queue_boundary_owned(
        &mut self,
        frame: WireFrame,
        tag: OwnedFrameTag,
    ) -> Option<u64> {
        self.push_frame(
            frame,
            FrameOwner::Owned(Box::new(tag)),
            DeliveryGate::Boundary,
        )
        .then_some(self.queued)
    }

    fn push_frame(&mut self, mut frame: WireFrame, owner: FrameOwner, gate: DeliveryGate) -> bool {
        let raw_len = frame.len();
        let len = raw_len.saturating_add(1);
        if self.out_bytes.saturating_add(raw_len) >= OUT_BYTES {
            self.dead = true;
            return false;
        }
        frame.push_lf();
        self.out.push_back(OutFrame {
            #[cfg(test)]
            lease: None,
            frame,
            cursor: WriteCursor::new(),
            total_len: len,
            sent: 0,
            owner,
            gate,
        });
        self.out_bytes = self.out_bytes.saturating_add(len);
        self.queued = self
            .queued
            .saturating_add(u64::try_from(len).unwrap_or(u64::MAX));
        true
    }

    pub(super) fn discard_focus(&mut self, owner: StreamOwner, request: &str) -> bool {
        if self
            .out
            .front()
            .is_some_and(|f| f.is_focus(owner, request) && f.sent > 0)
        {
            self.clear_out();
            self.dead = true;
            return true;
        }
        let (mut kept, mut dropped) = (VecDeque::with_capacity(self.out.len()), 0_usize);
        while let Some(f) = self.out.pop_front() {
            if f.is_focus(owner, request) && f.sent == 0 {
                dropped = dropped.saturating_add(f.total_len);
                continue;
            }
            kept.push_back(f);
        }
        self.out = kept;
        self.out_bytes = self.out_bytes.saturating_sub(dropped);
        self.queued = self
            .queued
            .saturating_sub(u64::try_from(dropped).unwrap_or(u64::MAX));
        false
    }

    pub(super) fn discard_non_control_or_cut(&mut self) {
        if self
            .out
            .front()
            .is_some_and(|f| f.sent > 0 && !matches!(f.owner, FrameOwner::Control))
        {
            self.clear_out();
            self.dead = true;
            return;
        }
        let mut kept = VecDeque::with_capacity(self.out.len());
        let mut dropped = 0_usize;
        while let Some(f) = self.out.pop_front() {
            if matches!(f.owner, FrameOwner::Control) {
                kept.push_back(f);
            } else {
                dropped = dropped.saturating_add(f.remaining());
            }
        }
        self.out = kept;
        self.out_bytes = self.out_bytes.saturating_sub(dropped);
        self.queued = self
            .queued
            .saturating_sub(u64::try_from(dropped).unwrap_or(u64::MAX));
    }

    pub(super) fn clear_out(&mut self) {
        let dropped = self.out_bytes;
        self.out.clear();
        self.out_bytes = 0;
        self.queued = self
            .queued
            .saturating_sub(u64::try_from(dropped).unwrap_or(u64::MAX));
    }

    pub(super) fn refuse(&mut self, code: &str) {
        self.discard_non_control_or_cut();
        if !self.dead {
            let _ = self.queue_control(json!({ "refused": code }).to_string());
        }
        self.stage = Stage::Closing;
    }

    pub(super) fn finish_operator(&mut self, result: &str) {
        if let Stage::Operator(o) = &mut self.stage {
            o.waiting = None;
        }
        self.discard_non_control_or_cut();
        if !self.dead {
            let _ = self.queue_control(json!({ "result": result }).to_string());
        }
        self.stage = Stage::Closing;
    }

    pub(super) fn binding(&self) -> Option<Scoped<'_>> {
        match &self.stage {
            Stage::Proving(p) => Some((p.purpose, &p.binding, &p.key, p.stamp)),
            Stage::Client(c) => Some((Purpose::Surface, &c.binding, &c.key, c.stamp)),
            Stage::Operator(o) => Some((Purpose::Operator, &o.binding, &o.key, o.stamp)),
            Stage::Hello | Stage::Closing => None,
        }
    }

    pub(super) const fn max_line(&self) -> usize {
        match self.stage {
            Stage::Hello | Stage::Proving(_) => PREFACE_BYTES,
            Stage::Client(_) | Stage::Operator(_) | Stage::Closing => MAX_LINE,
        }
    }

    fn stamp(&mut self, data: &[u8]) {
        for &b in data {
            let mark = *self.partial_mark.get_or_insert(self.written);
            if b == b'\n' {
                self.in_marks.push_back(mark);
                self.partial_mark = None;
            }
        }
    }

    pub(super) fn read(&mut self, now: i64) -> usize {
        let mut total = 0_usize;
        let mut chunk = [0_u8; 8192];
        while total < READ_BUDGET && !self.dead {
            let want = chunk.len().min(READ_BUDGET.saturating_sub(total));
            let Some(buf) = chunk.get_mut(..want) else {
                break;
            };
            match self.io.read_some(buf) {
                Ok(PeerRead::Data(n)) => {
                    let data = chunk.get(..n).unwrap_or_default();
                    self.stamp(data);
                    self.lines.feed(data, now);
                    total = total.saturating_add(n);
                }
                Ok(PeerRead::Pending) => break,
                Ok(PeerRead::Closed) | Err(_) => self.dead = true,
            }
        }
        total
    }

    pub(super) fn attempt_write_front(&mut self, max_len: usize) -> WriteAttempt {
        #[cfg(test)]
        if self.write_block == WriteBlock::BlockAlways {
            return WriteAttempt::Pending;
        }
        #[cfg(test)]
        let max_len = self.write_cap.map_or(max_len, |c| max_len.min(c));
        let Some(front) = self.out.front_mut() else {
            return WriteAttempt::Pending;
        };
        let slice = front
            .cursor
            .peek_slice(&mut front.frame, max_len, &mut self.budget);
        if slice.is_empty() {
            return WriteAttempt::Pending;
        }
        match self.io.write_some(slice) {
            Ok(PeerWrite::Written(n)) => {
                let take = n.min(slice.len());
                front.cursor.advance(&mut front.frame, take);
                #[cfg(test)]
                if let Some(lease) = &front.lease {
                    lease.written(front.total_len, take);
                }
                front.sent = front.sent.saturating_add(take);
                self.out_bytes = self.out_bytes.saturating_sub(take);
                let written = u64::try_from(take).unwrap_or(u64::MAX);
                self.written = self.written.saturating_add(written);
                if front.sent >= front.total_len {
                    self.out.pop_front();
                }
                WriteAttempt::Wrote(take)
            }
            Ok(PeerWrite::Pending) => WriteAttempt::Pending,
            Ok(PeerWrite::Closed) | Err(_) => {
                self.clear_out();
                self.dead = true;
                WriteAttempt::Closed
            }
        }
    }

    pub(super) fn flush_control_only(&mut self) -> FlushOutcome {
        let mut sent = 0_usize;
        while !self.dead {
            let Some(FrontView {
                owner: FrameOwner::Control,
                remaining,
                ..
            }) = self.front_frame()
            else {
                break;
            };
            match self.attempt_write_front(remaining) {
                WriteAttempt::Wrote(n) => sent = sent.saturating_add(n),
                WriteAttempt::Pending | WriteAttempt::Closed => break,
            }
        }
        FlushOutcome { sent, held: false }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OperatorCheck {
    Ready,
    Revoked,
    TimedOut,
    Dead,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WitnessState {
    Valid,
    Invalid,
}

enum DeliverStep {
    Wrote {
        bytes: usize,
        held: bool,
    },
    Blocked {
        held: bool,
    },
    DropOrphanFocus {
        owner: StreamOwner,
        request: String,
    },
    ClientInvalid {
        gap_req: Option<String>,
    },
    OpAborted {
        op_id: u64,
        owner: StreamOwner,
        request: String,
        status: OperatorCheck,
        partial: bool,
    },
    Closed,
}

struct Preflight {
    client_key: KeyValidity,
    witness: WitnessState,
    op_key: KeyValidity,
    gap_req: Option<String>,
}

pub(super) fn peer_key_valid(ep: &ConversationEndpoint, peer: &Peer) -> KeyValidity {
    let Some((purpose, binding, key, _)) = peer.binding() else {
        return KeyValidity::Valid;
    };
    if ep.scoped_key(purpose, &binding.surface).ok().as_ref() == Some(key) {
        KeyValidity::Valid
    } else {
        KeyValidity::Invalid
    }
}

pub(super) fn peer_perms_valid(
    ep: &ConversationEndpoint,
    perms: Option<&Permissions>,
    peer: &Peer,
    key: KeyValidity,
) -> bool {
    if matches!(peer.stage, Stage::Closing) {
        return peer.has_only_control_out();
    }
    let Some((_, binding, _, stamp)) = peer.binding() else {
        return true;
    };
    key == KeyValidity::Valid
        && ep.perms.is_valid(binding, stamp)
        && perms.is_none_or(|live| live.is_valid(binding, stamp))
}

pub(super) fn check_operator_locked(
    ep: &ConversationEndpoint,
    perms: Option<&Permissions>,
    op: &Peer,
    (client_id, owner, request): (u64, StreamOwner, &str),
    (op_key, clock): (KeyValidity, &dyn Clock),
) -> OperatorCheck {
    let Some(w) = op.stage.waiter() else {
        return OperatorCheck::Dead;
    };
    if op.dead || w.client != client_id || w.owner != owner || w.request != request {
        return OperatorCheck::Dead;
    }
    if clock.now_utc_ms().as_i64() > w.deadline {
        return OperatorCheck::TimedOut;
    }
    if !peer_perms_valid(ep, perms, op, op_key) {
        return OperatorCheck::Revoked;
    }
    if op.lines.buffered() > 0 || op.io.has_hangup().unwrap_or(true) {
        return OperatorCheck::Dead;
    }
    match op.io.probe_input() {
        Ok(PeerProbe::Empty) => OperatorCheck::Ready,
        Ok(PeerProbe::Data | PeerProbe::Closed | PeerProbe::Interrupted) | Err(_) => {
            OperatorCheck::Dead
        }
    }
}

pub(super) fn deliver_peer(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    clock: &dyn Clock,
) -> FlushOutcome {
    let mut total = FlushOutcome::default();
    while !peer.dead {
        let Some(front) = peer.front_frame() else {
            break;
        };
        let (gate, sent, rem) = (front.gate, front.sent, front.remaining);
        let step = match front.owner {
            FrameOwner::Control => match peer.attempt_write_front(rem) {
                WriteAttempt::Wrote(bytes) => DeliverStep::Wrote { bytes, held: false },
                WriteAttempt::Pending => DeliverStep::Blocked { held: false },
                WriteAttempt::Closed => DeliverStep::Closed,
            },
            FrameOwner::Owned(tag) => {
                let tag = (**tag).clone();
                deliver_owned_front(ep, client_id, peer, (&tag, gate, sent, rem), clock)
            }
        };
        if !apply_deliver_step(ep, client_id, peer, step, &mut total) {
            break;
        }
    }
    total
}

fn check_witness_preflight(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    tag: &OwnedFrameTag,
) -> Result<WitnessState, DeliverStep> {
    if tag.witness == WitnessMode::Skip {
        return Ok(WitnessState::Valid);
    }
    if !peer.budget.can_read_and_hash() {
        return Err(DeliverStep::Blocked { held: true });
    }
    let focus_req = tag.focus.as_ref().map(|(_, req)| req.as_str());
    match ep
        .source
        .revalidate_before_send(&tag.binding, tag.owner, focus_req, &mut peer.budget)
    {
        WitnessStatus::Valid => Ok(WitnessState::Valid),
        WitnessStatus::Pending => Err(DeliverStep::Blocked { held: true }),
        WitnessStatus::Invalid => Ok(WitnessState::Invalid),
    }
}

fn preflight_owned(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    tag: &OwnedFrameTag,
    sent: usize,
) -> Result<Preflight, DeliverStep> {
    let Some(c) = peer.stage.client() else {
        return Err(DeliverStep::ClientInvalid { gap_req: None });
    };
    if c.binding != tag.binding || c.stamp != tag.stamp || c.owner() != Some(tag.owner) {
        return Err(DeliverStep::ClientInvalid { gap_req: None });
    }
    if let Some((op_id, req)) = &tag.focus
        && c.active_focus() != Some((tag.owner, *op_id, req.as_str()))
    {
        return Err(if sent == 0 {
            DeliverStep::DropOrphanFocus {
                owner: tag.owner,
                request: req.clone(),
            }
        } else {
            DeliverStep::ClientInvalid { gap_req: None }
        });
    }
    let client_key = if ep
        .scoped_key(tag.purpose, &tag.binding.surface)
        .ok()
        .as_ref()
        == Some(&c.key)
    {
        KeyValidity::Valid
    } else {
        KeyValidity::Invalid
    };
    let witness = check_witness_preflight(ep, peer, tag)?;
    let op_key = match &tag.focus {
        None => KeyValidity::Valid,
        Some((op_id, _)) => ep
            .peers
            .get(op_id)
            .map_or(KeyValidity::Invalid, |op| peer_key_valid(ep, op)),
    };
    let gap_req = (witness == WitnessState::Invalid && sent == 0)
        .then(|| peer.stage.client().and_then(|cl| cl.register_request()))
        .flatten()
        .map(ToOwned::to_owned);
    Ok(Preflight {
        client_key,
        witness,
        op_key,
        gap_req,
    })
}

fn write_len_for_gate(peer: &Peer, gate: DeliveryGate, rem: usize) -> Option<(usize, bool)> {
    if gate == DeliveryGate::Plain {
        return Some((rem, false));
    }
    match peer.io.probe_input() {
        Ok(PeerProbe::Empty) => Some((rem, false)),
        Ok(PeerProbe::Data) => Some((rem.saturating_sub(1), true)),
        Ok(PeerProbe::Interrupted) => Some((0, true)),
        Ok(PeerProbe::Closed) | Err(_) => None,
    }
}

fn execute_locked_write(
    ep: &ConversationEndpoint,
    peer: &mut Peer,
    (tag, gate, sent, rem): (&OwnedFrameTag, DeliveryGate, usize, usize),
) -> DeliverStep {
    let Some((write_len, held)) = write_len_for_gate(peer, gate, rem) else {
        return DeliverStep::ClientInvalid { gap_req: None };
    };
    #[cfg(test)]
    ep.fire_seam(
        DeliverySeamPoint::AfterLockedValidation,
        if tag.focus.is_some() {
            super::conversation_lifecycle::SeamKind::Focus
        } else {
            super::conversation_lifecycle::SeamKind::Stream
        },
        sent,
    );
    #[cfg(not(test))]
    let _ = (ep, tag, sent);
    if write_len == 0 {
        return DeliverStep::Blocked { held };
    }
    match peer.attempt_write_front(write_len) {
        WriteAttempt::Wrote(bytes) => DeliverStep::Wrote { bytes, held },
        WriteAttempt::Pending => DeliverStep::Blocked { held },
        WriteAttempt::Closed => DeliverStep::Closed,
    }
}

fn deliver_owned_front(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    (tag, gate, sent, rem): (&OwnedFrameTag, DeliveryGate, usize, usize),
    clock: &dyn Clock,
) -> DeliverStep {
    let pre = match preflight_owned(ep, peer, tag, sent) {
        Ok(p) => p,
        Err(step) => return step,
    };
    #[cfg(test)]
    ep.fire_seam(
        DeliverySeamPoint::AfterPreflight,
        if tag.focus.is_some() {
            super::conversation_lifecycle::SeamKind::Focus
        } else {
            super::conversation_lifecycle::SeamKind::Stream
        },
        sent,
    );
    let live_guard = ep.live.as_ref().map(|l| lock_perms(l));
    let perms = live_guard.as_deref();
    let client_ok = pre.witness == WitnessState::Valid
        && !peer.dead
        && peer_perms_valid(ep, perms, peer, pre.client_key)
        && !peer.io.has_hangup().unwrap_or(true);
    if !client_ok {
        drop(live_guard);
        return DeliverStep::ClientInvalid {
            gap_req: pre.gap_req,
        };
    }
    if let Some((op_id, req)) = &tag.focus {
        let status = ep.peers.get(op_id).map_or(OperatorCheck::Dead, |op| {
            check_operator_locked(
                ep,
                perms,
                op,
                (client_id, tag.owner, req),
                (pre.op_key, clock),
            )
        });
        if status != OperatorCheck::Ready {
            drop(live_guard);
            return DeliverStep::OpAborted {
                op_id: *op_id,
                owner: tag.owner,
                request: req.clone(),
                status,
                partial: sent > 0,
            };
        }
    }
    let step = execute_locked_write(ep, peer, (tag, gate, sent, rem));
    drop(live_guard);
    step
}

fn apply_client_invalid(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    gap_req: Option<String>,
    total: &mut FlushOutcome,
) {
    ep.counters.writes_blocked_by_authority =
        ep.counters.writes_blocked_by_authority.saturating_add(1);
    if let Some(req) = gap_req {
        ep.retire_client_on_loss(client_id, peer);
        ep.gap(peer, &req);
        let fl = ep.flush_control(peer);
        total.sent = total.sent.saturating_add(fl.sent);
    } else {
        ep.invalidate_removed(client_id, peer);
    }
}

fn apply_deliver_step(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    step: DeliverStep,
    total: &mut FlushOutcome,
) -> bool {
    match step {
        DeliverStep::Wrote { bytes, held } => {
            ep.record_written(bytes);
            total.sent = total.sent.saturating_add(bytes);
            total.held |= held;
            !held
        }
        DeliverStep::Blocked { held } => {
            total.held |= held;
            false
        }
        DeliverStep::Closed => false,
        DeliverStep::DropOrphanFocus { owner, request } => !peer.discard_focus(owner, &request),
        DeliverStep::ClientInvalid { gap_req } => {
            apply_client_invalid(ep, client_id, peer, gap_req, total);
            false
        }
        DeliverStep::OpAborted {
            op_id,
            owner,
            request,
            status,
            partial,
        } => {
            ep.counters.writes_blocked_by_authority =
                ep.counters.writes_blocked_by_authority.saturating_add(1);
            if retire_peer_focus(&mut ep.decoder, &mut *ep.source, peer, owner, &request) {
                ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
            }
            if status == OperatorCheck::TimedOut {
                ep.counters.focus_timed_out = ep.counters.focus_timed_out.saturating_add(1);
            }
            finish_aborted_operator(ep, op_id, status);
            if partial || peer.dead {
                peer.clear_out();
                peer.dead = true;
                ep.release_peer(peer);
                return false;
            }
            true
        }
    }
}

pub(super) fn finish_aborted_operator(
    ep: &mut ConversationEndpoint,
    op_id: u64,
    status: OperatorCheck,
) {
    let Some(mut op) = ep.peers.remove(&op_id) else {
        return;
    };
    match status {
        OperatorCheck::Revoked => {
            op.finish_operator("REVOKED");
            let _ = ep.flush_control(&mut op);
        }
        OperatorCheck::TimedOut => {
            op.finish_operator("TIMEOUT");
            let _ = ep.flush_control(&mut op);
        }
        OperatorCheck::Ready | OperatorCheck::Dead => {
            if let Stage::Operator(o) = &mut op.stage {
                o.waiting = None;
            }
            op.dead = true;
        }
    }
    ep.peers.insert(op_id, op);
}

struct StreamDrainCap {
    items_rem: usize,
    bytes_rem: usize,
}

fn client_has_buffered(peer: &Peer) -> bool {
    peer.stage.client().is_some_and(|c| {
        c.ready_upsert.is_some() || c.upsert_encoder.is_some() || !c.pending_upserts.is_empty()
    })
}

fn take_upsert_encoder(peer: &mut Peer, binding: &Binding) -> Option<UpsertEncoder> {
    let Stage::Client(c) = &mut peer.stage else {
        return None;
    };
    if let Some(enc) = c.upsert_encoder.take() {
        return Some(enc);
    }
    let (cur, item) = c.pending_upserts.pop_front()?;
    Some(UpsertEncoder::new(binding, cur, item, PAGE_BYTES))
}

fn queue_ready_upsert(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    request: &str,
    ready: ReadyUpsert,
    cap: &mut StreamDrainCap,
) -> UpsertQueueOutcome {
    let (res, len) = step_ready_upsert_wire(
        ep,
        peer,
        request,
        ready,
        (cap.items_rem, cap.bytes_rem, OUT_BYTES, UPSERT_TURN_ITEMS),
    );
    if matches!(res, UpsertQueueOutcome::Queued) {
        cap.items_rem = cap.items_rem.saturating_sub(1);
        cap.bytes_rem = cap.bytes_rem.saturating_sub(len);
    }
    res
}

fn drain_pending_upserts(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (binding, request): (&Binding, &str),
    cap: &mut StreamDrainCap,
) -> usize {
    let mut count = 0_usize;
    let mut scratch_metrics = HistoryMetrics::default();
    if cap.items_rem > 0
        && cap.bytes_rem > 0
        && !peer.dead
        && peer.out_len() < OUT_BYTES / 2
        && let Stage::Client(c) = &mut peer.stage
        && let Some(job) = c.ready_upsert.take()
    {
        match queue_ready_upsert(ep, peer, request, job, cap) {
            UpsertQueueOutcome::Queued => count = count.saturating_add(1),
            UpsertQueueOutcome::Deferred => return count,
            UpsertQueueOutcome::Failed => return count.max(1),
        }
    }
    while cap.items_rem > 0
        && cap.bytes_rem > 0
        && peer.budget.encode_rem() > 0
        && !peer.dead
        && peer.out_len() < OUT_BYTES / 2
    {
        let Some(mut enc) = take_upsert_encoder(peer, binding) else {
            break;
        };
        match enc.step(&mut peer.budget, &mut scratch_metrics) {
            UpsertEncodeStep::Pending => {
                if let Stage::Client(c) = &mut peer.stage {
                    c.upsert_encoder = Some(enc);
                }
                break;
            }
            UpsertEncodeStep::Overflow => {
                ep.gap(peer, request);
                return count.max(1);
            }
            UpsertEncodeStep::Ready(line) => {
                let id = ep.decoder.next_id();
                let dir = WireDirection::HostToClient;
                let job = WireValidateJob::from_frame(id, line, binding.clone(), dir);
                match queue_ready_upsert(ep, peer, request, ReadyUpsert::Validating(job), cap) {
                    UpsertQueueOutcome::Queued => count = count.saturating_add(1),
                    UpsertQueueOutcome::Deferred => break,
                    UpsertQueueOutcome::Failed => return count.max(1),
                }
            }
        }
    }
    count
}

pub(super) fn stream_peer(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    binding: &Binding,
    owner: StreamOwner,
    request: &str,
) -> usize {
    if peer.out_len() >= OUT_BYTES / 2 {
        return 0;
    }
    let mut cap = StreamDrainCap {
        items_rem: UPSERT_TURN_ITEMS,
        bytes_rem: PAGE_BYTES,
    };
    let target = (binding, request);
    let mut work = drain_pending_upserts(ep, peer, target, &mut cap);
    if peer.dead || matches!(peer.stage, Stage::Closing) {
        return work.max(1);
    }
    let sent = peer.out.front().map_or(0, |f| f.sent);
    let full = peer.out_len().saturating_add(sent) >= LIVE_QUEUE_LOW_WATER;
    if cap.items_rem == 0 || cap.bytes_rem == 0 || client_has_buffered(peer) || full {
        return work.max(usize::from(peer.out_len() < OUT_BYTES / 2));
    }
    let Some(upserts) = ep.source.changes(binding, owner, &mut peer.budget) else {
        ep.gap(peer, request);
        return 1;
    };
    if !ep.peer_authorized(peer) {
        peer.clear_out();
        peer.dead = true;
        ep.release_peer(peer);
        return 1;
    }
    if let Stage::Client(c) = &mut peer.stage {
        c.pending_upserts.extend(upserts);
    }
    work = work.saturating_add(drain_pending_upserts(ep, peer, target, &mut cap));
    let still_buffered = client_has_buffered(peer);
    work.max(usize::from(
        (still_buffered && peer.out_len() < OUT_BYTES / 2)
            || ep.source.has_pending_work(binding, owner),
    ))
}
