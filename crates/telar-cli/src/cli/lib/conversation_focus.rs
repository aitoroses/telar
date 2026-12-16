use super::conversation_auth::{
    AUTH_FORMAT, Binding, Credentials, Hello, Offer, PREFACE_BYTES, Proof, Purpose, SOCKET,
    Transcript, nonce_hex,
};
#[cfg(test)]
use super::conversation_budget::observe::SeatGuard;
use super::conversation_delivery::{
    FOCUS_MS, KeyValidity, OperatorCheck, Peer, WitnessMode, check_operator_locked,
    finish_aborted_operator, peer_key_valid, peer_perms_valid,
};
use super::conversation_endpoint::{ConversationEndpoint, Page, Paged, WitnessStatus};
use super::conversation_inbound_frame::RequestId;
use super::conversation_lifecycle::{
    AckMatch, ClientPhase, FocusPhase, Stage, StreamOwner, Waiter, catchup_match, clear_focus_slot,
    lock_perms, retire_peer_focus, set_focus_verifying_ack,
};
use super::conversation_wire::{
    clear_peer_focus_wire, queue_focus_lead_frame, retire_peer_ready_upsert,
};
use super::home::files_for_dir;
use core::time::Duration;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use telar_core::world::Clock;
use telar_powers::files::{PeerProbe, UnixPeer};
use telar_powers::process::Monotonic;

#[derive(Debug, Clone, Copy)]
pub struct FocusTarget<'a> {
    pub instance: &'a str,
    pub surface: &'a str,
    pub seat: &'a str,
}

#[derive(Debug, Clone)]
pub struct FocusEnv<'a> {
    pub state_dir: &'a Path,
    pub credentials: Option<&'a Path>,
    pub seat_context: Option<&'a str>,
    pub time: Arc<dyn Monotonic>,
    pub wait: Duration,
}

pub fn request_focus(env: &FocusEnv<'_>, target: &FocusTarget<'_>) -> Result<(), String> {
    if env.seat_context.is_some() {
        return Err(
            "SEAT_VIEW_REFUSED: a seat never requests operator focus; unset TELAR_SEAT".into(),
        );
    }
    let dir = env
        .credentials
        .ok_or_else(|| unauthorized("TELAR_CONVERSATION_CREDENTIALS is not set"))?;
    let key = Credentials::open(dir)
        .and_then(|c| {
            c.key(target.instance, Purpose::Operator, "")
                .map_err(|e| e.message().to_owned())
        })
        .map_err(|e| unauthorized(&e))?;
    let nonce = nonce_hex()?;
    let hello = preface(&json!(Hello {
        auth: AUTH_FORMAT.into(),
        purpose: Purpose::Operator,
        surface: target.surface.into(),
        seat: target.seat.into(),
        nonce: nonce.clone(),
    }))?;
    let files = files_for_dir(env.state_dir).map_err(|e| offline(&e))?;
    let mut io = UnixPeer::connect(&files, SOCKET, (Arc::clone(&env.time), env.wait))
        .map_err(|e| offline(&e))?;
    let reply = exchange(&mut io, Some(&hello))?;
    let offer: Offer = serde_json::from_str(&reply)
        .ok()
        .ok_or_else(|| refusal(&reply))?;
    let b = &offer.binding;
    if (b.instance.as_str(), b.surface.as_str(), b.seat.as_str())
        != (target.instance, target.surface, target.seat)
    {
        return Err(unauthorized("the host answered for another binding"));
    }
    let t = Transcript {
        purpose: Purpose::Operator,
        binding: b,
        epoch: &offer.epoch,
        nonce: &nonce,
        challenge: &offer.challenge,
    };
    let proof = key
        .prove("peer", &t)
        .filter(|_| key.verify("host", &t, &offer.proof))
        .ok_or_else(|| unauthorized("the host did not prove the operator key"))?;
    await_focus(&mut io, &Proof { proof })
}

