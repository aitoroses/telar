use super::attach::{SessionScope, admit_surface, pick_session_in_scope};
use super::config::HostConfig;
use super::conversation_auth::{Credentials, Purpose, generation, nonce_hex};
use super::conversation_endpoint::ConversationEndpoint;
use super::conversation_history::{NativeHistory, Routes, answer, reinstall};
use super::conversation_lifecycle::{
    ActivityEvent, AuthorityUpdate, LivePermissions, Permissions, lock_perms,
};
use super::draft::OpenedTrail;
use super::home::{InstallationHome, read_env};
use super::host::{HostMode, mint_clock_power};
use super::runner_impl::RunnerRegistry;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use core::{fmt, mem};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use telar_core::protocol::sha256_bytes_hex;
use telar_core::seat::SeatPhase;
use telar_core::world::Clock;
use telar_powers::process::PRIVATE_ENV;
use telar_std::host::seat_held_surface;

const TICK: Duration = Duration::from_millis(100);
const MAX_OFFERS: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Authority {
    pub instance: String,
    pub surfaces: BTreeSet<String>,
    pub seats: BTreeMap<String, String>,
    pub activity: BTreeMap<String, Value>,
}

pub trait ConversationDriver: Send {
    fn turn(&mut self, now_ms: i64) -> usize;
    fn turn_clock(&mut self, clock: &dyn Clock) -> usize {
        self.turn(clock.now_utc_ms().as_i64())
    }
    fn wait(&self, timeout: Duration);
    fn set_authority(&mut self, authority: Authority);
    fn authority_gap(&mut self) {}
    fn attach_live(&mut self, _: LivePermissions) {}
    fn apply_update(&mut self, update: AuthorityUpdate) {
        if !update.overflow_seats.is_empty() {
            self.authority_gap();
        }
        if update.events.is_empty() {
            self.set_authority(update.permissions.to_authority());
            return;
        }
        let base = update.permissions.to_authority();
        for ev in update.events {
            let mut snap = base.clone();
            snap.activity.insert(ev.seat, ev.activity);
            self.set_authority(snap);
        }
    }
}

struct Handoff {
    live: LivePermissions,
    dirty: bool,
    events: VecDeque<ActivityEvent>,
    overflow_seats: BTreeSet<(String, u64)>,
}

impl Handoff {
    const fn new(live: LivePermissions) -> Self {
        Self {
            live,
            dirty: false,
            events: VecDeque::new(),
            overflow_seats: BTreeSet::new(),
        }
    }

    fn push(&mut self, next: Authority) {
        let mut perms = lock_perms(&self.live);
        let prev_seats = perms.seats.clone();
        let next_has_activity = next.activity.clone();
        let transitions = perms.apply(next);
        let current = perms.clone();
        drop(perms);

        self.dirty = true;
        self.events
            .retain(|ev| current.seat_matches(&ev.seat, ev.seat_token));
        self.overflow_seats
            .retain(|(seat, tok)| current.seat_matches(seat, *tok));

        let mut incoming = Vec::new();
        for (seat, (_, tok)) in &current.seats {
            if !prev_seats.contains_key(seat)
                && let Some(act) = next_has_activity.get(seat)
            {
                incoming.push(ActivityEvent {
                    seat: seat.clone(),
                    seat_token: *tok,
                    activity: act.clone(),
                });
            }
        }
        incoming.extend(transitions);
        for ev in incoming {
            self.queue_event(ev);
        }
    }

    fn queue_event(&mut self, ev: ActivityEvent) {
        let key = (ev.seat.clone(), ev.seat_token);
        if self.overflow_seats.contains(&key) {
            return;
        }
        if self.events.len() < MAX_OFFERS {
            self.events.push_back(ev);
            return;
        }
        self.events
            .retain(|q| q.seat != key.0 || q.seat_token != key.1);
        self.overflow_seats.insert(key);
    }

    fn pop(&mut self) -> Option<AuthorityUpdate> {
        if !self.dirty && self.events.is_empty() && self.overflow_seats.is_empty() {
            return None;
        }
        self.dirty = false;
        let permissions = lock_perms(&self.live).clone();
        let events = mem::take(&mut self.events).into_iter().collect();
        let overflow_seats = mem::take(&mut self.overflow_seats);
        Some(AuthorityUpdate {
            permissions,
            events,
            overflow_seats,
        })
    }

    fn reset(&mut self) {
        lock_perms(&self.live).bump_incarnation();
        self.dirty = true;
        self.events.clear();
        self.overflow_seats.clear();
    }

    fn mark_stopped(&self) {
        lock_perms(&self.live).mark_stopped();
    }
}

type Slot = Arc<Mutex<Handoff>>;

pub struct ConversationService {
    latest: Slot,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl fmt::Debug for ConversationService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConversationService")
            .field("running", &self.worker.is_some())
            .finish_non_exhaustive()
    }
}

