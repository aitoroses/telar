use super::attach::{SessionScope, claimed_transcript, pick_session_in_scope, resume_meta};
use super::attach_transcript::{Transcript, physical_dir};
use super::config::HostConfig;
use super::conversation_auth::{Binding, generation, nonce_hex};
use super::conversation_budget::TurnBudget;
#[cfg(test)]
use super::conversation_budget::observe::SeatGuard;
use super::conversation_endpoint::{Paged, SnapshotSource, Upserts, WitnessStatus};
use super::conversation_history_index::{HistoryMetrics, PAGE_BYTES, WatchMode};
use super::conversation_history_stage::{
    DropOutcome, StageTracker, drain_owner_closing, drop_one_budgeted,
};
use super::conversation_history_state::{OpenStep, ResumeStep, Stream, StreamPhase};
use super::conversation_inbound_frame::RequestId;
use super::conversation_lifecycle::StreamOwner;
use super::conversation_page_writer::exact_snapshot_frame_len;
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::runner_impl::{InstallationWorld, RunnerRegistry};
use core::mem;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use telar_core::protocol::data_map_to_value;
use telar_core::seat::SeatId;
use telar_js::RuntimeAllocator;
use telar_std::host::SeatRef;

const MAX_DEMAND: usize = 16;
const MAX_DETACHED: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Route {
    pub(super) generation: String,
    pub(super) profile: Value,
    pub(super) session: String,
    pub(super) cwd: String,
    pub(super) root: String,
    pub(super) path: String,
}

type Installed = Arc<(HostConfig, InstallationHome)>;
type Found = (Route, (u64, Installed));
type OpenedStream = (Stream, (u64, Installed));
type StreamKey = (String, String);
type FocusKey = (StreamKey, StreamOwner, String);