fn await_focus(io: &mut UnixPeer, proof: &Proof) -> Result<(), String> {
    let accepted = exchange(io, Some(&preface(&json!(proof))?))?;
    if serde_json::from_str::<Value>(&accepted).ok() != Some(json!({ "accepted": true })) {
        return Err(refusal(&accepted));
    }
    let result = exchange(io, None)?;
    let parsed = serde_json::from_str::<Value>(&result).ok();
    match parsed.as_ref().and_then(|v| v.get("result")) {
        Some(Value::String(code)) if code == "FOCUSED" => Ok(()),
        Some(Value::String(code)) => Err(format!("CONVERSATION_{code}: focus did not complete")),
        _ => Err(refusal(&result)),
    }
}

fn preface(value: &Value) -> Result<String, String> {
    let line = value.to_string();
    if line.len() > PREFACE_BYTES {
        let len = line.len();
        return Err(format!(
            "CONVERSATION_INVALID_PREFACE: the line holds {len} bytes, over {PREFACE_BYTES}"
        ));
    }
    Ok(line)
}

fn exchange(io: &mut UnixPeer, line: Option<&str>) -> Result<String, String> {
    if let Some(line) = line {
        io.send_line(line).map_err(|e| offline(&e))?;
    }
    io.recv_line(PREFACE_BYTES).map_err(|e| offline(&e))
}

fn unauthorized(why: &str) -> String {
    format!("CONVERSATION_UNAUTHORIZED: {why}")
}

fn offline(why: &impl ToString) -> String {
    format!("CONVERSATION_HOST_OFFLINE: {}", why.to_string())
}

