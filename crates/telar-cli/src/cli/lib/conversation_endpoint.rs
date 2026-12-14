use super::conversation_auth::{
    AUTH_FORMAT, Binding, Credentials, Hello, Key, Offer, Proof, Purpose, SOCKET, Transcript,
    is_nonce, nonce_hex,
};
use super::conversation_delivery::{
    ACCEPTS_PER_TURN, FOCUS_MS, FRAMES_PER_TURN, FlushOutcome, HANDSHAKE_MS, LINE_MS,
    MAX_HANDSHAKES, MAX_PEERS, OUT_BYTES, Peer,
};
use super::conversation_host::{Authority, ConversationDriver};
use super::conversation_lifecycle::{
    ActivityEvent, AuthorityUpdate, Client, ClientPhase, LivePermissions, Operator, PageKind,
    Permissions, Proving, Stage, StepAction, StreamOwner, apply_offered_page, lock_perms,
    next_step_action, pending_route_info, retire_peer_focus, run_ack, run_focus,
};
use super::conversation_wire::{Decoder, Direction};
use super::home::files_for_dir;
use core::time::Duration;
use core::{fmt, mem};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use telar_powers::files::{UnixEndpoint, UnixPeer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub cursor: Value,
    pub items: Vec<Value>,
    pub complete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paged {
    Ready(Page),
    Pending,
    Unavailable,
}

pub(super) type Upserts = Vec<(Value, Value)>;

pub trait SnapshotSource: Send {
    fn page(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        from: Option<&Value>,
    ) -> Paged;
    fn focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) -> Paged {
        self.page(binding, owner, request, None)
    }
    fn next(&mut self, binding: &Binding, owner: StreamOwner, from: &Value) -> Paged {
        self.page(binding, owner, "", Some(from))
    }
    fn commit_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> bool {
        true
    }
    fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {}
    fn changes(&mut self, _: &Binding, _: StreamOwner) -> Option<Upserts> {
        Some(Vec::new())
    }
    fn release(&mut self, _: &Binding, _: StreamOwner) {}
    fn prune_authority(&mut self, _: &BTreeSet<String>, _: &BTreeMap<String, String>) {}
}

pub struct ConversationEndpoint {
    pub(super) io: UnixEndpoint,
    pub(super) creds: Credentials,
    pub(super) decoder: Decoder,
    pub(super) source: Box<dyn SnapshotSource>,
    pub(super) perms: Permissions,
    pub(super) live: Option<LivePermissions>,
    pub(super) epoch: String,
    pub(super) peers: BTreeMap<u64, Peer>,
    pub(super) next_id: u64,
    pub(super) next_owner: u64,
    pub(super) held: Arc<()>,
}

impl ConversationEndpoint {
    pub fn open(
        state_dir: &Path,
        credentials: &Path,
        authority: Authority,
        source: Box<dyn SnapshotSource>,
    ) -> Result<Self, String> {
        let unavailable = |e: String| format!("CONVERSATION_UNAVAILABLE: {e}");
        let creds = Credentials::open(credentials).map_err(unavailable)?;
        let decoder = Decoder::load()?;
        let files = files_for_dir(state_dir).map_err(unavailable)?;
        let io = UnixEndpoint::bind(&files, SOCKET.0, SOCKET.1)
            .map_err(|e| unavailable(e.to_string()))?;
        Ok(Self {
            io,
            creds,
            decoder,
            source,
            perms: Permissions::from_authority(authority),
            live: None,
            epoch: nonce_hex()?,
            peers: BTreeMap::new(),
            next_id: 0,
            next_owner: 0,
            held: Arc::new(()),
        })
    }

    #[must_use]
    pub fn socket(&self) -> &Path {
        self.io.path()
    }

    const fn mint_owner(&mut self) -> StreamOwner {
        self.next_owner = self.next_owner.saturating_add(1);
        StreamOwner(self.next_owner)
    }

    pub(super) fn peer_authorized(&self, peer: &Peer) -> bool {
        let Some((purpose, binding, key, stamp)) = peer.binding() else {
            return true;
        };
        if !self.perms.is_valid(binding, stamp) {
            return false;
        }
        if let Some(live) = &self.live
            && !lock_perms(live).is_valid(binding, stamp)
        {
            return false;
        }
        self.scoped_key(purpose, &binding.surface).ok().as_ref() == Some(key)
    }