impl ConversationService {
    pub fn start(
        mut driver: Box<dyn ConversationDriver>,
        clock: Box<dyn Clock + Send>,
    ) -> Result<Self, String> {
        let live = Arc::new(Mutex::new(Permissions::default()));
        driver.attach_live(Arc::clone(&live));
        let latest = Arc::new(Mutex::new(Handoff::new(live)));
        let stop = Arc::new(AtomicBool::new(false));
        let (slot, stopped) = (Arc::clone(&latest), Arc::clone(&stop));
        let worker = thread::Builder::new()
            .name(String::from("telar-conversation"))
            .spawn(move || serve(driver, &*clock, &slot, &stopped))
            .map_err(|e| format!("CONVERSATION_UNAVAILABLE: {e}"))?;
        Ok(Self {
            latest,
            stop,
            worker: Some(worker),
        })
    }

    pub fn offer(&self, authority: Authority) {
        let mut slot = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        slot.push(authority);
    }

    pub fn reset(&self) {
        let mut slot = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
        slot.reset();
    }
}

fn serve(
    mut driver: Box<dyn ConversationDriver>,
    clock: &dyn Clock,
    slot: &Mutex<Handoff>,
    stopped: &AtomicBool,
) {
    while !stopped.load(Ordering::Acquire) {
        let update = slot.lock().unwrap_or_else(PoisonError::into_inner).pop();
        if let Some(update) = update {
            driver.apply_update(update);
        }
        let work = driver.turn_clock(clock);
        let pending = {
            let s = slot.lock().unwrap_or_else(PoisonError::into_inner);
            s.dirty || !s.events.is_empty() || !s.overflow_seats.is_empty()
        };
        if work == 0 && !pending {
            driver.wait(TICK);
        }
    }
}

impl Drop for ConversationService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        {
            let slot = self.latest.lock().unwrap_or_else(PoisonError::into_inner);
            slot.mark_stopped();
        }
        if let Some(worker) = self.worker.take() {
            drop(worker.join());
        }
    }
}

type Surfaces = BTreeSet<String>;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Keys {
    #[default]
    Off,
    Unset,
    At(PathBuf),
}

