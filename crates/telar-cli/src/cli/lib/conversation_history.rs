use super::attach::{SessionScope, claimed_transcript, pick_session_in_scope, resume_meta};
use super::attach_transcript::{Stable, Transcript, physical_dir};
use super::config::HostConfig;
use super::conversation_auth::{Binding, generation, nonce_hex};
use super::conversation_endpoint::{Page, Paged, SnapshotSource, Upserts};
use super::conversation_lifecycle::StreamOwner;
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::runner_impl::{InstallationWorld, RunnerRegistry};
use core::mem;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telar_core::protocol::{data_map_to_value, sha256_bytes_hex};
use telar_core::seat::SeatId;
use telar_powers::files::{FileDirty, FileIdentity};
use telar_std::host::SeatRef;

const MAX_DEMAND: usize = 16;
const PAGE_BYTES: usize = 524_288;
const READS: usize = 3;
const MAX_BYTES: u64 = 67_108_864;
const MAX_LOG: usize = 256;
const MAX_DETACHED: usize = 32;
const POLL: u32 = 50;
const CHUNK_LINES: usize = 64;
const CHUNK_BYTES: usize = 262_144;
const UPSERT_TURN_BYTES: usize = 524_288;
const UPSERT_TURN_ITEMS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Route {
    generation: String,
    profile: Value,
    session: String,
    cwd: String,
    root: String,
    path: String,
}

type Installed = Arc<(HostConfig, InstallationHome)>;
type Found = (Route, (u64, Installed));
type StreamKey = (String, String);
type FocusKey = (StreamKey, StreamOwner, String);
type StreamProjection = (Vec<Value>, Vec<Value>, Value);

fn stream_key(b: &Binding) -> StreamKey {
    (b.surface.clone(), b.seat.clone())
}

fn frame_bytes(binding: &Binding, request: &str, cursor: &Value, body: usize) -> usize {
    let head = json!({ "format": "telar.conversation/1", "kind": "snapshot", "instance": binding.instance, "surface": binding.surface, "seat": binding.seat, "generation": binding.generation, "requestId": request, "cursor": cursor, "items": [], "complete": true });
    head.to_string().len().saturating_add(body)
}

#[derive(Debug, Default)]
pub(super) struct Mailbox {
    demand: BTreeSet<String>,
    routes: BTreeMap<String, Option<Route>>,
    installed: Option<(u64, Installed)>,
    version: u64,
}

pub(super) type Routes = Arc<Mutex<Mailbox>>;

fn lock(routes: &Mutex<Mailbox>) -> MutexGuard<'_, Mailbox> {
    routes.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(super) fn set_test_route(
    routes: &Routes,
    seat: &str,
    generation: &str,
    session: &str,
    (cwd, root, path): (&str, &str, &str),
) {
    lock(routes).routes.insert(
        seat.to_owned(),
        Some(Route {
            generation: generation.to_owned(),
            profile: json!({
                "runtime": "telar.std/runtime/acp/1",
                "account": "acct-test",
                "cfg": {
                    "executable": "/bin/echo",
                    "args": [],
                    "env": { "CLAUDE_CONFIG_DIR": root },
                    "transcriptLayout": "claude-project"
                }
            }),
            session: session.to_owned(),
            cwd: cwd.to_owned(),
            root: root.to_owned(),
            path: path.to_owned(),
        }),
    );
}

pub(super) fn reinstall(routes: &Routes, cfg: &HostConfig, home: &InstallationHome) {
    let mut m = lock(routes);
    let next = m.version.wrapping_add(1);
    m.version = next;
    m.installed = Some((next, Arc::new((cfg.clone(), home.clone()))));
    m.routes.clear();
}

