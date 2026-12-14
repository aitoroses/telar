use core::fmt;
use core::sync::atomic::{AtomicBool, Ordering};
use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use telar_core::world::Clock;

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
