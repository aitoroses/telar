use super::conversation_auth::{
    AUTH_FORMAT, Binding, Credentials, Hello, Key, Offer, PREFACE_BYTES, Proof, Purpose, SOCKET,
    Transcript, is_nonce, nonce_hex,
};
use super::conversation_host::{Authority, ConversationDriver};
use super::conversation_wire::{Decoder, Direction, MAX_LINE};
use super::home::files_for_dir;
use core::time::Duration;
use core::{fmt, mem};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use telar_powers::files::{Lines, PeerRead, UnixEndpoint, UnixPeer};

const MAX_PEERS: usize = 16;
const MAX_HANDSHAKES: usize = 4;
const HANDSHAKE_MS: i64 = 5_000;
const LINE_MS: i64 = 10_000;
const FOCUS_MS: i64 = 10_000;
const OUT_BYTES: usize = 4_194_304;
const READ_BUDGET: usize = 65_536;
const FRAMES_PER_TURN: usize = 32;
const ACCEPTS_PER_TURN: usize = 8;

impl Authority {
    fn binding(&self, surface: &str, seat: &str) -> Option<Binding> {
        let generation = self.seats.get(seat)?;
        self.surfaces.contains(surface).then(|| Binding {
            instance: self.instance.clone(),
            surface: surface.to_owned(),
            seat: seat.to_owned(),
            generation: generation.clone(),
        })
    }
}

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
    fn page(&mut self, binding: &Binding, request: &str, from: Option<&Value>) -> Paged;
    fn focus(&mut self, binding: &Binding, request: &str) -> Paged {
        self.page(binding, request, None)
    }
    fn next(&mut self, binding: &Binding, from: &Value) -> Paged {
        self.page(binding, "", Some(from))
    }
    fn commit_focus(&mut self, _: &Binding) {}
    fn abort_focus(&mut self, _: &Binding) {}
    fn changes(&mut self, _: &Binding) -> Option<Upserts> {
        Some(Vec::new())
    }
    fn release(&mut self, _: &Binding) {}
}

struct Proving {
    purpose: Purpose,
    binding: Binding,
    key: Key,
    nonce: String,
    challenge: String,
}

type Catchup = (String, Value, u64);

struct Client {
    binding: Binding,
    key: Key,
    register: Option<String>,
    pending: Option<i64>,
    feed: Option<(String, Value, bool)>,
    catchup: Option<Catchup>,
    focused: Option<Catchup>,
    ready: bool,
    activity: Option<Value>,
}

struct Waiter {
    request: String,
    client: u64,
    deadline: i64,
    _held: Arc<()>,
}

struct Operator {
    binding: Binding,
    key: Key,
    waiting: Option<Waiter>,
}

enum Stage {
    Hello,
    Proving(Box<Proving>),
    Client(Box<Client>),
    Operator(Box<Operator>),
    Closing,
}

impl Stage {
    const fn client(&self) -> Option<&Client> {
        if let Self::Client(c) = self {
            Some(c)
        } else {
            None
        }
    }

    const fn handshaking(&self) -> bool {
        matches!(self, Self::Hello | Self::Proving(_))
    }

    fn waiter(&self) -> Option<&Waiter> {
        if let Self::Operator(o) = self {
            o.waiting.as_ref()
        } else {
            None
        }
    }
}

type Scoped<'a> = (Purpose, &'a Binding, &'a Key);

struct Peer {
    io: UnixPeer,
    lines: Lines,
    in_marks: VecDeque<u64>,
    partial_mark: Option<u64>,
    seen: u64,
    out: Vec<u8>,
    written: u64,
    queued: u64,
    opened: i64,
    dead: bool,
    stage: Stage,
}

impl Peer {
    fn queue(&mut self, line: &str) {
        if self.out.len().saturating_add(line.len()) >= OUT_BYTES {
            self.dead = true;
            return;
        }
        self.out.extend_from_slice(line.as_bytes());
        self.out.push(b'\n');
        let len = u64::try_from(line.len()).unwrap_or(u64::MAX);
        self.queued = self.queued.saturating_add(len).saturating_add(1);
    }

