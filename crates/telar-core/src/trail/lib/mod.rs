mod acks;
mod actions;
mod codec;
mod entry;
mod evidence;
mod extension;
mod fact;
mod memory;
mod method;
mod rules;
mod work;

pub use self::acks::MissActionKind;
pub use self::entry::{
    BatchId, Entry, Provenance, Seq, SpecArtifact, StoredEntry, StoredProvenance,
    StoredSpecArtifact,
};
pub use self::evidence::{CanonicalUtc, Evidence, EvidenceRef, WorkEvidence};
pub use self::extension::{
    ExtensionObservation, ExtensionOutcome, ExtensionOutput, ExtensionPoint, InputDigest, StepIndex,
};
pub use self::fact::Fact;
pub use self::memory::MemoryTrailStore;
pub use self::method::CheckMethod;
pub use self::rules::StoredRulesArtifact;
pub use self::work::Work;
pub use crate::protocol::{Attempt, FactId};

use self::codec::parse_bound_resolution;
use crate::protocol::{
    AckDecl, CaseId, CasesHash, DataMap, ExactJson, NonEmptyString, RulesSpec, SchemaName, StepName,
};
use crate::seat::SeatId;
use crate::world::{SendVerdict, TimestampMs};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageDelivery {
    case_id: CaseId,
    message: FactId,
    seat_id: SeatId,
    attempt: Attempt,
}

impl MessageDelivery {
    pub(crate) fn from_verdict(
        case_id: CaseId,
        message: FactId,
        seat_id: SeatId,
        attempt: Attempt,
        verdict: &SendVerdict,
    ) -> Result<Self, NonEmptyString> {
        match verdict {
            SendVerdict::Allow => Ok(Self {
                case_id,
                message,
                seat_id,
                attempt,
            }),
            SendVerdict::Deny { reason } => Err(reason.clone()),
        }
    }

    pub(super) const fn from_stored(
        case_id: CaseId,
        message: FactId,
        seat_id: SeatId,
        attempt: Attempt,
    ) -> Self {
        Self {
            case_id,
            message,
            seat_id,
            attempt,
        }
    }

    #[must_use]
    pub const fn case_id(&self) -> &CaseId {
        &self.case_id
    }

    #[must_use]
    pub const fn message(&self) -> &FactId {
        &self.message
    }

    #[must_use]
    pub const fn seat_id(&self) -> &SeatId {
        &self.seat_id
    }