    fn scoped_key(&self, purpose: Purpose, surface: &str) -> Result<Key, String> {
        let surfaces = self.perms.surfaces.keys().cloned();
        self.creds
            .distinct_key(&self.perms.instance, (purpose, surface), surfaces)
    }

    fn invalidate_stale_peers(&mut self) {
        let ids: Vec<u64> = self.peers.keys().copied().collect();
        for id in ids {
            let stale = self
                .peers
                .get(&id)
                .is_some_and(|p| !p.dead && !self.peer_authorized(p));
            if stale {
                self.revoke_peer(id);
            }
        }
    }

    fn revoke_peer(&mut self, id: u64) {
        let Some(mut peer) = self.peers.remove(&id) else {
            return;
        };
        match &mut peer.stage {
            Stage::Operator(o) => {
                let waiting = o.waiting.take();
                peer.finish_operator("REVOKED");
                let _ = peer.flush();
                self.peers.insert(id, peer);
                if let Some(w) = waiting {
                    self.abort_client_focus(w.client, w.owner, &w.request);
                }
            }
            Stage::Client(_) => {
                peer.clear_out();
                peer.dead = true;
                self.retire_client_on_loss(id, &mut peer);
                self.release_peer(&mut peer);
                self.peers.insert(id, peer);
            }
            Stage::Hello | Stage::Proving(_) | Stage::Closing => {
                peer.clear_out();
                peer.dead = true;
                self.peers.insert(id, peer);
            }
        }
    }

    pub(super) fn abort_client_focus(&mut self, client_id: u64, owner: StreamOwner, request: &str) {
        if let Some(peer) = self.peers.get_mut(&client_id) {
            retire_peer_focus(&mut *self.source, peer, owner, request);
        }
    }

    pub(super) fn retire_client_on_loss(&mut self, client_id: u64, peer: &mut Peer) {
        let active = peer.stage.client().and_then(Client::active_focus);
        let Some((owner, op_id, req)) = active.map(|(o, op, r)| (o, op, r.to_owned())) else {
            return;
        };
        retire_peer_focus(&mut *self.source, peer, owner, &req);
        self.finish_waiting_operator(op_id, (client_id, owner, &req));
    }

    fn finish_waiting_operator(
        &mut self,
        op_id: u64,
        (client_id, owner, req): (u64, StreamOwner, &str),
    ) {
        let Some(mut op) = self.peers.remove(&op_id) else {
            return;
        };
        let matches = op
            .stage
            .waiter()
            .is_some_and(|w| w.client == client_id && w.owner == owner && w.request == req);
        if matches && !op.dead {
            let code = if self.peer_authorized(&op) {
                "DISCONNECTED"
            } else {
                "REVOKED"
            };
            op.finish_operator(code);
            let _ = op.flush();
        }
        self.peers.insert(op_id, op);
    }

    pub(super) fn release_peer(&mut self, peer: &mut Peer) {
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        let Some(owner) = c.owner() else {
            return;
        };
        let binding = c.binding.clone();
        if let ClientPhase::Ready { focus: Some(f), .. } = &c.phase {
            let req = f.request().to_owned();
            self.source.abort_focus(&binding, owner, &req);
        }
        c.phase = ClientPhase::Unregistered;
        peer.clear_boundary();
        self.source.release(&binding, owner);
    }

    fn accept(&mut self, now: i64) -> usize {
        let mut accepted = 0_usize;
        while accepted < ACCEPTS_PER_TURN {
            let Ok(Some(io)) = self.io.accept() else {
                break;
            };
            accepted = accepted.saturating_add(1);
            let pending = self
                .peers
                .values()
                .filter(|p| p.stage.handshaking())
                .count();
            if self.peers.len() >= MAX_PEERS || pending >= MAX_HANDSHAKES {
                drop(io);
                continue;
            }
            self.next_id = self.next_id.saturating_add(1);
            self.peers.insert(self.next_id, Peer::new(io, now));
        }
        accepted
    }

