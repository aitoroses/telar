use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use telar_core::world::{Clock, Grant, GrantError, PowerKind, TimestampMs};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockPower {
    grant: Grant,
}

impl ClockPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Clock => Ok(Self { grant }),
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
