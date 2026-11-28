use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SeatError {
    #[error("seat id must be non-empty, trimmed, and free of control characters: {value:?}")]
    InvalidId { value: String },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SeatId(String);

impl SeatId {
    pub fn new(value: impl Into<String>) -> Result<Self, SeatError> {
        let raw = value.into();
        if raw.is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
            return Err(SeatError::InvalidId { value: raw });
        }
        Ok(Self(raw))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ViewKind {
    Lineage,
    Blind,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewPolicy {
    kind: ViewKind,
    include_predecessor: bool,
}

impl ViewPolicy {
    #[must_use]
    pub const fn new(kind: ViewKind) -> Self {
        Self {
            kind,
            include_predecessor: false,
        }
    }

    #[must_use]
    pub const fn with_predecessor(mut self) -> Self {
        self.include_predecessor = true;
        self
    }

    #[must_use]
    pub const fn kind(self) -> ViewKind {
        self.kind
    }

    #[must_use]
    pub const fn include_predecessor(self) -> bool {
        self.include_predecessor
    }
}