    fn service(&mut self, id: u64, now: i64) -> usize {
        let Some(mut peer) = self.peers.remove(&id) else {
            return 0;
        };
        if peer.dead {
            self.peers.insert(id, peer);
            return 0;
        }
        let mut work = read_peer(&mut peer, now);
        if peer.dead {
            self.on_peer_eof(id, &mut peer);
            self.peers.insert(id, peer);
            return work.saturating_add(1);
        }
        work = work.saturating_add(self.drain_frames(id, &mut peer, now));
        if peer.dead {
            self.on_peer_eof(id, &mut peer);
        } else if !self.peer_authorized(&peer) {
            self.invalidate_removed(id, &mut peer);
        } else {
            let fl = peer.flush();
            work = work
                .saturating_add(fl.sent)
                .saturating_add(usize::from(fl.held));
            if peer.dead {
                self.on_peer_eof(id, &mut peer);
            }
        }
        let more = !peer.dead && peer.lines.has_line();
        self.peers.insert(id, peer);
        work.saturating_add(usize::from(more))
    }

    fn drain_frames(&mut self, id: u64, peer: &mut Peer, now: i64) -> usize {
        let mut work = 0_usize;
        for _ in 0..FRAMES_PER_TURN {
            if peer.dead || matches!(peer.stage, Stage::Closing) {
                break;
            }
            match peer.lines.next_line(peer.max_line(), now) {
                None => break,
                Some(Err(_)) => {
                    peer.in_marks.pop_front();
                    self.malformed(id, peer, "INVALID_FRAME");
                }
                Some(Ok(line)) => {
                    peer.seen = peer.in_marks.pop_front().unwrap_or(0);
                    self.handle(id, peer, &line, now);
                }
            }
            work = work.saturating_add(1);
        }
        work
    }

    fn on_peer_eof(&mut self, id: u64, peer: &mut Peer) {
        if let Stage::Operator(o) = &mut peer.stage {
            if let Some(w) = o.waiting.take() {
                self.abort_client_focus(w.client, w.owner, &w.request);
            }
            return;
        }
        if matches!(peer.stage, Stage::Client(_)) {
            self.retire_client_on_loss(id, peer);
            self.release_peer(peer);
        }
    }

    pub(super) fn invalidate_removed(&mut self, id: u64, peer: &mut Peer) {
        if let Stage::Operator(o) = &mut peer.stage {
            let waiting = o.waiting.take();
            peer.finish_operator("REVOKED");
            if let Some(w) = waiting {
                self.abort_client_focus(w.client, w.owner, &w.request);
            }
            let _ = peer.flush();
            return;
        }
        peer.clear_out();
        peer.dead = true;
        self.retire_client_on_loss(id, peer);
        self.release_peer(peer);
    }

    fn malformed(&mut self, id: u64, peer: &mut Peer, code: &str) {
        match &peer.stage {
            Stage::Client(c) => {
                let line = self
                    .decoder
                    .encode(&c.binding, "error", &json!({ "code": code }));
                self.retire_client_on_loss(id, peer);
                self.release_peer(peer);
                if let Some(line) = line {
                    let _ = peer.queue(&line);
                }
                peer.stage = Stage::Closing;
            }
            Stage::Hello | Stage::Proving(_) => peer.refuse("INVALID_PREFACE"),
            Stage::Operator(_) | Stage::Closing => {
                self.on_peer_eof(id, peer);
                peer.dead = true;
            }
        }
    }

    fn handle(&mut self, id: u64, peer: &mut Peer, line: &str, now: i64) {
        match mem::replace(&mut peer.stage, Stage::Closing) {
            Stage::Hello => self.hello(peer, line),
            Stage::Proving(p) => self.prove((id, now), peer, *p, line),
            Stage::Client(c) => {
                peer.stage = Stage::Client(c);
                self.client((id, now), peer, line);
            }
            Stage::Operator(o) => {
                if let Some(w) = o.waiting {
                    self.abort_client_focus(w.client, w.owner, &w.request);
                }
                peer.dead = true;
            }
            Stage::Closing => peer.dead = true,
        }
    }

