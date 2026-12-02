use super::acks::parse_ack_fact;
use super::actions::parse_action_fact;
use super::codec::{parse_open_origin, parse_t5a_fact};
use super::evidence::parse_evidence_field;
use super::extension::parse_extension_observed;
use super::method::parse_method;
use super::rules::parse_rules_adopted;
use super::work::parse_work_recorded;
use super::{BatchId, Fact, FactId, Provenance, Seq, StoredProvenance, TrailError};
use crate::protocol::{
    CaseId, CasesHash, CheckId, ClassName, DataMap, ExactJson, JsonInteger, NonEmptyString,
    ProtocolName, RoleName, RosterHash, StateName, StepName,
};
use crate::seat::SeatId;
use crate::world::TimestampMs;
use std::collections::BTreeMap;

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
        let id = FactId::new(self.id).map_err(|_err| TrailError::EmptyId)?;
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

fn parse_fact(kind: &str, payload: &ExactJson) -> Result<Fact, TrailError> {
    let obj = payload
        .as_object()
        .ok_or_else(|| malformed(kind, "payload must be a JSON object"))?;
    match kind {
        "spec-adopted" => parse_adoption(obj),
        "rules-adopted" => parse_rules_adopted(obj),
        "case-opened" => parse_case_opened(obj),
        "check-observed" => parse_check_observed(obj),
        "step-taken" => parse_step_taken(obj),
        "case-closed" => parse_case_closed(obj),
        "case-cancelled" => parse_case_cancelled(obj),
        "extension-observed" => parse_extension_observed(obj),
        "work-recorded" => parse_work_recorded(obj),
        other => parse_action_fact(other, obj)
            .or_else(|| parse_ack_fact(other, obj))
            .unwrap_or_else(|| parse_t5a_fact(other, obj)),
    }
}

fn parse_adoption(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "spec-adopted";
    check_allowed_fields(obj, &["previous", "roster", "class", "by_seat"], KIND)?;
    if let Some(raw) = obj.get("class") {
        let class = raw
            .as_str()
            .ok_or_else(|| malformed(KIND, "class must be a string"))?;
        ClassName::new(class).map_err(|err| malformed(KIND, err.to_string()))?;
    }
    if let Some(raw) = obj.get("by_seat") {
        let by_seat = raw
            .as_str()
            .ok_or_else(|| malformed(KIND, "by_seat must be a string"))?;
        SeatId::new(by_seat).map_err(|err| malformed(KIND, err.to_string()))?;
    }
    Ok(Fact::SpecAdopted {
        previous: CasesHash::new(req_str(obj, "previous", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
        roster: RosterHash::new(req_str(obj, "roster", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
    })
}

fn flag_true_when_present(
    obj: &BTreeMap<String, ExactJson>,
    key: &str,
    kind: &str,
) -> Result<bool, TrailError> {
    match obj.get(key) {
        None => Ok(false),
        Some(ExactJson::Bool(true)) => Ok(true),
        Some(_) => Err(malformed(kind, format!("{key} must be true when present"))),
    }
}

fn parse_case_opened(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-opened";
    check_allowed_fields(
        obj,
        &[
            "case_id",
            "protocol",
            "parent",
            "for_role",
            "scope",
            "origin",
            "data",
            "links_bounds",
            "tracks_delivery",
            "send_origin",
            "blind_case_bound",
        ],
        KIND,
    )?;
    let case_id = CaseId::new(req_str(obj, "case_id", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let protocol = ProtocolName::new(req_str(obj, "protocol", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let parent = opt_str(obj, "parent", KIND)?
        .map(|s| CaseId::new(s).map_err(|err| malformed(KIND, err.to_string())))
        .transpose()?;
    let for_role = opt_str(obj, "for_role", KIND)?
        .map(|s| RoleName::new(s).map_err(|err| malformed(KIND, err.to_string())))
        .transpose()?;
    let scope = opt_str(obj, "scope", KIND)?
        .map(|s| NonEmptyString::new(s).map_err(|err| malformed(KIND, err.to_string())))
        .transpose()?;
    let origin = parse_open_origin(obj.get("origin"), parent.as_ref())?;
    let data = req_data_map(obj, "data", KIND)?;
    let links_bounds = flag_true_when_present(obj, "links_bounds", KIND)?;
    let tracks_delivery = flag_true_when_present(obj, "tracks_delivery", KIND)?;
    let send_origin = flag_true_when_present(obj, "send_origin", KIND)?;
    let blind_case_bound = flag_true_when_present(obj, "blind_case_bound", KIND)?;
    Ok(Fact::CaseOpened {
        case_id,
        protocol,
        parent,
        for_role,
        scope,
        origin,
        data,
        links_bounds,
        tracks_delivery,
        send_origin,
        blind_case_bound,
    })
}

fn parse_check_observed(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "check-observed";
    check_allowed_fields(
        obj,
        &[
            "case_id", "check", "args", "ok", "hint", "evidence", "method",
        ],
        KIND,
    )?;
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
    let evidence = parse_evidence_field(obj)?;
    Ok(Fact::CheckObserved {
        case_id,
        check,
        args,
        ok,
        hint,
        evidence,
        method: parse_method(obj)?,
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
    let reason = NonEmptyString::new(req_str(obj, "reason", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    Ok(Fact::CaseCancelled { case_id, reason })
}
