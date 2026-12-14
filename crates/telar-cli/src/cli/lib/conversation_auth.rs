use super::home::files_for_dir;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::Path;
use telar_core::protocol::sha256_hex;
use telar_powers::files::{FilesError, FilesPower, fresh_nonce, read_private};

pub(super) const AUTH_FORMAT: &str = "telar.conversation-auth/1";
pub(super) const PREFACE_BYTES: usize = 4096;
pub(super) const SOCKET: (&str, &str) = ("conversation", "host.sock");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum Purpose {
    Operator,
    Surface,
}

impl Purpose {
    const fn label(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::Surface => "surface",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub instance: String,
    pub surface: String,
    pub seat: String,
    pub generation: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Hello {
    pub auth: String,
    pub purpose: Purpose,
    pub surface: String,
    pub seat: String,
    pub nonce: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Offer {
    pub binding: Binding,
    pub epoch: String,
    pub challenge: String,
    pub proof: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Proof {
    pub proof: String,
}

pub(super) struct Transcript<'a> {
    pub purpose: Purpose,
    pub binding: &'a Binding,
    pub epoch: &'a str,
    pub nonce: &'a str,
    pub challenge: &'a str,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Key([u8; 32]);

impl Key {
    fn mac(&self, side: &str, t: &Transcript<'_>) -> Option<Hmac<Sha256>> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.0).ok()?;
        let b = t.binding;
        let fields = [
            AUTH_FORMAT,
            side,
            t.purpose.label(),
            &b.instance,
            &b.surface,
            &b.seat,
            &b.generation,
            t.epoch,
            t.nonce,
            t.challenge,
        ];
        for field in fields {
            mac.update(&u64::try_from(field.len()).ok()?.to_be_bytes());
            mac.update(field.as_bytes());
        }
        Some(mac)
    }

    pub(super) fn prove(&self, side: &str, t: &Transcript<'_>) -> Option<String> {
        Some(hex(&self.mac(side, t)?.finalize().into_bytes()))
    }

    pub(super) fn authority(&self, binding: &Binding) -> Option<String> {
        let (purpose, epoch, nonce, challenge) = (Purpose::Surface, "", "", "");
        let t = Transcript {
            purpose,
            binding,
            epoch,
            nonce,
            challenge,
        };
        self.prove("authority", &t)
    }

    pub(super) fn verify(&self, side: &str, t: &Transcript<'_>, proof: &str) -> bool {
        let wanted = unhex(proof);
        let mac = self.mac(side, t);
        mac.zip(wanted)
            .is_some_and(|(m, w)| m.verify_slice(&w).is_ok())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum KeyError {
    Invalid(String),
    Unavailable(String),
}

impl KeyError {
    pub(super) fn message(&self) -> &str {
        match self {
            Self::Invalid(m) | Self::Unavailable(m) => m,
        }
    }
}

pub(super) struct Credentials {
    files: FilesPower,
}

impl Credentials {
    pub(super) fn open(dir: &Path) -> Result<Self, String> {
        files_for_dir(dir).map(|files| Self { files })
    }

    pub(super) fn key(
        &self,
        instance: &str,
        purpose: Purpose,
        surface: &str,
    ) -> Result<Key, KeyError> {
        let scope = if purpose == Purpose::Operator {
            ""
        } else {
            surface
        };
        let name = sha256_hex(&format!("{instance}\0{}\0{scope}", purpose.label()));
        let raw = read_private(&self.files, &name, 65).map_err(|e| match e {
            FilesError::NotFound { .. } => {
                KeyError::Invalid(format!("no {} credential", purpose.label()))
            }
            FilesError::Io { .. } | FilesError::Sqlite { .. } => {
                KeyError::Unavailable(e.to_string())
            }
            FilesError::InvalidRoot { .. }
            | FilesError::PathEscape { .. }
            | FilesError::SymlinkRejected { .. } => KeyError::Invalid(e.to_string()),
        })?;
        let text = raw.strip_suffix(b"\n").unwrap_or(&raw);
        let bytes = str::from_utf8(text)
            .ok()
            .filter(|t| t.len() == 64)
            .and_then(unhex);
        let key = bytes.and_then(|b| <[u8; 32]>::try_from(b).ok());
        key.map(Key).ok_or_else(|| {
            KeyError::Invalid(format!(
                "the {} credential is not 64 hex digits",
                purpose.label()
            ))
        })
    }

    pub(super) fn distinct_key(
        &self,
        instance: &str,
        (purpose, surface): (Purpose, &str),
        surfaces: impl Iterator<Item = String>,
    ) -> Result<Key, KeyError> {
        let key = self.key(instance, purpose, surface)?;
        let others = surfaces.filter(|s| purpose == Purpose::Operator || s != surface);
        let scopes = others.map(|s| (Purpose::Surface, s));
        let operator = (purpose == Purpose::Surface).then(|| (Purpose::Operator, String::new()));
        for (p, s) in scopes.chain(operator) {
            match self.key(instance, p, &s) {
                Ok(other) if other == key => {
                    return Err(KeyError::Invalid(String::from(
                        "a credential is reused across scopes",
                    )));
                }
                Err(KeyError::Unavailable(e)) => return Err(KeyError::Unavailable(e)),
                Ok(_) | Err(KeyError::Invalid(_)) => {}
            }
        }
        Ok(key)
    }
}

pub(super) fn nonce_hex() -> Result<String, String> {
    fresh_nonce()
        .map(|n| hex(&n))
        .map_err(|e| format!("CONVERSATION_UNAVAILABLE: {e}"))
}

pub(super) fn is_nonce(text: &str) -> bool {
    text.len() == 64 && unhex(text).is_some()
}

pub(super) fn generation(profile: &str, session: &str) -> String {
    sha256_hex(&format!("{profile}\0{session}"))
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| [b / 16, b % 16])
        .filter_map(|d| char::from_digit(u32::from(d), 16))
        .collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digit = |c: &u8| {
        char::from(*c)
            .to_digit(16)
            .and_then(|d| u8::try_from(d).ok())
    };
    let pair = |c: &[u8]| match c {
        [hi, lo] => digit(hi)?.checked_mul(16)?.checked_add(digit(lo)?),
        _ => None,
    };
    text.as_bytes().chunks(2).map(pair).collect()
}