    fn hello(&self, peer: &mut Peer, line: &str) {
        let Some(hello) = strict::<Hello>(line).filter(|h| h.auth == AUTH_FORMAT) else {
            return peer.refuse("INVALID_PREFACE");
        };
        if !is_nonce(&hello.nonce) {
            return peer.refuse("INVALID_PREFACE");
        }
        let Some((binding, stamp)) = self.perms.stamp_for(&hello.surface, &hello.seat) else {
            return peer.refuse("UNKNOWN_BINDING");
        };
        if let Some(live) = &self.live
            && !lock_perms(live).is_valid(&binding, stamp)
        {
            return peer.refuse("UNKNOWN_BINDING");
        }
        let key = self.scoped_key(hello.purpose, &hello.surface);
        let (Ok(key), Ok(challenge)) = (key, nonce_hex()) else {
            return peer.refuse("UNAUTHORIZED");
        };
        let p = Proving {
            purpose: hello.purpose,
            binding,
            key,
            stamp,
            nonce: hello.nonce,
            challenge,
        };
        let Some(proof) = p.key.prove("host", &self.transcript(&p)) else {
            return peer.refuse("UNAUTHORIZED");
        };
        let reply = Offer {
            binding: p.binding.clone(),
            epoch: self.epoch.clone(),
            challenge: p.challenge.clone(),
            proof,
        };
        let _ = peer.queue(&json!(reply).to_string());
        peer.stage = Stage::Proving(Box::new(p));
    }

    fn transcript<'a>(&'a self, p: &'a Proving) -> Transcript<'a> {
        Transcript {
            purpose: p.purpose,
            binding: &p.binding,
            epoch: &self.epoch,
            nonce: &p.nonce,
            challenge: &p.challenge,
        }
    }

    fn prove(&mut self, (id, now): (u64, i64), peer: &mut Peer, p: Proving, line: &str) {
        let proof = strict::<Proof>(line);
        let t = self.transcript(&p);
        let fresh = self.scoped_key(p.purpose, &p.binding.surface).ok();
        let valid = self.perms.is_valid(&p.binding, p.stamp)
            && self
                .live
                .as_ref()
                .is_none_or(|l| lock_perms(l).is_valid(&p.binding, p.stamp))
            && fresh.as_ref() == Some(&p.key);
        if !valid || !proof.is_some_and(|x| p.key.verify("peer", &t, &x.proof)) {
            return peer.refuse("UNAUTHORIZED");
        }
        let _ = peer.queue(&json!({ "accepted": true }).to_string());
        let (binding, key, stamp) = (p.binding, p.key, p.stamp);
        if p.purpose == Purpose::Operator {
            let op = Operator {
                binding,
                key,
                stamp,
                waiting: None,
            };
            peer.stage = Stage::Operator(Box::new(op));
            return run_focus(self, id, peer, now);
        }
        let client = Client {
            binding,
            key,
            stamp,
            phase: ClientPhase::Unregistered,
            activity: None,
        };
        peer.stage = Stage::Client(Box::new(client));
    }

    pub(super) fn offer(
        &mut self,
        peer: &mut Peer,
        (op_id, request, kind): (u64, &str, PageKind),
        page: Page,
    ) {
        let Some(binding) = peer.stage.client().map(|c| c.binding.clone()) else {
            return;
        };
        let body = json!({
            "requestId": request,
            "cursor": page.cursor,
            "items": page.items,
            "complete": page.complete
        });
        let Some(line) = self.decoder.encode(&binding, "snapshot", &body) else {
            return self.gap(peer, request);
        };
        let end = if page.complete {
            let Some(end) = peer.queue_boundary(&line) else {
                return;
            };
            Some(end)
        } else {
            if !peer.queue(&line) {
                return;
            }
            None
        };
        apply_offered_page(peer, (op_id, request, kind), page.cursor, end);
    }

    fn gap(&mut self, peer: &mut Peer, request: &str) {
        self.reply_error(peer, request, "CAPABILITY_UNAVAILABLE");
        self.release_peer(peer);
        peer.stage = Stage::Closing;
    }

    fn has_live_owner(&self, binding: &Binding) -> bool {
        self.peers.values().any(|p| {
            !p.dead
                && p.stage
                    .client()
                    .is_some_and(|c| c.binding == *binding && c.is_registered())
        })
    }

    fn client(&mut self, (id, now): (u64, i64), peer: &mut Peer, line: &str) {
        let Stage::Client(c) = &peer.stage else {
            return;
        };
        let binding = c.binding.clone();
        let frame = match self.decoder.decode(line, &binding, Direction::ClientToHost) {
            Ok(frame) => frame,
            Err(code) => return self.malformed(id, peer, &code),
        };
        let text = |k: &str| frame.get(k).and_then(Value::as_str).map(ToOwned::to_owned);
        let request = text("requestId").unwrap_or_default();
        match text("kind").as_deref() {
            Some("register") => self.register((peer, now), &request, frame.get("cursor")),
            Some("ack") => run_ack(self, (id, now), peer, &request, frame.get("cursor")),
            Some("error") => self.client_error(peer, &request, &text("code").unwrap_or_default()),
            _ => self.reply_error(peer, &request, "CAPABILITY_UNAVAILABLE"),
        }
    }

