use super::{
    AnswerShape, BoundResolution, BoundResolutionKind, ChildEndOutcome, Fact, MessageOrigin,
    OpenOrigin, TrailError, check_allowed_fields, malformed, opt_str, req_data_map, req_str,
};
use crate::protocol::{
    BoundKey, BoundLimit, BoundName, CaseId, ClassName, MessageKindName, NonEmptyString,
    ProtocolName, RecordMode, RoleName, StepName,
};
use crate::seat::{SeatBinding, SeatId};
use core::fmt::Display;
use serde::Deserialize;
use serde_json::{Map, Value, from_value, json};

#[derive(Deserialize)]
#[serde(tag = "_tag", deny_unknown_fields)]
enum StoredBoundResolution {
    Hold { rationale: String },
    Abort { reason: String },
}

fn req_id<'a, T, E: Display>(
    obj: &'a Map<String, Value>,
    key: &str,
    f: impl FnOnce(&'a str) -> Result<T, E>,
    k: &str,
) -> Result<T, TrailError> {
    f(req_str(obj, key, k)?).map_err(|err| malformed(k, err.to_string()))
}

fn opt_id<'a, T, E: Display>(
    obj: &'a Map<String, Value>,
    key: &str,
    f: impl FnOnce(&'a str) -> Result<T, E>,
    k: &str,
) -> Result<Option<T>, TrailError> {
    opt_str(obj, key, k)?
        .map(|s| f(s).map_err(|err| malformed(k, err.to_string())))
        .transpose()
}

pub(super) fn parse_bound_resolution(value: &Value) -> Result<BoundResolution, TrailError> {
    const K: &str = "bound-resolution";
    let raw: StoredBoundResolution =
        from_value(value.clone()).map_err(|e| malformed(K, e.to_string()))?;
    match raw {
        StoredBoundResolution::Hold { rationale } => Ok(BoundResolution::Hold {
            rationale: NonEmptyString::new(rationale).map_err(|e| malformed(K, e.to_string()))?,
        }),
        StoredBoundResolution::Abort { reason } => Ok(BoundResolution::Abort {
            reason: NonEmptyString::new(reason).map_err(|e| malformed(K, e.to_string()))?,
        }),
    }
}

pub(super) fn parse_open_origin(
    raw: Option<&Value>,
    parent: Option<&CaseId>,
) -> Result<OpenOrigin, TrailError> {
    const K: &str = "case-opened";
    let Some(val) = raw else {
        return Ok(OpenOrigin::External);
    };
    let obj = val
        .as_object()
        .ok_or_else(|| malformed(K, "origin must be an object"))?;
    match req_str(obj, "kind", K)? {
        "external" => {
            check_allowed_fields(obj, &["kind"], K)?;
            Ok(OpenOrigin::External)
        }
        "child-effect" => {
            check_allowed_fields(obj, &["kind", "parent_case_id", "parent_step"], K)?;
            let pid = req_id(obj, "parent_case_id", CaseId::new, K)?;
            if parent != Some(&pid) {
                return Err(malformed(K, "child-effect origin must match parent"));
            }
            Ok(OpenOrigin::ChildEffect {
                parent_case_id: pid,
                parent_step: req_id(obj, "parent_step", StepName::new, K)?,
            })
        }
        other => Err(malformed(K, format!("unknown origin kind {other:?}"))),
    }
}

pub(super) fn parse_t5a_fact(kind: &str, obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    match kind {
        "seat-bound" => parse_seat_bound(obj),
        "seat-closed" => {
            check_allowed_fields(obj, &["seat_id"], kind)?;
            Ok(Fact::SeatClosed {
                seat_id: req_id(obj, "seat_id", SeatId::new, kind)?,
            })
        }
        "role-availability-changed" => {
            check_allowed_fields(obj, &["role", "available", "reason"], kind)?;
            let available = obj
                .get("available")
                .and_then(Value::as_bool)
                .ok_or_else(|| malformed(kind, "missing bool available"))?;
            Ok(Fact::RoleAvailabilityChanged {
                role: req_id(obj, "role", RoleName::new, kind)?,
                available,
                reason: opt_id(obj, "reason", NonEmptyString::new, kind)?,
            })
        }
        "answer-recorded" => {
            check_allowed_fields(
                obj,
                &["case_id", "seat_id", "role", "shape", "payload"],
                kind,
            )?;
            Ok(Fact::AnswerRecorded {
                case_id: req_id(obj, "case_id", CaseId::new, kind)?,
                seat_id: req_id(obj, "seat_id", SeatId::new, kind)?,
                role: req_id(obj, "role", RoleName::new, kind)?,
                shape: AnswerShape::parse(req_str(obj, "shape", kind)?)?,
                payload: req_data_map(obj, "payload", kind)?,
            })
        }
        "authorization-recorded" => parse_auth_recorded(obj),
        "message-recorded" => parse_message_recorded(obj),
        "case-data-recorded" | "bound-limit-reached" | "bound-resolved" | "child-ended" => {
            parse_t5a_more(kind, obj)
        }
        other => Err(TrailError::UnknownFactKind {
            kind: other.to_owned(),
        }),
    }
}