impl Keys {
    pub(super) fn from_env() -> Self {
        read_env(PRIVATE_ENV).map_or(Self::Unset, |d| Self::At(PathBuf::from(d)))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Dispatch {
    #[default]
    ReconcileOnly,
    Allow,
}

#[derive(Debug, Default)]
pub(super) struct ConversationLink {
    keys: Keys,
    dispatch: Dispatch,
    serve: bool,
    surfaces: Option<Surfaces>,
    pub(super) service: Option<ConversationService>,
    reported: Option<String>,
    keyless: Surfaces,
    routes: Routes,
    nonce: String,
}

impl ConversationLink {
    pub(super) fn serve(&mut self, keys: Keys, mode: HostMode) {
        let serve = mode == HostMode::Loop;
        *self = Self {
            keys,
            dispatch: if serve {
                Dispatch::Allow
            } else {
                Dispatch::ReconcileOnly
            },
            serve,
            nonce: nonce_hex().unwrap_or_default(),
            ..Self::default()
        };
    }

    pub(super) fn set_submit_authority(&mut self, keys: Keys, dispatch: Dispatch) {
        self.keys = keys;
        self.dispatch = dispatch;
    }

    pub(super) const fn authority_policy(&self) -> (&Keys, Dispatch) {
        (&self.keys, self.dispatch)
    }

    pub(super) fn reset(&mut self) {
        self.surfaces = None;
        if let Some(service) = &self.service {
            service.reset();
        }
    }

    pub(super) fn close(&mut self) {
        self.service = None;
    }

    pub(super) const fn keys(&self) -> &Keys {
        &self.keys
    }

    pub(super) fn refresh(
        &mut self,
        (cfg, home, t): (&HostConfig, &InstallationHome, &OpenedTrail),
        attempts: &[(String, u64)],
        err: &mut impl Write,
    ) {
        if !self.serve || self.keys == Keys::Off {
            return;
        }
        if self.surfaces.is_none() {
            self.surfaces = admitted(cfg, home, t).ok().flatten();
            reinstall(&self.routes, cfg, home);
            if let (Keys::At(dir), Some(surfaces)) = (&self.keys, &self.surfaces) {
                self.keyless = report_keyless(dir, &cfg.name, (surfaces, &self.keyless), err);
            }
        }
        let surfaces = self.surfaces.clone().unwrap_or_default();
        if surfaces.is_empty() {
            return self.close();
        }
        let in_flight: BTreeSet<&str> = attempts.iter().map(|(seat, _)| seat.as_str()).collect();
        let mut authority = authority(cfg, home, t, surfaces, &in_flight);
        let running = attempts.iter().map(|(seat, n)| {
            let id = sha256_bytes_hex(format!("{}:{seat}:{n}", self.nonce).as_bytes());
            (seat.as_str(), id)
        });
        authority.activity = activity((home, t), &authority.seats, &running.collect());
        answer(&self.routes, (cfg, home, t), &authority.seats, &in_flight);
        if let Some(service) = &self.service {
            return service.offer(authority);
        }
        let source = Box::new(NativeHistory::new(Arc::clone(&self.routes)));
        let started = match &self.keys {
            Keys::At(dir) => ConversationEndpoint::open(&home.state_dir, dir, authority, source)
                .and_then(|ep| {
                    ConversationService::start(Box::new(ep), Box::new(mint_clock_power()?))
                }),
            Keys::Off | Keys::Unset => Err(String::from(
                "CONVERSATION_UNAVAILABLE: TELAR_CONVERSATION_CREDENTIALS is not set; conversation surfaces have no route to this host",
            )),
        };
        match started {
            Ok(service) => (self.service, self.reported) = (Some(service), None),
            Err(msg) if self.reported.as_ref() != Some(&msg) => {
                drop(writeln!(err, "{msg}"));
                self.reported = Some(msg);
            }
            Err(_) => {}
        }
    }
}

fn report_keyless(
    dir: &Path,
    instance: &str,
    (surfaces, reported): (&Surfaces, &Surfaces),
    err: &mut impl Write,
) -> Surfaces {
    let Ok(creds) = Credentials::open(dir) else {
        return reported.clone();
    };
    let keyless = surfaces.iter().filter_map(|s| {
        let err = creds
            .distinct_key(instance, (Purpose::Surface, s), surfaces.iter().cloned())
            .err()?;
        Some((s, err))
    });
    let mut now = Surfaces::new();
    for (surface, e) in keyless {
        if !reported.contains(surface) {
            let detail = e.message();
            drop(writeln!(
                err,
                "CONVERSATION_UNAVAILABLE: {surface} has no usable key ({detail}); its connections are refused"
            ));
        }
        now.insert(surface.clone());
    }
    now
}

pub(super) fn admitted(
    cfg: &HostConfig,
    home: &InstallationHome,
    t: &OpenedTrail,
) -> Result<Option<Surfaces>, String> {
    let seats = t.engine.seats();
    let Some((sid, _)) = seats.iter().find(|(_, r)| r.phase() == SeatPhase::Active) else {
        return Ok(None);
    };
    let roles = cfg
        .seating
        .roles
        .values()
        .filter_map(|r| r.surface.as_deref());
    let candidates: BTreeSet<&str> = cfg
        .surfaces
        .keys()
        .map(String::as_str)
        .chain(roles)
        .collect();
    let reg = RunnerRegistry::new(cfg, home);
    let mut out = Surfaces::new();
    for id in candidates {
        match admit_surface(&reg, t, (cfg, sid.as_str()), Some(id)) {
            Ok((surface, mode)) if mode.as_deref() == Some("conversation") => {
                out.insert(surface);
            }
            Ok(_) => {}
            Err(e) if e.starts_with("INVALID_SURFACE") || e.starts_with("UNKNOWN_SURFACE") => {}
            Err(e) => return Err(e),
        }
    }
    Ok(Some(out))
}

fn authority(
    cfg: &HostConfig,
    home: &InstallationHome,
    t: &OpenedTrail,
    surfaces: Surfaces,
    in_flight: &BTreeSet<&str>,
) -> Authority {
    let seats = t
        .engine
        .seats()
        .iter()
        .filter(|(_, r)| r.phase() == SeatPhase::Active)
        .filter_map(|(sid, r)| {
            let scope = if in_flight.contains(sid.as_str()) {
                SessionScope::InFlight
            } else {
                SessionScope::Settled
            };
            let (p, sess) =
                pick_session_in_scope((cfg, home), t, (sid, r.role().as_str()), scope).ok()?;
            Some((sid.as_str().to_owned(), generation(&p.key(), &sess)))
        })
        .collect();
    Authority {
        instance: cfg.name.clone(),
        surfaces,
        seats,
        activity: BTreeMap::new(),
    }
}

fn activity(
    (home, t): (&InstallationHome, &OpenedTrail),
    seats: &BTreeMap<String, String>,
    running: &BTreeMap<&str, String>,
) -> BTreeMap<String, Value> {
    let held = |s: &str| {
        t.engine
            .seats()
            .iter()
            .any(|(id, r)| id.as_str() == s && seat_held_surface(r).is_some())
            || home
                .read_seat_hold(s)
                .map_or(true, |f| f.is_some_and(|h| h.holder_alive()))
    };
    let state = |seat: &str| match running.get(seat) {
        Some(attempt) => json!({ "state": "running", "attemptId": attempt }),
        None if held(seat) => json!({ "state": "held" }),
        None => json!({ "state": "idle" }),
    };
    seats.keys().map(|s| (s.clone(), state(s))).collect()
}