    fn client_error(&mut self, peer: &mut Peer, request: &str, code: &str) {
        let result = if code == "CAPABILITY_UNAVAILABLE" {
            "UI_UNAVAILABLE"
        } else {
            "REFUSED"
        };
        let active = peer.stage.client().and_then(Client::active_focus);
        let Some((owner, op_id, f_req)) = active.map(|(o, op, r)| (o, op, r.to_owned())) else {
            return;
        };
        if f_req != request {
            return;
        }
        retire_peer_focus(&mut *self.source, peer, owner, request);
        if let Some(mut op) = self.peers.remove(&op_id) {
            let ok = self.peer_authorized(&op);
            op.finish_operator(if ok { result } else { "REVOKED" });
            let _ = op.flush();
            self.peers.insert(op_id, op);
        }
    }

    pub(super) fn reply_error(&mut self, peer: &mut Peer, request: &str, code: &str) {
        let Stage::Client(c) = &peer.stage else {
            return;
        };
        let body = json!({ "code": code, "requestId": request });
        if let Some(line) = self.decoder.encode(&c.binding, "error", &body) {
            let _ = peer.queue(&line);
        }
    }

    fn register(&mut self, (peer, now): (&mut Peer, i64), request: &str, cursor: Option<&Value>) {
        if !self.peer_authorized(peer) {
            peer.clear_out();
            peer.dead = true;
            return;
        }
        let Some(c) = peer.stage.client() else {
            return;
        };
        let binding = c.binding.clone();
        if c.is_registered() || self.has_live_owner(&binding) {
            return self.reply_error(peer, request, "CONFLICT");
        }
        self.detach_dead_same_gen(&binding);
        let owner = self.mint_owner();
        if let Stage::Client(c) = &mut peer.stage {
            c.phase = ClientPhase::PendingRoute {
                owner,
                request: request.to_owned(),
                cursor: cursor.cloned(),
                deadline: now.saturating_add(FOCUS_MS),
            };
        }
        self.registering(peer, now);
    }

    fn detach_dead_same_gen(&mut self, binding: &Binding) {
        let ids: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| {
                p.dead
                    && p.stage
                        .client()
                        .is_some_and(|c| c.binding == *binding && c.is_registered())
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(mut peer) = self.peers.remove(&id) {
                self.release_peer(&mut peer);
                self.peers.insert(id, peer);
            }
        }
    }

    fn registering(&mut self, peer: &mut Peer, now: i64) {
        let Some((binding, owner, request, cursor, deadline)) = pending_route_info(peer) else {
            return;
        };
        let late = now > deadline;
        let first = match self.source.page(&binding, owner, &request, cursor.as_ref()) {
            Paged::Pending if !late => return,
            Paged::Ready(first) => first,
            Paged::Pending | Paged::Unavailable => return self.gap(peer, &request),
        };
        if !self.peer_authorized(peer) {
            peer.clear_out();
            peer.dead = true;
            self.release_peer(peer);
            return;
        }
        self.offer(peer, (0, &request, PageKind::Register), first);
    }

