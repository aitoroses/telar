use super::attach::{claimed_transcript, pick_session, resume_meta};
use super::attach_transcript::{Stable, Transcript, physical_dir};
use super::config::HostConfig;
use super::conversation_auth::{Binding, generation, nonce_hex};
use super::conversation_endpoint::{Page, Paged, SnapshotSource, Upserts};
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::runner_impl::{InstallationWorld, RunnerRegistry};
use core::{iter, mem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telar_core::protocol::{data_map_to_value, sha256_bytes_hex};
use telar_core::seat::SeatId;
use telar_powers::files::{FileIdentity, FileWatcher};
use telar_std::host::SeatRef;

const MAX_DEMAND: usize = 16;
const PAGE_BYTES: usize = 524_288;
const READS: usize = 3;
const MAX_BYTES: u64 = 67_108_864;
const MAX_LOG: usize = 256;
const MAX_DETACHED: usize = 32;
const POLL: u32 = 50;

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
}

pub(super) type Routes = Arc<Mutex<Mailbox>>;

fn lock(routes: &Mutex<Mailbox>) -> MutexGuard<'_, Mailbox> {
    routes.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) fn reinstall(routes: &Routes, cfg: &HostConfig, home: &InstallationHome) {
    let mut m = lock(routes);
    let next = m.installed.as_ref().map_or(0, |(v, _)| v.wrapping_add(1));
    m.installed = Some((next, Arc::new((cfg.clone(), home.clone()))));
    m.routes.clear();
}