fn parse_auth_recorded(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const K: &str = "authorization-recorded";
    check_allowed_fields(
        obj,
        &["case_id", "class", "by_seat", "by_role", "on_behalf_of"],
        K,
    )?;
    Ok(Fact::AuthorizationRecorded {
        case_id: req_id(obj, "case_id", CaseId::new, K)?,
        class: req_id(obj, "class", ClassName::new, K)?,
        by_seat: req_id(obj, "by_seat", SeatId::new, K)?,
        by_role: req_id(obj, "by_role", RoleName::new, K)?,
        on_behalf_of: opt_id(obj, "on_behalf_of", RoleName::new, K)?,
    })
}

fn parse_seat_bound(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const K: &str = "seat-bound";
    check_allowed_fields(obj, &["seat_id", "role", "binding"], K)?;
    let b = obj
        .get("binding")
        .and_then(Value::as_object)
        .ok_or_else(|| malformed(K, "missing object field binding"))?;
    let binding = match req_str(b, "kind", K)? {
        "case" => {
            check_allowed_fields(b, &["kind", "case_id"], K)?;
            SeatBinding::Case {
                case_id: req_id(b, "case_id", CaseId::new, K)?,
            }
        }
        "scope" => {
            check_allowed_fields(b, &["kind", "scope"], K)?;
            SeatBinding::Scope {
                scope: req_id(b, "scope", NonEmptyString::new, K)?,
            }
        }
        "all" => {
            check_allowed_fields(b, &["kind"], K)?;
            SeatBinding::All
        }
        other => return Err(malformed(K, format!("unknown binding kind {other:?}"))),
    };
    Ok(Fact::SeatBound {
        seat_id: req_id(obj, "seat_id", SeatId::new, K)?,
        role: req_id(obj, "role", RoleName::new, K)?,
        binding,
    })
}

fn parse_message_recorded(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const K: &str = "message-recorded";
    check_allowed_fields(
        obj,
        &[
            "case_id",
            "origin",
            "from_role",
            "to_role",
            "message_kind",
            "payload",
            "rendered",
        ],
        K,
    )?;
    let o = obj
        .get("origin")
        .and_then(Value::as_object)
        .ok_or_else(|| malformed(K, "missing object field origin"))?;
    let origin = match req_str(o, "kind", K)? {
        "direct-seat" => {
            check_allowed_fields(o, &["kind", "from_seat"], K)?;
            MessageOrigin::DirectSeat {
                from_seat: req_id(o, "from_seat", SeatId::new, K)?,
            }
        }
        "step-effect" => {
            check_allowed_fields(o, &["kind", "step"], K)?;
            MessageOrigin::StepEffect {
                step: req_id(o, "step", StepName::new, K)?,
            }
        }
        other => return Err(malformed(K, format!("unknown message origin {other:?}"))),
    };
    Ok(Fact::MessageRecorded {
        case_id: req_id(obj, "case_id", CaseId::new, K)?,
        origin,
        from_role: opt_id(obj, "from_role", RoleName::new, K)?,
        to_role: req_id(obj, "to_role", RoleName::new, K)?,
        message_kind: req_id(obj, "message_kind", MessageKindName::new, K)?,
        payload: req_data_map(obj, "payload", K)?,
        rendered: req_str(obj, "rendered", K)?.to_owned(),
    })
}

