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
mod wait;
mod work;

pub use self::acks::MissActionKind;
pub use self::entry::{
    BatchId, Entry, Provenance, Seq, SpecArtifact, StoreError, StoredEntry, StoredProvenance,
    StoredSpecArtifact, TrailError, TrailHeadMeta, TrailStore,
};
pub use self::evidence::{CanonicalUtc, Evidence, EvidenceRef, ReadingsScope, WorkEvidence};
pub use self::extension::{
    ExtensionObservation, ExtensionOutcome, ExtensionOutput, ExtensionPoint, InputDigest, StepIndex,
};
pub use self::fact::{
    AnswerShape, BoundResolution, BoundResolutionKind, CaseUpcast, ChildEndOutcome, Fact,
    MessageDelivery, MessageOrigin, OpenOrigin, SourceEvent,
};
pub use self::memory::MemoryTrailStore;
pub use self::method::CheckMethod;
pub use self::rules::StoredRulesArtifact;
pub use self::wait::{WaitClearCause, WaitTarget};
pub use self::work::{Work, WorkOutcome};
pub use crate::protocol::{Attempt, FactId};

use self::acks::parse_ack_fact;
use self::actions::parse_action_fact;
use self::codec::{parse_open_origin, parse_t5a_fact};
use self::evidence::parse_evidence_field;
use self::extension::parse_extension_observed;
use self::method::parse_method;
use self::rules::parse_rules_adopted;
use self::wait::parse_wait_fact;
use self::work::parse_work_recorded;
use crate::protocol::{
    CaseId, CasesHash, CheckId, ClassName, DataMap, ExactJson, JsonInteger, NonEmptyString,
    ProtocolName, RoleName, RosterHash, SlotLimit, SlotName, StateName, StepName, UpcasterId,
};
use crate::seat::SeatId;
use std::collections::BTreeMap;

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
        "case-moved" => parse_case_moved(obj),
        "case-opened" => parse_case_opened(obj),
        "check-observed" => parse_check_observed(obj),
        "step-taken" => parse_step_taken(obj),
        "case-closed" => parse_case_closed(obj),
        "case-cancelled" => parse_case_cancelled(obj),
        "extension-observed" => parse_extension_observed(obj),
        "work-recorded" => parse_work_recorded(obj),
        other => parse_action_fact(other, obj)
            .or_else(|| parse_wait_fact(other, obj))
            .or_else(|| parse_ack_fact(other, obj))
            .unwrap_or_else(|| parse_t5a_fact(other, obj)),
    }
}

fn parse_adoption(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "spec-adopted";
    check_allowed_fields(
        obj,
        &["previous", "roster", "slots", "class", "by_seat"],
        KIND,
    )?;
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
    let slots = parse_adoption_slots(obj.get("slots"))?;
    Ok(Fact::SpecAdopted {
        previous: CasesHash::new(req_str(obj, "previous", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
        roster: RosterHash::new(req_str(obj, "roster", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
        slots,
    })
}

fn parse_adoption_slots(
    raw: Option<&ExactJson>,
) -> Result<BTreeMap<SlotName, SlotLimit>, TrailError> {
    const KIND: &str = "spec-adopted";
    let Some(val) = raw else {
        return Ok(BTreeMap::new());
    };
    let map = val
        .as_object()
        .ok_or_else(|| malformed(KIND, "slots must be an object"))?;
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let slot = SlotName::new(k).map_err(|err| malformed(KIND, err.to_string()))?;
        let limit = SlotLimit::from_exact(v).ok_or_else(|| {
            malformed(
                KIND,
                format!("slot {slot} limit must be a positive safe integer"),
            )
        })?;
        out.insert(slot, limit);
    }
    Ok(out)
}

fn parse_case_moved(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "case-moved";
    check_allowed_fields(obj, &["case_id", "from", "to", "upcast"], KIND)?;
    let hash = |key| {
        CasesHash::new(req_str(obj, key, KIND)?).map_err(|err| malformed(KIND, err.to_string()))
    };
    Ok(Fact::CaseMoved {
        case_id: CaseId::new(req_str(obj, "case_id", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
        from: hash("from")?,
        to: hash("to")?,
        upcast: obj.get("upcast").map(parse_case_upcast).transpose()?,
    })
}

fn parse_case_upcast(raw: &ExactJson) -> Result<CaseUpcast, TrailError> {
    const KIND: &str = "case-moved";
    let obj = (raw.as_object()).ok_or_else(|| malformed(KIND, "upcast must be an object"))?;
    check_allowed_fields(obj, &["upcaster", "data"], KIND)?;
    Ok(CaseUpcast {
        upcaster: UpcasterId::new(req_str(obj, "upcaster", KIND)?)
            .map_err(|err| malformed(KIND, err.to_string()))?,
        data: req_data_map(obj, "data", KIND)?,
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