    #[must_use]
    pub const fn attempt(&self) -> Attempt {
        self.attempt
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TrailError {
    #[error("trail entry id must not be empty")]
    EmptyId,
    #[error("invalid trail sequence: {value}")]
    InvalidSeq { value: u64 },
    #[error("invalid batch id: {value:?}")]
    InvalidBatchId { value: String },
    #[error("invalid spec version hash: {value:?}")]
    InvalidSpecVersion { value: String },
    #[error("invalid provenance field {field}: {message}")]
    InvalidProvenance {
        field: &'static str,
        message: &'static str,
    },
    #[error("unknown fact kind: {kind:?}")]
    UnknownFactKind { kind: String },
    #[error("malformed payload for {kind}: {message}")]
    MalformedPayload { kind: String, message: String },
    #[error("entry case_id column does not match fact case_id")]
    CaseIdMismatch,
    #[error("spec artifact hash mismatch: expected {expected}, computed {actual}")]
    ArtifactHashMismatch { expected: String, actual: String },
    #[error("invalid rules artifact {rules_hash}: {message}")]
    InvalidRulesArtifact { rules_hash: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoreError {
    #[error("storage I/O failure: {message}")]
    Backend { message: String },
    #[error("append-only violation: {message}")]
    AppendOnlyViolation { message: String },
    #[error("constraint violation: {message}")]
    Constraint { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenOrigin {
    External,
    ChildEffect {
        parent_case_id: CaseId,
        parent_step: StepName,
    },
    AckMissed {
        message: FactId,
        attempt: Attempt,
    },
    Source(SourceEvent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEvent {
    pub instance: NonEmptyString,
    pub source: NonEmptyString,
    pub key: NonEmptyString,
    pub at: NonEmptyString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageOrigin {
    DirectSeat { from_seat: SeatId },
    StepEffect { step: StepName },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundResolutionKind {
    Hold,
    Abort,
}

impl BoundResolutionKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hold => "hold",
            Self::Abort => "abort",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundResolution {
    Hold { rationale: NonEmptyString },
    Abort { reason: NonEmptyString },
}

impl BoundResolution {
    pub fn from_exact(value: &ExactJson) -> Result<Self, TrailError> {
        parse_bound_resolution(value)
    }
    #[must_use]
    pub const fn kind(&self) -> BoundResolutionKind {
        match self {
            Self::Hold { .. } => BoundResolutionKind::Hold,
            Self::Abort { .. } => BoundResolutionKind::Abort,
        }
    }
    #[must_use]
    pub const fn note(&self) -> &NonEmptyString {
        match self {
            Self::Hold { rationale } => rationale,
            Self::Abort { reason } => reason,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildEndOutcome {
    Closed,
    Cancelled,
}

impl ChildEndOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AnswerShapeKind {
    Schema(SchemaName),
    BoundResolution,
    Ack,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnswerShape(AnswerShapeKind);

impl AnswerShape {
    pub const BOUND_RESOLUTION_STR: &'static str = "bound-resolution";
    pub const ACK_STR: &'static str = AckDecl::BUILTIN_SHAPE;
    #[must_use]
    pub const fn bound_resolution() -> Self {
        Self(AnswerShapeKind::BoundResolution)
    }
    #[must_use]
    pub const fn ack() -> Self {
        Self(AnswerShapeKind::Ack)
    }
    #[must_use]
    pub fn from_ack_schema(name: &SchemaName) -> Self {
        if name.as_str() == Self::ACK_STR {
            Self::ack()
        } else {
            Self(AnswerShapeKind::Schema(name.clone()))
        }
    }
    pub fn schema(name: SchemaName) -> Result<Self, TrailError> {
        if name.as_str() == Self::BOUND_RESOLUTION_STR {
            return Err(malformed(
                "answer-recorded",
                "schema name \"bound-resolution\" is reserved",
            ));
        }
        if name.as_str() == Self::ACK_STR {
            return Err(malformed(
                "answer-recorded",
                "schema name \"ack\" is reserved",
            ));
        }
        Ok(Self(AnswerShapeKind::Schema(name)))
    }
    pub fn parse(raw: &str) -> Result<Self, TrailError> {
        if raw == Self::BOUND_RESOLUTION_STR {
            return Ok(Self::bound_resolution());
        }
        if raw == Self::ACK_STR {
            return Ok(Self::ack());
        }
        Self::schema(SchemaName::new(raw).map_err(|e| malformed("answer-recorded", e.to_string()))?)
    }
    #[must_use]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            AnswerShapeKind::Schema(name) => name.as_str(),
            AnswerShapeKind::BoundResolution => Self::BOUND_RESOLUTION_STR,
            AnswerShapeKind::Ack => Self::ACK_STR,
        }
    }
    #[must_use]
    pub const fn as_schema(&self) -> Option<&SchemaName> {
        match &self.0 {
            AnswerShapeKind::Schema(name) => Some(name),
            AnswerShapeKind::BoundResolution | AnswerShapeKind::Ack => None,
        }
    }
    #[must_use]
    pub const fn is_bound_resolution(&self) -> bool {
        matches!(self.0, AnswerShapeKind::BoundResolution)
    }
    #[must_use]
    pub const fn is_ack(&self) -> bool {
        matches!(self.0, AnswerShapeKind::Ack)
    }
}

pub(super) fn malformed(kind: &str, message: impl Into<String>) -> TrailError {
    TrailError::MalformedPayload {
        kind: kind.to_owned(),
        message: message.into(),
    }
}

pub(super) fn check_allowed_fields(
    obj: &BTreeMap<String, ExactJson>,
    allowed: &[&str],
    kind: &str,
) -> Result<(), TrailError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(malformed(kind, format!("unknown payload field {key:?}")));
        }
    }
    Ok(())
}

pub(super) fn req_str<'a>(
    obj: &'a BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<&'a str, TrailError> {
    obj.get(key)
        .and_then(ExactJson::as_str)
        .ok_or_else(|| malformed(kind, format!("missing string field {key}")))
}

pub(super) fn opt_str<'a>(
    obj: &'a BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<Option<&'a str>, TrailError> {
    match obj.get(key) {
        None | Some(ExactJson::Null) => Ok(None),
        Some(ExactJson::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(malformed(kind, format!("{key} must be string or null"))),
    }
}

pub(super) fn req_data_map(
    obj: &BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<DataMap, TrailError> {
    obj.get(key)
        .and_then(ExactJson::as_object)
        .cloned()
        .ok_or_else(|| malformed(kind, format!("missing object field {key}")))
}

pub trait TrailStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError>;

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError>;
    fn put_rules_artifact(&mut self, rules: &RulesSpec, at: TimestampMs) -> Result<(), StoreError>;
    fn read_rules_artifacts(&self) -> Result<Vec<StoredRulesArtifact>, StoreError>;
    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError>;
    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError>;
    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::{StoredEntry, StoredProvenance, TrailError};
    use crate::protocol::{CaseId, parse_exact_json};

    #[test]
    fn stored_entry_yields_trusted_entry_only_through_checked_constructor() {
        let valid = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000001"),
            at_ms: 100,
            spec_version: "a".repeat(64),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("open"),
            },
            kind: String::from("case-closed"),
            payload: parse_exact_json(r#"{"case_id":"c-000001","state":"released"}"#).unwrap(),
        };
        let entry = valid.check().unwrap();
        assert_eq!(entry.id().as_str(), "f-000001");
        assert_eq!(entry.fact().case_id().map(CaseId::as_str), Some("c-000001"));

        let mut empty = entry.to_stored();
        empty.id = String::from("   ");
        assert_eq!(empty.check().unwrap_err(), TrailError::EmptyId);

        let mut mismatched = entry.to_stored();
        mismatched.case_id = Some(String::from("c-999999"));
        assert_eq!(mismatched.check().unwrap_err(), TrailError::CaseIdMismatch);

        let mut missing_case = entry.to_stored();
        missing_case.case_id = None;
        assert_eq!(
            missing_case.check().unwrap_err(),
            TrailError::CaseIdMismatch
        );

        let mut empty_cancel = entry.to_stored();
        empty_cancel.kind = String::from("case-cancelled");
        empty_cancel.payload = parse_exact_json(r#"{"case_id":"c-000001","reason":""}"#).unwrap();
        assert!(matches!(
            empty_cancel.check().unwrap_err(),
            TrailError::MalformedPayload { .. }
        ));
    }

    #[test]
    fn answer_shape_is_injective_and_reserves_builtins() {
        use super::AnswerShape;
        use crate::protocol::SchemaName;
        assert!(AnswerShape::schema(SchemaName::new("bound-resolution").unwrap()).is_err());
        assert!(AnswerShape::schema(SchemaName::new("ack").unwrap()).is_err());
        let br = AnswerShape::bound_resolution();
        assert!(
            br.is_bound_resolution()
                && !br.is_ack()
                && br.as_schema().is_none()
                && AnswerShape::parse(br.as_str()).unwrap() == br
        );
        let ack = AnswerShape::ack();
        assert!(
            ack.is_ack()
                && !ack.is_bound_resolution()
                && ack.as_schema().is_none()
                && ack.as_str() == "ack"
                && AnswerShape::parse(ack.as_str()).unwrap() == ack
        );
        let s = AnswerShape::schema(SchemaName::new("talk-answer").unwrap()).unwrap();
        assert!(
            !s.is_bound_resolution()
                && !s.is_ack()
                && s.as_schema().map(SchemaName::as_str) == Some("talk-answer")
                && AnswerShape::parse(s.as_str()).unwrap() == s
        );
    }

    #[test]
    fn delivery_facts_and_send_verdict_round_trip() {
        use super::{Attempt, ExtensionPoint, Fact, FactId, MessageDelivery};
        use crate::protocol::NonEmptyString;
        use crate::seat::SeatId;
        use crate::world::SendVerdict;
        assert!(Attempt::new(0).is_none());
        let (c, m, s) = (
            CaseId::from_counter(1),
            FactId::from_counter(2),
            SeatId::from_counter(3),
        );
        let deliv = MessageDelivery::from_stored(c, m, s, Attempt::FIRST);
        let deny = SendVerdict::Deny {
            reason: NonEmptyString::new("blocked").unwrap(),
        };
        let fact = Fact::MessageDelivered(deliv);
        let stored = StoredEntry {
            seq: Some(1),
            batch_id: String::from("b-000001"),
            id: String::from("f-000003"),
            at_ms: 100,
            spec_version: "a".repeat(64),
            case_id: Some(String::from("c-000001")),
            provenance: StoredProvenance {
                source: String::from("engine"),
                r#ref: None,
                method: String::from("deliver"),
            },
            kind: fact.kind_str().to_owned(),
            payload: fact.to_payload_exact(),
        };
        assert_eq!(stored.check().unwrap().fact(), &fact);
        assert_eq!(
            ExtensionPoint::parse("hook:guild.send")
                .unwrap()
                .to_string(),
            "hook:guild.send"
        );
        assert_eq!(
            SendVerdict::from_wire_value(&deny.to_wire_value()).unwrap(),
            deny
        );
    }
}
