use super::{
    AnswerShape, BoundResolution, BoundResolutionKind, ChildEndOutcome, Fact, MessageOrigin,
    OpenOrigin, TrailError, check_allowed_fields, malformed, opt_str, req_data_map, req_str,
};
use crate::protocol::{
    BoundKey, BoundLimit, BoundName, CaseId, ClassName, DataMap, MessageKindName, NonEmptyString,
    ProtocolName, RecordMode, RoleName, StepName,
};
use crate::seat::{SeatBinding, SeatId};
use core::fmt::Display;
use serde::Deserialize;
use serde_json::{Map, Value, from_value, json};

#[derive(Deserialize)]
#[serde(tag = "_tag", deny_unknown_fields)]
enum StoredBoundResolution {
    Hold { rationale: NonEmptyString },
    Abort { reason: NonEmptyString },
}

#[derive(Clone, Copy)]
struct Obj<'a>(&'a Map<String, Value>, &'a str);

impl<'a> Obj<'a> {
    fn allow(self, keys: &[&str]) -> Result<(), TrailError> {
        check_allowed_fields(self.0, keys, self.1)
    }
    fn str(self, key: &str) -> Result<&'a str, TrailError> {
        req_str(self.0, key, self.1)
    }
    fn id<T, E: Display>(
        self,
        key: &str,
        f: impl FnOnce(&'a str) -> Result<T, E>,
    ) -> Result<T, TrailError> {
        f(self.str(key)?).map_err(|e| malformed(self.1, e.to_string()))
    }
    fn opt<T, E: Display>(
        self,
        key: &str,
        f: impl FnOnce(&'a str) -> Result<T, E>,
    ) -> Result<Option<T>, TrailError> {
        opt_str(self.0, key, self.1)?
            .map(|s| f(s).map_err(|e| malformed(self.1, e.to_string())))
            .transpose()
    }
    fn obj(self, key: &str) -> Result<Self, TrailError> {
        let m = self.0.get(key).and_then(Value::as_object);
        m.map(|v| Self(v, self.1))
            .ok_or_else(|| malformed(self.1, format!("missing object field {key}")))
    }
    fn map(self, key: &str) -> Result<DataMap, TrailError> {
        req_data_map(self.0, key, self.1)
    }
    fn pick<T: Copy>(self, key: &str, pairs: &[(&str, T)]) -> Result<T, TrailError> {
        let s = self.str(key)?;
        pairs
            .iter()
            .find_map(|&(k, v)| (k == s).then_some(v))
            .ok_or_else(|| malformed(self.1, format!("unknown {key} {s:?}")))
    }
    fn kind_id<T, E: Display>(
        self,
        key: &str,
        f: impl FnOnce(&'a str) -> Result<T, E>,
    ) -> Result<T, TrailError> {
        self.allow(&["kind", key])?;
        self.id(key, f)
    }
    fn bound_key(self) -> Result<BoundKey, TrailError> {
        let b = self.obj("bound")?;
        match b.str("kind")? {
            "inline" => Ok(BoundKey::Inline(b.kind_id("step", StepName::new)?)),
            "shared" => Ok(BoundKey::Shared(b.kind_id("name", BoundName::new)?)),
            other => Err(malformed(self.1, format!("unknown bound kind {other:?}"))),
        }
    }
}

pub(super) fn parse_bound_resolution(value: &Value) -> Result<BoundResolution, TrailError> {
    let raw: StoredBoundResolution =
        from_value(value.clone()).map_err(|e| malformed("bound-resolution", e.to_string()))?;
    Ok(match raw {
        StoredBoundResolution::Hold { rationale } => BoundResolution::Hold { rationale },
        StoredBoundResolution::Abort { reason } => BoundResolution::Abort { reason },
    })
}

pub(super) fn parse_open_origin(
    raw: Option<&Value>,
    parent: Option<&CaseId>,
) -> Result<OpenOrigin, TrailError> {
    const K: &str = "case-opened";
    let Some(val) = raw else {
        return Ok(OpenOrigin::External);
    };
    let o = val
        .as_object()
        .map(|m| Obj(m, K))
        .ok_or_else(|| malformed(K, "origin must be an object"))?;
    match o.str("kind")? {
        "external" => {
            o.allow(&["kind"])?;
            Ok(OpenOrigin::External)
        }
        "child-effect" => {
            o.allow(&["kind", "parent_case_id", "parent_step"])?;
            let pid = o.id("parent_case_id", CaseId::new)?;
            if parent != Some(&pid) {
                return Err(malformed(K, "child-effect origin must match parent"));
            }
            Ok(OpenOrigin::ChildEffect {
                parent_case_id: pid,
                parent_step: o.id("parent_step", StepName::new)?,
            })
        }
        other => Err(malformed(K, format!("unknown origin kind {other:?}"))),
    }
}

pub(super) fn parse_t5a_fact(kind: &str, obj: &Map<String, Value>) -> Result<Fact, TrailError> {
    let o = Obj(obj, kind);
    match kind {
        "seat-bound" => parse_seat_bound(o),
        "seat-closed" => {
            o.allow(&["seat_id"])?;
            Ok(Fact::SeatClosed {
                seat_id: o.id("seat_id", SeatId::new)?,
            })
        }
        "role-availability-changed" => {
            o.allow(&["role", "available", "reason"])?;
            let available = obj
                .get("available")
                .and_then(Value::as_bool)
                .ok_or_else(|| malformed(kind, "missing bool available"))?;
            Ok(Fact::RoleAvailabilityChanged {
                role: o.id("role", RoleName::new)?,
                available,
                reason: o.opt("reason", NonEmptyString::new)?,
            })
        }
        "answer-recorded" => {
            o.allow(&["case_id", "seat_id", "role", "shape", "payload"])?;
            Ok(Fact::AnswerRecorded {
                case_id: o.id("case_id", CaseId::new)?,
                seat_id: o.id("seat_id", SeatId::new)?,
                role: o.id("role", RoleName::new)?,
                shape: AnswerShape::parse(o.str("shape")?)?,
                payload: o.map("payload")?,
            })
        }
        "authorization-recorded" => {
            o.allow(&["case_id", "class", "by_seat", "by_role", "on_behalf_of"])?;
            Ok(Fact::AuthorizationRecorded {
                case_id: o.id("case_id", CaseId::new)?,
                class: o.id("class", ClassName::new)?,
                by_seat: o.id("by_seat", SeatId::new)?,
                by_role: o.id("by_role", RoleName::new)?,
                on_behalf_of: o.opt("on_behalf_of", RoleName::new)?,
            })
        }
        "message-recorded" => parse_message(o),
        "case-data-recorded" => parse_case_data(o),
        "bound-limit-reached" => parse_bound_limit(o),
        "bound-resolved" => parse_bound_resolved(o),
        "child-ended" => parse_child_ended(o),
        other => Err(TrailError::UnknownFactKind {
            kind: other.to_owned(),
        }),
    }
}

fn parse_seat_bound(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["seat_id", "role", "binding"])?;
    let b = o.obj("binding")?;
    let binding = match b.str("kind")? {
        "case" => SeatBinding::Case {
            case_id: b.kind_id("case_id", CaseId::new)?,
        },
        "scope" => SeatBinding::Scope {
            scope: b.kind_id("scope", NonEmptyString::new)?,
        },
        "all" => {
            b.allow(&["kind"])?;
            SeatBinding::All
        }
        other => return Err(malformed(o.1, format!("unknown binding kind {other:?}"))),
    };
    Ok(Fact::SeatBound {
        seat_id: o.id("seat_id", SeatId::new)?,
        role: o.id("role", RoleName::new)?,
        binding,
    })
}

fn parse_message(o: Obj<'_>) -> Result<Fact, TrailError> {
    let ks = [
        "case_id",
        "origin",
        "from_role",
        "to_role",
        "message_kind",
        "payload",
        "rendered",
    ];
    o.allow(&ks)?;
    let orig = o.obj("origin")?;
    let origin = match orig.str("kind")? {
        "direct-seat" => MessageOrigin::DirectSeat {
            from_seat: orig.kind_id("from_seat", SeatId::new)?,
        },
        "step-effect" => MessageOrigin::StepEffect {
            step: orig.kind_id("step", StepName::new)?,
        },
        other => return Err(malformed(o.1, format!("unknown message origin {other:?}"))),
    };
    Ok(Fact::MessageRecorded {
        case_id: o.id("case_id", CaseId::new)?,
        origin,
        from_role: o.opt("from_role", RoleName::new)?,
        to_role: o.id("to_role", RoleName::new)?,
        message_kind: o.id("message_kind", MessageKindName::new)?,
        payload: o.map("payload")?,
        rendered: o.str("rendered")?.to_owned(),
    })
}

fn parse_case_data(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["case_id", "field", "mode", "value"])?;
    let field = o.str("field")?;
    if field.is_empty() {
        return Err(malformed(o.1, "field must not be empty"));
    }
    let pairs = &[("set", RecordMode::Set), ("append", RecordMode::Append)];
    let value =
        o.0.get("value")
            .cloned()
            .ok_or_else(|| malformed(o.1, "missing value"))?;
    Ok(Fact::CaseDataRecorded {
        case_id: o.id("case_id", CaseId::new)?,
        field: field.to_owned(),
        mode: o.pick("mode", pairs)?,
        value,
    })
}

