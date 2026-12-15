use super::attach::{admit_surface, pick_session};
use super::config::HostConfig;
use super::conversation_auth::{Credentials, Purpose, generation};
use super::conversation_endpoint::{ConversationEndpoint, NoHistory};
use super::draft::OpenedTrail;
use super::home::{InstallationHome, read_env};
use super::host::{HostMode, mint_clock_power};
use super::runner_impl::RunnerRegistry;
use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use telar_core::seat::SeatPhase;
use telar_core::world::Clock;
use telar_powers::process::PRIVATE_ENV;

const TICK: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Authority {
    pub instance: String,
    pub surfaces: BTreeSet<String>,
    pub seats: BTreeMap<String, String>,
}

pub trait ConversationDriver: Send {
    fn turn(&mut self, now_ms: i64) -> usize;
    fn wait(&self, timeout: Duration);
    fn set_authority(&mut self, authority: Authority);
}

type Slot = Arc<Mutex<Option<Authority>>>;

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
        *slot = Some(authority);
    }
}

fn serve(
    mut driver: Box<dyn ConversationDriver>,
    clock: &dyn Clock,
    slot: &Mutex<Option<Authority>>,
    stopped: &AtomicBool,
) {
    while !stopped.load(Ordering::Acquire) {
        let next = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(authority) = next {
            driver.set_authority(authority);
        }
        if driver.turn(clock.now_utc_ms().as_i64()) == 0 {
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
    serve: bool,
    surfaces: Option<Surfaces>,
    pub(super) service: Option<ConversationService>,
    reported: Option<String>,
    keyless: Surfaces,
}

impl ConversationLink {
    pub(super) fn serve(&mut self, keys: Keys, mode: HostMode) {
        *self = Self {
            keys,
            serve: mode == HostMode::Loop,
            ..Self::default()
        };
    }

    pub(super) fn reset(&mut self) {
        self.surfaces = None;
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
        err: &mut impl Write,
    ) {
        if !self.serve || self.keys == Keys::Off {
            return;
        }
        if self.surfaces.is_none() {
            self.surfaces = admitted(cfg, home, t).ok().flatten();
            if let (Keys::At(dir), Some(surfaces)) = (&self.keys, &self.surfaces) {
                self.keyless = report_keyless(dir, &cfg.name, (surfaces, &self.keyless), err);
            }
        }
        let surfaces = self.surfaces.clone().unwrap_or_default();
        if surfaces.is_empty() {
            return self.close();
        }
        let authority = authority(cfg, home, t, surfaces);
        if let Some(service) = &self.service {
            return service.offer(authority);
        }
        let started = match &self.keys {
            Keys::At(dir) => {
                ConversationEndpoint::open(&home.state_dir, dir, authority, Box::new(NoHistory))
                    .and_then(|ep| {
                        ConversationService::start(Box::new(ep), Box::new(mint_clock_power()?))
                    })
            }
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
    }
}
