use super::conversation_auth::{Binding, Key, Purpose, nonce_hex};
use super::conversation_delivery::{FOCUS_MS, FrameOwner, Peer};
use super::conversation_endpoint::{ConversationEndpoint, Page, Paged, SnapshotSource};
use super::conversation_host::Authority;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telar_core::world::Clock;
use telar_powers::files::PeerProbe;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StreamOwner(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AuthorityStamp {
    pub(super) instance: u64,
    pub(super) surface: u64,
    pub(super) seat: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityEvent {
    pub seat: String,
    pub seat_token: u64,
    pub activity: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Permissions {
    pub(super) instance: String,
    pub(super) instance_token: u64,
    pub(super) surfaces: BTreeMap<String, u64>,
    pub(super) seats: BTreeMap<String, (String, u64)>,
    pub(super) activity: BTreeMap<String, Value>,
    next_token: u64,
    pub(super) stopped: bool,
}

impl Default for Permissions {
    fn default() -> Self {
        Self {
            instance: String::new(),
            instance_token: 0,
            surfaces: BTreeMap::new(),
            seats: BTreeMap::new(),
            activity: BTreeMap::new(),
            next_token: 1,
            stopped: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Continuity {
    Same,
    Reset,
}

impl Permissions {
    pub(super) fn from_authority(authority: Authority) -> Self {
        let mut perms = Self::default();
        drop(perms.apply(authority));
        perms
    }

    const fn mint(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token = self.next_token.saturating_add(1);
        token
    }

    pub(super) fn apply(&mut self, next: Authority) -> Vec<ActivityEvent> {
        let continuity =
            if !self.stopped && self.instance_token > 0 && self.instance == next.instance {
                Continuity::Same
            } else {
                self.instance = next.instance;
                self.instance_token = self.mint();
                Continuity::Reset
            };
        let mut surfaces = BTreeMap::new();
        for s in next.surfaces {
            let tok = (continuity == Continuity::Same)
                .then(|| self.surfaces.get(&s).copied())
                .flatten()
                .unwrap_or_else(|| self.mint());
            surfaces.insert(s, tok);
        }
        self.surfaces = surfaces;
        self.apply_seats(continuity, next.seats, &next.activity)
    }

    fn apply_seats(
        &mut self,
        continuity: Continuity,
        next_seats: BTreeMap<String, String>,
        next_activity: &BTreeMap<String, Value>,
    ) -> Vec<ActivityEvent> {
        let mut seats = BTreeMap::new();
        let mut activity = BTreeMap::new();
        let mut transitions = Vec::new();
        for (seat, generation) in next_seats {
            let shown = next_activity
                .get(&seat)
                .cloned()
                .unwrap_or_else(|| json!({ "state": "idle" }));
            let tok =
                self.resolve_seat_token(continuity, (&seat, &generation), &shown, &mut transitions);
            seats.insert(seat.clone(), (generation, tok));
            activity.insert(seat, shown);
        }
        self.seats = seats;
        self.activity = activity;
        transitions
    }

    fn resolve_seat_token(
        &mut self,
        continuity: Continuity,
        (seat, generation): (&str, &str),
        shown: &Value,
        transitions: &mut Vec<ActivityEvent>,
    ) -> u64 {
        let prev = (continuity == Continuity::Same)
            .then(|| self.seats.get(seat))
            .flatten()
            .filter(|(g, _)| g == generation);
        let Some((_, tok)) = prev else {
            return self.mint();
        };
        let tok = *tok;
        if self.activity.get(seat).is_some_and(|p| p != shown) {
            transitions.push(ActivityEvent {
                seat: seat.to_owned(),
                seat_token: tok,
                activity: shown.clone(),
            });
        }
        tok
    }

    pub(super) fn stamp_for(&self, surface: &str, seat: &str) -> Option<(Binding, AuthorityStamp)> {
        if self.stopped {
            return None;
        }
        let surface_tok = *self.surfaces.get(surface)?;
        let (generation, seat_tok) = self.seats.get(seat)?;
        let binding = Binding {
            instance: self.instance.clone(),
            surface: surface.to_owned(),
            seat: seat.to_owned(),
            generation: generation.clone(),
        };
        let stamp = AuthorityStamp {
            instance: self.instance_token,
            surface: surface_tok,
            seat: *seat_tok,
        };
        Some((binding, stamp))
    }

    pub(super) fn is_valid(&self, binding: &Binding, stamp: AuthorityStamp) -> bool {
        if self.stopped
            || self.instance != binding.instance
            || self.instance_token != stamp.instance
        {
            return false;
        }
        let surf_ok = self.surfaces.get(&binding.surface) == Some(&stamp.surface);
        let seat_ok = self
            .seats
            .get(&binding.seat)
            .is_some_and(|(g, t)| *g == binding.generation && *t == stamp.seat);
        surf_ok && seat_ok
    }

    pub(super) fn seat_matches(&self, seat: &str, token: u64) -> bool {
        !self.stopped && self.seats.get(seat).is_some_and(|(_, t)| *t == token)
    }

    pub(super) fn bump_incarnation(&mut self) {
        self.instance_token = self.mint();
        self.surfaces.clear();
        self.seats.clear();
        self.activity.clear();
    }

    pub(super) fn mark_stopped(&mut self) {
        self.stopped = true;
        self.surfaces.clear();
        self.seats.clear();
        self.activity.clear();
    }

    pub(super) fn to_authority(&self) -> Authority {
        Authority {
            instance: self.instance.clone(),
            surfaces: self.surfaces.keys().cloned().collect(),
            seats: self
                .seats
                .iter()
                .map(|(s, (g, _))| (s.clone(), g.clone()))
                .collect(),
            activity: self.activity.clone(),
        }
    }

    pub(super) fn surface_set(&self) -> BTreeSet<String> {
        self.surfaces.keys().cloned().collect()
    }

    pub(super) fn seat_generations(&self) -> BTreeMap<String, String> {
        self.seats
            .iter()
            .map(|(s, (g, _))| (s.clone(), g.clone()))
            .collect()
    }
}

pub type LivePermissions = Arc<Mutex<Permissions>>;

pub(super) fn lock_perms(live: &Mutex<Permissions>) -> MutexGuard<'_, Permissions> {
    live.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorityUpdate {
    pub permissions: Permissions,
    pub events: Vec<ActivityEvent>,
    pub overflow_seats: BTreeSet<(String, u64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PageKind {
    Register,
    Focus,
}

pub(super) struct Proving {
    pub(super) purpose: Purpose,
    pub(super) binding: Binding,
    pub(super) key: Key,
    pub(super) stamp: AuthorityStamp,
    pub(super) nonce: String,
    pub(super) challenge: String,
}

pub(super) enum FocusPhase {
    Paging {
        operator: u64,
        request: String,
        cursor: Value,
    },
    AwaitAck {
        operator: u64,
        request: String,
        cursor: Value,
        end: u64,
    },
}

impl FocusPhase {
    pub(super) fn request(&self) -> &str {
        match self {
            Self::Paging { request, .. } | Self::AwaitAck { request, .. } => request,
        }
    }

    pub(super) const fn operator(&self) -> u64 {
        match self {
            Self::Paging { operator, .. } | Self::AwaitAck { operator, .. } => *operator,
        }
    }
}

pub(super) enum ClientPhase {
    Unregistered,
    PendingRoute {
        owner: StreamOwner,
        request: String,
        cursor: Option<Value>,
        deadline: i64,
    },
    Paging {
        owner: StreamOwner,
        request: String,
        cursor: Value,
    },
    AwaitAck {
        owner: StreamOwner,
        request: String,
        cursor: Value,
        end: u64,
    },
    Ready {
        owner: StreamOwner,
        request: String,
        focus: Option<FocusPhase>,
    },
}

pub(super) struct Client {
    pub(super) binding: Binding,
    pub(super) key: Key,
    pub(super) stamp: AuthorityStamp,
    pub(super) phase: ClientPhase,
    pub(super) activity: Option<Value>,
}

pub(super) type ActiveFocus<'a> = (StreamOwner, u64, &'a str);
pub(super) type PendingRouteInfo = (Binding, StreamOwner, String, Option<Value>, i64);

impl Client {
    pub(super) const fn owner(&self) -> Option<StreamOwner> {
        match self.phase {
            ClientPhase::Unregistered => None,
            ClientPhase::PendingRoute { owner, .. }
            | ClientPhase::Paging { owner, .. }
            | ClientPhase::AwaitAck { owner, .. }
            | ClientPhase::Ready { owner, .. } => Some(owner),
        }
    }

    pub(super) const fn register_request(&self) -> Option<&str> {
        match &self.phase {
            ClientPhase::Unregistered => None,
            ClientPhase::PendingRoute { request, .. }
            | ClientPhase::Paging { request, .. }
            | ClientPhase::AwaitAck { request, .. }
            | ClientPhase::Ready { request, .. } => Some(request.as_str()),
        }
    }

    pub(super) const fn is_registered(&self) -> bool {
        !matches!(self.phase, ClientPhase::Unregistered)
    }

    pub(super) const fn can_accept_focus(&self) -> bool {
        matches!(self.phase, ClientPhase::Ready { focus: None, .. })
    }

    pub(super) fn active_focus(&self) -> Option<ActiveFocus<'_>> {
        if let ClientPhase::Ready {
            owner,
            focus: Some(f),
            ..
        } = &self.phase
        {
            Some((*owner, f.operator(), f.request()))
        } else {
            None
        }
    }
}

pub(super) struct Waiter {
    pub(super) request: String,
    pub(super) client: u64,
    pub(super) owner: StreamOwner,
    pub(super) deadline: i64,
    pub(super) _held: Arc<()>,
}

pub(super) struct Operator {
    pub(super) binding: Binding,
    pub(super) key: Key,
    pub(super) stamp: AuthorityStamp,
    pub(super) waiting: Option<Waiter>,
}

pub(super) enum Stage {
    Hello,
    Proving(Box<Proving>),
    Client(Box<Client>),
    Operator(Box<Operator>),
    Closing,
}

impl Stage {
    pub(super) const fn client(&self) -> Option<&Client> {
        if let Self::Client(c) = self {
            Some(c)
        } else {
            None
        }
    }

    pub(super) const fn handshaking(&self) -> bool {
        matches!(self, Self::Hello | Self::Proving(_))
    }

    pub(super) fn waiter(&self) -> Option<&Waiter> {
        if let Self::Operator(o) = self {
            o.waiting.as_ref()
        } else {
            None
        }
    }
}

pub(super) type Scoped<'a> = (Purpose, &'a Binding, &'a Key, AuthorityStamp);

pub(super) enum StepAction {
    PendingRoute,
    Page {
        binding: Binding,
        owner: StreamOwner,
        op_id: u64,
        request: String,
        cursor: Value,
        kind: PageKind,
    },
    Stream {
        binding: Binding,
        owner: StreamOwner,
        request: String,
    },
}

pub(super) fn next_step_action(peer: &Peer) -> Option<StepAction> {
    let c = peer.stage.client()?;
    match &c.phase {
        ClientPhase::PendingRoute { .. } => Some(StepAction::PendingRoute),
        ClientPhase::Paging {
            owner,
            request,
            cursor,
        } => Some(StepAction::Page {
            binding: c.binding.clone(),
            owner: *owner,
            op_id: 0,
            request: request.clone(),
            cursor: cursor.clone(),
            kind: PageKind::Register,
        }),
        ClientPhase::Ready {
            owner,
            request,
            focus: None,
        } => Some(StepAction::Stream {
            binding: c.binding.clone(),
            owner: *owner,
            request: request.clone(),
        }),
        ClientPhase::Ready {
            owner,
            focus:
                Some(FocusPhase::Paging {
                    operator,
                    request,
                    cursor,
                }),
            ..
        } => Some(StepAction::Page {
            binding: c.binding.clone(),
            owner: *owner,
            op_id: *operator,
            request: request.clone(),
            cursor: cursor.clone(),
            kind: PageKind::Focus,
        }),
        ClientPhase::Unregistered
        | ClientPhase::AwaitAck { .. }
        | ClientPhase::Ready {
            focus: Some(FocusPhase::AwaitAck { .. }),
            ..
        } => None,
    }
}

pub(super) enum AckMatch {
    Catchup(StreamOwner, String),
    Focus {
        binding: Binding,
        owner: StreamOwner,
        op_id: u64,
        focus_req: String,
    },
    None,
}

pub(super) fn catchup_match(
    peer: &Peer,
    request: &str,
    cursor: Option<&Value>,
    seen: u64,
) -> AckMatch {
    let Some(c) = peer.stage.client() else {
        return AckMatch::None;
    };
    match &c.phase {
        ClientPhase::AwaitAck {
            owner,
            request: r,
            cursor: cur,
            end,
        } if r == request && Some(cur) == cursor && *end <= seen => {
            AckMatch::Catchup(*owner, r.clone())
        }
        ClientPhase::Ready {
            owner,
            focus:
                Some(FocusPhase::AwaitAck {
                    operator,
                    request: r,
                    cursor: cur,
                    end,
                }),
            ..
        } if r == request && Some(cur) == cursor && *end <= seen => AckMatch::Focus {
            binding: c.binding.clone(),
            owner: *owner,
            op_id: *operator,
            focus_req: r.clone(),
        },
        ClientPhase::Unregistered
        | ClientPhase::PendingRoute { .. }
        | ClientPhase::Paging { .. }
        | ClientPhase::AwaitAck { .. }
        | ClientPhase::Ready { .. } => AckMatch::None,
    }
}

pub(super) fn pending_route_info(peer: &Peer) -> Option<PendingRouteInfo> {
    let c = peer.stage.client()?;
    if let ClientPhase::PendingRoute {
        owner,
        request,
        cursor,
        deadline,
    } = &c.phase
    {
        Some((
            c.binding.clone(),
            *owner,
            request.clone(),
            cursor.clone(),
            *deadline,
        ))
    } else {
        None
    }
}

pub(super) fn apply_offered_page(
    peer: &mut Peer,
    (op_id, request, kind): (u64, &str, PageKind),
    cursor: Value,
    end: Option<u64>,
) {
    let Stage::Client(c) = &mut peer.stage else {
        return;
    };
    let Some(owner) = c.owner() else {
        return;
    };
    match kind {
        PageKind::Register => {
            c.phase = match end {
                Some(end) => ClientPhase::AwaitAck {
                    owner,
                    request: request.to_owned(),
                    cursor,
                    end,
                },
                None => ClientPhase::Paging {
                    owner,
                    request: request.to_owned(),
                    cursor,
                },
            };
        }
        PageKind::Focus => set_focus_phase(c, (op_id, request), cursor, end),
    }
}

fn set_focus_phase(c: &mut Client, (op_id, request): (u64, &str), cursor: Value, end: Option<u64>) {
    let ClientPhase::Ready { focus, .. } = &mut c.phase else {
        return;
    };
    *focus = Some(match end {
        Some(end) => FocusPhase::AwaitAck {
            operator: op_id,
            request: request.to_owned(),
            cursor,
            end,
        },
        None => FocusPhase::Paging {
            operator: op_id,
            request: request.to_owned(),
            cursor,
        },
    });
}

pub(super) fn clear_focus_slot(peer: &mut Peer, owner: StreamOwner, request: &str) {
    if let Stage::Client(c) = &mut peer.stage
        && let ClientPhase::Ready { focus, .. } = &mut c.phase
    {
        *focus = None;
    }
    peer.discard_focus(owner, request);
}

pub(super) fn retire_peer_focus(
    source: &mut dyn SnapshotSource,
    peer: &mut Peer,
    owner: StreamOwner,
    request: &str,
) {
    let binding = if let Stage::Client(c) = &mut peer.stage
        && let ClientPhase::Ready {
            owner: live, focus, ..
        } = &mut c.phase
        && *live == owner
        && focus.as_ref().is_some_and(|f| f.request() == request)
    {
        *focus = None;
        Some(c.binding.clone())
    } else {
        None
    };
    peer.discard_focus(owner, request);
    if let Some(binding) = binding {
        source.abort_focus(&binding, owner, request);
    }
}

enum OperatorCheck {
    Ready,
    Revoked,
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

fn check_operator(
    ep: &ConversationEndpoint,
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
    if !ep.peer_authorized(op) {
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
    let status = check_operator(ep, &op, (client_id, owner, focus_req), clock);
    match status {
        OperatorCheck::Ready => {
            if ep.source.commit_focus(binding, owner, focus_req) {
                op.finish_operator("FOCUSED");
            } else {
                op.finish_operator("CAPABILITY_UNAVAILABLE");
            }
            let _ = op.flush();
        }
        OperatorCheck::Revoked => {
            ep.source.abort_focus(binding, owner, focus_req);
            op.finish_operator("REVOKED");
            let _ = op.flush();
            ep.reply_error(peer, focus_req, "REFUSED");
        }
        OperatorCheck::TimedOut => {
            ep.source.abort_focus(binding, owner, focus_req);
            op.finish_operator("TIMEOUT");
            let _ = op.flush();
            ep.reply_error(peer, focus_req, "REFUSED");
        }
        OperatorCheck::Dead => {
            ep.source.abort_focus(binding, owner, focus_req);
            if let Stage::Operator(o) = &mut op.stage {
                o.waiting = None;
            }
            op.dead = true;
            ep.reply_error(peer, focus_req, "REFUSED");
        }
    }
    ep.peers.insert(op_id, op);
}

pub(super) fn retire_peer_on_shutdown(ep: &mut ConversationEndpoint, id: u64) {
    let Some(mut peer) = ep.peers.remove(&id) else {
        return;
    };
    match &mut peer.stage {
        Stage::Operator(o) => {
            let waiting = o.waiting.take();
            if waiting.is_some() {
                peer.finish_operator("HOST_STOPPED");
                let _ = peer.flush();
            }
            if let Some(w) = waiting {
                ep.abort_client_focus(w.client, w.owner, &w.request);
            }
        }
        Stage::Client(_) => {
            peer.clear_out();
            peer.dead = true;
            ep.retire_client_focus_with(id, &mut peer, Some("HOST_STOPPED"));
            ep.release_peer(&mut peer);
        }
        Stage::Hello | Stage::Proving(_) | Stage::Closing => peer.clear_out(),
    }
}

pub(super) fn deliver_activity_events(ep: &mut ConversationEndpoint, events: &[ActivityEvent]) {
    for ev in events {
        let ids: Vec<u64> = ep.peers.keys().copied().collect();
        for id in ids {
            let Some(mut peer) = ep.peers.remove(&id) else {
                continue;
            };
            deliver_peer_activity(ep, &mut peer, ev);
            ep.peers.insert(id, peer);
        }
    }
}

fn deliver_peer_activity(ep: &mut ConversationEndpoint, peer: &mut Peer, ev: &ActivityEvent) {
    if peer.dead || !ep.peer_authorized(peer) {
        return;
    }
    let Stage::Client(c) = &mut peer.stage else {
        return;
    };
    let Some(owner) = c.owner() else {
        return;
    };
    if c.binding.seat != ev.seat || c.stamp.seat != ev.seat_token {
        return;
    }
    if c.activity.replace(ev.activity.clone()).as_ref() != Some(&ev.activity)
        && let Some(line) = ep.decoder.encode(&c.binding, "activity", &ev.activity)
    {
        let _ = peer.queue_owned(&line, FrameOwner::Stream(owner));
    }
}

pub(super) fn apply_overflow_seats(
    ep: &mut ConversationEndpoint,
    overflow: &BTreeSet<(String, u64)>,
) {
    if overflow.is_empty() {
        return;
    }
    let ids: Vec<u64> = ep
        .peers
        .iter()
        .filter(|(_, p)| {
            !p.dead
                && p.stage.client().is_some_and(|c| {
                    c.is_registered() && overflow.contains(&(c.binding.seat.clone(), c.stamp.seat))
                })
        })
        .map(|(id, _)| *id)
        .collect();
    for id in ids {
        if let Some(mut peer) = ep.peers.remove(&id) {
            let req = peer
                .stage
                .client()
                .and_then(Client::register_request)
                .unwrap_or_default()
                .to_owned();
            ep.retire_client_on_loss(id, &mut peer);
            ep.gap(&mut peer, &req);
            let _ = peer.flush();
            ep.peers.insert(id, peer);
        }
    }
}