    fn pump(&mut self, now: i64) -> usize {
        let waiting: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.dead && p.stage.client().is_some_and(Client::is_registered))
            .map(|(id, _)| *id)
            .collect();
        let mut work = 0_usize;
        for id in &waiting {
            let Some(mut peer) = self.peers.remove(id) else {
                continue;
            };
            if !self.peer_authorized(&peer) {
                self.invalidate_removed(*id, &mut peer);
                self.peers.insert(*id, peer);
                continue;
            }
            let stepped = self.step(*id, &mut peer, now);
            let fl = if peer.dead {
                FlushOutcome::default()
            } else {
                peer.flush()
            };
            if peer.dead {
                self.on_peer_eof(*id, &mut peer);
            }
            work = work
                .saturating_add(stepped)
                .saturating_add(fl.sent)
                .saturating_add(usize::from(fl.held));
            self.peers.insert(*id, peer);
        }
        work
    }

    fn emit_initial_activity(&mut self, peer: &mut Peer) {
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        let shown = self
            .perms
            .activity
            .get(&c.binding.seat)
            .cloned()
            .unwrap_or_else(|| json!({ "state": "idle" }));
        if c.activity.replace(shown.clone()).as_ref() != Some(&shown)
            && let Some(line) = self.decoder.encode(&c.binding, "activity", &shown)
        {
            let _ = peer.queue(&line);
        }
    }

    fn step(&mut self, id: u64, peer: &mut Peer, now: i64) -> usize {
        self.emit_initial_activity(peer);
        if peer.dead {
            return 0;
        }
        let Some(action) = next_step_action(peer) else {
            return 0;
        };
        match action {
            StepAction::PendingRoute => {
                self.registering(peer, now);
                0
            }
            StepAction::Page {
                binding,
                owner,
                op_id,
                request,
                cursor,
                kind,
            } => self.step_page(id, peer, (&binding, owner, op_id, &request, kind), &cursor),
            StepAction::Stream {
                binding,
                owner,
                request,
            } => self.stream(peer, &binding, owner, &request),
        }
    }

    fn step_page(
        &mut self,
        client_id: u64,
        peer: &mut Peer,
        (binding, owner, op_id, request, kind): (&Binding, StreamOwner, u64, &str, PageKind),
        cursor: &Value,
    ) -> usize {
        match self.source.next(binding, owner, cursor) {
            Paged::Ready(p) if p.cursor.get("epoch") == cursor.get("epoch") => {
                if !self.peer_authorized(peer) {
                    self.invalidate_removed(client_id, peer);
                    return 1;
                }
                self.offer(peer, (op_id, request, kind), p);
            }
            Paged::Ready(_) | Paged::Pending | Paged::Unavailable => {
                if kind == PageKind::Focus {
                    self.retire_client_on_loss(client_id, peer);
                }
                self.gap(peer, request);
            }
        }
        1
    }

    fn stream(
        &mut self,
        peer: &mut Peer,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
    ) -> usize {
        let Some(upserts) = self.source.changes(binding, owner) else {
            self.gap(peer, request);
            return 1;
        };
        if !self.peer_authorized(peer) {
            peer.clear_out();
            peer.dead = true;
            self.release_peer(peer);
            return 1;
        }
        let count = upserts.len();
        for (cursor, item) in upserts {
            let body = json!({ "cursor": cursor, "item": item });
            let fit = |l: &String| peer.out.len().saturating_add(l.len()) < OUT_BYTES;
            let Some(line) = self.decoder.encode(binding, "upsert", &body).filter(fit) else {
                self.gap(peer, request);
                break;
            };
            let _ = peer.queue(&line);
        }
        count
    }

    fn expire(&mut self, now: i64) {
        let mut timed = Vec::new();
        for peer in self.peers.values_mut() {
            let age = now.saturating_sub(peer.opened);
            let unregistered = peer.stage.client().is_some_and(|c| !c.is_registered());
            if peer.stage.handshaking() && age > HANDSHAKE_MS
                || unregistered && age > LINE_MS
                || peer.lines.stale(now, LINE_MS)
            {
                peer.dead = true;
            }
            if let Some(w) = peer.stage.waiter().filter(|w| now > w.deadline) {
                timed.push((w.client, w.owner, w.request.clone()));
                peer.finish_operator("TIMEOUT");
                let _ = peer.flush();
            }
        }
        for (client, owner, request) in timed {
            self.abort_client_focus(client, owner, &request);
        }
    }

    fn reap(&mut self) {
        let gone: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| p.dead || matches!(p.stage, Stage::Closing) && p.out.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in gone {
            self.reap_one(id);
        }
    }

    fn reap_one(&mut self, id: u64) {
        let Some(mut peer) = self.peers.remove(&id) else {
            return;
        };
        if !peer.dead {
            let _ = peer.flush();
        }
        self.on_peer_eof(id, &mut peer);
    }

    fn deliver_activity_events(&mut self, events: &[ActivityEvent]) {
        for ev in events {
            self.deliver_one_activity(ev);
        }
    }

    fn deliver_one_activity(&mut self, ev: &ActivityEvent) {
        let ids: Vec<u64> = self.peers.keys().copied().collect();
        for id in ids {
            let Some(mut peer) = self.peers.remove(&id) else {
                continue;
            };
            self.deliver_peer_activity(&mut peer, ev);
            self.peers.insert(id, peer);
        }
    }

    fn deliver_peer_activity(&mut self, peer: &mut Peer, ev: &ActivityEvent) {
        if peer.dead || !self.peer_authorized(peer) {
            return;
        }
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        if !c.is_registered() || c.binding.seat != ev.seat || c.stamp.seat != ev.seat_token {
            return;
        }
        if c.activity.replace(ev.activity.clone()).as_ref() != Some(&ev.activity)
            && let Some(line) = self.decoder.encode(&c.binding, "activity", &ev.activity)
        {
            let _ = peer.queue(&line);
        }
    }

    fn apply_overflow_seats(&mut self, overflow: &BTreeSet<(String, u64)>) {
        if overflow.is_empty() {
            return;
        }
        let ids: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| {
                !p.dead
                    && p.stage.client().is_some_and(|c| {
                        c.is_registered()
                            && overflow.contains(&(c.binding.seat.clone(), c.stamp.seat))
                    })
            })
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(mut peer) = self.peers.remove(&id) {
                let req = peer
                    .stage
                    .client()
                    .and_then(Client::register_request)
                    .unwrap_or_default()
                    .to_owned();
                self.retire_client_on_loss(id, &mut peer);
                self.gap(&mut peer, &req);
                let _ = peer.flush();
                self.peers.insert(id, peer);
            }
        }
    }
}

