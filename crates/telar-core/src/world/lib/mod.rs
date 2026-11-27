use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerKind {
    Process,
    Files,
    Network,
    Clock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum GrantError {
    #[error("power {kind:?} is not granted")]
    NotGranted { kind: PowerKind },
    #[error("grant for {actual:?} does not allow {expected:?}")]
    WrongPower {
        expected: PowerKind,
        actual: PowerKind,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grant {
    kind: PowerKind,
}

impl Grant {
    #[must_use]
    pub const fn kind(self) -> PowerKind {
        self.kind
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantIssuer {
    allowed: Vec<PowerKind>,
}

impl GrantIssuer {
    #[must_use]
    pub const fn new(allowed: Vec<PowerKind>) -> Self {
        Self { allowed }
    }

    pub fn issue(&self, kind: PowerKind) -> Result<Grant, GrantError> {
        if self.allowed.contains(&kind) {
            Ok(Grant { kind })
        } else {
            Err(GrantError::NotGranted { kind })
        }
    }
}