pub(super) fn answer(
    routes: &Routes,
    (cfg, home, t): (&HostConfig, &InstallationHome, &OpenedTrail),
    seats: &BTreeMap<String, String>,
) {
    let demand = mem::take(&mut lock(routes).demand);
    let live = demand.into_iter().filter(|s| seats.contains_key(s));
    let resolved: Vec<_> = live.map(|s| (resolve((cfg, home, t), &s), s)).collect();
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
) -> Option<Route> {
    let sid = SeatId::new(seat).ok()?;
    let rec = t.engine.seats().get(&sid)?;
    let role = rec.role().as_str().to_owned();
    let (p, session) = pick_session((cfg, home), t, (&sid, &role)).ok()?;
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

struct Stream {
    route: Route,
    version: u64,
    epoch: String,
    at: Transcript,
    watch: Option<FileWatcher>,
    id: FileIdentity,
    end: usize,
    digest: String,
    items: Vec<Value>,
    sent: u64,
    log: VecDeque<(u64, Value)>,
    pages: Vec<Page>,
    last_cursor: Option<Value>,
    idle: u32,
    touched: u64,
}

impl Stream {
    fn cursor(&self, offset: u64) -> Value {
        json!({ "epoch": self.epoch, "offset": offset })
    }

    fn offset_of(&self, from: &Value) -> Option<u64> {
        let floor = self
            .log
            .front()
            .map_or(self.sent, |(o, _)| o.saturating_sub(1));
        (floor..=self.sent).find(|o| *from == self.cursor(*o))
    }

    fn diff(&mut self, items: Vec<Value>) -> Option<Upserts> {
        if items.len() < self.items.len() {
            return None;
        }
        let mut changed = Vec::new();
        for (n, item) in items.iter().enumerate() {
            let was = self.items.get(n);
            if was.is_some_and(|w| w.get("id") != item.get("id")) {
                return None;
            }
            if was != Some(item) {
                let r = item.get("revision").cloned().unwrap_or(Value::Null);
                let rev = serde_json::from_value::<u64>(r).unwrap_or(0);
                changed.push((rev, n, item));
            }
        }
        changed.sort_by_key(|(rev, n, _)| (*rev, *n));
        let mut out = Vec::with_capacity(changed.len());
        for (_, _, item) in changed {
            self.sent = self.sent.saturating_add(1);
            self.log.push_back((self.sent, item.get("id")?.clone()));
            out.push((self.cursor(self.sent), item.clone()));
        }
        self.log.drain(..self.log.len().saturating_sub(MAX_LOG));
        self.items = items;
        Some(out)
    }

    fn since(&self, binding: &Binding, request: &str, k: u64) -> Option<Page> {
        let ids: Vec<_> = self.log.iter().filter(|e| e.0 > k).map(|e| &e.1).collect();
        let keep = |i: &&Value| i.get("id").is_some_and(|x| ids.contains(&x));
        let items: Vec<_> = self.items.iter().filter(keep).cloned().collect();
        let (cursor, n) = (self.cursor(self.sent), items.len().saturating_sub(1));
        let len: usize = items.iter().map(|i| i.to_string().len()).sum();
        let ok = frame_bytes(binding, request, &cursor, len.saturating_add(n)) <= PAGE_BYTES;
        ok.then_some(Page {
            cursor,
            items,
            complete: true,
        })
    }
}

pub(super) struct NativeHistory {
    routes: Routes,
    world: Option<(u64, InstallationWorld)>,
    streams: BTreeMap<StreamKey, Stream>,
    clock: u64,
}

impl NativeHistory {
    pub(super) const fn new(routes: Routes) -> Self {
        Self {
            routes,
            world: None,
            streams: BTreeMap::new(),
            clock: 0,
        }
    }

    const fn tick(&mut self) -> u64 {
        self.clock = self.clock.saturating_add(1);
        self.clock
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

    fn project(
        &mut self,
        route: &Route,
        (version, installed): (u64, Installed),
        b: &[u8],
    ) -> Option<Vec<Value>> {
        let transcript = str::from_utf8(b).ok()?;
        if self.world.as_ref().is_none_or(|(v, _)| *v != version) {
            self.world = Some((
                version,
                InstallationWorld::open(&installed.0, &installed.1).ok()?,
            ));
        }
        let (_, world) = self.world.as_mut()?;
        let args = json!({ "runtime": route.profile.get("runtime"), "profile": route.profile, "session": route.session, "context": { "cwd": route.cwd }, "transcript": transcript });
        world
            .exchange("runtime:history", args)
            .ok()?
            .as_array()
            .cloned()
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
            let next = len
                .saturating_add(size)
                .saturating_add(usize::from(size > 0));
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
            if frame_bytes(binding, request, &cursor, 0) > PAGE_BYTES {
                return None;
            }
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

    fn open(&mut self, binding: &Binding, request: &str, (route, inst): Found) -> Option<Page> {
        let at = Transcript::locate(&route.root, &route.path)?;
        let watch = at.watch()?;
        let read = read_complete(&at, &watch)?;
        let items = self.project(&route, inst.clone(), &read.bytes)?;
        let epoch = nonce_hex().ok()?;
        let mut pages = Self::cut(binding, request, &epoch, &items)?;
        let first = pages.pop()?;
        let stream = Stream {
            route,
            version: inst.0,
            epoch,
            at,
            watch: Some(watch),
            id: read.id,
            end: read.bytes.len(),
            digest: sha256_bytes_hex(&read.bytes),
            sent: u64::try_from(items.len()).ok()?,
            items,
            log: VecDeque::new(),
            last_cursor: (!first.complete).then(|| first.cursor.clone()),
            pages,
            idle: POLL,
            touched: self.tick(),
        };
        self.streams.insert(stream_key(binding), stream);
        self.evict();
        Some(first)
    }

    fn resume(&mut self, binding: &Binding, request: &str, from: &Value) -> Option<Page> {
        let k = stream_key(binding);
        let mut s = self.streams.remove(&k)?;
        if s.route.generation != binding.generation || s.watch.is_some() {
            self.streams.insert(k, s);
            return None;
        }
        let inst = lock(&self.routes)
            .installed
            .clone()
            .filter(|(v, _)| *v == s.version)?;
        let (offset, watch) = (s.offset_of(from)?, s.at.watch()?);
        let read = check_read(&s, &watch)?;
        s.items = self.project(&s.route, inst.clone(), read.bytes.get(..s.end)?)?;
        if read.bytes.len() > s.end {
            s.diff(self.project(&s.route, inst, &read.bytes)?)?;
            (s.end, s.digest) = (read.bytes.len(), sha256_bytes_hex(&read.bytes));
        }
        let page = s.since(binding, request, offset)?;
        (s.watch, s.idle, s.touched) = (Some(watch), POLL, self.tick());
        self.streams.insert(k, s);
        Some(page)
    }

    fn evict(&mut self) {
        let m = lock(&self.routes);
        let ver = m.installed.as_ref().map(|(v, _)| *v);
        let live = |s: &str, g: &str| {
            m.routes
                .get(s)
                .and_then(Option::as_ref)
                .is_some_and(|r| r.generation == g)
        };
        self.streams.retain(|(_, s), x| {
            x.watch.is_some() || Some(x.version) == ver && live(s, &x.route.generation)
        });
        drop(m);
        while self.streams.values().filter(|s| s.watch.is_none()).count() > MAX_DETACHED {
            let old = self.streams.iter().filter(|(_, s)| s.watch.is_none());
            let Some(k) = old.min_by_key(|(_, s)| s.touched).map(|(k, _)| k.clone()) else {
                break;
            };
            self.streams.remove(&k);
        }
    }
}

fn check_read(s: &Stream, watch: &FileWatcher) -> Option<Stable> {
    let read = read_complete(&s.at, watch).filter(|r| r.id == s.id)?;
    (sha256_bytes_hex(read.bytes.get(..s.end)?) == s.digest).then_some(read)
}

fn read_complete(at: &Transcript, watch: &FileWatcher) -> Option<Stable> {
    let mut text = None;
    for _ in 0..READS {
        let mut stable = at.read(MAX_BYTES)?;
        let end = stable
            .bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i.saturating_add(1));
        stable.bytes.truncate(end);
        text = Some(stable);
        if watch.try_recv().is_none() {
            break;
        }
        while watch.try_recv().is_some() {}
    }
    text
}

impl SnapshotSource for NativeHistory {
    fn page(&mut self, binding: &Binding, request: &str, from: Option<&Value>) -> Paged {
        if let Some(page) = from.and_then(|c| self.resume(binding, request, c)) {
            return Paged::Ready(page);
        }
        self.streams.remove(&stream_key(binding));
        let found = match self.route(binding) {
            Ok(found) => found,
            Err(paged) => return paged,
        };
        self.open(binding, request, found)
            .map_or(Paged::Unavailable, Paged::Ready)
    }

    fn next(&mut self, binding: &Binding, from: &Value) -> Paged {
        let Some(s) = self.streams.get_mut(&stream_key(binding)) else {
            return Paged::Unavailable;
        };
        let ok = s.route.generation == binding.generation
            && s.watch.is_some()
            && s.last_cursor.as_ref() == Some(from);
        let Some(p) = ok.then(|| s.pages.pop()).flatten() else {
            return Paged::Unavailable;
        };
        s.last_cursor = (!p.complete).then(|| p.cursor.clone());
        Paged::Ready(p)
    }

    fn drain(&mut self, binding: &Binding) {
        if let Some(s) = self.streams.get_mut(&stream_key(binding))
            && iter::from_fn(|| s.watch.as_ref()?.try_recv()).count() > 0
        {
            s.idle = POLL;
        }
    }

    fn changes(&mut self, binding: &Binding) -> Option<Upserts> {
        let k = stream_key(binding);
        let mut s = self.streams.remove(&k)?;
        let ok = s.route.generation == binding.generation && s.watch.is_some();
        let inst = lock(&self.routes)
            .installed
            .clone()
            .filter(|(v, _)| ok && *v == s.version)?;
        s.pages.clear();
        s.last_cursor = None;
        let woke = iter::from_fn(|| s.watch.as_ref()?.try_recv()).count() > 0;
        s.idle = s.idle.saturating_add(1);
        let mut out = Vec::new();
        if woke || s.idle >= POLL {
            s.idle = 0;
            let read = check_read(&s, s.watch.as_ref()?)?;
            if read.bytes.len() > s.end {
                out = s.diff(self.project(&s.route, inst, &read.bytes)?)?;
                (s.end, s.digest, s.idle) = (read.bytes.len(), sha256_bytes_hex(&read.bytes), POLL);
            }
        }
        self.streams.insert(k, s);
        Some(out)
    }

    fn release(&mut self, binding: &Binding) {
        let (k, touched) = (stream_key(binding), self.tick());
        if let Some(s) = self.streams.get_mut(&k) {
            (s.watch, s.last_cursor, s.touched) = (None, None, touched);
            s.items.clear();
            s.pages.clear();
        }
        self.evict();
    }
}
