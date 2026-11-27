use telar_core::world::{Grant, GrantError, PowerKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockPower {
    grant: Grant,
}

impl ClockPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Clock => Ok(Self { grant }),
            PowerKind::Process | PowerKind::Files { .. } | PowerKind::Network => {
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
}