fn refusal(line: &str) -> String {
    let parsed = serde_json::from_str::<Value>(line).ok();
    match parsed.as_ref().and_then(|v| v.get("refused")) {
        Some(Value::String(code)) => {
            format!("CONVERSATION_{code}: the host refused the connection")
        }
        _ => String::from("CONVERSATION_PROTOCOL: the host answered outside the handshake"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusDecision {
    Committed,
    Unavailable,
    ClientRevoked,
    OpRevoked,
    TimedOut,
    Dead,
}

pub(super) fn run_focus(
    ep: &mut ConversationEndpoint,
    op_id: u64,
    op: &mut Peer,
    clock: &dyn Clock,
) {
    let Stage::Operator(o) = &op.stage else {
        return;
    };
    if op.lines.buffered() > 0 || op.io.has_hangup().unwrap_or(true) {
        op.dead = true;
        return;
    }
    if !matches!(op.io.probe_input(), Ok(PeerProbe::Empty)) {
        op.dead = true;
        return;
    }
    let binding = o.binding.clone();
    let Some((client_id, owner)) = pick_focus_target(ep, &binding) else {
        return op.finish_operator("NO_CLIENT");
    };
    let Ok(request) = nonce_hex() else {
        return op.finish_operator("CAPACITY");
    };
    let Some(mut peer) = ep.peers.remove(&client_id) else {
        return op.finish_operator("CAPACITY");
    };
    #[cfg(test)]
    let _obs = SeatGuard::enter(Some(binding.seat.as_str()));
    let res = ep.source.focus(&binding, owner, &request, &mut peer.budget);
    ep.peers.insert(client_id, peer);
    match res {
        Paged::Ready(first) => stage_focus_page(
            ep,
            (op_id, op),
            (client_id, owner),
            (&binding, request),
            (first, clock),
        ),
        Paged::Pending => stage_focus_pending(
            ep,
            (op_id, op),
            (client_id, owner),
            (&binding, request),
            clock,
        ),
        Paged::Unavailable => op.finish_operator("CAPABILITY_UNAVAILABLE"),
    }
}

fn check_pending_operator(
    ep: &ConversationEndpoint,
    (client_id, owner, op_id, request): (u64, StreamOwner, u64, &str),
    clock: &dyn Clock,
) -> OperatorCheck {
    let op_key = ep
        .peers
        .get(&op_id)
        .map_or(KeyValidity::Invalid, |op| peer_key_valid(ep, op));
    let live_guard = ep.live.as_ref().map(|l| lock_perms(l));
    let status = ep.peers.get(&op_id).map_or(OperatorCheck::Dead, |op| {
        check_operator_locked(
            ep,
            live_guard.as_deref(),
            op,
            (client_id, owner, request),
            (op_key, clock),
        )
    });
    drop(live_guard);
    status
}

pub(super) fn step_focus_pending(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    (binding, owner, op_id, request): (&Binding, StreamOwner, u64, &str),
    clock: &dyn Clock,
) -> usize {
    let status = check_pending_operator(ep, (client_id, owner, op_id, request), clock);
    if status != OperatorCheck::Ready {
        if retire_peer_focus(&mut ep.decoder, &mut *ep.source, peer, owner, request) {
            ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
        }
        if status == OperatorCheck::TimedOut {
            ep.counters.focus_timed_out = ep.counters.focus_timed_out.saturating_add(1);
        }
        finish_aborted_operator(ep, op_id, status);
        return 1;
    }
    match ep.source.focus(binding, owner, request, &mut peer.budget) {
        Paged::Pending => 1,
        Paged::Ready(_first) if !ep.peer_authorized(peer) => {
            ep.invalidate_removed(client_id, peer);
            1
        }
        Paged::Ready(first) => {
            if !queue_focus_first(ep, peer, (op_id, owner, binding, request), first) {
                abort_pending_focus(ep, peer, (owner, op_id, request), "CAPACITY");
            }
            1
        }
        Paged::Unavailable => {
            abort_pending_focus(ep, peer, (owner, op_id, request), "CAPABILITY_UNAVAILABLE");
            1
        }
    }
}

fn abort_pending_focus(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (owner, op_id, request): (StreamOwner, u64, &str),
    code: &str,
) {
    if retire_peer_focus(&mut ep.decoder, &mut *ep.source, peer, owner, request) {
        ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
    }
    if let Some(mut op) = ep.peers.remove(&op_id) {
        let final_code = if ep.peer_authorized(&op) {
            code
        } else {
            "REVOKED"
        };
        op.finish_operator(final_code);
        let _ = ep.flush_control(&mut op);
        ep.peers.insert(op_id, op);
    }
}

fn pick_focus_target(ep: &ConversationEndpoint, binding: &Binding) -> Option<(u64, StreamOwner)> {
    ep.peers.iter().find_map(|(id, p)| {
        if p.dead || !ep.peer_authorized(p) {
            return None;
        }
        let c = p.stage.client()?;
        if c.binding != *binding || !c.can_accept_focus() {
            return None;
        }
        Some((*id, c.owner()?))
    })
}

fn stage_focus_pending(
    ep: &mut ConversationEndpoint,
    (op_id, op): (u64, &mut Peer),
    (client_id, owner): (u64, StreamOwner),
    (binding, request): (&Binding, String),
    clock: &dyn Clock,
) {
    let Some(mut peer) = ep.peers.remove(&client_id) else {
        ep.source.abort_focus(binding, owner, &request);
        return op.finish_operator("CAPACITY");
    };
    let still_ok = ep.peer_authorized(op)
        && !peer.dead
        && ep.peer_authorized(&peer)
        && !peer.io.has_hangup().unwrap_or(true);
    if !still_ok {
        abort_unready_focus(ep, op, &mut peer, (binding, owner, &request));
        ep.peers.insert(client_id, peer);
        return;
    }
    if let Stage::Client(c) = &mut peer.stage
        && let ClientPhase::Ready { focus, .. } = &mut c.phase
    {
        *focus = Some(FocusPhase::PendingSnapshot {
            operator: op_id,
            request: request.clone(),
        });
    }
    ep.peers.insert(client_id, peer);
    bind_operator_waiter(ep, op, (client_id, owner, request), clock);
}

fn queue_focus_first(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    (op_id, owner, binding, request): (u64, StreamOwner, &Binding, &str),
    first: Page,
) -> bool {
    let Some(tag) = peer.client_frame_tag(
        Some(RequestId::from_str(request)),
        Some((op_id, request.to_owned())),
        WitnessMode::Check,
    ) else {
        return false;
    };
    if let Stage::Client(c) = &mut peer.stage
        && let ClientPhase::Ready { focus, .. } = &mut c.phase
    {
        *focus = Some(FocusPhase::PendingSnapshot {
            operator: op_id,
            request: request.to_owned(),
        });
    }
    #[cfg(test)]
    let _obs = SeatGuard::enter(Some(binding.seat.as_str()));
    queue_focus_lead_frame(ep, peer, (op_id, binding, request), tag, first);
    !peer.dead
        && peer.stage.client().is_some_and(
            |c| matches!(c.active_focus(), Some((o, _, r)) if o == owner && r == request),
        )
}

fn bind_operator_waiter(
    ep: &ConversationEndpoint,
    op: &mut Peer,
    (client_id, owner, request): (u64, StreamOwner, String),
    clock: &dyn Clock,
) {
    let now = clock.now_utc_ms().as_i64();
    if let Stage::Operator(o) = &mut op.stage {
        o.waiting = Some(Waiter {
            request,
            client: client_id,
            owner,
            deadline: now.saturating_add(FOCUS_MS),
            _held: Arc::clone(&ep.held),
        });
    }
}

fn stage_focus_page(
    ep: &mut ConversationEndpoint,
    (op_id, op): (u64, &mut Peer),
    (client_id, owner): (u64, StreamOwner),
    (binding, request): (&Binding, String),
    (first, clock): (Page, &dyn Clock),
) {
    let Some(mut peer) = ep.peers.remove(&client_id) else {
        ep.source.abort_focus(binding, owner, &request);
        return op.finish_operator("CAPACITY");
    };
    let still_ok = ep.peer_authorized(op)
        && !peer.dead
        && ep.peer_authorized(&peer)
        && !peer.io.has_hangup().unwrap_or(true);
    if !still_ok {
        abort_unready_focus(ep, op, &mut peer, (binding, owner, &request));
        ep.peers.insert(client_id, peer);
        return;
    }
    let staged = queue_focus_first(ep, &mut peer, (op_id, owner, binding, &request), first);
    ep.peers.insert(client_id, peer);
    if !staged {
        ep.source.abort_focus(binding, owner, &request);
        ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
        return op.finish_operator("CAPACITY");
    }
    bind_operator_waiter(ep, op, (client_id, owner, request), clock);
}

fn abort_unready_focus(
    ep: &mut ConversationEndpoint,
    op: &mut Peer,
    peer: &mut Peer,
    (binding, owner, request): (&Binding, StreamOwner, &str),
) {
    ep.source.abort_focus(binding, owner, request);
    ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
    if !ep.peer_authorized(peer) {
        peer.clear_out();
        peer.dead = true;
        ep.release_peer(peer);
    }
    let code = if ep.peer_authorized(op) {
        "DISCONNECTED"
    } else {
        "REVOKED"
    };
    op.finish_operator(code);
}

pub(super) fn run_ack(
    ep: &mut ConversationEndpoint,
    (id, clock): (u64, &dyn Clock),
    peer: &mut Peer,
    request: &RequestId,
    cursor: Option<&Value>,
) {
    let seen = peer.seen;
    let client_ok = !peer.dead && ep.peer_authorized(peer) && !peer.io.has_hangup().unwrap_or(true);
    if !client_ok {
        ep.invalidate_removed(id, peer);
        return;
    }
    match catchup_match(peer, request, cursor, seen) {
        AckMatch::Catchup {
            binding,
            owner,
            request: reg_req,
        } => {
            if let Stage::Client(c) = &mut peer.stage {
                c.phase = ClientPhase::VerifyingAck {
                    owner,
                    request: reg_req.clone(),
                };
            }
            let _ = step_register_ack_verify(ep, id, peer, (&binding, owner, &reg_req));
        }
        AckMatch::Focus {
            binding,
            owner,
            op_id,
            focus_req,
        } => {
            set_focus_verifying_ack(peer, op_id, &focus_req);
            let _ =
                step_focus_ack_verify(ep, (id, clock), peer, (&binding, owner, op_id, &focus_req));
        }
        AckMatch::None => {
            ep.counters.ack_refused = ep.counters.ack_refused.saturating_add(1);
            ep.reply_error(peer, request, "REFUSED");
        }
    }
}

fn promote_register_ack_locked(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    (owner, reg_req): (StreamOwner, &RequestId),
) {
    #[cfg(test)]
    ep.fire_seam(
        super::conversation_lifecycle::DeliverySeamPoint::AfterPreflight,
        super::conversation_lifecycle::SeamKind::RegisterAck,
        0,
    );
    let client_key = peer_key_valid(ep, peer);
    let live = ep.live.clone();
    let live_guard = live.as_ref().map(|l| lock_perms(l));
    let perms = live_guard.as_deref();
    let still_ok = !peer.dead
        && peer_perms_valid(ep, perms, peer, client_key)
        && !peer.io.has_hangup().unwrap_or(true);
    if still_ok && let Stage::Client(c) = &mut peer.stage {
        c.phase = ClientPhase::Ready {
            owner,
            request: reg_req.clone(),
            focus: None,
        };
        ep.counters.ack_accepted = ep.counters.ack_accepted.saturating_add(1);
    }
    drop(live_guard);
    #[cfg(test)]
    ep.fire_seam(
        super::conversation_lifecycle::DeliverySeamPoint::AfterLockedValidation,
        super::conversation_lifecycle::SeamKind::RegisterAck,
        0,
    );
    if !still_ok {
        ep.invalidate_removed(client_id, peer);
    }
}

pub(super) fn step_register_ack_verify(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    (binding, owner, reg_req): (&Binding, StreamOwner, &RequestId),
) -> usize {
    if !peer.budget.can_read_and_hash() {
        return 1;
    }
    if peer.dead || !ep.peer_authorized(peer) || peer.io.has_hangup().unwrap_or(true) {
        ep.invalidate_removed(client_id, peer);
        return 1;
    }
    match ep
        .source
        .revalidate_before_send(binding, owner, None, &mut peer.budget)
    {
        WitnessStatus::Pending => 1,
        WitnessStatus::Invalid => {
            ep.gap(peer, reg_req);
            1
        }
        WitnessStatus::Valid => {
            promote_register_ack_locked(ep, client_id, peer, (owner, reg_req));
            1
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusPrep {
    Ready,
    Rejected,
}

fn decide_focus_ack_locked(
    ep: &mut ConversationEndpoint,
    (client_id, clock): (u64, &dyn Clock),
    (peer, op): (&Peer, &Peer),
    (binding, owner, focus_req): (&Binding, StreamOwner, &str),
    prep: FocusPrep,
) -> FocusDecision {
    let (client_key, op_key) = (peer_key_valid(ep, peer), peer_key_valid(ep, op));
    let live = ep.live.clone();
    let live_guard = live.as_ref().map(|l| lock_perms(l));
    let perms = live_guard.as_deref();
    let client_ok = !peer.dead
        && peer_perms_valid(ep, perms, peer, client_key)
        && !peer.io.has_hangup().unwrap_or(true);
    let decision = if client_ok {
        let status = check_operator_locked(
            ep,
            perms,
            op,
            (client_id, owner, focus_req),
            (op_key, clock),
        );
        commit_locked_focus(&mut *ep.source, status, prep, (binding, owner, focus_req))
    } else {
        FocusDecision::ClientRevoked
    };
    drop(live_guard);
    if decision != FocusDecision::Committed {
        ep.source.abort_focus(binding, owner, focus_req);
    }
    ep.source.cleanup_displaced();
    decision
}

fn commit_locked_focus(
    source: &mut dyn super::conversation_endpoint::SnapshotSource,
    status: OperatorCheck,
    prep: FocusPrep,
    (binding, owner, focus_req): (&Binding, StreamOwner, &str),
) -> FocusDecision {
    match status {
        OperatorCheck::Ready
            if prep == FocusPrep::Ready && source.commit_focus(binding, owner, focus_req) =>
        {
            FocusDecision::Committed
        }
        OperatorCheck::Ready => FocusDecision::Unavailable,
        OperatorCheck::Revoked => FocusDecision::OpRevoked,
        OperatorCheck::TimedOut => FocusDecision::TimedOut,
        OperatorCheck::Dead => FocusDecision::Dead,
    }
}

fn ack_peers_still_live(
    ep: &ConversationEndpoint,
    peer: &Peer,
    op: &Peer,
    (client_id, owner, focus_req): (u64, StreamOwner, &str),
    clock: &dyn Clock,
) -> bool {
    let client_ok = !peer.dead && ep.peer_authorized(peer) && !peer.io.has_hangup().unwrap_or(true);
    let op_ok = check_operator_locked(
        ep,
        None,
        op,
        (client_id, owner, focus_req),
        (peer_key_valid(ep, op), clock),
    ) == OperatorCheck::Ready;
    client_ok && op_ok
}

pub(super) fn step_focus_ack_verify(
    ep: &mut ConversationEndpoint,
    (client_id, clock): (u64, &dyn Clock),
    peer: &mut Peer,
    (binding, owner, op_id, focus_req): (&Binding, StreamOwner, u64, &str),
) -> usize {
    if !peer.budget.can_read_and_hash() {
        return 1;
    }
    let Some(mut op) = ep.peers.remove(&op_id) else {
        clear_peer_focus_wire(&mut ep.decoder, peer, focus_req);
        clear_focus_slot(peer, owner, focus_req);
        ep.source.abort_focus(binding, owner, focus_req);
        ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
        ep.counters.ack_refused = ep.counters.ack_refused.saturating_add(1);
        ep.reply_error(peer, &RequestId::from_str(focus_req), "REFUSED");
        return 1;
    };
    let prep = if ack_peers_still_live(ep, peer, &op, (client_id, owner, focus_req), clock) {
        match ep
            .source
            .prepare_focus_commit(binding, owner, focus_req, &mut peer.budget)
        {
            WitnessStatus::Pending => {
                ep.peers.insert(op_id, op);
                return 1;
            }
            WitnessStatus::Valid => FocusPrep::Ready,
            WitnessStatus::Invalid => FocusPrep::Rejected,
        }
    } else {
        FocusPrep::Rejected
    };
    clear_focus_slot(peer, owner, focus_req);
    let decision = decide_focus_ack_locked(
        ep,
        (client_id, clock),
        (peer, &op),
        (binding, owner, focus_req),
        prep,
    );
    apply_focus_decision(ep, peer, &mut op, focus_req, decision);
    ep.peers.insert(op_id, op);
    1
}

fn finish_refused_focus(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    op: &mut Peer,
    focus_req: &str,
    code: Option<&str>,
) {
    ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
    ep.counters.ack_refused = ep.counters.ack_refused.saturating_add(1);
    if let Some(c) = code {
        op.finish_operator(c);
        let _ = ep.flush_control(op);
    } else {
        if let Stage::Operator(o) = &mut op.stage {
            o.waiting = None;
        }
        op.dead = true;
    }
    ep.reply_error(peer, &RequestId::from_str(focus_req), "REFUSED");
}

fn apply_focus_decision(
    ep: &mut ConversationEndpoint,
    peer: &mut Peer,
    op: &mut Peer,
    focus_req: &str,
    decision: FocusDecision,
) {
    match decision {
        FocusDecision::Committed => {
            retire_peer_ready_upsert(&mut ep.decoder, peer);
            if let Stage::Client(c) = &mut peer.stage {
                c.pending_upserts.clear();
                c.upsert_encoder = None;
            }
            ep.counters.ack_accepted = ep.counters.ack_accepted.saturating_add(1);
            ep.counters.focus_committed = ep.counters.focus_committed.saturating_add(1);
            op.finish_operator("FOCUSED");
            let _ = ep.flush_control(op);
        }
        FocusDecision::Unavailable => {
            ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
            op.finish_operator("CAPABILITY_UNAVAILABLE");
            let _ = ep.flush_control(op);
        }
        FocusDecision::ClientRevoked => {
            ep.counters.focus_aborted = ep.counters.focus_aborted.saturating_add(1);
            peer.clear_out();
            peer.dead = true;
            ep.release_peer(peer);
            if !op.dead {
                let code = if ep.peer_authorized(op) {
                    "DISCONNECTED"
                } else {
                    "REVOKED"
                };
                op.finish_operator(code);
                let _ = ep.flush_control(op);
            }
        }
        FocusDecision::OpRevoked => finish_refused_focus(ep, peer, op, focus_req, Some("REVOKED")),
        FocusDecision::TimedOut => {
            ep.counters.focus_timed_out = ep.counters.focus_timed_out.saturating_add(1);
            finish_refused_focus(ep, peer, op, focus_req, Some("TIMEOUT"));
        }
        FocusDecision::Dead => finish_refused_focus(ep, peer, op, focus_req, None),
    }
}
