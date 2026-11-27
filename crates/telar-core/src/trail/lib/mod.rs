use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TrailError {
    #[error("trail entry id must not be empty")]
    EmptyId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEntry {
    id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    id: String,
}

impl StoredEntry {
    pub fn check(self) -> Result<Entry, TrailError> {
        if self.id.trim().is_empty() {
            return Err(TrailError::EmptyId);
        }
        Ok(Entry { id: self.id })
    }
}

impl Entry {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }
}

#[cfg(test)]
mod tests {
    use super::{StoredEntry, TrailError};

    #[test]
    fn stored_entry_yields_trusted_entry_only_through_checked_constructor() {
        let valid: StoredEntry = serde_json::from_str(r#"{"id":"e1"}"#).unwrap();
        let entry = valid.check().unwrap();
        assert_eq!(entry.id(), "e1");

        let empty: StoredEntry = serde_json::from_str(r#"{"id":"   "}"#).unwrap();
        assert_eq!(empty.check().unwrap_err(), TrailError::EmptyId);
    }
}
