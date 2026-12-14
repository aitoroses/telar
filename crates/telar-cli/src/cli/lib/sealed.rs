use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use telar_core::protocol::{canonicalize_json, parse_exact_json, sha256_hex};

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    checksum: String,
    body: Value,
}

pub(super) fn seal<T: Serialize>(format: &str, body: &T) -> Result<String, String> {
    let body = serde_json::to_value(body).map_err(|e| e.to_string())?;
    let canonical = canonicalize_json(&body).map_err(|e| e.to_string())?;
    let checksum = sha256_hex(&canonical);
    let format = format.to_owned();
    serde_json::to_string(&Envelope {
        format,
        checksum,
        body,
    })
    .map_err(|e| e.to_string())
}

pub(super) enum UnsealError {
    Malformed(String),
    Format(String),
    Checksum,
}

pub(super) fn unseal<T: DeserializeOwned>(format: &str, raw: &str) -> Result<T, UnsealError> {
    let malformed = |e: &dyn ToString| UnsealError::Malformed(e.to_string());
    parse_exact_json(raw).map_err(|e| malformed(&e))?;
    let envelope: Envelope = serde_json::from_str(raw).map_err(|e| malformed(&e))?;
    if envelope.format != format {
        return Err(UnsealError::Format(envelope.format));
    }
    let canonical = canonicalize_json(&envelope.body).map_err(|e| malformed(&e))?;
    if sha256_hex(&canonical) != envelope.checksum {
        return Err(UnsealError::Checksum);
    }
    serde_json::from_value(envelope.body).map_err(|e| malformed(&e))
}
