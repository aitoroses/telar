use telar_core::world::{Grant, GrantError, PowerKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessPower {
    grant: Grant,
}

impl ProcessPower {
    pub const fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Process => Ok(Self { grant }),
            actual @ (PowerKind::Files | PowerKind::Network | PowerKind::Clock) => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Process,
                    actual,
                })
            }
        }
    }

    #[must_use]
    pub const fn grant(self) -> Grant {
        self.grant
    }
}