impl ConversationDriver for ConversationEndpoint {
    fn wait(&self, timeout: Duration) {
        let peers: Vec<(&UnixPeer, bool)> = self
            .peers
            .values()
            .map(|p| (&p.io, !p.out.is_empty()))
            .collect();
        drop(self.io.wait(&peers, timeout));
    }

    fn attach_live(&mut self, live: LivePermissions) {
        {
            let mut locked = lock_perms(&live);
            if locked.instance_token == 0 {
                *locked = self.perms.clone();
            } else {
                self.perms = locked.clone();
            }
        }
        self.live = Some(live);
    }

    fn set_authority(&mut self, authority: Authority) {
        let events = self.perms.apply(authority);
        if let Some(live) = &self.live {
            *lock_perms(live) = self.perms.clone();
        }
        self.invalidate_stale_peers();
        self.source
            .prune_authority(&self.perms.surface_set(), &self.perms.seat_generations());
        self.deliver_activity_events(&events);
    }

    fn apply_update(&mut self, update: AuthorityUpdate) {
        self.perms = update.permissions;
        self.invalidate_stale_peers();
        self.source
            .prune_authority(&self.perms.surface_set(), &self.perms.seat_generations());
        self.apply_overflow_seats(&update.overflow_seats);
        self.deliver_activity_events(&update.events);
    }

    fn authority_gap(&mut self) {
        let ids: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.dead && p.stage.client().is_some_and(Client::is_registered))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(mut peer) = self.peers.remove(&id) {
                let req = peer
                    .stage
                    .client()
                    .and_then(Client::register_request)
                    .unwrap_or_default()
                    .to_owned();
                self.retire_client_on_loss(id, &mut peer);
                self.gap(&mut peer, &req);
                let _ = peer.flush();
                self.peers.insert(id, peer);
            }
        }
    }

    fn turn(&mut self, now_ms: i64) -> usize {
        self.invalidate_stale_peers();
        let mut work = self.accept(now_ms);
        self.expire(now_ms);
        let ids: Vec<u64> = self.peers.keys().copied().collect();
        for id in ids {
            work = work.saturating_add(self.service(id, now_ms));
        }
        work = work.saturating_add(self.pump(now_ms));
        self.reap();
        work
    }
}

impl Drop for ConversationEndpoint {
    fn drop(&mut self) {
        for peer in self.peers.values_mut() {
            if matches!(&peer.stage, Stage::Operator(o) if o.waiting.is_some()) {
                peer.finish_operator("HOST_STOPPED");
                let _ = peer.flush();
            }
        }
    }
}

impl fmt::Debug for ConversationEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConversationEndpoint")
            .field("socket", &self.io.path())
            .field("peers", &self.peers.len())
            .field("cursors", &Arc::strong_count(&self.held).saturating_sub(1))
            .finish_non_exhaustive()
    }
}

fn read_peer(peer: &mut Peer, now: i64) -> usize {
    let open = !matches!(peer.stage, Stage::Closing);
    if open && peer.lines.buffered() <= peer.max_line() {
        peer.read(now)
    } else {
        0
    }
}

fn strict<T: DeserializeOwned>(line: &str) -> Option<T> {
    serde_json::from_str(line).ok()
}