fn parse_bound_key(obj: &Map<String, Value>, k: &str) -> Result<BoundKey, TrailError> {
    let b = obj
        .get("bound")
        .and_then(Value::as_object)
        .ok_or_else(|| malformed(k, "missing object field bound"))?;
    match req_str(b, "kind", k)? {
        "inline" => {
            check_allowed_fields(b, &["kind", "step"], k)?;
            Ok(BoundKey::Inline(req_id(b, "step", StepName::new, k)?))
        }
        "shared" => {
            check_allowed_fields(b, &["kind", "name"], k)?;
            Ok(BoundKey::Shared(req_id(b, "name", BoundName::new, k)?))
        }
        other => Err(malformed(k, format!("unknown bound kind {other:?}"))),
    }
}

fn parse_t5a_more(kind: &str, obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    match kind {
        "case-data-recorded" => {
            check_allowed_fields(obj, &["case_id", "field", "mode", "value"], kind)?;
            let field = req_str(obj, "field", kind)?;
            if field.is_empty() {
                return Err(malformed(kind, "field must not be empty"));
            }
            let mode = match req_str(obj, "mode", kind)? {
                "set" => RecordMode::Set,
                "append" => RecordMode::Append,
                other => return Err(malformed(kind, format!("unknown mode {other:?}"))),
            };
            let value = obj
                .get("value")
                .cloned()
                .ok_or_else(|| malformed(kind, "missing value"))?;
            Ok(Fact::CaseDataRecorded {
                case_id: req_id(obj, "case_id", CaseId::new, kind)?,
                field: field.to_owned(),
                mode,
                value,
            })
        }
        "bound-limit-reached" => {
            check_allowed_fields(
                obj,
                &["case_id", "bound", "step", "limit", "owner_role"],
                kind,
            )?;
            let limit = obj
                .get("limit")
                .and_then(Value::as_u64)
                .and_then(BoundLimit::new)
                .ok_or_else(|| malformed(kind, "limit must be a positive safe integer"))?;
            Ok(Fact::BoundLimitReached {
                case_id: req_id(obj, "case_id", CaseId::new, kind)?,
                bound: parse_bound_key(obj, kind)?,
                step: req_id(obj, "step", StepName::new, kind)?,
                limit,
                owner_role: req_id(obj, "owner_role", RoleName::new, kind)?,
            })
        }
        "bound-resolved" => parse_bound_resolved(obj),
        _ => parse_child_ended(obj),
    }
}

fn parse_bound_resolved(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const K: &str = "bound-resolved";
    check_allowed_fields(obj, &["case_id", "bound", "step", "resolution", "note"], K)?;
    let resolution = match req_str(obj, "resolution", K)? {
        "hold" => BoundResolutionKind::Hold,
        "abort" => BoundResolutionKind::Abort,
        other => return Err(malformed(K, format!("unknown resolution {other:?}"))),
    };
    Ok(Fact::BoundResolved {
        case_id: req_id(obj, "case_id", CaseId::new, K)?,
        bound: parse_bound_key(obj, K)?,
        step: req_id(obj, "step", StepName::new, K)?,
        resolution,
        note: req_id(obj, "note", NonEmptyString::new, K)?,
    })
}

fn parse_child_ended(obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    const K: &str = "child-ended";
    check_allowed_fields(
        obj,
        &["parent_case_id", "child_case_id", "protocol", "outcome"],
        K,
    )?;
    let outcome = match req_str(obj, "outcome", K)? {
        "closed" => ChildEndOutcome::Closed,
        "cancelled" => ChildEndOutcome::Cancelled,
        other => return Err(malformed(K, format!("unknown outcome {other:?}"))),
    };
    Ok(Fact::ChildEnded {
        parent_case_id: req_id(obj, "parent_case_id", CaseId::new, K)?,
        child_case_id: req_id(obj, "child_case_id", CaseId::new, K)?,
        protocol: req_id(obj, "protocol", ProtocolName::new, K)?,
        outcome,
    })
}

fn with_opt(mut v: Value, key: &str, opt: Option<&str>) -> Value {
    if let (Some(s), Some(obj)) = (opt, v.as_object_mut()) {
        obj.insert(key.to_owned(), Value::String(s.to_owned()));
    }
    v
}

fn enc_bound(bound: &BoundKey) -> Value {
    match bound {
        BoundKey::Inline(step) => json!({ "kind": "inline", "step": step.as_str() }),
        BoundKey::Shared(name) => json!({ "kind": "shared", "name": name.as_str() }),
    }
}

