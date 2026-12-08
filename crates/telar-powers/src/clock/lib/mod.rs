use std::process;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telar_core::world::{Clock, Grant, GrantError, PowerKind, TimestampMs};

static NEXT_ORIGIN_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockPower {
    grant: Grant,
    origin: Instant,
    origin_id: String,
}

impl ClockPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Clock => {
                let seq = NEXT_ORIGIN_SEQ.fetch_add(1, Ordering::Relaxed);
                let ns = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos());
                let origin_id = format!("{}-{seq}-{ns}", process::id());
                Ok(Self {
                    grant,
                    origin: Instant::now(),
                    origin_id,
                })
            }
            PowerKind::Process { .. } | PowerKind::Files { .. } | PowerKind::Network { .. } => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Clock,
                    actual: grant.kind().clone(),
                })
            }
        }
    }

    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }

    #[must_use]
    pub fn origin_id(&self) -> &str {
        &self.origin_id
    }

    #[must_use]
    pub fn elapsed_ms(&self) -> i64 {
        i64::try_from(self.origin.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    #[expect(
        clippy::unused_self,
        reason = "holding ClockPower proves the clock grant"
    )]
    pub fn wait_interval(&self, duration: Duration) {
        let (_tx, rx) = mpsc::channel::<()>();
        match rx.recv_timeout(duration) {
            Ok(()) | Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {}
        }
    }
}

impl Clock for ClockPower {
    fn now_utc_ms(&self) -> TimestampMs {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0_i64, |dur| {
                i64::try_from(dur.as_millis()).unwrap_or(i64::MAX)
            });
        TimestampMs::new(ms)
    }
}
