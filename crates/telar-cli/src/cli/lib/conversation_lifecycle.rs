use super::conversation_auth::{Binding, Key, Purpose};
use super::conversation_budget::TurnBudget;
use super::conversation_delivery::{Peer, WitnessMode};
use super::conversation_endpoint::ConversationEndpoint;
use super::conversation_host::Authority;
use super::conversation_inbound_frame::RequestId;
use super::conversation_upsert_encoder::{UpsertEncoder, UpsertItem};
use super::conversation_wire::{
    Decoder, ReadyUpsert, clear_peer_all_wire, clear_peer_focus_wire, queue_activity_frame,
};
use super::conversation_wire_frame::WireFrame;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub cursor: Value,
    pub items: Vec<Value>,
    pub complete: bool,
    pub encoded_line: Option<Box<WireFrame>>,
    #[cfg(test)]
    pub lease: Option<super::conversation_delivery::handoff::FrameLease>,
}

#[cfg(test)]
impl Page {
    pub(super) fn encoded_len(&self) -> Option<usize> {
        self.encoded_line.as_deref().map(WireFrame::len)
    }

    pub(super) fn decoded_items(&self) -> Vec<Value> {
        let rendered = self.encoded_line.as_deref().unwrap().to_string_for_test();
        let mut frame: Value = serde_json::from_str(&rendered).unwrap();
        let Value::Array(items) = frame["items"].take() else {
            panic!("missing snapshot items")
        };
        items
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paged {
    Ready(Page),
    Pending,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WitnessStatus {
    Valid,
    Pending,
    Invalid,
}

pub type Upserts = Vec<(Value, UpsertItem)>;

pub trait SnapshotSource: Send {
    fn page(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: (&str, Option<&Value>),
        budget: &mut TurnBudget,
    ) -> Paged;

    fn page_req(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        (request, from): (&RequestId, Option<&Value>),
        budget: &mut TurnBudget,
    ) -> Paged {
        let owned = request.to_string_owned();
        self.page(binding, owner, (&owned, from), budget)
    }
    fn focus(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        budget: &mut TurnBudget,
    ) -> Paged {
        self.page(binding, owner, (request, None), budget)
    }
    fn next(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        from: &Value,
        budget: &mut TurnBudget,
    ) -> Paged {
        self.page(binding, owner, ("", Some(from)), budget)
    }
    fn prepare_focus_commit(
        &mut self,
        _: &Binding,
        _: StreamOwner,
        _: &str,
        _: &mut TurnBudget,
    ) -> WitnessStatus {
        WitnessStatus::Valid
    }
    fn commit_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) -> bool {
        true
    }
    fn abort_focus(&mut self, _: &Binding, _: StreamOwner, _: &str) {}
    fn cleanup_displaced(&mut self) {}
    fn changes(&mut self, _: &Binding, _: StreamOwner, _: &mut TurnBudget) -> Option<Upserts> {
        Some(Vec::new())
    }
    fn has_pending_work(&self, _: &Binding, _: StreamOwner) -> bool {
        false
    }
    fn revalidate_before_send(
        &mut self,
        _: &Binding,
        _: StreamOwner,
        _: Option<&str>,
        _: &mut TurnBudget,
    ) -> WitnessStatus {
        WitnessStatus::Valid
    }
    fn release(&mut self, _: &Binding, _: StreamOwner) {}
    fn release_budgeted(&mut self, binding: &Binding, owner: StreamOwner, _: &mut TurnBudget) {
        self.release(binding, owner);
    }
    fn service_cleanup(&mut self, _: &BTreeSet<u64>) -> usize {
        0
    }
    fn prune_authority(&mut self, _: &BTreeSet<String>, _: &BTreeMap<String, String>) {}
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EndpointCounters {
    pub ack_accepted: u64,
    pub ack_refused: u64,
    pub focus_committed: u64,
    pub focus_aborted: u64,
    pub focus_timed_out: u64,
    pub writes_blocked_by_authority: u64,
    pub bytes_written: u64,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeamKind {
    Stream,
    Focus,
    RegisterAck,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DeliverySeamPoint {
    AfterPreflight,
    AfterLockedValidation,
}

#[cfg(test)]
pub(super) type DeliverySeamHook = Arc<dyn Fn(DeliverySeamPoint, SeamKind, usize) + Send + Sync>;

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
    PendingSnapshot {
        operator: u64,
        request: String,
    },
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
    VerifyingAck {
        operator: u64,
        request: String,
    },
}

impl FocusPhase {
    pub(super) fn request(&self) -> &str {
        match self {
            Self::PendingSnapshot { request, .. }
            | Self::Paging { request, .. }
            | Self::AwaitAck { request, .. }
            | Self::VerifyingAck { request, .. } => request,
        }
    }

    pub(super) const fn operator(&self) -> u64 {
        match self {
            Self::PendingSnapshot { operator, .. }
            | Self::Paging { operator, .. }
            | Self::AwaitAck { operator, .. }
            | Self::VerifyingAck { operator, .. } => *operator,
        }
    }
}

pub(super) enum ClientPhase {
    Unregistered,
    PendingRoute {
        owner: StreamOwner,
        request: RequestId,
        cursor: Option<Value>,
        deadline: i64,
    },
    Paging {
        owner: StreamOwner,
        request: RequestId,
        cursor: Value,
        deadline: i64,
    },
    AwaitAck {
        owner: StreamOwner,
        request: RequestId,
        cursor: Value,
        end: u64,
    },
    VerifyingAck {
        owner: StreamOwner,
        request: RequestId,
    },
    Ready {
        owner: StreamOwner,
        request: RequestId,
        focus: Option<FocusPhase>,
    },
}

pub(super) struct Client {
    pub(super) binding: Binding,
    pub(super) key: Key,
    pub(super) stamp: AuthorityStamp,
    pub(super) phase: ClientPhase,
    pub(super) activity: Option<Value>,
    pub(super) pending_upserts: VecDeque<(Value, UpsertItem)>,
    pub(super) upsert_encoder: Option<UpsertEncoder>,
    pub(super) ready_upsert: Option<ReadyUpsert>,
}

pub(super) type ActiveFocus<'a> = (StreamOwner, u64, &'a str);
pub(super) type PendingRouteInfo = (Binding, StreamOwner, RequestId, Option<Value>, i64);

impl Client {
    pub(super) const fn owner(&self) -> Option<StreamOwner> {
        match self.phase {
            ClientPhase::Unregistered => None,
            ClientPhase::PendingRoute { owner, .. }
            | ClientPhase::Paging { owner, .. }
            | ClientPhase::AwaitAck { owner, .. }
            | ClientPhase::VerifyingAck { owner, .. }
            | ClientPhase::Ready { owner, .. } => Some(owner),
        }
    }

    pub(super) const fn register_request(&self) -> Option<&RequestId> {
        match &self.phase {
            ClientPhase::Unregistered => None,
            ClientPhase::PendingRoute { request, .. }
            | ClientPhase::Paging { request, .. }
            | ClientPhase::AwaitAck { request, .. }
            | ClientPhase::VerifyingAck { request, .. }
            | ClientPhase::Ready { request, .. } => Some(request),
        }
    }

    pub(super) fn expected_ack_request(&self) -> Option<RequestId> {
        match &self.phase {
            ClientPhase::AwaitAck { request, .. } => Some(request.clone()),
            ClientPhase::Unregistered
            | ClientPhase::PendingRoute { .. }
            | ClientPhase::Paging { .. }
            | ClientPhase::VerifyingAck { .. }
            | ClientPhase::Ready { .. } => None,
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
    RegisterAckVerify {
        binding: Binding,
        owner: StreamOwner,
        request: RequestId,
    },
    FocusPending {
        binding: Binding,
        owner: StreamOwner,
        op_id: u64,
        request: String,
    },
    FocusAckVerify {
        binding: Binding,
        owner: StreamOwner,
        op_id: u64,
        request: String,
    },
    Page {
        binding: Binding,
        owner: StreamOwner,
        op_id: u64,
        request: RequestId,
        cursor: Value,
        kind: PageKind,
        deadline: Option<i64>,
    },
    Stream {
        binding: Binding,
        owner: StreamOwner,
        request: RequestId,
    },
}

fn next_focus_action(binding: &Binding, owner: StreamOwner, f: &FocusPhase) -> Option<StepAction> {
    match f {
        FocusPhase::PendingSnapshot { operator, request } => Some(StepAction::FocusPending {
            binding: binding.clone(),
            owner,
            op_id: *operator,
            request: request.clone(),
        }),
        FocusPhase::Paging {
            operator,
            request,
            cursor,
        } => Some(StepAction::Page {
            binding: binding.clone(),
            owner,
            op_id: *operator,
            request: RequestId::from_str(request),
            cursor: cursor.clone(),
            kind: PageKind::Focus,
            deadline: None,
        }),
        FocusPhase::AwaitAck { .. } => None,
        FocusPhase::VerifyingAck { operator, request } => Some(StepAction::FocusAckVerify {
            binding: binding.clone(),
            owner,
            op_id: *operator,
            request: request.clone(),
        }),
    }
}

pub(super) fn next_step_action(peer: &Peer) -> Option<StepAction> {
    let c = peer.stage.client()?;
    match &c.phase {
        ClientPhase::PendingRoute { .. } => Some(StepAction::PendingRoute),
        ClientPhase::Paging {
            owner,
            request,
            cursor,
            deadline,
        } => Some(StepAction::Page {
            binding: c.binding.clone(),
            owner: *owner,
            op_id: 0,
            request: request.clone(),
            cursor: cursor.clone(),
            kind: PageKind::Register,
            deadline: Some(*deadline),
        }),
        ClientPhase::VerifyingAck { owner, request } => Some(StepAction::RegisterAckVerify {
            binding: c.binding.clone(),
            owner: *owner,
            request: request.clone(),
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
            focus: Some(f),
            ..
        } => next_focus_action(&c.binding, *owner, f),
        ClientPhase::Unregistered | ClientPhase::AwaitAck { .. } => None,
    }
}

pub(super) enum AckMatch {
    Catchup {
        binding: Binding,
        owner: StreamOwner,
        request: RequestId,
    },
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
    request: &RequestId,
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
        } if r == request && Some(cur) == cursor && *end <= seen => AckMatch::Catchup {
            binding: c.binding.clone(),
            owner: *owner,
            request: r.clone(),
        },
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
        } if request.eq_str(r) && Some(cur) == cursor && *end <= seen => AckMatch::Focus {
            binding: c.binding.clone(),
            owner: *owner,
            op_id: *operator,
            focus_req: r.clone(),
        },
        ClientPhase::Unregistered
        | ClientPhase::PendingRoute { .. }
        | ClientPhase::Paging { .. }
        | ClientPhase::AwaitAck { .. }
        | ClientPhase::VerifyingAck { .. }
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
    (op_id, request, kind): (u64, &RequestId, PageKind),
    cursor: Value,
    end: Option<u64>,
    deadline: i64,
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
                    request: request.clone(),
                    cursor,
                    end,
                },
                None => ClientPhase::Paging {
                    owner,
                    request: request.clone(),
                    cursor,
                    deadline,
                },
            };
        }
        PageKind::Focus => {
            let text = request.to_string_owned();
            set_focus_phase(c, (op_id, &text), cursor, end);
        }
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

pub(super) fn set_focus_verifying_ack(peer: &mut Peer, op_id: u64, request: &str) {
    if let Stage::Client(c) = &mut peer.stage
        && let ClientPhase::Ready { focus, .. } = &mut c.phase
    {
        *focus = Some(FocusPhase::VerifyingAck {
            operator: op_id,
            request: request.to_owned(),
        });
    }
}

pub(super) fn clear_focus_slot(peer: &mut Peer, owner: StreamOwner, request: &str) {
    if let Stage::Client(c) = &mut peer.stage
        && let ClientPhase::Ready { focus, .. } = &mut c.phase
    {
        *focus = None;
    }
    let _ = peer.discard_focus(owner, request);
}

pub(super) fn retire_peer_focus(
    decoder: &mut Decoder,
    source: &mut dyn SnapshotSource,
    peer: &mut Peer,
    owner: StreamOwner,
    request: &str,
) -> bool {
    clear_peer_focus_wire(decoder, peer, request);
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
    let _ = peer.discard_focus(owner, request);
    binding.is_some_and(|b| {
        source.abort_focus(&b, owner, request);
        true
    })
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
                let _ = ep.flush_control(&mut peer);
            }
            if let Some(w) = waiting {
                ep.abort_client_focus(w.client, w.owner, &w.request);
            }
        }
        Stage::Client(_) => {
            peer.clear_out();
            peer.dead = true;
            clear_peer_all_wire(&mut ep.decoder, &mut peer);
            ep.retire_client_focus_with(id, &mut peer, Some("HOST_STOPPED"));
            ep.release_peer(&mut peer);
        }
        Stage::Hello | Stage::Proving(_) | Stage::Closing => {
            clear_peer_all_wire(&mut ep.decoder, &mut peer);
            peer.clear_out();
        }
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
    let Some(tag) = peer.client_frame_tag(None, None, WitnessMode::Skip) else {
        return;
    };
    let binding = {
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        if c.binding.seat != ev.seat || c.stamp.seat != ev.seat_token {
            return;
        }
        if c.activity.replace(ev.activity.clone()).as_ref() == Some(&ev.activity) {
            return;
        }
        c.binding.clone()
    };
    queue_activity_frame(ep, peer, &binding, &ev.activity, tag);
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
                .cloned()
                .unwrap_or_default();
            ep.retire_client_on_loss(id, &mut peer);
            ep.gap(&mut peer, &req);
            let _ = ep.flush_control(&mut peer);
            ep.peers.insert(id, peer);
        }
    }
}

pub(super) fn detach_dead_same_gen(ep: &mut ConversationEndpoint, binding: &Binding) {
    let ids: Vec<u64> = ep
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
        if let Some(mut peer) = ep.peers.remove(&id) {
            ep.release_peer(&mut peer);
            ep.peers.insert(id, peer);
        }
    }
}
