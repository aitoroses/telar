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

struct Stream {
    owner: Option<StreamOwner>,
    route: Route,
    version: u64,
    epoch: String,
    at: Transcript,
    watch: Option<FileDirty>,
    file: (FileIdentity, usize, String),
    items: Vec<Value>,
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
                let rev: u64 = serde_json::from_value(r).unwrap_or(0);
                let id = item.get("id").and_then(Value::as_str);
                let slot = id
                    .and_then(|s| s.rsplit_once(':'))
                    .and_then(|(_, x)| x.parse().ok());
                changed.push((rev, slot.unwrap_or(u64::MAX), n, item));
            }
        }
        changed.sort_by_key(|(rev, slot, n, _)| (*rev, *slot, *n));
        let mut out = Vec::with_capacity(changed.len());
        for (_, _, _, item) in changed {
            self.sent = self.sent.saturating_add(1);
            self.log.push_back(item.get("id")?.clone());
            out.push((self.cursor(self.sent), item.clone()));
        }
        self.log.drain(..self.log.len().saturating_sub(MAX_LOG));
        self.items = items;
        Some(out)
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
}

impl NativeHistory {
    pub(super) const fn new(routes: Routes) -> Self {
        Self {
            routes,
            world: None,
            streams: BTreeMap::new(),
            focuses: BTreeMap::new(),
            clock: 0,
        }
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
        let out = world.exchange("runtime:history", args).ok()?;
        out.as_array().cloned()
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
        let items = self.project(&route, inst.clone(), &read.bytes)?;
        let epoch = nonce_hex().ok()?;
        let mut pages = Self::cut(binding, request, &epoch, &items)?;
        let first = pages.pop()?;
        let stream = Stream {
            owner: Some(owner),
            route,
            version: inst.0,
            epoch,
            at,
            watch: Some(watch),
            file: (read.id, read.bytes.len(), sha256_bytes_hex(&read.bytes)),
            sent: u64::try_from(items.len()).ok()?,
            log: VecDeque::new(),
            items,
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
    ) -> Option<Page> {
        let k = stream_key(binding);
        let mut s = self.streams.remove(&k)?;
        if s.owner.is_some() || s.watch.is_some() {
            self.streams.insert(k, s);
            return None;
        }
        if s.route.generation != binding.generation || !self.route_matches(binding, &s.route) {
            return None;
        }
        let (inst, _, watch) = (self.inst(s.version)?, s.offset_of(from)?, s.at.watch()?);
        let read = check_read(&s, &watch)?;
        s.items = self.project(&s.route, inst.clone(), read.bytes.get(..s.file.1)?)?;
        if read.bytes.len() > s.file.1 {
            drop(self.advance_stream(&mut s, &inst, &read.bytes)?);
            (s.file.1, s.file.2) = (read.bytes.len(), sha256_bytes_hex(&read.bytes));
        }
        let page = s.since(binding, request, s.offset_of(from)?)?;
        (s.owner, s.watch, s.idle, s.touched) = (Some(owner), Some(watch), POLL, self.tick());
        self.streams.insert(k, s);
        Some(page)
    }

    fn advance_stream(
        &mut self,
        s: &mut Stream,
        inst: &(u64, Installed),
        bytes: &[u8],
    ) -> Option<Upserts> {
        let tail = bytes.get(s.file.1..)?;
        let cuts: Vec<usize> = tail
            .iter()
            .enumerate()
            .filter_map(|(idx, b)| {
                (*b == b'\n').then_some(s.file.1.saturating_add(idx).saturating_add(1))
            })
            .collect();
        if cuts.is_empty() {
            return Some(Vec::new());
        }
        let final_items = self.project(&s.route, inst.clone(), bytes)?;
        if cuts.len() == 1 || is_pure_distinct_append(&s.items, &final_items, cuts.len()) {
            return s.diff(final_items);
        }
        let mut out = Vec::new();
        for cut in cuts {
            let items = self.project(&s.route, inst.clone(), bytes.get(..cut)?)?;
            out.extend(s.diff(items)?);
        }
        Some(out)
    }

    fn evict(&mut self) {
        let m = lock(&self.routes);
        let ver = m.version;
        self.focuses.retain(|_, x| x.version == ver);
        self.streams.retain(|(_, s), x| {
            let r = m.routes.get(s).and_then(Option::as_ref);
            x.owner.is_some()
                || x.version == ver && r.is_some_and(|r| r.generation == x.route.generation)
        });
        drop(m);
        while self.streams.values().filter(|s| s.owner.is_none()).count() > MAX_DETACHED {
            let old = self.streams.iter().filter(|(_, s)| s.owner.is_none());
            if let Some(k) = old.min_by_key(|(_, s)| s.touched).map(|(k, _)| k.clone()) {
                self.streams.remove(&k);
            }
        }
    }
}

fn is_pure_distinct_append(prev: &[Value], next: &[Value], lines: usize) -> bool {
    if next.len() != prev.len().saturating_add(lines) {
        return false;
    }
    if next.get(..prev.len()) != Some(prev) {
        return false;
    }
    let revs: BTreeSet<u64> = next
        .get(prev.len()..)
        .unwrap_or_default()
        .iter()
        .filter_map(|item| serde_json::from_value::<u64>(item.get("revision")?.clone()).ok())
        .collect();
    revs.len() == lines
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
        if let Some(page) = from.and_then(|c| self.resume(binding, owner, request, c)) {
            return Paged::Ready(page);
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
        let mut out = Vec::new();
        if woke || s.idle >= POLL {
            s.idle = 0;
            let read = check_read(&s, s.watch.as_ref()?)?;
            if read.bytes.len() > s.file.1 {
                out = self.advance_stream(&mut s, &inst, &read.bytes)?;
                (s.file.1, s.file.2, s.idle) =
                    (read.bytes.len(), sha256_bytes_hex(&read.bytes), POLL);
            }
        }
        self.streams.insert(k, s);
        Some(out)
    }

    fn release(&mut self, binding: &Binding, owner: StreamOwner) {
        let (k, touched) = (stream_key(binding), self.tick());
        self.focuses
            .retain(|(fk, fowner, _), _| *fk != k || *fowner != owner);
        if let Some(s) = self.streams.get_mut(&k)
            && s.owner == Some(owner)
            && s.route.generation == binding.generation
        {
            (s.owner, s.watch, s.touched, s.items, s.pages) =
                (None, None, touched, Vec::new(), (Vec::new(), None));
        }
        self.evict();
    }

    fn prune_authority(&mut self, surfaces: &BTreeSet<String>, seats: &BTreeMap<String, String>) {
        self.streams.retain(|(surface, seat), s| {
            s.owner.is_some()
                || (surfaces.contains(surface) && seats.get(seat) == Some(&s.route.generation))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::path::Path;
    use telar_scratch::scratch;

    fn fake_stream(
        root: &Path,
        path: &str,
        generation: &str,
        owner: StreamOwner,
        pages: Vec<Page>,
    ) -> Stream {
        let at = Transcript::locate(root.to_str().unwrap(), path).unwrap();
        let watch = at.watch().unwrap();
        let read = read_complete(&at, &watch).unwrap();
        let route = Route {
            generation: generation.to_owned(),
            profile: json!({ "runtime": "telar.std/runtime/acp/1" }),
            session: String::from("s1"),
            cwd: root.display().to_string(),
            root: root.display().to_string(),
            path: path.to_owned(),
        };
        let next_cur =
            (!pages.is_empty()).then(|| json!({ "epoch": format!("e-{generation}"), "offset": 1 }));
        Stream {
            owner: Some(owner),
            route,
            version: 0,
            epoch: format!("e-{generation}"),
            at,
            watch: Some(watch),
            file: (read.id, read.bytes.len(), sha256_bytes_hex(&read.bytes)),
            items: Vec::new(),
            sent: 0,
            log: VecDeque::new(),
            pages: (pages, next_cur),
            idle: 0,
            touched: 1,
        }
    }

    fn verify_delayed_release_and_reload(dir: &Path, full: &str, (b_a, b_b): (&Binding, &Binding)) {
        let k = stream_key(b_a);
        let (owner_a, owner_b) = (StreamOwner(1), StreamOwner(2));
        let second = Page {
            cursor: json!({ "epoch": "e-gen-B", "offset": 2 }),
            items: vec![
                json!({ "id": "m1", "order": 1, "revision": 1, "role": "user", "text": "b2" }),
            ],
            complete: true,
        };
        let mut h = NativeHistory::new(Routes::default());
        h.streams.insert(
            k.clone(),
            fake_stream(dir, full, "gen-A", owner_a, Vec::new()),
        );
        h.streams.insert(
            k.clone(),
            fake_stream(dir, full, "gen-B", owner_b, vec![second.clone()]),
        );
        let got = h.next(b_b, owner_b, &json!({ "epoch": "e-gen-B", "offset": 1 }));
        assert_eq!(got, Paged::Ready(second.clone()));
        h.release(b_a, owner_a);
        assert!(
            h.streams
                .get(&k)
                .is_some_and(|s| s.owner == Some(owner_b) && s.watch.is_some())
        );
        let mut f = OpenOptions::new().append(true).open(full).unwrap();
        f.write_all(b"line2\n").unwrap();
        f.sync_all().unwrap();
        let st = &h.streams[&k];
        assert_eq!(
            check_read(st, st.watch.as_ref().unwrap()).unwrap().bytes,
            b"line1\nline2\n"
        );
        assert!(h.changes(b_a, owner_a).is_none());
        h.focuses.insert(
            (k.clone(), owner_b, String::from("f-1")),
            fake_stream(dir, full, "gen-B", owner_b, vec![second]),
        );
        lock(&h.routes).version = 1;
        assert_eq!(
            h.next(b_b, owner_b, &json!({ "epoch": "e-gen-B", "offset": 1 })),
            Paged::Unavailable
        );
        assert!(!h.commit_focus(b_b, owner_b, "f-1"));
        h.release(b_b, owner_b);
        assert!(h.streams.get(&k).is_none_or(|s| s.watch.is_none()));
    }

    #[test]
    fn lifecycle_trace_native_history_old_release_never_wipes_replacement_watcher() {
        let dir = scratch("hist-stale-release").unwrap();
        let full = dir.join("s1.jsonl").display().to_string();
        fs::write(&full, "line1\n").unwrap();
        let b_a = Binding {
            instance: String::from("acme"),
            surface: String::from("acme/surface/chat/1"),
            seat: String::from("s-000001"),
            generation: String::from("gen-A"),
        };
        let b_b = Binding {
            generation: String::from("gen-B"),
            ..b_a.clone()
        };
        verify_delayed_release_and_reload(&dir, &full, (&b_a, &b_b));

        let k = stream_key(&b_a);
        let (owner_a, owner_b) = (StreamOwner(1), StreamOwner(2));
        let mut h2 = NativeHistory::new(Routes::default());
        h2.streams.insert(
            k.clone(),
            fake_stream(&dir, &full, "gen-A", owner_a, Vec::new()),
        );
        h2.release(&b_a, owner_a);
        h2.prune_authority(
            &BTreeSet::from([b_b.surface.clone()]),
            &BTreeMap::from([(b_b.seat, b_b.generation)]),
        );
        assert!(!h2.streams.contains_key(&k));
        h2.streams.insert(
            k.clone(),
            fake_stream(&dir, &full, "gen-B", owner_b, Vec::new()),
        );
        assert!(
            h2.streams
                .get(&k)
                .is_some_and(|s| s.owner == Some(owner_b) && s.watch.is_some())
        );
    }
}