pub(super) fn answer(
    routes: &Routes,
    (cfg, home, t): (&HostConfig, &InstallationHome, &OpenedTrail),
    seats: &BTreeMap<String, String>,
    in_flight: &BTreeSet<&str>,
) {
    let demand = mem::take(&mut lock(routes).demand);
    let live = demand.into_iter().filter(|s| seats.contains_key(s));
    let resolved: Vec<_> = live
        .map(|s| {
            let scope = if in_flight.contains(s.as_str()) {
                SessionScope::InFlight
            } else {
                SessionScope::Settled
            };
            (resolve((cfg, home, t), &s, scope), s)
        })
        .collect();
    let mut m = lock(routes);
    m.routes.retain(|s, r| {
        r.as_ref()
            .is_none_or(|r| seats.get(s) == Some(&r.generation))
    });
    m.routes.extend(resolved.into_iter().map(|(r, s)| (s, r)));
}

fn resolve(
    (cfg, home, t): (&HostConfig, &InstallationHome, &OpenedTrail),
    seat: &str,
    scope: SessionScope,
) -> Option<Route> {
    let sid = SeatId::new(seat).ok()?;
    let rec = t.engine.seats().get(&sid)?;
    let role = rec.role().as_str().to_owned();
    let (p, session) = pick_session_in_scope((cfg, home), t, (&sid, &role), scope).ok()?;
    let cfg_value = data_map_to_value(&p.cfg);
    let profile = json!({ "runtime": p.runtime, "account": p.account, "cfg": cfg_value });
    let ws = home.seat_root_paths(seat).ok()?.work.display().to_string();
    let base =
        json!({ "runtime": p.runtime, "profile": profile, "session": session, "workspace": ws });
    let sref = SeatRef {
        installation: cfg.name.clone(),
        seat: seat.to_owned(),
        role,
        binding: rec.binding().clone(),
    };
    let reg = RunnerRegistry::new(cfg, home);
    let (res, claim) = resume_meta(&reg, t, (&sref, &base)).ok()?;
    let cwd = physical_dir(res.get("cwd")?.as_str()?)?;
    let (root, path) = claimed_transcript((&reg, t, seat), (&base, &claim?), &cwd)?;
    Transcript::locate(&root, &path)?;
    let generation = generation(&p.key(), &session);
    Some(Route {
        generation,
        profile,
        session,
        cwd,
        root,
        path,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueMode {
    Enqueue,
    SnapshotOnly,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StepProgress {
    Done,
    More,
}

enum ResumeOutcome {
    Ready(Page),
    Pending,
    Fallback,
}

struct Stream {
    owner: Option<StreamOwner>,
    resuming: Option<(StreamOwner, u64)>,
    route: Route,
    version: u64,
    epoch: String,
    at: Transcript,
    watch: Option<FileDirty>,
    file: (FileIdentity, usize, String),
    buffered: Option<Vec<u8>>,
    proj_state: Value,
    items: Vec<Value>,
    pending: VecDeque<(Value, Value)>,
    sent: u64,
    log: VecDeque<Value>,
    pages: (Vec<Page>, Option<Value>),
    idle: u32,
    touched: u64,
}

impl Stream {
    fn cursor(&self, offset: u64) -> Value {
        json!({ "epoch": self.epoch, "offset": offset })
    }

    fn base(&self) -> u64 {
        self.sent
            .saturating_sub(u64::try_from(self.log.len()).unwrap_or(u64::MAX))
    }

    fn offset_of(&self, from: &Value) -> Option<u64> {
        (self.base()..=self.sent).find(|o| *from == self.cursor(*o))
    }

    fn apply_changes(&mut self, changes: Vec<Value>, mode: QueueMode) -> Option<()> {
        for item in changes {
            let id = item.get("id")?.clone();
            let order: usize = serde_json::from_value(item.get("order")?.clone()).ok()?;
            let len = self.items.len();
            match self.items.get_mut(order) {
                Some(slot) if slot.get("id") == Some(&id) => *slot = item.clone(),
                None if order == len => self.items.push(item.clone()),
                Some(_) | None => return None,
            }
            self.sent = self.sent.saturating_add(1);
            self.log.push_back(id);
            if mode == QueueMode::Enqueue {
                self.pending.push_back((self.cursor(self.sent), item));
            }
        }
        self.log.drain(..self.log.len().saturating_sub(MAX_LOG));
        Some(())
    }

    fn pop_pending(&mut self) -> Upserts {
        let mut out = Vec::new();
        let mut bytes = 0_usize;
        while out.len() < UPSERT_TURN_ITEMS {
            let Some((_, next_item)) = self.pending.front() else {
                break;
            };
            let est = next_item.to_string().len().saturating_add(256);
            if !out.is_empty() && bytes.saturating_add(est) > UPSERT_TURN_BYTES {
                break;
            }
            if let Some(pair) = self.pending.pop_front() {
                bytes = bytes.saturating_add(est);
                out.push(pair);
            }
        }
        out
    }

    fn seal_buffered(&mut self) {
        if let Some(buf) = self.buffered.take()
            && let Some(prefix) = buf.get(..self.file.1)
        {
            self.file.2 = sha256_bytes_hex(prefix);
        }
    }

    fn since(&self, binding: &Binding, request: &str, k: u64) -> Option<Page> {
        let skip = usize::try_from(k.saturating_sub(self.base())).unwrap_or(self.log.len());
        let ids: Vec<_> = self.log.iter().skip(skip).collect();
        let keep = |i: &&Value| i.get("id").is_some_and(|x| ids.contains(&x));
        let items: Vec<_> = self.items.iter().filter(keep).cloned().collect();
        let (cursor, n) = (self.cursor(self.sent), items.len().saturating_sub(1));
        let len: usize = items.iter().map(|i| i.to_string().len()).sum();
        let p = Page {
            cursor,
            items,
            complete: true,
        };
        (frame_bytes(binding, request, &p.cursor, len.saturating_add(n)) <= PAGE_BYTES).then_some(p)
    }

    fn pop(&mut self, owner: StreamOwner, generation: &str, from: &Value) -> Option<Page> {
        let ok = self.owner == Some(owner)
            && self.route.generation == generation
            && self.watch.is_some()
            && self.pages.1.as_ref() == Some(from);
        let p = ok.then(|| self.pages.0.pop()).flatten()?;
        self.pages.1 = (!p.complete).then(|| p.cursor.clone());
        Some(p)
    }
}

pub(super) struct NativeHistory {
    routes: Routes,
    world: Option<(u64, InstallationWorld)>,
    streams: BTreeMap<StreamKey, Stream>,
    focuses: BTreeMap<FocusKey, Stream>,
    clock: u64,
    proj_calls: usize,
    proj_bytes: usize,
}

impl NativeHistory {
    pub(super) const fn new(routes: Routes) -> Self {
        Self {
            routes,
            world: None,
            streams: BTreeMap::new(),
            focuses: BTreeMap::new(),
            clock: 0,
            proj_calls: 0,
            proj_bytes: 0,
        }
    }

    #[cfg(test)]
    pub(super) const fn proj_stats(&self) -> (usize, usize) {
        (self.proj_calls, self.proj_bytes)
    }

    const fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
    }

    fn inst(&self, ver: u64) -> Option<(u64, Installed)> {
        lock(&self.routes)
            .installed
            .clone()
            .filter(|(v, _)| *v == ver)
    }

    fn route_matches(&self, binding: &Binding, route: &Route) -> bool {
        lock(&self.routes)
            .routes
            .get(&binding.seat)
            .and_then(Option::as_ref)
            .is_some_and(|r| r == route && r.generation == binding.generation)
    }

    fn route(&self, binding: &Binding) -> Result<Found, Paged> {
        let mut m = lock(&self.routes);
        let installed = m.installed.clone().ok_or(Paged::Unavailable)?;
        let found = match m.routes.get(&binding.seat) {
            Some(Some(r)) if r.generation == binding.generation => Ok((r.clone(), installed)),
            Some(None) => {
                m.routes.remove(&binding.seat);
                Err(Paged::Unavailable)
            }
            Some(Some(_)) | None if m.demand.len() < MAX_DEMAND => {
                m.demand.insert(binding.seat.clone());
                Err(Paged::Pending)
            }
            Some(Some(_)) | None => Err(Paged::Unavailable),
        };
        drop(m);
        found
    }

    fn project_stream(
        &mut self,
        route: &Route,
        (version, installed): (u64, Installed),
        b: &[u8],
        state: &Value,
    ) -> Option<StreamProjection> {
        let transcript = str::from_utf8(b).ok()?;
        if self.world.as_ref().is_none_or(|(v, _)| *v != version) {
            self.world = Some((
                version,
                InstallationWorld::open(&installed.0, &installed.1).ok()?,
            ));
        }
        self.proj_calls = self.proj_calls.saturating_add(1);
        self.proj_bytes = self.proj_bytes.saturating_add(b.len());
        let (_, world) = self.world.as_mut()?;
        let args = json!({
            "runtime": route.profile.get("runtime"),
            "profile": route.profile,
            "session": route.session,
            "context": { "cwd": route.cwd, "stream": true, "state": state },
            "transcript": transcript
        });
        let out = world.exchange("runtime:history", args).ok()?;
        let items = out.get("items")?.as_array()?.clone();
        let changes = out.get("changes")?.as_array()?.clone();
        let next_state = out.get("state").cloned().unwrap_or(Value::Null);
        Some((items, changes, next_state))
    }

    fn cut(binding: &Binding, request: &str, epoch: &str, items: &[Value]) -> Option<Vec<Page>> {
        let mut pages: Vec<Page> = Vec::new();
        let mut size = 0_usize;
        for (n, item) in items.iter().enumerate() {
            let len = item.to_string().len();
            let cursor = json!({ "epoch": epoch, "offset": n.saturating_add(1) });
            let tail = usize::from(n.saturating_add(1) < items.len());
            if frame_bytes(binding, request, &cursor, tail.saturating_add(len)) > PAGE_BYTES {
                return None;
            }
            let sep = usize::from(size > 0);
            let next = len.saturating_add(size).saturating_add(sep);
            if pages.is_empty()
                || frame_bytes(binding, request, &cursor, tail.saturating_add(next)) > PAGE_BYTES
            {
                pages.push(Page {
                    cursor: Value::Null,
                    items: Vec::new(),
                    complete: false,
                });
                size = 0;
            }
            size = if size == 0 { len } else { next };
            let page = pages.last_mut()?;
            page.items.push(item.clone());
            page.cursor = cursor;
        }
        if pages.is_empty() {
            let cursor = json!({ "epoch": epoch, "offset": 0 });
            (frame_bytes(binding, request, &cursor, 0) <= PAGE_BYTES).then_some(())?;
            pages.push(Page {
                cursor,
                items: Vec::new(),
                complete: false,
            });
        }
        if let Some(last) = pages.last_mut() {
            last.complete = true;
        }
        pages.reverse();
        Some(pages)
    }

    fn open(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        (route, inst): Found,
    ) -> Option<(Page, Stream)> {
        let at = Transcript::locate(&route.root, &route.path)?;
        let watch = at.watch()?;
        let read = read_complete(&at, &watch)?;
        let (items, _, proj_state) =
            self.project_stream(&route, inst.clone(), &read.bytes, &Value::Null)?;
        let epoch = nonce_hex().ok()?;
        let mut pages = Self::cut(binding, request, &epoch, &items)?;
        let first = pages.pop()?;
        let stream = Stream {
            owner: Some(owner),
            resuming: None,
            route,
            version: inst.0,
            epoch,
            at,
            watch: Some(watch),
            file: (read.id, read.bytes.len(), sha256_bytes_hex(&read.bytes)),
            buffered: None,
            proj_state,
            sent: u64::try_from(items.len()).ok()?,
            log: VecDeque::new(),
            items,
            pending: VecDeque::new(),
            pages: (pages, (!first.complete).then(|| first.cursor.clone())),
            idle: POLL,
            touched: self.tick(),
        };
        Some((first, stream))
    }

    fn start(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
    ) -> Result<(Page, Stream), Paged> {
        let found = self.route(binding)?;
        self.open(binding, owner, request, found)
            .ok_or(Paged::Unavailable)
    }

    fn resume(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        from: &Value,
    ) -> ResumeOutcome {
        let k = stream_key(binding);
        let Some(mut s) = self.streams.remove(&k) else {
            return ResumeOutcome::Fallback;
        };
        let resuming_mine = s.resuming.is_some_and(|(o, _)| o == owner);
        if s.owner.is_some() || (!resuming_mine && (s.watch.is_some() || s.resuming.is_some())) {
            self.streams.insert(k, s);
            return ResumeOutcome::Fallback;
        }
        if s.route.generation != binding.generation || !self.route_matches(binding, &s.route) {
            return ResumeOutcome::Fallback;
        }
        let Some(inst) = self.inst(s.version) else {
            return ResumeOutcome::Fallback;
        };
        if !resuming_mine {
            if !self.begin_resume(&mut s, owner, from, &inst) {
                return ResumeOutcome::Fallback;
            }
            if s.buffered.is_some() {
                self.streams.insert(k, s);
                return ResumeOutcome::Pending;
            }
        }
        let Some((_, from_off)) = s.resuming else {
            return ResumeOutcome::Fallback;
        };
        if s.buffered.is_some() {
            match self.step_buffered(&mut s, &inst, QueueMode::SnapshotOnly) {
                Some(StepProgress::More) => {
                    self.streams.insert(k, s);
                    return ResumeOutcome::Pending;
                }
                Some(StepProgress::Done) => {}
                None => return ResumeOutcome::Fallback,
            }
        }
        let Some(page) = (from_off >= s.base())
            .then(|| s.since(binding, request, from_off))
            .flatten()
        else {
            return ResumeOutcome::Fallback;
        };
        (s.owner, s.resuming, s.idle, s.touched) = (Some(owner), None, POLL, self.tick());
        self.streams.insert(k, s);
        ResumeOutcome::Ready(page)
    }

    fn begin_resume(
        &mut self,
        s: &mut Stream,
        owner: StreamOwner,
        from: &Value,
        inst: &(u64, Installed),
    ) -> bool {
        let Some(from_off) = s.offset_of(from) else {
            return false;
        };
        let Some(watch) = s.at.watch() else {
            return false;
        };
        let Some(read) = check_read(s, &watch) else {
            return false;
        };
        let Some(prefix) = read.bytes.get(..s.file.1) else {
            return false;
        };
        let Some((items, _, proj_state)) =
            self.project_stream(&s.route, inst.clone(), prefix, &Value::Null)
        else {
            return false;
        };
        s.items = items;
        s.proj_state = proj_state;
        s.watch = Some(watch);
        s.resuming = Some((owner, from_off));
        if read.bytes.len() > s.file.1 {
            s.buffered = Some(read.bytes);
        }
        true
    }

    fn step_buffered(
        &mut self,
        s: &mut Stream,
        inst: &(u64, Installed),
        mode: QueueMode,
    ) -> Option<StepProgress> {
        let buf = s.buffered.take()?;
        let cut = next_chunk_cut(&buf, s.file.1)?;
        let chunk = buf.get(s.file.1..cut)?;
        let (_, changes, next_state) =
            self.project_stream(&s.route, inst.clone(), chunk, &s.proj_state)?;
        s.apply_changes(changes, mode)?;
        s.proj_state = next_state;
        s.file.1 = cut;
        if cut >= buf.len() {
            s.file.2 = sha256_bytes_hex(&buf);
            Some(StepProgress::Done)
        } else {
            s.buffered = Some(buf);
            Some(StepProgress::More)
        }
    }

    fn evict(&mut self) {
        let m = lock(&self.routes);
        let ver = m.version;
        self.focuses.retain(|_, x| x.version == ver);
        self.streams.retain(|(_, s), x| {
            let r = m.routes.get(s).and_then(Option::as_ref);
            x.owner.is_some()
                || x.resuming.is_some()
                || x.version == ver && r.is_some_and(|r| r.generation == x.route.generation)
        });
        drop(m);
        while self
            .streams
            .values()
            .filter(|s| s.owner.is_none() && s.resuming.is_none())
            .count()
            > MAX_DETACHED
        {
            let old = self
                .streams
                .iter()
                .filter(|(_, s)| s.owner.is_none() && s.resuming.is_none());
            if let Some(k) = old.min_by_key(|(_, s)| s.touched).map(|(k, _)| k.clone()) {
                self.streams.remove(&k);
            }
        }
    }
}

fn next_chunk_cut(bytes: &[u8], start: usize) -> Option<usize> {
    let tail = bytes.get(start..)?;
    let mut lines = 0_usize;
    let mut cut = None;
    for (idx, b) in tail.iter().enumerate() {
        if *b == b'\n' {
            lines = lines.saturating_add(1);
            let next = start.saturating_add(idx).saturating_add(1);
            cut = Some(next);
            if lines >= CHUNK_LINES || idx.saturating_add(1) >= CHUNK_BYTES {
                break;
            }
        }
    }
    cut
}

fn check_read(s: &Stream, watch: &FileDirty) -> Option<Stable> {
    let read = read_complete(&s.at, watch).filter(|r| r.id == s.file.0)?;
    (sha256_bytes_hex(read.bytes.get(..s.file.1)?) == s.file.2).then_some(read)
}

fn read_complete(at: &Transcript, watch: &FileDirty) -> Option<Stable> {
    let mut text = None;
    for attempt in 0..READS {
        let _was = watch.take();
        let mut stable = at.read(MAX_BYTES)?;
        let end = stable
            .bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i.saturating_add(1));
        stable.bytes.truncate(end);
        text = Some(stable);
        if attempt.saturating_add(1) < READS && !watch.take() {
            break;
        }
    }
    text
}

impl SnapshotSource for NativeHistory {
    fn page(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        from: Option<&Value>,
    ) -> Paged {
        if let Some(c) = from {
            match self.resume(binding, owner, request, c) {
                ResumeOutcome::Ready(page) => return Paged::Ready(page),
                ResumeOutcome::Pending => return Paged::Pending,
                ResumeOutcome::Fallback => {}
            }
        }
        let k = stream_key(binding);
        let (first, s) = match self.start(binding, owner, request) {
            Ok(v) => v,
            Err(p) => return p,
        };
        self.focuses
            .retain(|(fk, fowner, _), _| *fk != k || *fowner != owner);
        self.streams.insert(k, s);
        self.evict();
        Paged::Ready(first)
    }

    fn focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) -> Paged {
        let k = stream_key(binding);
        let ver = lock(&self.routes).version;
        let owns = self.streams.get(&k).is_some_and(|s| {
            s.owner == Some(owner) && s.route.generation == binding.generation && s.version == ver
        });
        if !owns {
            return Paged::Unavailable;
        }
        let (first, s) = match self.start(binding, owner, request) {
            Ok(v) => v,
            Err(p) => return p,
        };
        self.focuses.insert((k, owner, request.to_owned()), s);
        Paged::Ready(first)
    }

    fn next(&mut self, binding: &Binding, owner: StreamOwner, from: &Value) -> Paged {
        let (k, g) = (stream_key(binding), binding.generation.as_str());
        let ver = lock(&self.routes).version;
        let f = self.focuses.iter_mut().find_map(|((fk, fowner, _), s)| {
            (*fk == k && *fowner == owner && s.version == ver)
                .then(|| s.pop(owner, g, from))
                .flatten()
        });
        f.or_else(|| {
            self.streams
                .get_mut(&k)
                .filter(|s| s.version == ver)
                .and_then(|s| s.pop(owner, g, from))
        })
        .map_or(Paged::Unavailable, Paged::Ready)
    }

    fn commit_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) -> bool {
        let k = stream_key(binding);
        let ver = lock(&self.routes).version;
        let owns = self.streams.get(&k).is_some_and(|s| {
            s.owner == Some(owner) && s.route.generation == binding.generation && s.version == ver
        });
        if !owns {
            return false;
        }
        let Some(stream) = self.focuses.remove(&(k.clone(), owner, request.to_owned())) else {
            return false;
        };
        if stream.route.generation != binding.generation || stream.version != ver {
            return false;
        }
        self.streams.insert(k, stream);
        self.evict();
        true
    }

    fn abort_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) {
        self.focuses
            .remove(&(stream_key(binding), owner, request.to_owned()));
    }

    fn changes(&mut self, binding: &Binding, owner: StreamOwner) -> Option<Upserts> {
        let k = stream_key(binding);
        let matches = self.streams.get(&k).is_some_and(|s| {
            s.owner == Some(owner) && s.route.generation == binding.generation && s.watch.is_some()
        });
        if !matches {
            return None;
        }
        let mut s = self.streams.remove(&k)?;
        let inst = self.inst(s.version)?;
        s.pages = (Vec::new(), None);
        let woke = s.watch.as_ref().is_some_and(FileDirty::take);
        s.idle = s.idle.saturating_add(1);
        if s.buffered.is_none() && s.pending.is_empty() && (woke || s.idle >= POLL) {
            s.idle = 0;
            let read = check_read(&s, s.watch.as_ref()?)?;
            if read.bytes.len() > s.file.1 {
                s.buffered = Some(read.bytes);
            }
        }
        if s.buffered.is_some() && s.pending.len() < UPSERT_TURN_ITEMS {
            let _ = self.step_buffered(&mut s, &inst, QueueMode::Enqueue)?;
        }
        let out = s.pop_pending();
        if !s.pending.is_empty() || s.buffered.is_some() {
            s.idle = POLL;
        }
        self.streams.insert(k, s);
        Some(out)
    }

    fn has_pending_work(&self, binding: &Binding, owner: StreamOwner) -> bool {
        self.streams.get(&stream_key(binding)).is_some_and(|s| {
            let mine = s.owner == Some(owner) || s.resuming.is_some_and(|(o, _)| o == owner);
            mine && s.route.generation == binding.generation
                && (!s.pending.is_empty() || s.buffered.is_some())
        })
    }

    fn release(&mut self, binding: &Binding, owner: StreamOwner) {
        let (k, touched) = (stream_key(binding), self.tick());
        self.focuses
            .retain(|(fk, fowner, _), _| *fk != k || *fowner != owner);
        if let Some(s) = self.streams.get_mut(&k)
            && (s.owner == Some(owner) || s.resuming.is_some_and(|(o, _)| o == owner))
            && s.route.generation == binding.generation
        {
            s.seal_buffered();
            (s.owner, s.resuming, s.watch, s.touched, s.items, s.pages) =
                (None, None, None, touched, Vec::new(), (Vec::new(), None));
            s.proj_state = Value::Null;
            s.pending.clear();
        }
        self.evict();
    }

    fn prune_authority(&mut self, surfaces: &BTreeSet<String>, seats: &BTreeMap<String, String>) {
        self.streams.retain(|(surface, seat), s| {
            s.owner.is_some()
                || s.resuming.is_some()
                || (surfaces.contains(surface) && seats.get(seat) == Some(&s.route.generation))
        });
    }
}
