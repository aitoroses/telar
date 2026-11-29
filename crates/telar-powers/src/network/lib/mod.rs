use core::time::Duration;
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

    pub fn get_text(&self, url: &str) -> Result<String, String> {
        if self.grant.kind() != &PowerKind::Network {
            return Err(String::from("network access is not granted"));
        }
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        agent
            .get(url)
            .call()
            .map_err(|err| err.to_string())?
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }
}