    fn refuse(&mut self, code: &str) {
        self.queue(&json!({ "refused": code }).to_string());
        self.stage = Stage::Closing;
    }

    fn binding(&self) -> Option<Scoped<'_>> {
        match &self.stage {
            Stage::Proving(p) => Some((p.purpose, &p.binding, &p.key)),
            Stage::Client(c) => Some((Purpose::Surface, &c.binding, &c.key)),
            Stage::Operator(o) => Some((Purpose::Operator, &o.binding, &o.key)),
            Stage::Hello | Stage::Closing => None,
        }
    }

    const fn max_line(&self) -> usize {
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

    fn read(&mut self, now: i64) -> usize {
        let mut total = 0_usize;
        let mut chunk = [0_u8; 8192];
        while total < READ_BUDGET && !self.dead {
            match self.io.read_some(&mut chunk) {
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

    fn flush(&mut self) -> usize {
        let mut sent = 0_usize;
        while !self.out.is_empty() && !self.dead {
            match self.io.write_some(&self.out) {
                Ok(0) => break,
                Ok(n) => {
                    self.out.drain(..n.min(self.out.len()));
                    sent = sent.saturating_add(n);
                }
                Err(_) => self.dead = true,
            }
        }
        let flushed = u64::try_from(sent).unwrap_or(u64::MAX);
        self.written = self.written.saturating_add(flushed);
        sent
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

pub struct ConversationEndpoint {
    io: UnixEndpoint,
    creds: Credentials,
    decoder: Decoder,
    source: Box<dyn SnapshotSource>,
    authority: Authority,
    epoch: String,
    peers: BTreeMap<u64, Peer>,
    next_id: u64,
    held: Arc<()>,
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
            authority,
            epoch: nonce_hex()?,
            peers: BTreeMap::new(),
            next_id: 0,
            held: Arc::new(()),
        })
    }

    #[must_use]
    pub fn socket(&self) -> &Path {
        self.io.path()
    }

    fn current(&self, id: u64) -> bool {
        self.peers.get(&id).is_none_or(|p| self.authorized(p))
    }

    fn authorized(&self, peer: &Peer) -> bool {
        let Some((purpose, binding, key)) = peer.binding() else {
            return true;
        };
        let live = self.authority.binding(&binding.surface, &binding.seat);
        let fresh = self.scoped_key(purpose, &binding.surface).ok();
        live.as_ref() == Some(binding) && fresh.as_ref() == Some(key)
    }

    fn scoped_key(&self, purpose: Purpose, surface: &str) -> Result<Key, String> {
        let a = &self.authority;
        let surfaces = a.surfaces.iter().cloned();
        self.creds
            .distinct_key(&a.instance, (purpose, surface), surfaces)
    }

    fn revoke(&mut self, id: u64) {
        let w = self.peers.get(&id).and_then(|p| p.stage.waiter());
        let retired = w.map(|w| (w.client, w.request.clone()));
        let Some(peer) = self.peers.get_mut(&id) else {
            return;
        };
        if matches!(peer.stage, Stage::Operator(_)) {
            finish(peer, "REVOKED");
        } else {
            peer.dead = true;
        }
        if let Some((client, request)) = retired {
            self.retire_focus(client, &request);
        }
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
            let peer = Peer {
                io,
                lines: Lines::default(),
                in_marks: VecDeque::new(),
                partial_mark: None,
                seen: 0,
                out: Vec::new(),
                written: 0,
                queued: 0,
                opened: now,
                dead: false,
                stage: Stage::Hello,
            };
            self.peers.insert(self.next_id, peer);
        }
        accepted
    }

    fn service(&mut self, id: u64, now: i64) -> usize {
        let Some(mut peer) = self.peers.remove(&id) else {
            return 0;
        };
        let open = !matches!(peer.stage, Stage::Closing);
        let mut work = if open && peer.lines.buffered() <= peer.max_line() {
            peer.read(now)
        } else {
            0
        };
        for _ in 0..FRAMES_PER_TURN {
            if peer.dead || matches!(peer.stage, Stage::Closing) {
                break;
            }
            match peer.lines.next_line(peer.max_line(), now) {
                None => break,
                Some(Err(_)) => {
                    peer.in_marks.pop_front();
                    self.malformed(&mut peer, "INVALID_FRAME");
                }
                Some(Ok(line)) => {
                    peer.seen = peer.in_marks.pop_front().unwrap_or(0);
                    self.handle(id, &mut peer, &line, now);
                }
            }
            work = work.saturating_add(1);
        }
        work = work.saturating_add(peer.flush());
        let more = peer.lines.has_line() && !peer.dead;
        self.peers.insert(id, peer);
        work.saturating_add(usize::from(more))
    }

    fn malformed(&mut self, peer: &mut Peer, code: &str) {
        match &peer.stage {
            Stage::Client(c) => {
                let error = self
                    .decoder
                    .encode(&c.binding, "error", &json!({ "code": code }));
                if let Some(line) = error {
                    peer.queue(&line);
                }
                self.release(peer);
                peer.stage = Stage::Closing;
            }
            Stage::Hello | Stage::Proving(_) => peer.refuse("INVALID_PREFACE"),
            Stage::Operator(_) | Stage::Closing => peer.dead = true,
        }
    }

    fn handle(&mut self, id: u64, peer: &mut Peer, line: &str, now: i64) {
        match mem::replace(&mut peer.stage, Stage::Closing) {
            Stage::Hello => self.hello(peer, line),
            Stage::Proving(p) => self.prove(peer, *p, line, now),
            Stage::Client(c) => {
                peer.stage = Stage::Client(c);
                self.client((id, now), peer, line);
            }
            Stage::Operator(o) => {
                if let Some(w) = o.waiting {
                    self.retire_focus(w.client, &w.request);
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
        let Some(binding) = self.authority.binding(&hello.surface, &hello.seat) else {
            return peer.refuse("UNKNOWN_BINDING");
        };
        let key = self.scoped_key(hello.purpose, &hello.surface);
        let (Ok(key), Ok(challenge)) = (key, nonce_hex()) else {
            return peer.refuse("UNAUTHORIZED");
        };
        let p = Proving {
            purpose: hello.purpose,
            binding,
            key,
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
        peer.queue(&json!(reply).to_string());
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

    fn prove(&mut self, peer: &mut Peer, p: Proving, line: &str, now: i64) {
        let proof = strict::<Proof>(line);
        let t = self.transcript(&p);
        if !proof.is_some_and(|x| p.key.verify("peer", &t, &x.proof)) {
            return peer.refuse("UNAUTHORIZED");
        }
        peer.queue(&json!({ "accepted": true }).to_string());
        let (binding, key) = (p.binding, p.key);
        if p.purpose == Purpose::Operator {
            let op = Operator {
                binding,
                key,
                waiting: None,
            };
            peer.stage = Stage::Operator(Box::new(op));
            return self.focus(peer, now);
        }
        let client = Client {
            binding,
            key,
            register: None,
            pending: None,
            feed: None,
            catchup: None,
            focused: None,
            ready: false,
            activity: None,
        };
        peer.stage = Stage::Client(Box::new(client));
    }

    fn focus(&mut self, op: &mut Peer, now: i64) {
        let Stage::Operator(o) = &op.stage else {
            return;
        };
        let binding = o.binding.clone();
        let target = self.peers.iter().find_map(|(id, p)| {
            let c = (!p.dead).then(|| p.stage.client()).flatten()?;
            (c.binding == binding && c.ready && c.feed.is_none() && c.focused.is_none())
                .then_some(*id)
        });
        let Some(client) = target else {
            return finish(op, "NO_CLIENT");
        };
        let Ok(request) = nonce_hex() else {
            return finish(op, "CAPACITY");
        };
        let Paged::Ready(first) = self.source.focus(&binding, &request) else {
            return finish(op, "CAPABILITY_UNAVAILABLE");
        };
        let Some(mut peer) = self.peers.remove(&client) else {
            self.source.abort_focus(&binding);
            return finish(op, "CAPACITY");
        };
        let body = json!({ "requestId": request });
        if let Some(lead) = self.decoder.encode(&binding, "focus", &body) {
            peer.queue(&lead);
            self.offer(&mut peer, (&request, true), first);
        }
        let idle = |c: &Client| c.focused.is_none() && c.feed.is_none();
        let lost = peer.dead || peer.stage.client().is_none_or(idle);
        self.peers.insert(client, peer);
        if lost {
            self.source.abort_focus(&binding);
            return finish(op, "CAPACITY");
        }
        if let Stage::Operator(o) = &mut op.stage {
            let deadline = now.saturating_add(FOCUS_MS);
            o.waiting = Some(Waiter {
                request,
                client,
                deadline,
                _held: Arc::clone(&self.held),
            });
        }
    }

    fn offer(&mut self, peer: &mut Peer, (request, focus): (&str, bool), page: Page) {
        let Some(binding) = peer.stage.client().map(|c| c.binding.clone()) else {
            return;
        };
        let body = json!({ "requestId": request, "cursor": page.cursor, "items": page.items, "complete": page.complete });
        let Some(line) = self.decoder.encode(&binding, "snapshot", &body) else {
            return self.gap(peer, request);
        };
        peer.queue(&line);
        let end = peer.queued;
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        let req = request.to_owned();
        c.feed = (!page.complete).then(|| (req.clone(), page.cursor.clone(), focus));
        if page.complete {
            let slot = if focus {
                &mut c.focused
            } else {
                &mut c.catchup
            };
            *slot = Some((req, page.cursor, end));
        }
    }

    fn gap(&mut self, peer: &mut Peer, request: &str) {
        self.reply_error(peer, request, "CAPABILITY_UNAVAILABLE");
        self.release(peer);
        peer.stage = Stage::Closing;
    }

    fn has_live(&self, binding: &Binding) -> bool {
        let owned = |o: &Client| o.binding == *binding && o.register.is_some();
        self.peers
            .values()
            .any(|p| !p.dead && p.stage.client().is_some_and(owned))
    }

    fn release(&mut self, peer: &Peer) {
        if let Some(c) = peer.stage.client().filter(|c| c.register.is_some())
            && !self.has_live(&c.binding)
        {
            self.source.release(&c.binding);
        }
    }

    fn retire_focus(&mut self, client: u64, request: &str) {
        if let Some(peer) = self.peers.get_mut(&client) {
            retire_peer(&mut *self.source, peer, request);
        }
    }

    fn client(&mut self, (id, now): (u64, i64), peer: &mut Peer, line: &str) {
        let Stage::Client(c) = &peer.stage else {
            return;
        };
        let binding = c.binding.clone();
        let frame = match self.decoder.decode(line, &binding, Direction::ClientToHost) {
            Ok(frame) => frame,
            Err(code) => return self.malformed(peer, &code),
        };
        let text = |k: &str| frame.get(k).and_then(Value::as_str).map(ToOwned::to_owned);
        let request = text("requestId").unwrap_or_default();
        match text("kind").as_deref() {
            Some("register") => self.register((peer, now), &request, frame.get("cursor")),
            Some("ack") => self.ack(id, peer, &request, frame.get("cursor")),
            Some("error") => {
                let code = text("code").unwrap_or_default();
                let result = if code == "CAPABILITY_UNAVAILABLE" {
                    "UI_UNAVAILABLE"
                } else {
                    "REFUSED"
                };
                retire_peer(&mut *self.source, peer, &request);
                let _ = self.complete(id, &request, result);
            }
            _ => self.reply_error(peer, &request, "CAPABILITY_UNAVAILABLE"),
        }
    }

    fn reply_error(&mut self, peer: &mut Peer, request: &str, code: &str) {
        let Stage::Client(c) = &peer.stage else {
            return;
        };
        let body = json!({ "code": code, "requestId": request });
        if let Some(line) = self.decoder.encode(&c.binding, "error", &body) {
            peer.queue(&line);
        }
    }

    fn register(&mut self, (peer, now): (&mut Peer, i64), request: &str, cursor: Option<&Value>) {
        let Some(c) = peer.stage.client() else {
            return;
        };
        let binding = c.binding.clone();
        if c.register.is_some() || self.has_live(&binding) {
            return self.reply_error(peer, request, "CONFLICT");
        }
        self.detach_dead(&binding);
        if let Stage::Client(c) = &mut peer.stage {
            c.register = Some(request.to_owned());
            c.pending = Some(now.saturating_add(FOCUS_MS));
        }
        self.registering(peer, now, cursor);
    }

    fn detach_dead(&mut self, binding: &Binding) {
        let mut detached = false;
        for peer in self.peers.values_mut().filter(|p| p.dead) {
            if let Stage::Client(c) = &mut peer.stage
                && c.binding == *binding
                && c.register.take().is_some()
            {
                detached = true;
            }
        }
        if detached {
            self.source.release(binding);
        }
    }

    fn registering(&mut self, peer: &mut Peer, now: i64, cursor: Option<&Value>) {
        let Some(c) = peer.stage.client() else {
            return;
        };
        let (binding, request) = (c.binding.clone(), c.register.clone().unwrap_or_default());
        let late = c.pending.is_some_and(|deadline| now > deadline);
        let first = match self.source.page(&binding, &request, cursor) {
            Paged::Pending if !late => return,
            Paged::Ready(first) => first,
            Paged::Pending | Paged::Unavailable => return self.gap(peer, &request),
        };
        set_pending(peer, None);
        self.offer(peer, (&request, false), first);
    }

    fn pump(&mut self, now: i64) -> usize {
        let waiting: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.dead && p.stage.client().is_some_and(|c| c.register.is_some()))
            .map(|(id, _)| *id)
            .collect();
        let mut work = 0_usize;
        for id in &waiting {
            if let Some(mut peer) = self.peers.remove(id) {
                work = work
                    .saturating_add(self.step(&mut peer, now))
                    .saturating_add(peer.flush());
                self.peers.insert(*id, peer);
            }
        }
        work
    }

    fn step(&mut self, peer: &mut Peer, now: i64) -> usize {
        let Stage::Client(c) = &mut peer.stage else {
            return 0;
        };
        let (binding, request) = (c.binding.clone(), c.register.clone().unwrap_or_default());
        let (pending, streamable) = (c.pending.is_some(), c.ready && c.focused.is_none());
        let feed = if pending { None } else { c.feed.take() };
        let shown = self.authority.activity.get(&binding.seat).cloned();
        let shown = shown.unwrap_or_else(|| json!({ "state": "idle" }));
        let update = c.activity.replace(shown.clone()).as_ref() != Some(&shown);
        if update && let Some(line) = self.decoder.encode(&binding, "activity", &shown) {
            peer.queue(&line);
        }
        if pending {
            self.registering(peer, now, None);
            return 0;
        }
        let Some((asked, cursor, focus)) = feed else {
            if streamable {
                return self.stream(peer, &binding, &request);
            }
            return 0;
        };
        match self.source.next(&binding, &cursor) {
            Paged::Ready(p) if p.cursor.get("epoch") == cursor.get("epoch") => {
                self.offer(peer, (&asked, focus), p);
            }
            Paged::Ready(_) | Paged::Pending | Paged::Unavailable => self.gap(peer, &asked),
        }
        1
    }

    fn stream(&mut self, peer: &mut Peer, binding: &Binding, request: &str) -> usize {
        let Some(upserts) = self.source.changes(binding) else {
            self.gap(peer, request);
            return 1;
        };
        let count = upserts.len();
        for (cursor, item) in upserts {
            let body = json!({ "cursor": cursor, "item": item });
            let fit = |l: &String| peer.out.len().saturating_add(l.len()) < OUT_BYTES;
            let Some(line) = self.decoder.encode(binding, "upsert", &body).filter(fit) else {
                self.gap(peer, request);
                break;
            };
            peer.queue(&line);
        }
        count
    }

    fn ack(&mut self, id: u64, peer: &mut Peer, request: &str, cursor: Option<&Value>) {
        let (written, authorized) = (peer.seen, self.authorized(peer));
        let Stage::Client(c) = &mut peer.stage else {
            return;
        };
        let due = |k: &Option<Catchup>| {
            k.as_ref().is_some_and(|(r, c, e)| {
                authorized && r == request && Some(c) == cursor && *e <= written
            })
        };
        if due(&c.catchup) {
            (c.catchup, c.ready) = (None, true);
        } else if due(&c.focused) {
            let binding = c.binding.clone();
            c.focused = None;
            if self.complete(id, request, "FOCUSED") {
                self.source.commit_focus(&binding);
            } else {
                self.source.abort_focus(&binding);
            }
        } else {
            self.reply_error(peer, request, "REFUSED");
        }
    }

    fn complete(&mut self, client: u64, request: &str, result: &str) -> bool {
        let waiting = self.peers.iter().find_map(|(id, p)| {
            let w = p.stage.waiter()?;
            (w.client == client && w.request == request).then_some(*id)
        });
        let Some(op) = waiting else {
            return false;
        };
        let ok = self.current(op);
        if let Some(peer) = self.peers.get_mut(&op) {
            finish(peer, if ok { result } else { "REVOKED" });
        }
        self.retire_focus(client, request);
        ok
    }

    fn expire(&mut self, now: i64) {
        let mut timed = Vec::new();
        for peer in self.peers.values_mut() {
            let age = now.saturating_sub(peer.opened);
            let unregistered = peer.stage.client().is_some_and(|c| c.register.is_none());
            if peer.stage.handshaking() && age > HANDSHAKE_MS
                || unregistered && age > LINE_MS
                || peer.lines.stale(now, LINE_MS)
            {
                peer.dead = true;
            }
            if let Some(w) = peer.stage.waiter().filter(|w| now > w.deadline) {
                timed.push((w.client, w.request.clone()));
                finish(peer, "TIMEOUT");
            }
        }
        for (client, request) in timed {
            self.retire_focus(client, &request);
        }
    }

    fn reap(&mut self) {
        let gone: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| p.dead || matches!(p.stage, Stage::Closing) && p.out.is_empty())
            .map(|(id, _)| *id)
            .collect();
        let mut retired = Vec::new();
        for id in gone {
            if let Some(mut peer) = self.peers.remove(&id) {
                peer.flush();
                retired.extend(peer.stage.waiter().map(|w| (w.client, w.request.clone())));
                self.release(&peer);
            }
            let waiting: Vec<String> = self
                .peers
                .values()
                .filter_map(|p| p.stage.waiter().filter(|w| w.client == id))
                .map(|w| w.request.clone())
                .collect();
            for request in waiting {
                let _ = self.complete(id, &request, "DISCONNECTED");
            }
        }
        for (client, request) in retired {
            self.retire_focus(client, &request);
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

    fn set_authority(&mut self, authority: Authority) {
        self.authority = authority;
        let ids: Vec<u64> = self.peers.keys().copied().collect();
        for id in ids {
            if !self.current(id) {
                self.revoke(id);
            }
        }
    }

    fn authority_gap(&mut self) {
        let ids: Vec<u64> = self
            .peers
            .iter()
            .filter(|(_, p)| !p.dead && p.stage.client().is_some_and(|c| c.register.is_some()))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            if let Some(mut peer) = self.peers.remove(&id) {
                let req = peer
                    .stage
                    .client()
                    .and_then(|c| c.register.clone())
                    .unwrap_or_default();
                self.gap(&mut peer, &req);
                peer.flush();
                self.peers.insert(id, peer);
            }
        }
    }

    fn turn(&mut self, now_ms: i64) -> usize {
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
                finish(peer, "HOST_STOPPED");
                peer.flush();
            }
        }
    }
}

fn set_pending(peer: &mut Peer, pending: Option<i64>) {
    if let Stage::Client(c) = &mut peer.stage {
        c.pending = pending;
    }
}

fn retire_peer(source: &mut dyn SnapshotSource, peer: &mut Peer, request: &str) {
    if let Stage::Client(c) = &mut peer.stage
        && (c.focused.take_if(|(r, _, _)| r == request).is_some()
            | c.feed.take_if(|(r, _, f)| *f && r == request).is_some())
    {
        source.abort_focus(&c.binding);
    }
}

fn finish(peer: &mut Peer, result: &str) {
    if let Stage::Operator(o) = &mut peer.stage {
        o.waiting = None;
    }
    peer.queue(&json!({ "result": result }).to_string());
    peer.stage = Stage::Closing;
}

fn strict<T: DeserializeOwned>(line: &str) -> Option<T> {
    serde_json::from_str(line).ok()
}
