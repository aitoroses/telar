use telar_core::world::{Grant, GrantError, PowerKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPower {
    grant: Grant,
}

impl NetworkPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Network => Ok(Self { grant }),
            PowerKind::Process { .. } | PowerKind::Files { .. } | PowerKind::Clock => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Network,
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
