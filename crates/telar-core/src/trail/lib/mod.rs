mod extension;

pub use self::extension::{
    ExtensionObservation, ExtensionOutcome, ExtensionOutput, ExtensionPoint, InputDigest, StepIndex,
};

use self::extension::{parse_extension_observed, payload_extension_observed};
use crate::protocol::{
    CaseId, CasesHash, CheckId, DataMap, ExactJson, JsonInteger, JsonNumber, ProtocolName,
    StateName, StepName, parse_exact_json, sha256_hex,
};
use crate::world::TimestampMs;
use core::fmt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FactId(String);

impl FactId {
    pub fn new(value: impl Into<String>) -> Result<Self, TrailError> {
        let raw = value.into();
        if !CaseId::is_valid_non_empty(&raw) {
            return Err(TrailError::EmptyId);
        }
        Ok(Self(raw))
    }

    #[must_use]
    pub fn from_counter(counter: u64) -> Self {
        Self(format!("f-{counter:06}"))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FactId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BatchId(String);

impl BatchId {
    pub fn new(value: impl Into<String>) -> Result<Self, TrailError> {
        let raw = value.into();
        if !CaseId::is_valid_non_empty(&raw) {
            return Err(TrailError::InvalidBatchId { value: raw });
        }
        Ok(Self(raw))
    }

    #[must_use]
    pub fn from_counter(counter: u64) -> Self {
        Self(format!("b-{counter:06}"))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for BatchId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Seq(JsonInteger);

impl Seq {
    #[must_use]
    pub fn new(value: u64) -> Option<Self> {
        JsonInteger::from_u64(value).map(Self)
    }

    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Option<Self> {
        value.is_non_negative().then_some(Self(value))
    }

    #[must_use]
    pub const fn as_json_integer(self) -> JsonInteger {
        self.0
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0.as_i64().unsigned_abs()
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredSpecArtifact {
    pub cases_hash: String,
    pub canonical_json: String,
    pub stored_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpecArtifact {
    cases_hash: CasesHash,
    canonical_json: String,
    stored_at: TimestampMs,
}

impl StoredSpecArtifact {
    pub fn check(self) -> Result<SpecArtifact, TrailError> {
        let cases_hash = CasesHash::new(self.cases_hash.clone()).map_err(|_err| {
            TrailError::InvalidSpecVersion {
                value: self.cases_hash.clone(),
            }
        })?;
        let computed = sha256_hex(&self.canonical_json);
        if computed != cases_hash.as_str() {
            return Err(TrailError::ArtifactHashMismatch {
                expected: cases_hash.as_str().to_owned(),
                actual: computed,
            });
        }
        Ok(SpecArtifact {
            cases_hash,
            canonical_json: self.canonical_json,
            stored_at: TimestampMs::new(self.stored_at_ms),
        })
    }
}

impl SpecArtifact {
    #[must_use]
    pub const fn cases_hash(&self) -> &CasesHash {
        &self.cases_hash
    }

    #[must_use]
    pub fn canonical_json(&self) -> &str {
        &self.canonical_json
    }

    #[must_use]
    pub const fn stored_at(&self) -> TimestampMs {
        self.stored_at
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredProvenance {
    pub source: String,
    pub r#ref: Option<String>,
    pub method: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    source: String,
    reference: Option<String>,
    method: String,
}

impl StoredProvenance {
    pub fn check(self) -> Result<Provenance, TrailError> {
        if !CaseId::is_valid_non_empty(&self.source) {
            return Err(TrailError::InvalidProvenance {
                field: "source",
                message: "must be non-empty trimmed text",
            });
        }
        if !CaseId::is_valid_non_empty(&self.method) {
            return Err(TrailError::InvalidProvenance {
                field: "method",
                message: "must be non-empty trimmed text",
            });
        }
        if let Some(ref reference) = self.r#ref
            && !CaseId::is_valid_non_empty(reference)
        {
            return Err(TrailError::InvalidProvenance {
                field: "ref",
                message: "must be non-empty trimmed text when present",
            });
        }
        Ok(Provenance {
            source: self.source,
            reference: self.r#ref,
            method: self.method,
        })
    }
}

impl Provenance {
    #[must_use]
    pub fn engine(method: &str) -> Self {
        Self {
            source: String::from("engine"),
            reference: None,
            method: method.to_owned(),
        }
    }

    pub fn new(
        source: impl Into<String>,
        reference: Option<String>,
        method: impl Into<String>,
    ) -> Result<Self, TrailError> {
        StoredProvenance {
            source: source.into(),
            r#ref: reference,
            method: method.into(),
        }
        .check()
    }

    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    #[must_use]
    pub fn reference(&self) -> Option<&str> {
        self.reference.as_deref()
    }

    #[must_use]
    pub fn method(&self) -> &str {
        &self.method
    }

    #[must_use]
    pub fn to_stored(&self) -> StoredProvenance {
        StoredProvenance {
            source: self.source.clone(),
            r#ref: self.reference.clone(),
            method: self.method.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fact {
    CaseOpened {
        case_id: CaseId,
        protocol: ProtocolName,
        parent: Option<CaseId>,
        data: DataMap,
    },
    CheckObserved {
        case_id: CaseId,
        check: CheckId,
        args: DataMap,
        ok: bool,
        hint: Option<String>,
    },
    StepTaken {
        case_id: CaseId,
        step: StepName,
        from: StateName,
        to: StateName,
        visit: u64,
    },
    CaseClosed {
        case_id: CaseId,
        state: StateName,
    },
    CaseCancelled {
        case_id: CaseId,
        reason: String,
    },
    ExtensionObserved(ExtensionObservation),
}

impl Fact {
    #[must_use]
    pub const fn kind_str(&self) -> &'static str {
        match self {
            Self::CaseOpened { .. } => "case-opened",
            Self::CheckObserved { .. } => "check-observed",
            Self::StepTaken { .. } => "step-taken",
            Self::CaseClosed { .. } => "case-closed",
            Self::CaseCancelled { .. } => "case-cancelled",
            Self::ExtensionObserved(_) => "extension-observed",
        }
    }

    #[must_use]
    pub const fn case_id(&self) -> Option<&CaseId> {
        match self {
            Self::CaseOpened { case_id, .. }
            | Self::CheckObserved { case_id, .. }
            | Self::StepTaken { case_id, .. }
            | Self::CaseClosed { case_id, .. }
            | Self::CaseCancelled { case_id, .. } => Some(case_id),
            Self::ExtensionObserved(_) => None,
        }
    }

    #[must_use]
    pub fn to_payload_exact(&self) -> ExactJson {
        match self {
            Self::CaseOpened {
                case_id,
                protocol,
                parent,
                data,
            } => payload_case_opened(case_id, protocol, parent.as_ref(), data),
            Self::CheckObserved {
                case_id,
                check,
                args,
                ok,
                hint,
            } => {
                payload_check_observed(case_id, check, args, ExactJson::Bool(*ok), hint.as_deref())
            }
            Self::StepTaken {
                case_id,
                step,
                from,
                to,
                visit,
            } => payload_step_taken(case_id, step, from, to, *visit),
            Self::CaseClosed { case_id, state } => {
                let mut map = BTreeMap::new();
                map.insert(
                    "case_id".to_owned(),
                    ExactJson::String(case_id.as_str().to_owned()),
                );
                map.insert(
                    "state".to_owned(),
                    ExactJson::String(state.as_str().to_owned()),
                );
                ExactJson::Object(map)
            }
            Self::CaseCancelled { case_id, reason } => {
                let mut map = BTreeMap::new();
                map.insert(
                    "case_id".to_owned(),
                    ExactJson::String(case_id.as_str().to_owned()),
                );
                map.insert("reason".to_owned(), ExactJson::String(reason.clone()));
                ExactJson::Object(map)
            }
            Self::ExtensionObserved(obs) => {
                parse_exact_json(&payload_extension_observed(obs).to_string())
                    .unwrap_or(ExactJson::Null)
            }
        }
    }

    #[must_use]
    pub fn to_payload_value(&self) -> Value {
        self.to_payload_exact().to_value()
    }
}

fn payload_step_taken(
    case_id: &CaseId,
    step: &StepName,
    from: &StateName,
    to: &StateName,
    visit: u64,
) -> ExactJson {
    let mut map = BTreeMap::new();
    map.insert(
        "case_id".to_owned(),
        ExactJson::String(case_id.as_str().to_owned()),
    );
    map.insert(
        "step".to_owned(),
        ExactJson::String(step.as_str().to_owned()),
    );
    map.insert(
        "from".to_owned(),
        ExactJson::String(from.as_str().to_owned()),
    );
    map.insert("to".to_owned(), ExactJson::String(to.as_str().to_owned()));
    map.insert(
        "visit".to_owned(),
        ExactJson::Number(JsonNumber::from_u64(visit)),
    );
    ExactJson::Object(map)
}

fn payload_case_opened(
    case_id: &CaseId,
    protocol: &ProtocolName,
    parent: Option<&CaseId>,
    data: &DataMap,
) -> ExactJson {
    let mut map = BTreeMap::new();
    map.insert(
        "case_id".to_owned(),
        ExactJson::String(case_id.as_str().to_owned()),
    );
    map.insert(
        "protocol".to_owned(),
        ExactJson::String(protocol.as_str().to_owned()),
    );
    if let Some(p) = parent {
        map.insert(
            "parent".to_owned(),
            ExactJson::String(p.as_str().to_owned()),
        );
    }
    map.insert("data".to_owned(), ExactJson::Object(data.clone()));
    ExactJson::Object(map)
}

fn payload_check_observed(
    case_id: &CaseId,
    check: &CheckId,
    args: &DataMap,
    ok: ExactJson,
    hint: Option<&str>,
) -> ExactJson {
    let mut map = BTreeMap::new();
    map.insert(
        "case_id".to_owned(),
        ExactJson::String(case_id.as_str().to_owned()),
    );
    map.insert(
        "check".to_owned(),
        ExactJson::String(check.as_str().to_owned()),
    );
    map.insert("args".to_owned(), ExactJson::Object(args.clone()));
    map.insert("ok".to_owned(), ok);
    if let Some(h) = hint {
        map.insert("hint".to_owned(), ExactJson::String(h.to_owned()));
    }
    ExactJson::Object(map)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEntry {
    pub seq: Option<u64>,
    pub batch_id: String,
    pub id: String,
    pub at_ms: i64,
    pub spec_version: String,
    pub case_id: Option<String>,
    pub provenance: StoredProvenance,
    pub kind: String,
    pub payload: ExactJson,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    seq: Option<Seq>,
    batch_id: BatchId,
    id: FactId,
    at: TimestampMs,
    spec_version: CasesHash,
    provenance: Provenance,
    fact: Fact,
}

impl StoredEntry {
    pub fn check(self) -> Result<Entry, TrailError> {
        let id = FactId::new(self.id)?;
        let batch_id = BatchId::new(self.batch_id)?;
        let seq = self
            .seq
            .map(|value| Seq::new(value).ok_or(TrailError::InvalidSeq { value }))
            .transpose()?;
        let spec_version = CasesHash::new(self.spec_version.clone()).map_err(|_err| {
            TrailError::InvalidSpecVersion {
                value: self.spec_version,
            }
        })?;
        let provenance = self.provenance.check()?;
        let fact = parse_fact(&self.kind, &self.payload)?;
        if self.case_id.as_deref() != fact.case_id().map(CaseId::as_str) {
            return Err(TrailError::CaseIdMismatch);
        }
        Ok(Entry {
            seq,
            batch_id,
            id,
            at: TimestampMs::new(self.at_ms),
            spec_version,
            provenance,
            fact,
        })
    }
}

impl Entry {
    #[must_use]
    pub(crate) fn from_engine(
        ids: (BatchId, FactId),
        at: TimestampMs,
        spec_version: CasesHash,
        provenance: Provenance,
        fact: Fact,
    ) -> Self {
        Self {
            seq: None,
            batch_id: ids.0,
            id: ids.1,
            at,
            spec_version,
            provenance,
            fact,
        }
    }

    #[must_use]
    pub const fn with_seq(mut self, seq: Seq) -> Self {
        self.seq = Some(seq);
        self
    }

    #[must_use]
    pub const fn seq(&self) -> Option<Seq> {
        self.seq
    }

    #[must_use]
    pub const fn batch_id(&self) -> &BatchId {
        &self.batch_id
    }

    #[must_use]
    pub const fn id(&self) -> &FactId {
        &self.id
    }

    #[must_use]
    pub const fn at(&self) -> TimestampMs {
        self.at
    }

    #[must_use]
    pub const fn spec_version(&self) -> &CasesHash {
        &self.spec_version
    }

    #[must_use]
    pub const fn provenance(&self) -> &Provenance {
        &self.provenance
    }

    #[must_use]
    pub const fn fact(&self) -> &Fact {
        &self.fact
    }

    #[must_use]
    pub fn to_stored(&self) -> StoredEntry {
        StoredEntry {
            seq: self.seq.map(Seq::as_u64),
            batch_id: self.batch_id.as_str().to_owned(),
            id: self.id.as_str().to_owned(),
            at_ms: self.at.as_i64(),
            spec_version: self.spec_version.as_str().to_owned(),
            case_id: self.fact.case_id().map(|id| id.as_str().to_owned()),
            provenance: self.provenance.to_stored(),
            kind: self.fact.kind_str().to_owned(),
            payload: self.fact.to_payload_exact(),
        }
    }
}

fn malformed(kind: &str, message: impl Into<String>) -> TrailError {
    TrailError::MalformedPayload {
        kind: kind.to_owned(),
        message: message.into(),
    }
}

fn check_allowed_fields(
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

fn req_str<'a>(
    obj: &'a BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<&'a str, TrailError> {
    obj.get(key)
        .and_then(ExactJson::as_str)
        .ok_or_else(|| malformed(kind, format!("missing string field {key}")))
}

fn req_data_map(
    obj: &BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<DataMap, TrailError> {
    obj.get(key)
        .and_then(ExactJson::as_object)
        .cloned()
        .ok_or_else(|| malformed(kind, format!("missing object field {key}")))
}

fn parse_fact(kind: &str, payload: &ExactJson) -> Result<Fact, TrailError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| malformed(kind, "payload must be a JSON object"))?;
    match kind {
        "case-opened" => parse_case_opened(obj),
        "check-observed" => parse_check_observed(obj),
        "step-taken" => parse_step_taken(obj),
        "case-closed" => parse_case_closed(obj),
        "case-cancelled" => parse_case_cancelled(obj),
        "extension-observed" => parse_extension_observed(obj),
        other => Err(TrailError::UnknownFactKind {
            kind: other.to_owned(),
        }),
    }
}

fn parse_case_opened(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-opened";
    check_allowed_fields(obj, &["case_id", "protocol", "parent", "data"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let protocol = ProtocolName::new(req_str(obj, "protocol", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let parent = match obj.get("parent") {
        None | Some(ExactJson::Null) => None,
        Some(ExactJson::String(s)) => {
            Some(CaseId::new(s).map_err(|err| malformed(KIND, err.to_string()))?)
        }
        Some(_) => return Err(malformed(KIND, "parent must be string or null")),
    };
    let data = req_data_map(obj, "data", KIND)?;
    Ok(Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        data,
    })
}

fn parse_check_observed(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "check-observed";
    check_allowed_fields(obj, &["case_id", "check", "args", "ok", "hint"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let check = CheckId::new(req_str(obj, "check", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let args = req_data_map(obj, "args", KIND)?;
    let ok = obj
        .get("ok")
        .and_then(ExactJson::as_bool)
        .ok_or_else(|| malformed(KIND, "missing boolean field ok"))?;
    let hint = match obj.get("hint") {
        None | Some(ExactJson::Null) => None,
        Some(ExactJson::String(s)) => Some(s.clone()),
        Some(_) => return Err(malformed(KIND, "hint must be string or null")),
    };
    Ok(Fact::CheckObserved {
        case_id,
        check,
        args,
        ok,
        hint,
    })
}

fn parse_step_taken(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "step-taken";
    check_allowed_fields(obj, &["case_id", "step", "from", "to", "visit"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let step = StepName::new(req_str(obj, "step", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let from = StateName::new(req_str(obj, "from", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let to = StateName::new(req_str(obj, "to", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let visit = obj
        .get("visit")
        .and_then(JsonInteger::from_exact)
        .filter(|v| v.is_positive())
        .and_then(JsonInteger::to_u64)
        .ok_or_else(|| malformed(KIND, "visit must be a positive safe integer"))?;
    Ok(Fact::StepTaken {
        case_id,
        step,
        from,
        to,
        visit,
    })
}

fn parse_case_closed(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-closed";
    check_allowed_fields(obj, &["case_id", "state"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let state = StateName::new(req_str(obj, "state", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    Ok(Fact::CaseClosed { case_id, state })
}

fn parse_case_cancelled(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-cancelled";
    check_allowed_fields(obj, &["case_id", "reason"], KIND)?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let reason = req_str(obj, "reason", KIND)?;
    if reason.is_empty() {
        return Err(malformed(KIND, "reason must not be empty"));
    }
    Ok(Fact::CaseCancelled {
        case_id,
        reason: reason.to_owned(),
    })
}

pub trait TrailStore {
    fn put_spec_artifact(
        &mut self,
        cases_hash: &CasesHash,
        canonical_cases_json: &str,
        stored_at: TimestampMs,
    ) -> Result<(), StoreError>;

    fn read_spec_artifacts(&self) -> Result<Vec<StoredSpecArtifact>, StoreError>;
    fn append_batch(&mut self, entries: &[Entry]) -> Result<Vec<Seq>, StoreError>;
    fn read_all(&self) -> Result<Vec<StoredEntry>, StoreError>;
    fn read_since(&self, after: Seq) -> Result<Vec<StoredEntry>, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::{StoredEntry, StoredProvenance, TrailError};
    use crate::protocol::parse_exact_json;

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
        assert_eq!(
            entry.fact().case_id().map(super::CaseId::as_str),
            Some("c-000001")
        );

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
}
