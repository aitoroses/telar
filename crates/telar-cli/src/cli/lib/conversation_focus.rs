use super::conversation_auth::{
    AUTH_FORMAT, Binding, Credentials, Hello, Offer, PREFACE_BYTES, Proof, Purpose, SOCKET,
    Transcript, nonce_hex,
};
use super::conversation_delivery::{FOCUS_MS, FlushOutcome, FrameOwner, Peer};
use super::conversation_endpoint::{ConversationEndpoint, Page, Paged};
use super::conversation_lifecycle::{
    AckMatch, Client, ClientPhase, PageKind, Permissions, Stage, StreamOwner, Waiter,
    catchup_match, clear_focus_slot, lock_perms, retire_peer_focus,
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
    let wait = (Arc::clone(&env.time), env.wait);
    let mut io = UnixPeer::connect(&files, SOCKET, wait).map_err(|e| offline(&e))?;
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
    let proof = key.prove("peer", &t);
    let Some(proof) = proof.filter(|_| key.verify("host", &t, &offer.proof)) else {
        return Err(unauthorized("the host did not prove the operator key"));
    };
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
enum OperatorCheck {
    Ready,
    Revoked,
    TimedOut,
    Dead,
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

enum UnstartedFocusAction {
    Allow,
    DropOrphan,
    RevokeClient,
    AbortOp(u64, OperatorCheck),
}

fn check_live_authorized(
    ep: &ConversationEndpoint,
    perms: Option<&Permissions>,
    peer: &Peer,
) -> bool {
    if matches!(peer.stage, Stage::Closing) {
        return peer.has_only_control_out();
    }
    let Some((purpose, binding, key, stamp)) = peer.binding() else {
        return true;
    };
    if !ep.perms.is_valid(binding, stamp) {
        return false;
    }
    if let Some(live) = perms
        && !live.is_valid(binding, stamp)
    {
        return false;
    }
    ep.scoped_key(purpose, &binding.surface).ok().as_ref() == Some(key)
}

fn check_operator_with(
    ep: &ConversationEndpoint,
    perms: Option<&Permissions>,
    op: &Peer,
    (client_id, owner, request): (u64, StreamOwner, &str),
    clock: &dyn Clock,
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
    if !check_live_authorized(ep, perms, op) {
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

pub(super) fn flush_peer(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    clock: &dyn Clock,
) -> FlushOutcome {
    let mut total = FlushOutcome::default();
    loop {
        let pre = peer.flush_until_unstarted_focus();
        total.sent = total.sent.saturating_add(pre.sent);
        total.held |= pre.held;
        if peer.dead {
            return total;
        }
        let Some((owner, req)) = peer.unstarted_focus_front() else {
            return total;
        };
        if !guard_unstarted_focus(ep, client_id, peer, (owner, &req), clock) {
            continue;
        }
        let step = peer.flush_front_frame();
        total.sent = total.sent.saturating_add(step.sent);
        total.held |= step.held;
        if step.sent == 0 || step.held {
            return total;
        }
    }
}

fn evaluate_unstarted_focus(
    ep: &ConversationEndpoint,
    client_id: u64,
    peer: &Peer,
    (owner, request): (StreamOwner, &str),
    clock: &dyn Clock,
) -> UnstartedFocusAction {
    let Some((active_owner, op_id, active_req)) =
        peer.stage.client().and_then(Client::active_focus)
    else {
        return UnstartedFocusAction::DropOrphan;
    };
    if active_owner != owner || active_req != request {
        return UnstartedFocusAction::DropOrphan;
    }
    let live_guard = ep.live.as_ref().map(|l| lock_perms(l));
    let perms = live_guard.as_deref();
    if peer.dead || !check_live_authorized(ep, perms, peer) || peer.io.has_hangup().unwrap_or(true)
    {
        drop(live_guard);
        return UnstartedFocusAction::RevokeClient;
    }
    let status = ep.peers.get(&op_id).map_or(OperatorCheck::Dead, |op| {
        check_operator_with(ep, perms, op, (client_id, owner, request), clock)
    });
    drop(live_guard);
    match status {
        OperatorCheck::Ready => UnstartedFocusAction::Allow,
        OperatorCheck::Revoked | OperatorCheck::TimedOut | OperatorCheck::Dead => {
            UnstartedFocusAction::AbortOp(op_id, status)
        }
    }
}

fn guard_unstarted_focus(
    ep: &mut ConversationEndpoint,
    client_id: u64,
    peer: &mut Peer,
    (owner, request): (StreamOwner, &str),
    clock: &dyn Clock,
) -> bool {
    match evaluate_unstarted_focus(ep, client_id, peer, (owner, request), clock) {
        UnstartedFocusAction::Allow => true,
        UnstartedFocusAction::DropOrphan => {
            peer.discard_focus(owner, request);
            false
        }
        UnstartedFocusAction::RevokeClient => {
            ep.invalidate_removed(client_id, peer);
            false
        }
        UnstartedFocusAction::AbortOp(op_id, status) => {
            retire_peer_focus(&mut *ep.source, peer, owner, request);
            finish_aborted_operator(ep, op_id, status);
            false
        }
    }
}

fn finish_aborted_operator(ep: &mut ConversationEndpoint, op_id: u64, status: OperatorCheck) {
    let Some(mut op) = ep.peers.remove(&op_id) else {
        return;
    };
    match status {
        OperatorCheck::Revoked => {
            op.finish_operator("REVOKED");
            let _ = op.flush();
        }
        OperatorCheck::TimedOut => {
            op.finish_operator("TIMEOUT");
            let _ = op.flush();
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
    let Paged::Ready(first) = ep.source.focus(&binding, owner, &request) else {
        return op.finish_operator("CAPABILITY_UNAVAILABLE");
    };
    stage_focus_page(
        ep,
        (op_id, op),
        (client_id, owner),
        (&binding, request),
        (first, clock),
    );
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
    let body = json!({ "requestId": request });
    if let Some(lead) = ep.decoder.encode(binding, "focus", &body)
        && peer.queue_owned(&lead, FrameOwner::Focus(owner, request.clone()))
    {
        ep.offer(&mut peer, (op_id, &request, PageKind::Focus), first);
    }
    let staged = !peer.dead
        && peer
            .stage
            .client()
            .is_some_and(|c| c.active_focus().is_some());
    ep.peers.insert(client_id, peer);
    if !staged {
        ep.source.abort_focus(binding, owner, &request);
        return op.finish_operator("CAPACITY");
    }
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

fn abort_unready_focus(
    ep: &mut ConversationEndpoint,
    op: &mut Peer,
    peer: &mut Peer,
    (binding, owner, request): (&Binding, StreamOwner, &str),
) {
    ep.source.abort_focus(binding, owner, request);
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
    request: &str,
    cursor: Option<&Value>,
) {
    let seen = peer.seen;
    let client_ok = !peer.dead && ep.peer_authorized(peer) && !peer.io.has_hangup().unwrap_or(true);
    if !client_ok {
        ep.invalidate_removed(id, peer);
        return;
    }
    match catchup_match(peer, request, cursor, seen) {
        AckMatch::Catchup(owner, reg_req) => {
            if let Stage::Client(c) = &mut peer.stage {
                c.phase = ClientPhase::Ready {
                    owner,
                    request: reg_req,
                    focus: None,
                };
            }
        }
        AckMatch::Focus {
            binding,
            owner,
            op_id,
            focus_req,
        } => resolve_focus_ack(ep, (id, clock), peer, (&binding, owner, op_id, &focus_req)),
        AckMatch::None => ep.reply_error(peer, request, "REFUSED"),
    }
}

fn decide_focus_ack(
    ep: &mut ConversationEndpoint,
    (client_id, clock): (u64, &dyn Clock),
    (peer, op): (&Peer, &Peer),
    (binding, owner, focus_req): (&Binding, StreamOwner, &str),
) -> FocusDecision {
    let live = ep.live.clone();
    let live_guard = live.as_ref().map(|l| lock_perms(l));
    let perms = live_guard.as_deref();
    let client_ok = !peer.dead
        && check_live_authorized(ep, perms, peer)
        && !peer.io.has_hangup().unwrap_or(true);
    let decision = if client_ok {
        match check_operator_with(ep, perms, op, (client_id, owner, focus_req), clock) {
            OperatorCheck::Ready => {
                if ep.source.commit_focus(binding, owner, focus_req) {
                    FocusDecision::Committed
                } else {
                    FocusDecision::Unavailable
                }
            }
            OperatorCheck::Revoked => {
                ep.source.abort_focus(binding, owner, focus_req);
                FocusDecision::OpRevoked
            }
            OperatorCheck::TimedOut => {
                ep.source.abort_focus(binding, owner, focus_req);
                FocusDecision::TimedOut
            }
            OperatorCheck::Dead => {
                ep.source.abort_focus(binding, owner, focus_req);
                FocusDecision::Dead
            }
        }
    } else {
        ep.source.abort_focus(binding, owner, focus_req);
        FocusDecision::ClientRevoked
    };
    drop(live_guard);
    decision
}

fn resolve_focus_ack(
    ep: &mut ConversationEndpoint,
    (client_id, clock): (u64, &dyn Clock),
    peer: &mut Peer,
    (binding, owner, op_id, focus_req): (&Binding, StreamOwner, u64, &str),
) {
    clear_focus_slot(peer, owner, focus_req);
    let Some(mut op) = ep.peers.remove(&op_id) else {
        ep.source.abort_focus(binding, owner, focus_req);
        ep.reply_error(peer, focus_req, "REFUSED");
        return;
    };
    let decision = decide_focus_ack(
        ep,
        (client_id, clock),
        (peer, &op),
        (binding, owner, focus_req),
    );
    apply_focus_decision(ep, peer, &mut op, focus_req, decision);
    ep.peers.insert(op_id, op);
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
            op.finish_operator("FOCUSED");
            let _ = op.flush();
        }
        FocusDecision::Unavailable => {
            op.finish_operator("CAPABILITY_UNAVAILABLE");
            let _ = op.flush();
        }
        FocusDecision::ClientRevoked => {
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
                let _ = op.flush();
            }
        }
        FocusDecision::OpRevoked => {
            op.finish_operator("REVOKED");
            let _ = op.flush();
            ep.reply_error(peer, focus_req, "REFUSED");
        }
        FocusDecision::TimedOut => {
            op.finish_operator("TIMEOUT");
            let _ = op.flush();
            ep.reply_error(peer, focus_req, "REFUSED");
        }
        FocusDecision::Dead => {
            if let Stage::Operator(o) = &mut op.stage {
                o.waiting = None;
            }
            op.dead = true;
            ep.reply_error(peer, focus_req, "REFUSED");
        }
    }
}
