use telar_core::world::{Grant, GrantError, PowerKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesPower {
    grant: Grant,
}

impl FilesPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Files { .. } => Ok(Self { grant }),
            PowerKind::Process | PowerKind::Network | PowerKind::Clock => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Files {
                        root: String::new(),
                    },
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
