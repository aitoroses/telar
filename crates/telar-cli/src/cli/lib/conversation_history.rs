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
    idle: u32,
}

impl Stream {
    fn cursor(&self, offset: u64) -> Value {
        json!({ "epoch": self.epoch, "offset": offset })
    }

    fn diff(&mut self, items: Vec<Value>) -> Option<Upserts> {
        let mut out = Vec::new();
        for (n, item) in items.iter().enumerate() {
            let was = self.items.get(n);
            if was.is_some_and(|w| w.get("id") != item.get("id")) {
                return None;
            }
            if was != Some(item) {
                self.sent = self.sent.saturating_add(1);
                self.log.push_back((self.sent, item.get("id")?.clone()));
                out.push((self.cursor(self.sent), item.clone()));
            }
        }
        while self.log.len() > MAX_LOG {
            self.log.pop_front();
        }
        (items.len() >= self.items.len()).then(|| self.items = items)?;
        Some(out)
    }

    fn since(&self, from: &Value) -> Option<Page> {
        let floor = self
            .log
            .front()
            .map_or(self.sent, |(o, _)| o.saturating_sub(1));
        let k = (floor..=self.sent).find(|o| *from == self.cursor(*o))?;
        let ids: Vec<&Value> = self.log.iter().filter(|e| e.0 > k).map(|e| &e.1).collect();
        let items: Vec<Value> = self
            .items
            .iter()
            .filter(|i| i.get("id").is_some_and(|id| ids.contains(&id)))
            .cloned()
            .collect();
        (items.iter().map(|i| i.to_string().len()).sum::<usize>() <= PAGE_BYTES).then(|| Page {
            cursor: self.cursor(self.sent),
            items,
            complete: true,
        })
    }
}

pub(super) struct NativeHistory {
    routes: Routes,
    world: Option<(u64, InstallationWorld)>,
    streams: BTreeMap<String, Stream>,
}

impl NativeHistory {
    pub(super) const fn new(routes: Routes) -> Self {
        Self {
            routes,
            world: None,
            streams: BTreeMap::new(),
        }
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
    ) -> Option<Value> {
        let transcript = str::from_utf8(b).ok()?;
        if self.world.as_ref().is_none_or(|(v, _)| *v != version) {
            self.world = Some((
                version,
                InstallationWorld::open(&installed.0, &installed.1).ok()?,
            ));
        }
        let (_, world) = self.world.as_mut()?;
        let args = json!({ "runtime": route.profile.get("runtime"), "profile": route.profile, "session": route.session, "context": { "cwd": route.cwd }, "transcript": transcript });
        world.exchange("runtime:history", args).ok()
    }

    fn cut(&mut self, seat: &str, items: &[Value]) -> Option<Page> {
        let epoch = self.streams.get(seat)?.epoch.clone();
        let mut pages: Vec<Page> = Vec::new();
        let mut size = 0_usize;
        for (n, item) in items.iter().enumerate() {
            let len = item.to_string().len();
            if pages.last().is_none() || size.saturating_add(len) > PAGE_BYTES {
                pages.push(Page {
                    cursor: Value::Null,
                    items: Vec::new(),
                    complete: false,
                });
                size = 0;
            }
            size = size.saturating_add(len);
            let page = pages.last_mut()?;
            page.items.push(item.clone());
            page.cursor = json!({ "epoch": epoch, "offset": n.saturating_add(1) });
        }
        if pages.is_empty() {
            pages.push(Page {
                cursor: json!({ "epoch": epoch, "offset": 0 }),
                items: Vec::new(),
                complete: false,
            });
        }
        if let Some(last) = pages.last_mut() {
            last.complete = true;
        }
        pages.reverse();
        let first = pages.pop()?;
        self.streams.get_mut(seat)?.pages = pages;
        Some(first)
    }

    fn next(&mut self, seat: &str, from: &Value) -> Option<Page> {
        let s = self.streams.get_mut(seat)?;
        (from.get("epoch") == Some(&json!(s.epoch))).then(|| s.pages.pop())?
    }

    fn open(&mut self, binding: &Binding) -> Option<Page> {
        let (route, installed) = self.route(binding).ok()?;
        let at = Transcript::locate(&route.root, &route.path)?;
        let watch = at.watch()?;
        let read = read_complete(&at, &watch)?;
        let projected = self.project(&route, installed.clone(), &read.bytes)?;
        let items = projected.as_array()?;
        let stream = Stream {
            route,
            version: installed.0,
            epoch: nonce_hex().ok()?,
            at,
            watch: Some(watch),
            id: read.id,
            end: read.bytes.len(),
            digest: sha256_bytes_hex(&read.bytes),
            items: items.clone(),
            sent: u64::try_from(items.len()).ok()?,
            log: VecDeque::new(),
            pages: Vec::new(),
            idle: POLL,
        };
        self.streams.insert(binding.seat.clone(), stream);
        self.cut(&binding.seat, items)
    }

    fn advance(&mut self, seat: &str) -> Option<Upserts> {
        let mut s = self.streams.remove(seat)?;
        let installed = lock(&self.routes)
            .installed
            .clone()
            .filter(|(v, _)| *v == s.version)?;
        let woke = iter::from_fn(|| s.watch.as_ref()?.try_recv()).count() > 0;
        s.idle = s.idle.saturating_add(1);
        let mut out = Vec::new();
        if woke || s.idle >= POLL {
            s.idle = 0;
            let read = read_complete(&s.at, s.watch.as_ref()?).filter(|r| r.id == s.id)?;
            if sha256_bytes_hex(read.bytes.get(..s.end)?) != s.digest {
                return None;
            }
            if read.bytes.len() > s.end {
                let items = self
                    .project(&s.route, installed, &read.bytes)?
                    .as_array()?
                    .clone();
                out = s.diff(items)?;
                (s.end, s.digest) = (read.bytes.len(), sha256_bytes_hex(&read.bytes));
                s.idle = POLL;
            }
        }
        self.streams.insert(seat.to_owned(), s);
        Some(out)
    }

    fn resume(&mut self, binding: &Binding, from: &Value) -> Option<Page> {
        let s = self.streams.get_mut(&binding.seat)?;
        if s.route.generation != binding.generation || !s.pages.is_empty() {
            return None;
        }
        if s.watch.is_none() {
            (s.watch, s.idle) = (Some(s.at.watch()?), POLL);
        }
        self.advance(&binding.seat)?;
        self.streams.get(&binding.seat)?.since(from)
    }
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
    fn page(&mut self, binding: &Binding, from: Option<&Value>) -> Paged {
        if let Some(page) = from.and_then(|c| {
            self.next(&binding.seat, c)
                .or_else(|| self.resume(binding, c))
        }) {
            return Paged::Ready(page);
        }
        self.streams.remove(&binding.seat);
        if let Err(paged) = self.route(binding) {
            return paged;
        }
        self.open(binding).map_or(Paged::Unavailable, Paged::Ready)
    }

    fn changes(&mut self, binding: &Binding) -> Option<Upserts> {
        let s = self.streams.get(&binding.seat)?;
        let live =
            s.route.generation == binding.generation && s.watch.is_some() && s.pages.is_empty();
        live.then(|| self.advance(&binding.seat))?
    }

    fn release(&mut self, binding: &Binding) {
        if let Some(s) = self.streams.get_mut(&binding.seat) {
            s.watch = None;
        }
    }
}
