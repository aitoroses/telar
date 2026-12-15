use super::conversation_auth::{
    Binding, Credentials, Key, KeyError, Purpose, SOCKET, handle_hello, handle_prove, nonce_hex,
};
#[cfg(test)]
use super::conversation_budget::observe::SeatGuard;
#[cfg(test)]
use super::conversation_delivery::WriteBlock;
use super::conversation_delivery::{
    ACCEPTS_PER_TURN, FOCUS_MS, FRAMES_PER_TURN, FlushOutcome, HANDSHAKE_MS, LINE_MS,
    MAX_HANDSHAKES, MAX_PEERS, Peer, deliver_peer, stream_peer,
};
use super::conversation_focus::{
    run_ack, step_focus_ack_verify, step_focus_pending, step_register_ack_verify,
};
use super::conversation_host::{Authority, ConversationDriver};
use super::conversation_lifecycle::{
    AuthorityUpdate, Client, ClientPhase, EndpointCounters, LivePermissions, PageKind, Permissions,
    Stage, StepAction, StreamOwner, apply_overflow_seats, deliver_activity_events,
    detach_dead_same_gen, lock_perms, next_step_action, pending_route_info, read_peer,
    retire_peer_focus, retire_peer_on_shutdown,
};
#[cfg(test)]
use super::conversation_lifecycle::{DeliverySeamHook, DeliverySeamPoint, SeamKind};
use super::conversation_wire::{
    Decoder, InboundStep, PendingInbound, PreStepWire, ValidateStep, WireDirection,
    WireValidateJob, clear_peer_all_wire, clear_peer_focus_wire, clear_peer_non_control_wire,
    queue_error_frame, queue_initial_activity, queue_offer_frame, step_closing_peer,
    step_pending_control, step_pending_inbound, step_wire_before_action,
};
use super::home::files_for_dir;
use core::time::Duration;
use core::{fmt, mem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use telar_core::world::{Clock, ManualClock, TimestampMs};
use telar_powers::files::{UnixEndpoint, UnixPeer};

pub(super) use super::conversation_lifecycle::Upserts;
pub use super::conversation_lifecycle::{Page, Paged, SnapshotSource, WitnessStatus};

type PageStepTarget<'a> = (
    &'a Binding,
    StreamOwner,
    u64,
    &'a str,
    PageKind,
    Option<i64>,
);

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
    pub(super) rr_next: u64,
    pub(super) counters: EndpointCounters,
    pub(super) held: Arc<()>,
    #[cfg(test)]
    pub(super) seam: Option<DeliverySeamHook>,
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
            rr_next: 0,
            counters: EndpointCounters::default(),
            held: Arc::new(()),
            #[cfg(test)]
            seam: None,
        })
    }

    #[must_use]
    pub const fn counters(&self) -> EndpointCounters {
        self.counters
    }

    pub(super) fn record_written(&mut self, bytes: usize) {
        self.counters.bytes_written = self
            .counters
            .bytes_written
            .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
    }

    pub(super) fn flush_control(&mut self, peer: &mut Peer) -> FlushOutcome {
        let fl = peer.flush_control_only();
        self.record_written(fl.sent);
        fl
    }

    #[cfg(test)]
    pub(super) fn set_delivery_seam(&mut self, hook: Option<DeliverySeamHook>) {
        self.seam = hook;
    }

    #[cfg(test)]
    pub(super) fn fire_seam(&self, point: DeliverySeamPoint, kind: SeamKind, sent: usize) {
        if let Some(hook) = &self.seam {
            hook(point, kind, sent);
        }
    }

    #[cfg(test)]
    pub(super) fn set_client_write_cap(&mut self, cap: Option<usize>) {
        for peer in self.peers.values_mut() {
            if matches!(peer.stage, Stage::Client(_)) {
                peer.set_write_cap(cap);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn set_client_write_block(&mut self, block: WriteBlock) {
        for peer in self.peers.values_mut() {
            if matches!(peer.stage, Stage::Client(_)) {
                peer.set_write_block(block);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn client_written_bytes(&self) -> Option<u64> {
        self.peers
            .values()
            .find(|p| matches!(p.stage, Stage::Client(_)))
            .map(|p| p.written)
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
        if matches!(peer.stage, Stage::Closing) {
            return peer.has_only_control_out();
        }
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

    pub(super) fn scoped_key(&self, purpose: Purpose, surface: &str) -> Result<Key, KeyError> {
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
                let _ = self.flush_control(&mut peer);
                self.peers.insert(id, peer);
                if let Some(w) = waiting {
                    self.abort_client_focus(w.client, w.owner, &w.request);
                }
            }
            Stage::Client(_) => {
                peer.clear_out();
                peer.dead = true;
                clear_peer_all_wire(&mut self.decoder, &mut peer);
                self.retire_client_on_loss(id, &mut peer);
                self.release_peer_deferred(&mut peer);
                self.peers.insert(id, peer);
            }
            Stage::Hello | Stage::Proving(_) | Stage::Closing => {
                peer.clear_out();
                peer.dead = true;
                clear_peer_all_wire(&mut self.decoder, &mut peer);
                self.peers.insert(id, peer);
            }
        }
    }

    pub(super) fn abort_client_focus(&mut self, client_id: u64, owner: StreamOwner, request: &str) {
        let Some(mut peer) = self.peers.remove(&client_id) else {
            return;
        };
        clear_peer_focus_wire(&mut self.decoder, &mut peer, request);
        if retire_peer_focus(&mut *self.source, &mut peer, owner, request) {
            self.counters.focus_aborted = self.counters.focus_aborted.saturating_add(1);
        }
        if peer.dead {
            self.release_peer(&mut peer);
        }
        self.peers.insert(client_id, peer);
    }

    pub(super) fn retire_client_on_loss(&mut self, client_id: u64, peer: &mut Peer) {
        self.retire_client_focus_with(client_id, peer, None);
    }

    pub(super) fn retire_client_focus_with(
        &mut self,
        client_id: u64,
        peer: &mut Peer,
        override_code: Option<&str>,
    ) {
        let active = peer.stage.client().and_then(Client::active_focus);
        let Some((owner, op_id, req)) = active.map(|(o, op, r)| (o, op, r.to_owned())) else {
            return;
        };
        if retire_peer_focus(&mut *self.source, peer, owner, &req) {
            self.counters.focus_aborted = self.counters.focus_aborted.saturating_add(1);
        }
        clear_peer_focus_wire(&mut self.decoder, peer, &req);
        self.finish_waiting_operator(op_id, (client_id, owner, &req), override_code);
    }

    fn finish_waiting_operator(
        &mut self,
        op_id: u64,
        (client_id, owner, req): (u64, StreamOwner, &str),
        override_code: Option<&str>,
    ) {
        let Some(mut op) = self.peers.remove(&op_id) else {
            return;
        };
        let matches = op
            .stage
            .waiter()
            .is_some_and(|w| w.client == client_id && w.owner == owner && w.request == req);
        if matches && !op.dead {
            let fallback = if self.peer_authorized(&op) {
                "DISCONNECTED"
            } else {
                "REVOKED"
            };
            op.finish_operator(override_code.unwrap_or(fallback));
            let _ = self.flush_control(&mut op);
        }
        self.peers.insert(op_id, op);
    }

    fn detach_peer_state(&mut self, peer: &mut Peer) -> Option<(Binding, StreamOwner)> {
        let Stage::Client(c) = &mut peer.stage else {
            return None;
        };
        let owner = c.owner()?;
        let binding = c.binding.clone();
        if let ClientPhase::Ready { focus: Some(f), .. } = &c.phase {
            let req = f.request().to_owned();
            self.source.abort_focus(&binding, owner, &req);
        }
        c.phase = ClientPhase::Unregistered;
        c.pending_upserts.clear();
        c.upsert_encoder = None;
        clear_peer_non_control_wire(&mut self.decoder, peer);
        peer.discard_non_control_or_cut();
        Some((binding, owner))
    }

    pub(super) fn release_peer_deferred(&mut self, peer: &mut Peer) {
        if let Some((binding, owner)) = self.detach_peer_state(peer) {
            self.source.release(&binding, owner);
        }
    }

    pub(super) fn release_peer(&mut self, peer: &mut Peer) {
        if let Some((binding, owner)) = self.detach_peer_state(peer) {
            #[cfg(test)]
            let _obs = SeatGuard::enter(Some(binding.seat.as_str()));
            self.source
                .release_budgeted(&binding, owner, &mut peer.budget);
        }
    }

    fn accept(&mut self, clock: &dyn Clock) -> usize {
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
            let now = clock.now_utc_ms().as_i64();
            let mut peer = Peer::new(io, now);
            peer.wire.owner_id = self.next_id;
            self.peers.insert(self.next_id, peer);
        }
        accepted
    }

    fn service(&mut self, id: u64, clock: &dyn Clock) -> usize {
        let Some(mut peer) = self.peers.remove(&id) else {
            return 0;
        };
        if peer.dead {
            self.peers.insert(id, peer);
            return 0;
        }
        #[cfg(test)]
        let seat_obs = peer
            .stage
            .client()
            .map(|c| c.binding.seat.as_str())
            .or(peer.wire.closing_seat.as_deref())
            .map(ToOwned::to_owned);
        #[cfg(test)]
        let _obs = SeatGuard::enter(seat_obs.as_deref());
        if matches!(peer.stage, Stage::Closing) {
            let work = step_closing_peer(self, &mut peer);
            self.peers.insert(id, peer);
            return work;
        }
        let mut work = step_pending_control(self, &mut peer);
        work = work.saturating_add(read_peer(&mut peer, clock.now_utc_ms().as_i64()));
        if peer.dead {
            self.on_peer_eof(id, &mut peer);
            self.peers.insert(id, peer);
            return work.saturating_add(1);
        }
        work = work.saturating_add(self.drain_frames(id, &mut peer, clock));
        if peer.dead {
            self.on_peer_eof(id, &mut peer);
        } else if !self.peer_authorized(&peer) {
            self.invalidate_removed(id, &mut peer);
        } else {
            let fl = deliver_peer(self, id, &mut peer, clock);
            work = work
                .saturating_add(fl.sent)
                .saturating_add(usize::from(fl.held));
            if peer.dead {
                self.on_peer_eof(id, &mut peer);
            }
        }
        let more = !peer.dead && (peer.lines.has_line() || peer.wire.has_pending());
        self.peers.insert(id, peer);
        work.saturating_add(usize::from(more))
    }

    fn drain_frames(&mut self, id: u64, peer: &mut Peer, clock: &dyn Clock) -> usize {
        let mut work = 0_usize;
        for _ in 0..FRAMES_PER_TURN {
            if peer.dead || matches!(peer.stage, Stage::Closing) {
                break;
            }
            match step_pending_inbound(&mut self.decoder, peer) {
                InboundStep::Pending => return work.saturating_add(1),
                InboundStep::Failed { seen, code } => {
                    peer.seen = seen;
                    self.malformed(id, peer, code);
                    work = work.saturating_add(1);
                    continue;
                }
                InboundStep::Ready { seen, line } => {
                    peer.seen = seen;
                    self.dispatch_validated_client((id, clock), peer, &line);
                    work = work.saturating_add(1);
                    continue;
                }
                InboundStep::None => {}
            }
            let now = clock.now_utc_ms().as_i64();
            match peer.lines.next_line(peer.max_line(), now) {
                None => break,
                Some(Err(_)) => {
                    peer.in_marks.pop_front();
                    self.malformed(id, peer, "INVALID_FRAME");
                }
                Some(Ok(line)) => {
                    peer.seen = peer.in_marks.pop_front().unwrap_or(0);
                    self.handle(id, peer, &line, clock);
                }
            }
            work = work.saturating_add(1);
        }
        work
    }

    fn on_peer_eof(&mut self, id: u64, peer: &mut Peer) {
        clear_peer_all_wire(&mut self.decoder, peer);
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
            let _ = self.flush_control(peer);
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
                let binding = c.binding.clone();
                #[cfg(test)]
                {
                    peer.wire.closing_seat = Some(binding.seat.clone());
                }
                self.retire_client_on_loss(id, peer);
                self.release_peer(peer);
                clear_peer_non_control_wire(&mut self.decoder, peer);
                peer.discard_non_control_or_cut();
                if !peer.dead {
                    queue_error_frame(self, peer, &binding, &json!({ "code": code }));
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

    fn handle(&mut self, id: u64, peer: &mut Peer, line: &str, clock: &dyn Clock) {
        match mem::replace(&mut peer.stage, Stage::Closing) {
            Stage::Hello => handle_hello(self, peer, line),
            Stage::Proving(p) => handle_prove(self, (id, clock), peer, *p, line),
            Stage::Client(c) => {
                peer.stage = Stage::Client(c);
                self.client((id, clock), peer, line);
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

    pub(super) fn offer(
        &mut self,
        peer: &mut Peer,
        target: (u64, &str, PageKind),
        page: Page,
        deadline: i64,
    ) {
        let _ = queue_offer_frame(self, peer, target, page, deadline);
    }

    pub(super) fn gap(&mut self, peer: &mut Peer, request: &str) {
        let binding = peer.stage.client().map(|c| c.binding.clone());
        #[cfg(test)]
        if let Some(b) = &binding {
            peer.wire.closing_seat = Some(b.seat.clone());
        }
        self.release_peer(peer);
        clear_peer_non_control_wire(&mut self.decoder, peer);
        peer.discard_non_control_or_cut();
        if !peer.dead
            && let Some(b) = binding
        {
            let body = json!({ "code": "CAPABILITY_UNAVAILABLE", "requestId": request });
            queue_error_frame(self, peer, &b, &body);
        }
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

    fn client(&mut self, (id, clock): (u64, &dyn Clock), peer: &mut Peer, line: &str) {
        let Stage::Client(c) = &peer.stage else {
            return;
        };
        let binding = c.binding.clone();
        let vid = self.decoder.next_id();
        let mut job =
            WireValidateJob::new(vid, line.to_owned(), binding, WireDirection::ClientToHost);
        match self
            .decoder
            .step_validate(peer.wire.owner_id, &mut job, &mut peer.budget)
        {
            ValidateStep::Pending => {
                peer.wire.inbound = Some(PendingInbound {
                    job,
                    seen: peer.seen,
                });
            }
            ValidateStep::Err(code) => self.malformed(id, peer, code),
            ValidateStep::Ok(valid) => self.dispatch_validated_client((id, clock), peer, &valid),
        }
    }

    fn dispatch_validated_client(
        &mut self,
        (id, clock): (u64, &dyn Clock),
        peer: &mut Peer,
        line: &str,
    ) {
        let Ok(frame) = serde_json::from_str::<Value>(line) else {
            return self.malformed(id, peer, "INVALID_FRAME");
        };
        let text = |k: &str| frame.get(k).and_then(Value::as_str).map(ToOwned::to_owned);
        let request = text("requestId").unwrap_or_default();
        match text("kind").as_deref() {
            Some("register") => self.register((peer, clock), &request, frame.get("cursor")),
            Some("ack") => run_ack(self, (id, clock), peer, &request, frame.get("cursor")),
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
        if retire_peer_focus(&mut *self.source, peer, owner, request) {
            self.counters.focus_aborted = self.counters.focus_aborted.saturating_add(1);
        }
        if let Some(mut op) = self.peers.remove(&op_id) {
            let ok = self.peer_authorized(&op);
            op.finish_operator(if ok { result } else { "REVOKED" });
            let _ = self.flush_control(&mut op);
            self.peers.insert(op_id, op);
        }
    }

    pub(super) fn reply_error(&mut self, peer: &mut Peer, request: &str, code: &str) {
        let Some(binding) = peer.stage.client().map(|c| c.binding.clone()) else {
            return;
        };
        let body = json!({ "code": code, "requestId": request });
        queue_error_frame(self, peer, &binding, &body);
    }

    fn register(
        &mut self,
        (peer, clock): (&mut Peer, &dyn Clock),
        request: &str,
        cursor: Option<&Value>,
    ) {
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
        detach_dead_same_gen(self, &binding);
        let owner = self.mint_owner();
        let now = clock.now_utc_ms().as_i64();
        if let Stage::Client(c) = &mut peer.stage {
            c.phase = ClientPhase::PendingRoute {
                owner,
                request: request.to_owned(),
                cursor: cursor.cloned(),
                deadline: now.saturating_add(FOCUS_MS),
            };
        }
        let _ = self.registering(peer, clock);
    }

    fn registering(&mut self, peer: &mut Peer, clock: &dyn Clock) -> usize {
        let Some((binding, owner, request, cursor, deadline)) = pending_route_info(peer) else {
            return 0;
        };
        if clock.now_utc_ms().as_i64() > deadline {
            self.gap(peer, &request);
            return 1;
        }
        let first = match self.source.page(
            &binding,
            owner,
            (&request, cursor.as_ref()),
            &mut peer.budget,
        ) {
            Paged::Pending if clock.now_utc_ms().as_i64() <= deadline => {
                let busy = self.source.has_pending_work(&binding, owner)
                    || !peer.budget.can_read_and_hash()
                    || peer.budget.encode_rem() == 0;
                return usize::from(busy);
            }
            Paged::Ready(first) if clock.now_utc_ms().as_i64() <= deadline => first,
            Paged::Ready(_) | Paged::Pending | Paged::Unavailable => {
                self.gap(peer, &request);
                return 1;
            }
        };
        if !self.peer_authorized(peer) {
            peer.clear_out();
            peer.dead = true;
            self.release_peer(peer);
            return 1;
        }
        self.offer(peer, (0, &request, PageKind::Register), first, deadline);
        1
    }

    fn pump(&mut self, clock: &dyn Clock) -> usize {
        let mut waiting: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.dead && p.stage.client().is_some_and(Client::is_registered))
            .map(|(id, _)| *id)
            .collect();
        if let Some(pos) = waiting.iter().position(|id| *id > self.rr_next) {
            waiting.rotate_left(pos);
        }
        if let Some(&first) = waiting.first() {
            self.rr_next = first;
        }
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
            #[cfg(test)]
            let _obs = SeatGuard::enter(peer.stage.client().map(|c| c.binding.seat.as_str()));
            let stepped = self.step(*id, &mut peer, clock);
            let fl = if peer.dead {
                FlushOutcome::default()
            } else {
                deliver_peer(self, *id, &mut peer, clock)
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

    fn step(&mut self, id: u64, peer: &mut Peer, clock: &dyn Clock) -> usize {
        queue_initial_activity(self, peer);
        if peer.dead {
            return 0;
        }
        let wire_work = match step_wire_before_action(self, peer, clock) {
            PreStepWire::Stop(work) => return work,
            PreStepWire::Continue(work) => work,
        };
        let Some(action) = next_step_action(peer) else {
            return wire_work;
        };
        wire_work.saturating_add(match action {
            StepAction::PendingRoute => self.registering(peer, clock),
            StepAction::RegisterAckVerify {
                binding,
                owner,
                request,
            } => step_register_ack_verify(self, id, peer, (&binding, owner, &request)),
            StepAction::FocusPending {
                binding,
                owner,
                op_id,
                request,
            } => step_focus_pending(self, id, peer, (&binding, owner, op_id, &request), clock),
            StepAction::FocusAckVerify {
                binding,
                owner,
                op_id,
                request,
            } => step_focus_ack_verify(self, (id, clock), peer, (&binding, owner, op_id, &request)),
            StepAction::Page {
                binding,
                owner,
                op_id,
                request,
                cursor,
                kind,
                deadline,
            } => self.step_page(
                (id, clock),
                peer,
                (&binding, owner, op_id, &request, kind, deadline),
                &cursor,
            ),
            StepAction::Stream {
                binding,
                owner,
                request,
            } => stream_peer(self, peer, &binding, owner, &request),
        })
    }

    fn step_page(
        &mut self,
        (client_id, clock): (u64, &dyn Clock),
        peer: &mut Peer,
        (binding, owner, op_id, request, kind, deadline): PageStepTarget<'_>,
        cursor: &Value,
    ) -> usize {
        if let Some(dl) = deadline
            && clock.now_utc_ms().as_i64() > dl
        {
            self.gap(peer, request);
            return 1;
        }
        match self.source.next(binding, owner, cursor, &mut peer.budget) {
            Paged::Pending if deadline.is_none_or(|dl| clock.now_utc_ms().as_i64() <= dl) => 1,
            Paged::Ready(p)
                if p.cursor.get("epoch") == cursor.get("epoch")
                    && deadline.is_none_or(|dl| clock.now_utc_ms().as_i64() <= dl) =>
            {
                if !self.peer_authorized(peer) {
                    self.invalidate_removed(client_id, peer);
                    return 1;
                }
                self.offer(peer, (op_id, request, kind), p, deadline.unwrap_or(0));
                1
            }
            Paged::Ready(_) | Paged::Pending | Paged::Unavailable => {
                if kind == PageKind::Focus {
                    self.retire_client_on_loss(client_id, peer);
                }
                self.gap(peer, request);
                1
            }
        }
    }

    fn expire(&mut self, clock: &dyn Clock) {
        let mut timed = Vec::new();
        for peer in self.peers.values_mut() {
            let now = clock.now_utc_ms().as_i64();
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
                let fl = peer.flush_control_only();
                self.counters.bytes_written = self
                    .counters
                    .bytes_written
                    .saturating_add(u64::try_from(fl.sent).unwrap_or(u64::MAX));
                self.counters.focus_timed_out = self.counters.focus_timed_out.saturating_add(1);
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
            .filter(|(_, p)| {
                p.dead
                    || matches!(p.stage, Stage::Closing)
                        && p.out_empty()
                        && !p.wire.has_pending_control()
            })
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
            let _ = self.flush_control(&mut peer);
        }
        self.on_peer_eof(id, &mut peer);
    }
}

impl ConversationDriver for ConversationEndpoint {
    fn wait(&self, timeout: Duration) {
        let peers: Vec<(&UnixPeer, bool)> = self
            .peers
            .values()
            .map(|p| (&p.io, !p.out_empty()))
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
        deliver_activity_events(self, &events);
    }

    fn apply_update(&mut self, update: AuthorityUpdate) {
        self.perms = update.permissions;
        self.invalidate_stale_peers();
        self.source
            .prune_authority(&self.perms.surface_set(), &self.perms.seat_generations());
        apply_overflow_seats(self, &update.overflow_seats);
        deliver_activity_events(self, &update.events);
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
                #[cfg(test)]
                let seat = peer.stage.client().map(|c| c.binding.seat.clone());
                #[cfg(test)]
                let _obs = SeatGuard::enter(seat.as_deref());
                let req = peer
                    .stage
                    .client()
                    .and_then(Client::register_request)
                    .unwrap_or_default()
                    .to_owned();
                self.retire_client_on_loss(id, &mut peer);
                self.gap(&mut peer, &req);
                let _ = self.flush_control(&mut peer);
                self.peers.insert(id, peer);
            }
        }
    }

    fn turn(&mut self, now_ms: i64) -> usize {
        let fixed = ManualClock::new(TimestampMs::new(now_ms));
        self.turn_clock(&fixed)
    }

    fn turn_clock(&mut self, clock: &dyn Clock) -> usize {
        let live_peers = self.peers.keys().copied().collect();
        let drop_work = self.decoder.service_retired_drops(&live_peers);
        for peer in self.peers.values_mut() {
            peer.budget.reset();
        }
        self.invalidate_stale_peers();
        let mut active: BTreeSet<u64> = self
            .peers
            .values()
            .filter(|p| !p.dead)
            .filter_map(|p| p.stage.client().and_then(Client::owner).map(|o| o.0))
            .collect();
        let mut work = self.accept(clock);
        self.expire(clock);
        let ids: Vec<u64> = self.peers.keys().copied().collect();
        for id in ids {
            work = work.saturating_add(self.service(id, clock));
        }
        active.extend(
            self.peers
                .values()
                .filter_map(|p| p.stage.client().and_then(Client::owner).map(|o| o.0)),
        );
        work = work.saturating_add(self.pump(clock));
        self.reap();
        work.saturating_add(drop_work)
            .saturating_add(self.source.service_cleanup(&active))
    }
}

impl Drop for ConversationEndpoint {
    fn drop(&mut self) {
        let ids: Vec<u64> = self.peers.keys().copied().collect();
        for id in ids {
            retire_peer_on_shutdown(self, id);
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
