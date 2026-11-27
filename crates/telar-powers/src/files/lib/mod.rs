use telar_core::world::{Grant, GrantError, PowerKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FilesPower {
    grant: Grant,
}

impl FilesPower {
    pub const fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Files => Ok(Self { grant }),
            actual @ (PowerKind::Process | PowerKind::Network | PowerKind::Clock) => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Files,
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
