use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use telar_core::world::{Clock, Grant, GrantError, PowerKind, TimestampMs};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockPower {
    grant: Grant,
    origin: Instant,
    origin_utc_ms: i64,
}

impl ClockPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Clock => {
                let mut clock = Self {
                    grant,
                    origin: Instant::now(),
                    origin_utc_ms: 0,
                };
                clock.origin_utc_ms = clock.now_utc_ms().as_i64();
                Ok(clock)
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
    pub fn elapsed_ms(&self) -> i64 {
        i64::try_from(self.origin.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    #[must_use]
    pub fn monotonic_ms(&self) -> i64 {
        self.origin_utc_ms.saturating_add(self.elapsed_ms())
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
