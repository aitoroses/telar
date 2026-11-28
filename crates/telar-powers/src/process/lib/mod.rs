pub use std::process::ExitCode;
use telar_core::world::{Grant, GrantError, PowerKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessPower {
    grant: Grant,
}

impl ProcessPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Process { .. } => Ok(Self { grant }),
            PowerKind::Files { .. } | PowerKind::Network | PowerKind::Clock => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Process {
                        allowed_execs: Vec::new(),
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