fn stream_key(b: &Binding) -> StreamKey {
    (b.surface.clone(), b.seat.clone())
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

pub(super) struct NativeHistory {
    routes: Routes,
    world: Option<(u64, InstallationWorld)>,
    stages: StageTracker,
    streams: BTreeMap<StreamKey, Stream>,
    focuses: BTreeMap<FocusKey, Stream>,
    displaced: Option<Stream>,
    clock: u64,
    metrics: HistoryMetrics,
    watch_mode: WatchMode,
}

#[cfg(test)]
pub(super) struct StreamStateSnapshot {
    pub(super) committed_end: u64,
    pub(super) line: u64,
    pub(super) next_order: u64,
    pub(super) batch_commits: usize,
    pub(super) prefix_digest: String,
    pub(super) seen_len: usize,
    pub(super) alias_med_len: usize,
}

impl NativeHistory {
    pub(super) fn new(routes: Routes) -> Self {
        Self {
            routes,
            world: None,
            stages: StageTracker::new(),
            streams: BTreeMap::new(),
            focuses: BTreeMap::new(),
            displaced: None,
            clock: 0,
            metrics: HistoryMetrics::default(),
            watch_mode: WatchMode::Real,
        }
    }

    #[cfg(test)]
    pub(super) fn new_with_manual_watch(routes: Routes) -> Self {
        let mut hist = Self::new(routes);
        hist.watch_mode = WatchMode::Manual;
        hist
    }

    #[cfg(test)]
    pub(super) const fn proj_stats(&self) -> (usize, usize) {
        (self.metrics.proj_calls, self.metrics.proj_input_bytes)
    }

    #[cfg(test)]
    pub(super) fn metrics_snapshot(&self) -> (HistoryMetrics, usize) {
        let stream_retained: usize = self
            .streams
            .values()
            .chain(self.focuses.values())
            .chain(self.displaced.iter())
            .map(Stream::retained_bytes)
            .sum();
        let retained = stream_retained.saturating_add(self.stages.retained_js_bytes());
        (self.metrics, retained)
    }

    #[cfg(test)]
    pub(super) fn retained_js_bytes(&self) -> usize {
        self.stages.retained_js_bytes()
    }

    #[cfg(test)]
    pub(super) fn reducer_retained_bytes_for_test(&self) -> usize {
        self.streams
            .values()
            .chain(self.focuses.values())
            .chain(self.displaced.iter())
            .map(Stream::reducer_retained_bytes)
            .sum()
    }

    #[cfg(test)]
    pub(super) fn active_stage_ids_for_test(&self) -> Vec<String> {
        self.stages.active_stage_ids()
    }

    #[cfg(test)]
    pub(super) fn closing_stage_ids_for_test(&self) -> Vec<String> {
        self.stages.closing_stage_ids()
    }

    #[cfg(test)]
    pub(super) fn world_for_test_mut(&mut self) -> Option<&mut InstallationWorld> {
        self.world.as_mut().map(|(_, w)| w)
    }

    #[cfg(test)]
    pub(super) fn stream_state_for_test(&self, binding: &Binding) -> Option<StreamStateSnapshot> {
        let s = self.streams.get(&stream_key(binding))?;
        Some(StreamStateSnapshot {
            committed_end: s.committed_end,
            line: s.index.line,
            next_order: s.index.next_order,
            batch_commits: s.batch_commits,
            prefix_digest: s.prefix_digest.clone(),
            seen_len: s.index.packed.seen.len(),
            alias_med_len: s.index.packed.alias_med.len(),
        })
    }

    #[cfg(test)]
    pub(super) fn disable_periodic_poll_for_test(&mut self, binding: &Binding) {
        if let Some(s) = self.streams.get_mut(&stream_key(binding)) {
            s.disable_periodic_poll();
        }
    }

    #[cfg(test)]
    pub(super) fn freeze_stamp_to_current_for_test(&mut self, binding: &Binding) {
        if let Some(s) = self.streams.get_mut(&stream_key(binding)) {
            s.freeze_stamp_to_current();
        }
    }

    #[cfg(test)]
    pub(super) fn inject_dirty_for_test(&self, binding: &Binding) {
        if let Some(w) = self
            .streams
            .get(&stream_key(binding))
            .and_then(|s| s.watch.as_ref())
        {
            w.inject_dirty();
        }
    }

    #[cfg(test)]
    pub(super) fn inject_focus_dirty_for_test(
        &self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
    ) {
        let key = (stream_key(binding), owner, request.to_owned());
        self.focuses[&key].watch.as_ref().unwrap().inject_dirty();
    }

    fn service_cleanup_inner(&mut self, active_owners: &BTreeSet<u64>) -> usize {
        let Some((_, world)) = self.world.as_mut() else {
            return 0;
        };
        let mut metrics = self.metrics;
        let total = self.stages.closing_len();
        let mut drained = 0_usize;
        let mut owner_budgets: BTreeMap<u64, TurnBudget> = BTreeMap::new();
        let mut stalled: BTreeSet<u64> = BTreeSet::new();
        for _ in 0..total {
            let Some(rec) = self.stages.pop_closing_any() else {
                break;
            };
            let owner = rec.owner;
            if active_owners.contains(&owner) || stalled.contains(&owner) {
                self.stages.requeue_closing(rec);
                continue;
            }
            let budget = owner_budgets.entry(owner).or_insert_with(TurnBudget::fresh);
            #[cfg(test)]
            let seat_key = format!("{}:owner-{owner}", rec.route.seat);
            #[cfg(test)]
            let _obs = SeatGuard::enter(Some(seat_key.as_str()));
            match drop_one_budgeted(world, rec, &self.stages, (budget, &mut metrics)) {
                DropOutcome::Confirmed => {
                    drained = drained.saturating_add(1);
                }
                DropOutcome::NoBudget | DropOutcome::Failed => {
                    stalled.insert(owner);
                }
            }
        }
        self.metrics = metrics;
        drained
    }

    fn release_owner_streams(&mut self, binding: &Binding, owner: StreamOwner) {
        self.displaced = None;
        let (k, touched) = (stream_key(binding), self.tick());
        self.focuses
            .retain(|(fk, fowner, _), _| *fk != k || *fowner != owner);
        let drop_uncommitted = self.streams.get(&k).is_some_and(|s| {
            s.owner == Some(owner)
                && s.route.generation == binding.generation
                && matches!(s.phase, StreamPhase::Opening(_))
        });
        if drop_uncommitted {
            self.streams.remove(&k);
            return;
        }
        if let Some(s) = self.streams.get_mut(&k)
            && (s.owner == Some(owner) || s.is_resuming_owner(owner))
            && s.route.generation == binding.generation
        {
            s.detach(touched);
        }
        self.evict();
    }

    #[cfg(test)]
    pub(super) fn stream_and_watch_counts(&self) -> (usize, usize) {
        let all = self
            .streams
            .values()
            .chain(self.focuses.values())
            .chain(self.displaced.iter());
        let streams = all.clone().count();
        let watches = all.filter(|s| s.watch.is_some()).count();
        (streams, watches)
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

    fn taint_world_if_staged(&mut self) {
        if self.stages.has_any()
            && let Some((_, old)) = self.world.as_mut()
            && let Some(tr) = old.transport.as_mut()
        {
            tr.mark_tainted();
        }
    }

    fn ensure_world(
        &mut self,
        (version, installed): (u64, Installed),
    ) -> Option<&mut InstallationWorld> {
        if self.world.as_ref().is_none_or(|(v, _)| *v != version) {
            let next = InstallationWorld::open_with_allocator(
                &installed.0,
                &installed.1,
                RuntimeAllocator::Rust,
            )
            .ok()?;
            self.taint_world_if_staged();
            let _ = self.stages.advance_world_gen();
            self.world = Some((version, next));
        }
        self.world.as_mut().map(|(_, w)| w)
    }

    fn step_existing_open(
        &mut self,
        binding: &Binding,
        k: StreamKey,
        mut s: Stream,
        budget: &mut TurnBudget,
    ) -> Paged {
        if s.route.generation != binding.generation || !self.route_matches(binding, &s.route) {
            return Paged::Unavailable;
        }
        let Some(inst) = self.inst(s.version) else {
            return Paged::Unavailable;
        };
        let mut metrics = self.metrics;
        let step = self.ensure_world(inst).map_or(OpenStep::Failed, |w| {
            s.step_open(binding, w, budget, &mut metrics)
        });
        self.metrics = metrics;
        match step {
            OpenStep::Ready(first) => {
                self.streams.insert(k, s);
                self.evict();
                Paged::Ready(first)
            }
            OpenStep::Pending => {
                self.streams.insert(k, s);
                Paged::Pending
            }
            OpenStep::Failed => Paged::Unavailable,
        }
    }

    fn step_resume_entry(
        &mut self,
        (binding, owner): (&Binding, StreamOwner),
        (request, from): (&RequestId, &Value),
        budget: &mut TurnBudget,
    ) -> ResumeStep {
        let k = stream_key(binding);
        let Some(mut s) = self.streams.remove(&k) else {
            return ResumeStep::Fallback;
        };
        let mine = s.is_resuming_owner(owner);
        if s.owner.is_some() || (!mine && !s.is_detached()) {
            self.streams.insert(k, s);
            return ResumeStep::Fallback;
        }
        if s.route.generation != binding.generation || !self.route_matches(binding, &s.route) {
            return ResumeStep::Fallback;
        }
        let Some(inst) = self.inst(s.version) else {
            return ResumeStep::Fallback;
        };
        let mut metrics = self.metrics;
        if !mine && !s.begin_resume((binding, owner, request), from) {
            self.metrics = metrics;
            return ResumeStep::Fallback;
        }
        let touched = self.tick();
        let step = self.ensure_world(inst).map_or(ResumeStep::Fallback, |w| {
            s.step_resume(w, budget, &mut metrics, touched)
        });
        self.metrics = metrics;
        match step {
            ResumeStep::Ready(page) => {
                self.streams.insert(k, s);
                ResumeStep::Ready(page)
            }
            ResumeStep::Pending => {
                self.streams.insert(k, s);
                ResumeStep::Pending
            }
            ResumeStep::Fallback => ResumeStep::Fallback,
            ResumeStep::YieldFallback => ResumeStep::YieldFallback,
        }
    }

    fn begin_stream_open(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &RequestId,
    ) -> Result<OpenedStream, Paged> {
        let (route, inst) = self.route(binding)?;
        let epoch = nonce_hex().map_err(|_err| Paged::Unavailable)?;
        if exact_snapshot_frame_len(binding, request, &epoch) > PAGE_BYTES {
            return Err(Paged::Unavailable);
        }
        let touched = self.tick();
        let prior = self.streams.get(&stream_key(binding));
        let s = Stream::begin_open(
            (owner, binding.seat.clone()),
            route,
            (inst.0, touched),
            (epoch, request.clone()),
            (self.stages.clone(), self.watch_mode, prior),
        )
        .ok_or(Paged::Unavailable)?;
        Ok((s, inst))
    }

    fn stage_unstepped_open(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &RequestId,
        k: StreamKey,
    ) -> Paged {
        let Ok((s, _)) = self.begin_stream_open(binding, owner, request) else {
            return Paged::Unavailable;
        };
        self.focuses
            .retain(|(fk, fowner, _), _| *fk != k || *fowner != owner);
        self.streams.insert(k, s);
        Paged::Pending
    }

    fn start_open(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &RequestId,
        budget: &mut TurnBudget,
    ) -> Result<(OpenStep, Stream), Paged> {
        let (mut s, inst) = self.begin_stream_open(binding, owner, request)?;
        let mut metrics = self.metrics;
        let step = self.ensure_world(inst).map_or(OpenStep::Failed, |w| {
            s.step_open(binding, w, budget, &mut metrics)
        });
        self.metrics = metrics;
        match step {
            OpenStep::Failed => Err(Paged::Unavailable),
            other @ (OpenStep::Ready(_) | OpenStep::Pending) => Ok((other, s)),
        }
    }

    fn evict(&mut self) {
        self.displaced = None;
        let m = lock(&self.routes);
        let ver = m.version;
        self.focuses.retain(|_, x| x.version == ver);
        self.streams.retain(|(_, s), x| {
            let r = m.routes.get(s).and_then(Option::as_ref);
            !x.is_detached()
                || x.version == ver && r.is_some_and(|r| r.generation == x.route.generation)
        });
        drop(m);
        while self.streams.values().filter(|s| s.is_detached()).count() > MAX_DETACHED {
            let old = self.streams.iter().filter(|(_, s)| s.is_detached());
            if let Some(k) = old.min_by_key(|(_, s)| s.touched).map(|(k, _)| k.clone()) {
                self.streams.remove(&k);
            }
        }
    }

    fn step_existing_focus(
        &mut self,
        binding: &Binding,
        fkey: FocusKey,
        mut s: Stream,
        budget: &mut TurnBudget,
    ) -> Paged {
        if s.route.generation != binding.generation || !self.route_matches(binding, &s.route) {
            return Paged::Unavailable;
        }
        let Some(inst) = self.inst(s.version) else {
            return Paged::Unavailable;
        };
        let mut metrics = self.metrics;
        let step = self.ensure_world(inst).map_or(OpenStep::Failed, |w| {
            s.step_open(binding, w, budget, &mut metrics)
        });
        self.metrics = metrics;
        match step {
            OpenStep::Ready(first) => {
                self.focuses.insert(fkey, s);
                Paged::Ready(first)
            }
            OpenStep::Pending => {
                self.focuses.insert(fkey, s);
                Paged::Pending
            }
            OpenStep::Failed => Paged::Unavailable,
        }
    }

    fn page_open_or_resume(
        &mut self,
        (binding, owner): (&Binding, StreamOwner),
        (request, from): (&RequestId, Option<&Value>),
        k: StreamKey,
        budget: &mut TurnBudget,
    ) -> Paged {
        if let Some(c) = from {
            match self.step_resume_entry((binding, owner), (request, c), budget) {
                ResumeStep::Ready(page) => return Paged::Ready(page),
                ResumeStep::Pending => return Paged::Pending,
                ResumeStep::YieldFallback => {
                    return self.stage_unstepped_open(binding, owner, request, k);
                }
                ResumeStep::Fallback => {}
            }
        }
        match self.start_open(binding, owner, request, budget) {
            Ok((OpenStep::Ready(first), s)) => {
                self.focuses
                    .retain(|(fk, fowner, _), _| *fk != k || *fowner != owner);
                self.streams.insert(k, s);
                self.evict();
                Paged::Ready(first)
            }
            Ok((OpenStep::Pending, s)) => {
                self.focuses
                    .retain(|(fk, fowner, _), _| *fk != k || *fowner != owner);
                self.streams.insert(k, s);
                Paged::Pending
            }
            Ok((OpenStep::Failed, _)) => Paged::Unavailable,
            Err(p) => p,
        }
    }

    fn focus_step(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        budget: &mut TurnBudget,
    ) -> Paged {
        let k = stream_key(binding);
        let ver = lock(&self.routes).version;
        let owns = self.streams.get(&k).is_some_and(|s| {
            s.owner == Some(owner) && s.route.generation == binding.generation && s.version == ver
        });
        if !owns {
            return Paged::Unavailable;
        }
        let fkey = (k, owner, request.to_owned());
        if let Some(existing) = self.focuses.remove(&fkey) {
            return self.step_existing_focus(binding, fkey, existing, budget);
        }
        let req_id = RequestId::from_str(request);
        match self.start_open(binding, owner, &req_id, budget) {
            Ok((OpenStep::Ready(first), s)) => {
                self.focuses.insert(fkey, s);
                Paged::Ready(first)
            }
            Ok((OpenStep::Pending, s)) => {
                self.focuses.insert(fkey, s);
                Paged::Pending
            }
            Ok((OpenStep::Failed, _)) => Paged::Unavailable,
            Err(p) => p,
        }
    }

    fn revalidate_focus_witness(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        (req, ver): (&str, u64),
        budget: &mut TurnBudget,
    ) -> WitnessStatus {
        let fkey = (stream_key(binding), owner, req.to_owned());
        let Some(mut s) = self.focuses.remove(&fkey) else {
            return WitnessStatus::Valid;
        };
        let st = if s.version == ver
            && s.route.generation == binding.generation
            && self.route_matches(binding, &s.route)
        {
            s.step_send_witness(budget, &mut self.metrics)
        } else {
            WitnessStatus::Invalid
        };
        self.focuses.insert(fkey, s);
        st
    }

    fn revalidate_stream_witness(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        ver: u64,
        budget: &mut TurnBudget,
    ) -> WitnessStatus {
        let k = stream_key(binding);
        let Some(mut s) = self.streams.remove(&k) else {
            return WitnessStatus::Valid;
        };
        let st = if s.owner != Some(owner) || s.route.generation != binding.generation {
            WitnessStatus::Valid
        } else if s.version == ver && self.route_matches(binding, &s.route) {
            s.step_send_witness(budget, &mut self.metrics)
        } else {
            WitnessStatus::Invalid
        };
        self.streams.insert(k, s);
        st
    }
    fn pop_next_page(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        from: &Value,
        budget: &mut TurnBudget,
    ) -> Paged {
        let k = stream_key(binding);
        let ver = lock(&self.routes).version;
        let mut metrics = self.metrics;
        let f = self.focuses.iter_mut().find_map(|((fk, fowner, _), s)| {
            (*fk == k && *fowner == owner && s.version == ver)
                .then(|| s.pop_page((owner, binding), from, budget, &mut metrics))
                .filter(|res| !matches!(res, Paged::Unavailable))
        });
        let out = f.unwrap_or_else(|| {
            self.streams
                .get_mut(&k)
                .filter(|s| s.version == ver)
                .map_or(Paged::Unavailable, |s| {
                    s.pop_page((owner, binding), from, budget, &mut metrics)
                })
        });
        self.metrics = metrics;
        out
    }

    fn record_pump_work<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let before = self.metrics.total_work_bytes();
        let out = f(self);
        self.metrics
            .record_pump(self.metrics.total_work_bytes().saturating_sub(before));
        out
    }
}

impl SnapshotSource for NativeHistory {
    fn page(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        (request, from): (&str, Option<&Value>),
        budget: &mut TurnBudget,
    ) -> Paged {
        let req = RequestId::from_str(request);
        self.page_req(binding, owner, (&req, from), budget)
    }

    fn page_req(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        (request, from): (&RequestId, Option<&Value>),
        budget: &mut TurnBudget,
    ) -> Paged {
        let k = stream_key(binding);
        let opening = self
            .streams
            .get(&k)
            .is_some_and(|s| s.owner == Some(owner) && matches!(s.phase, StreamPhase::Opening(_)));
        self.record_pump_work(|this| {
            if opening && let Some(s) = this.streams.remove(&k) {
                this.step_existing_open(binding, k, s, budget)
            } else {
                this.page_open_or_resume((binding, owner), (request, from), k, budget)
            }
        })
    }

    fn focus(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        budget: &mut TurnBudget,
    ) -> Paged {
        self.record_pump_work(|this| this.focus_step(binding, owner, request, budget))
    }

    fn next(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        from: &Value,
        budget: &mut TurnBudget,
    ) -> Paged {
        self.record_pump_work(|this| this.pop_next_page(binding, owner, from, budget))
    }

    fn prepare_focus_commit(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        request: &str,
        budget: &mut TurnBudget,
    ) -> WitnessStatus {
        self.record_pump_work(|this| {
            let (k, ver) = (stream_key(binding), lock(&this.routes).version);
            let owns = this.streams.get(&k).is_some_and(|s| {
                s.owner == Some(owner)
                    && s.route.generation == binding.generation
                    && s.version == ver
            });
            let fkey = (k, owner, request.to_owned());
            let Some(mut stream) = owns.then(|| this.focuses.remove(&fkey)).flatten() else {
                return WitnessStatus::Invalid;
            };
            let ok = stream.route.generation == binding.generation
                && stream.version == ver
                && this.route_matches(binding, &stream.route);
            let status = if ok {
                stream.step_send_witness(budget, &mut this.metrics)
            } else {
                WitnessStatus::Invalid
            };
            this.focuses.insert(fkey, stream);
            status
        })
    }

    fn commit_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) -> bool {
        let k = stream_key(binding);
        let owns = self
            .streams
            .get(&k)
            .is_some_and(|s| s.owner == Some(owner) && s.route.generation == binding.generation);
        if !owns {
            return false;
        }
        let Some(stream) = self.focuses.remove(&(k.clone(), owner, request.to_owned())) else {
            return false;
        };
        if stream.route.generation != binding.generation {
            self.displaced = Some(stream);
            return false;
        }
        self.displaced = self.streams.insert(k, stream);
        true
    }

    fn abort_focus(&mut self, binding: &Binding, owner: StreamOwner, request: &str) {
        drop(
            self.focuses
                .remove(&(stream_key(binding), owner, request.to_owned())),
        );
    }

    fn cleanup_displaced(&mut self) {
        self.displaced = None;
        self.evict();
    }

    fn changes(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        budget: &mut TurnBudget,
    ) -> Option<Upserts> {
        let before = self.metrics.total_work_bytes();
        let k = stream_key(binding);
        let matches = self.streams.get(&k).is_some_and(|s| {
            s.owner == Some(owner)
                && s.route.generation == binding.generation
                && s.watch.is_some()
                && matches!(s.phase, StreamPhase::Live | StreamPhase::Rebuilding(_))
        });
        if !matches {
            return None;
        }
        let mut s = self.streams.remove(&k)?;
        if !self.route_matches(binding, &s.route) {
            return None;
        }
        let inst = self.inst(s.version)?;
        let stages = self.stages.clone();
        let mut metrics = self.metrics;
        let out = self.ensure_world(inst).and_then(|w| {
            if stages.has_closing_for_owner(owner.0)
                && !drain_owner_closing(w, owner.0, &stages, (budget, &mut metrics))
            {
                return s.pop_pending(budget, &mut metrics);
            }
            s.step_tail(w, budget, &mut metrics)
        });
        self.metrics = metrics;
        self.metrics
            .record_pump(self.metrics.total_work_bytes().saturating_sub(before));
        let out = out?;
        self.streams.insert(k, s);
        Some(out)
    }

    fn has_pending_work(&self, binding: &Binding, owner: StreamOwner) -> bool {
        let k = stream_key(binding);
        let stream_busy = self.streams.get(&k).is_some_and(|s| {
            let mine = s.owner == Some(owner) || s.is_resuming_owner(owner);
            mine && s.route.generation == binding.generation && s.has_pending_work()
        });
        let focus_busy = self.focuses.iter().any(|((fk, f_owner, _), s)| {
            *fk == k
                && *f_owner == owner
                && s.route.generation == binding.generation
                && s.has_pending_work()
        });
        stream_busy || focus_busy || self.stages.has_closing_for_owner(owner.0)
    }

    fn revalidate_before_send(
        &mut self,
        binding: &Binding,
        owner: StreamOwner,
        focus_req: Option<&str>,
        budget: &mut TurnBudget,
    ) -> WitnessStatus {
        let before = self.metrics.total_work_bytes();
        let ver = lock(&self.routes).version;
        let status = match focus_req {
            Some(req) => self.revalidate_focus_witness(binding, owner, (req, ver), budget),
            None => self.revalidate_stream_witness(binding, owner, ver, budget),
        };
        self.metrics
            .record_pump(self.metrics.total_work_bytes().saturating_sub(before));
        status
    }

    fn release(&mut self, binding: &Binding, owner: StreamOwner) {
        self.release_owner_streams(binding, owner);
    }

    fn release_budgeted(&mut self, binding: &Binding, owner: StreamOwner, budget: &mut TurnBudget) {
        self.release_owner_streams(binding, owner);
        if self.stages.has_closing_for_owner(owner.0)
            && let Some((_, world)) = self.world.as_mut()
        {
            let _ = drain_owner_closing(world, owner.0, &self.stages, (budget, &mut self.metrics));
        }
    }

    fn service_cleanup(&mut self, active_owners: &BTreeSet<u64>) -> usize {
        if !self.stages.has_closing() {
            return 0;
        }
        self.service_cleanup_inner(active_owners)
    }

    fn prune_authority(&mut self, surfaces: &BTreeSet<String>, seats: &BTreeMap<String, String>) {
        self.displaced = None;
        let keep = |(surf, seat): &StreamKey, s: &Stream| {
            surfaces.contains(surf) && seats.get(seat) == Some(&s.route.generation)
        };
        self.focuses.retain(|(k, _, _), s| keep(k, s));
        self.streams.retain(|k, s| keep(k, s));
    }
}

impl Drop for NativeHistory {
    fn drop(&mut self) {
        self.taint_world_if_staged();
    }
}