fn enc_binding(binding: &SeatBinding) -> Value {
    match binding {
        SeatBinding::Case { case_id } => json!({ "kind": "case", "case_id": case_id.as_str() }),
        SeatBinding::Scope { scope } => json!({ "kind": "scope", "scope": scope.as_str() }),
        SeatBinding::All => json!({ "kind": "all" }),
    }
}

pub(super) fn encode_t5a_payload(fact: &Fact) -> Value {
    match fact {
        Fact::SeatBound {
            seat_id,
            role,
            binding,
        } => {
            json!({ "seat_id": seat_id.as_str(), "role": role.as_str(), "binding": enc_binding(binding) })
        }
        Fact::SeatClosed { seat_id } => json!({ "seat_id": seat_id.as_str() }),
        Fact::RoleAvailabilityChanged {
            role,
            available,
            reason,
        } => with_opt(
            json!({ "role": role.as_str(), "available": available }),
            "reason",
            reason.as_ref().map(NonEmptyString::as_str),
        ),
        Fact::AnswerRecorded {
            case_id,
            seat_id,
            role,
            shape,
            payload,
        } => json!({
            "case_id": case_id.as_str(), "seat_id": seat_id.as_str(),
            "role": role.as_str(), "shape": shape.as_str(), "payload": payload,
        }),
        Fact::CaseDataRecorded {
            case_id,
            field,
            mode,
            value,
        } => {
            let m = match mode {
                RecordMode::Set => "set",
                RecordMode::Append => "append",
            };
            json!({ "case_id": case_id.as_str(), "field": field, "mode": m, "value": value })
        }
        Fact::AuthorizationRecorded { .. } | Fact::MessageRecorded { .. } => enc_auth_msg(fact),
        Fact::BoundLimitReached { .. } | Fact::BoundResolved { .. } | Fact::ChildEnded { .. } => {
            encode_tail_t5a(fact)
        }
        Fact::CaseOpened { .. }
        | Fact::CheckObserved { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. } => Value::Null,
    }
}

fn enc_auth_msg(fact: &Fact) -> Value {
    if let Fact::AuthorizationRecorded {
        case_id,
        class,
        by_seat,
        by_role,
        on_behalf_of,
    } = fact
    {
        return with_opt(
            json!({ "case_id": case_id.as_str(), "class": class.as_str(), "by_seat": by_seat.as_str(), "by_role": by_role.as_str() }),
            "on_behalf_of",
            on_behalf_of.as_ref().map(RoleName::as_str),
        );
    }
    if let Fact::MessageRecorded {
        case_id,
        origin,
        from_role,
        to_role,
        message_kind,
        payload,
        rendered,
    } = fact
    {
        let o = match origin {
            MessageOrigin::DirectSeat { from_seat } => {
                json!({ "kind": "direct-seat", "from_seat": from_seat.as_str() })
            }
            MessageOrigin::StepEffect { step } => {
                json!({ "kind": "step-effect", "step": step.as_str() })
            }
        };
        return with_opt(
            json!({ "case_id": case_id.as_str(), "origin": o, "to_role": to_role.as_str(), "message_kind": message_kind.as_str(), "payload": payload, "rendered": rendered }),
            "from_role",
            from_role.as_ref().map(RoleName::as_str),
        );
    }
    Value::Null
}

fn encode_tail_t5a(fact: &Fact) -> Value {
    if let Fact::BoundLimitReached {
        case_id,
        bound,
        step,
        limit,
        owner_role,
    } = fact
    {
        return json!({
            "case_id": case_id.as_str(), "bound": enc_bound(bound),
            "step": step.as_str(), "limit": limit.get(), "owner_role": owner_role.as_str(),
        });
    }
    if let Fact::BoundResolved {
        case_id,
        bound,
        step,
        resolution,
        note,
    } = fact
    {
        return json!({
            "case_id": case_id.as_str(), "bound": enc_bound(bound),
            "step": step.as_str(), "resolution": resolution.as_str(), "note": note.as_str(),
        });
    }
    if let Fact::ChildEnded {
        parent_case_id,
        child_case_id,
        protocol,
        outcome,
    } = fact
    {
        return json!({
            "parent_case_id": parent_case_id.as_str(), "child_case_id": child_case_id.as_str(),
            "protocol": protocol.as_str(), "outcome": outcome.as_str(),
        });
    }
    Value::Null
}
