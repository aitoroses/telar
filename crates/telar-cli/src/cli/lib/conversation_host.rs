use super::attach::{admit_surface, pick_session};
use super::config::HostConfig;
use super::conversation_auth::{Credentials, Purpose, generation, nonce_hex};
use super::conversation_endpoint::ConversationEndpoint;
use super::conversation_history::{NativeHistory, Routes, answer, reinstall};
use super::draft::OpenedTrail;
use super::home::{InstallationHome, read_env};
use super::host::mint_clock_power;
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
    fn wait(&self, timeout: Duration);
    fn set_authority(&mut self, authority: Authority);
    fn authority_gap(&mut self) {}
}

#[derive(Default)]
struct Handoff {
    queue: VecDeque<Authority>,
    overflow: bool,
}

impl Handoff {
    fn push(&mut self, next: Authority) {
        if !self.overflow
            && let Some(back) = self.queue.back_mut()
            && back.activity == next.activity
        {
            *back = next;
            return;
        }
        if !self.overflow && self.queue.len() < MAX_OFFERS {
            self.queue.push_back(next);
        } else {
            self.queue.clear();
            self.queue.push_back(next);
            self.overflow = true;
        }
    }

    fn pop(&mut self) -> (bool, Option<Authority>, bool) {
        let gap = mem::take(&mut self.overflow);
        let next = self.queue.pop_front();
        (gap, next, !self.queue.is_empty())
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
        driver: Box<dyn ConversationDriver>,
        clock: Box<dyn Clock + Send>,
    ) -> Result<Self, String> {
        let latest = Slot::default();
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
}

fn serve(
    mut driver: Box<dyn ConversationDriver>,
    clock: &dyn Clock,
    slot: &Mutex<Handoff>,
    stopped: &AtomicBool,
) {
    while !stopped.load(Ordering::Acquire) {
        let (gap, next, more) = slot.lock().unwrap_or_else(PoisonError::into_inner).pop();
        if gap {
            driver.authority_gap();
        }
        if let Some(authority) = next {
            driver.set_authority(authority);
        }
        if driver.turn(clock.now_utc_ms().as_i64()) == 0 && !more {
            driver.wait(TICK);
        }
    }
}

impl Drop for ConversationService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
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

#[derive(Debug, Default)]
pub(super) struct ConversationLink {
    keys: Keys,
    surfaces: Option<Surfaces>,
    pub(super) service: Option<ConversationService>,
    reported: Option<String>,
    keyless: Surfaces,
    routes: Routes,
    nonce: String,
}

impl ConversationLink {
    pub(super) fn serve(&mut self, keys: Keys) {
        *self = Self {
            keys,
            nonce: nonce_hex().unwrap_or_default(),
            ..Self::default()
        };
    }

    pub(super) fn reset(&mut self) {
        self.surfaces = None;
    }

    pub(super) fn close(&mut self) {
        self.service = None;
    }

    pub(super) fn refresh(
        &mut self,
        (cfg, home, t): (&HostConfig, &InstallationHome, &OpenedTrail),
        attempts: &[(String, u64)],
        err: &mut impl Write,
    ) {
        if self.keys == Keys::Off {
            return;
        }
        if self.surfaces.is_none() {
            self.surfaces = admitted(cfg, home, t);
            reinstall(&self.routes, cfg, home);
            if let (Keys::At(dir), Some(surfaces)) = (&self.keys, &self.surfaces) {
                self.keyless = report_keyless(dir, &cfg.name, (surfaces, &self.keyless), err);
            }
        }
        let surfaces = self.surfaces.clone().unwrap_or_default();
        if surfaces.is_empty() {
            return self.close();
        }
        let mut authority = authority(cfg, home, t, surfaces);
        let running = attempts.iter().map(|(seat, n)| {
            let id = sha256_bytes_hex(format!("{}:{seat}:{n}", self.nonce).as_bytes());
            (seat.as_str(), id)
        });
        authority.activity = activity((home, t), &authority.seats, &running.collect());
        answer(&self.routes, (cfg, home, t), &authority.seats);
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
    let keyless = surfaces
        .iter()
        .filter_map(|s| Some((s, creds.key(instance, Purpose::Surface, s).err()?)));
    let mut now = Surfaces::new();
    for (surface, e) in keyless {
        if !reported.contains(surface) {
            drop(writeln!(
                err,
                "CONVERSATION_UNAVAILABLE: {surface} has no usable key ({e}); its connections are refused"
            ));
        }
        now.insert(surface.clone());
    }
    now
}

fn admitted(cfg: &HostConfig, home: &InstallationHome, t: &OpenedTrail) -> Option<Surfaces> {
    let seats = t.engine.seats();
    let (sid, _) = seats.iter().find(|(_, r)| r.phase() == SeatPhase::Active)?;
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
    let admit = |id: &str| admit_surface(&reg, t, (cfg, sid.as_str()), Some(id)).ok();
    let conversation = candidates
        .into_iter()
        .filter_map(admit)
        .filter(|(_, mode)| mode.as_deref() == Some("conversation"));
    Some(conversation.map(|(id, _)| id).collect())
}

fn authority(
    cfg: &HostConfig,
    home: &InstallationHome,
    t: &OpenedTrail,
    surfaces: Surfaces,
) -> Authority {
    let seats = t
        .engine
        .seats()
        .iter()
        .filter(|(_, r)| r.phase() == SeatPhase::Active)
        .filter_map(|(sid, r)| {
            let (p, sess) = pick_session((cfg, home), t, (sid, r.role().as_str())).ok()?;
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