fn parse_bound_limit(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["case_id", "bound", "step", "limit", "owner_role"])?;
    let limit =
        o.0.get("limit")
            .and_then(Value::as_u64)
            .and_then(BoundLimit::new);
    Ok(Fact::BoundLimitReached {
        case_id: o.id("case_id", CaseId::new)?,
        bound: o.bound_key()?,
        step: o.id("step", StepName::new)?,
        limit: limit.ok_or_else(|| malformed(o.1, "limit must be a positive safe integer"))?,
        owner_role: o.id("owner_role", RoleName::new)?,
    })
}

fn parse_bound_resolved(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["case_id", "bound", "step", "resolution", "note"])?;
    let p = &[
        ("hold", BoundResolutionKind::Hold),
        ("abort", BoundResolutionKind::Abort),
    ];
    Ok(Fact::BoundResolved {
        case_id: o.id("case_id", CaseId::new)?,
        bound: o.bound_key()?,
        step: o.id("step", StepName::new)?,
        resolution: o.pick("resolution", p)?,
        note: o.id("note", NonEmptyString::new)?,
    })
}

fn parse_child_ended(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["parent_case_id", "child_case_id", "protocol", "outcome"])?;
    let pairs = &[
        ("closed", ChildEndOutcome::Closed),
        ("cancelled", ChildEndOutcome::Cancelled),
    ];
    Ok(Fact::ChildEnded {
        parent_case_id: o.id("parent_case_id", CaseId::new)?,
        child_case_id: o.id("child_case_id", CaseId::new)?,
        protocol: o.id("protocol", ProtocolName::new)?,
        outcome: o.pick("outcome", pairs)?,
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

pub(super) fn encode_message(fact: &Fact) -> Value {
    let Fact::MessageRecorded {
        case_id,
        origin,
        from_role,
        to_role,
        message_kind,
        payload,
        rendered,
    } = fact
    else {
        return Value::Null;
    };
    let orig = match origin {
        MessageOrigin::DirectSeat { from_seat } => {
            json!({ "kind": "direct-seat", "from_seat": from_seat.as_str() })
        }
        MessageOrigin::StepEffect { step } => {
            json!({ "kind": "step-effect", "step": step.as_str() })
        }
    };
    with_opt(
        json!({ "case_id": case_id.as_str(), "origin": orig, "to_role": to_role.as_str(), "message_kind": message_kind.as_str(), "payload": payload, "rendered": rendered }),
        "from_role",
        from_role.as_ref().map(RoleName::as_str),
    )
}

pub(super) fn encode_seat_or_decision(fact: &Fact) -> Value {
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
        } => {
            json!({ "case_id": case_id.as_str(), "seat_id": seat_id.as_str(), "role": role.as_str(), "shape": shape.as_str(), "payload": payload })
        }
        Fact::AuthorizationRecorded {
            case_id,
            class,
            by_seat,
            by_role,
            on_behalf_of,
        } => with_opt(
            json!({ "case_id": case_id.as_str(), "class": class.as_str(), "by_seat": by_seat.as_str(), "by_role": by_role.as_str() }),
            "on_behalf_of",
            on_behalf_of.as_ref().map(RoleName::as_str),
        ),
        Fact::CaseOpened { .. }
        | Fact::CheckObserved { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::MessageRecorded { .. }
        | Fact::CaseDataRecorded { .. }
        | Fact::BoundLimitReached { .. }
        | Fact::BoundResolved { .. }
        | Fact::ChildEnded { .. } => Value::Null,
    }
}

pub(super) fn encode_data_or_bound(fact: &Fact) -> Value {
    match fact {
        Fact::CaseDataRecorded {
            case_id,
            field,
            mode,
            value,
        } => json!({
            "case_id": case_id.as_str(), "field": field,
            "mode": match mode { RecordMode::Set => "set", RecordMode::Append => "append" },
            "value": value,
        }),
        Fact::BoundLimitReached {
            case_id,
            bound,
            step,
            limit,
            owner_role,
        } => {
            json!({ "case_id": case_id.as_str(), "bound": enc_bound(bound), "step": step.as_str(), "limit": limit.get(), "owner_role": owner_role.as_str() })
        }
        Fact::BoundResolved {
            case_id,
            bound,
            step,
            resolution,
            note,
        } => {
            json!({ "case_id": case_id.as_str(), "bound": enc_bound(bound), "step": step.as_str(), "resolution": resolution.as_str(), "note": note.as_str() })
        }
        Fact::ChildEnded {
            parent_case_id,
            child_case_id,
            protocol,
            outcome,
        } => {
            json!({ "parent_case_id": parent_case_id.as_str(), "child_case_id": child_case_id.as_str(), "protocol": protocol.as_str(), "outcome": outcome.as_str() })
        }
        Fact::CaseOpened { .. }
        | Fact::CheckObserved { .. }
        | Fact::StepTaken { .. }
        | Fact::CaseClosed { .. }
        | Fact::CaseCancelled { .. }
        | Fact::SeatBound { .. }
        | Fact::SeatClosed { .. }
        | Fact::RoleAvailabilityChanged { .. }
        | Fact::AnswerRecorded { .. }
        | Fact::AuthorizationRecorded { .. }
        | Fact::MessageRecorded { .. } => Value::Null,
    }
}
