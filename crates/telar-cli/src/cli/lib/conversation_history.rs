use super::attach::{claimed_transcript, pick_session, resume_meta};
use super::attach_transcript::{Transcript, physical_dir};
use super::config::HostConfig;
use super::conversation_auth::{Binding, generation, nonce_hex};
use super::conversation_endpoint::{Page, Paged, SnapshotSource};
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::runner_impl::{InstallationWorld, RunnerRegistry};
use core::mem;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telar_core::protocol::data_map_to_value;
use telar_core::seat::SeatId;
use telar_std::host::SeatRef;

const MAX_DEMAND: usize = 16;
const PAGE_BYTES: usize = 524_288;
const READS: usize = 3;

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

pub(super) struct NativeHistory {
    routes: Routes,
    world: Option<(u64, InstallationWorld)>,
    cuts: BTreeMap<String, Vec<Page>>,
}

impl NativeHistory {
    pub(super) const fn new(routes: Routes) -> Self {
        Self {
            routes,
            world: None,
            cuts: BTreeMap::new(),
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

    fn project(&mut self, route: &Route, (version, installed): (u64, Installed)) -> Option<Value> {
        let transcript = read_complete(&Transcript::locate(&route.root, &route.path)?)?;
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
        let epoch = nonce_hex().ok()?;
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
        if !first.complete {
            self.cuts.insert(seat.to_owned(), pages);
        }
        Some(first)
    }

    fn next(&mut self, seat: &str, from: &Value) -> Option<Page> {
        let pages = self.cuts.get_mut(seat)?;
        let page = pages.pop()?;
        if page.complete {
            self.cuts.remove(seat);
        }
        (from.get("epoch") == page.cursor.get("epoch")).then_some(page)
    }
}

fn read_complete(at: &Transcript) -> Option<String> {
    let watch = at.watch()?;
    let mut text = None;
    for _ in 0..READS {
        let stable = at.read()?;
        let end = stable
            .bytes
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i.saturating_add(1));
        text = Some(String::from_utf8(stable.bytes.get(..end)?.to_vec()).ok()?);
        if watch.try_recv().is_none() {
            break;
        }
        while watch.try_recv().is_some() {}
    }
    text
}

impl SnapshotSource for NativeHistory {
    fn page(&mut self, binding: &Binding, from: Option<&Value>) -> Paged {
        if let Some(page) = from.and_then(|c| self.next(&binding.seat, c)) {
            return Paged::Ready(page);
        }
        self.cuts.remove(&binding.seat);
        let (route, installed) = match self.route(binding) {
            Ok(found) => found,
            Err(paged) => return paged,
        };
        let projected = self.project(&route, installed);
        let items = projected.as_ref().and_then(Value::as_array);
        items
            .and_then(|items| self.cut(&binding.seat, items))
            .map_or(Paged::Unavailable, Paged::Ready)
    }
}
