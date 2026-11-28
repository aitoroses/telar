use super::{
    AnswerShape, BoundResolution, BoundResolutionKind, ChildEndOutcome, Fact, MessageOrigin,
    OpenOrigin, TrailError, check_allowed_fields, malformed, opt_str, req_data_map, req_str,
};
use crate::protocol::{
    BoundKey, BoundLimit, BoundName, CaseId, ClassName, DataMap, ExactJson, JsonInteger,
    JsonNumber, MessageKindName, NonEmptyString, ProtocolName, RecordMode, RoleName, StepName,
};
use crate::seat::{SeatBinding, SeatId};
use core::fmt::Display;
use std::collections::BTreeMap;

macro_rules! ex {
    ($($k:expr => $v:expr),* $(,)?) => {
        ExactJson::Object(BTreeMap::from([$(($k.to_owned(), $v)),*]))
    };
}

fn s(v: &str) -> ExactJson {
    ExactJson::String(v.to_owned())
}

#[derive(Clone, Copy)]
struct Obj<'a>(&'a BTreeMap<String, ExactJson>, &'a str);

impl<'a> Obj<'a> {
    fn from(val: &'a ExactJson, kind: &'a str, what: &str) -> Result<Self, TrailError> {
        val.as_object()
            .map(|m| Self(m, kind))
            .ok_or_else(|| malformed(kind, format!("{what} must be an object")))
    }
    fn allow(self, keys: &[&str]) -> Result<(), TrailError> {
        check_allowed_fields(self.0, keys, self.1)
    }
    fn str(self, key: &str) -> Result<&'a str, TrailError> {
        req_str(self.0, key, self.1)
    }
    fn id<T, E: Display>(
        self,
        k: &str,
        f: impl FnOnce(&'a str) -> Result<T, E>,
    ) -> Result<T, TrailError> {
        f(self.str(k)?).map_err(|e| malformed(self.1, e.to_string()))
    }
    fn opt<T, E: Display>(
        self,
        k: &str,
        f: impl FnOnce(&'a str) -> Result<T, E>,
    ) -> Result<Option<T>, TrailError> {
        opt_str(self.0, k, self.1)?
            .map(|v| f(v).map_err(|e| malformed(self.1, e.to_string())))
            .transpose()
    }
    fn obj(self, k: &str) -> Result<Self, TrailError> {
        self.0
            .get(k)
            .and_then(ExactJson::as_object)
            .map(|v| Self(v, self.1))
            .ok_or_else(|| malformed(self.1, format!("missing object field {k}")))
    }
    fn map(self, k: &str) -> Result<DataMap, TrailError> {
        req_data_map(self.0, k, self.1)
    }
    fn pick<T: Copy>(self, k: &str, a: (&str, T), b: (&str, T)) -> Result<T, TrailError> {
        match self.str(k)? {
            v if v == a.0 => Ok(a.1),
            v if v == b.0 => Ok(b.1),
            v => Err(malformed(self.1, format!("unknown {k} {v:?}"))),
        }
    }
    fn kind_id<T, E: Display>(
        self,
        k: &str,
        f: impl FnOnce(&'a str) -> Result<T, E>,
    ) -> Result<T, TrailError> {
        self.allow(&["kind", k])?;
        self.id(k, f)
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

pub(super) fn parse_bound_resolution(value: &ExactJson) -> Result<BoundResolution, TrailError> {
    let o = Obj::from(value, "bound-resolution", "bound resolution")?;
    match o.str("_tag")? {
        "Hold" => o.allow(&["_tag", "rationale"]).and_then(|()| {
            Ok(BoundResolution::Hold {
                rationale: o.id("rationale", NonEmptyString::new)?,
            })
        }),
        "Abort" => o.allow(&["_tag", "reason"]).and_then(|()| {
            Ok(BoundResolution::Abort {
                reason: o.id("reason", NonEmptyString::new)?,
            })
        }),
        other => Err(malformed(o.1, format!("unknown resolution tag {other:?}"))),
    }
}

pub(super) fn parse_open_origin(
    raw: Option<&ExactJson>,
    parent: Option<&CaseId>,
) -> Result<OpenOrigin, TrailError> {
    let Some(val) = raw else {
        return Ok(OpenOrigin::External);
    };
    let o = Obj::from(val, "case-opened", "origin")?;
    match o.str("kind")? {
        "external" => o.allow(&["kind"]).map(|()| OpenOrigin::External),
        "child-effect" => {
            o.allow(&["kind", "parent_case_id", "parent_step"])?;
            let pid = o.id("parent_case_id", CaseId::new)?;
            if parent != Some(&pid) {
                return Err(malformed(o.1, "child-effect origin must match parent"));
            }
            Ok(OpenOrigin::ChildEffect {
                parent_case_id: pid,
                parent_step: o.id("parent_step", StepName::new)?,
            })
        }
        other => Err(malformed(o.1, format!("unknown origin kind {other:?}"))),
    }
}

pub(super) fn parse_t5a_fact(
    kind: &str,
    obj: &BTreeMap<String, ExactJson>,
) -> Result<Fact, TrailError> {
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
                .and_then(ExactJson::as_bool)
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
        "all" => b.allow(&["kind"]).map(|()| SeatBinding::All)?,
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
    let val = o.0.get("value").cloned();
    Ok(Fact::CaseDataRecorded {
        case_id: o.id("case_id", CaseId::new)?,
        field: field.to_owned(),
        mode: o.pick(
            "mode",
            ("set", RecordMode::Set),
            ("append", RecordMode::Append),
        )?,
        value: val.ok_or_else(|| malformed(o.1, "missing value"))?,
    })
}

fn parse_bound_limit(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["case_id", "bound", "step", "limit", "owner_role"])?;
    let lim =
        o.0.get("limit")
            .and_then(JsonInteger::from_exact)
            .and_then(BoundLimit::from_json_integer)
            .ok_or_else(|| malformed(o.1, "limit must be a positive safe integer"))?;
    Ok(Fact::BoundLimitReached {
        case_id: o.id("case_id", CaseId::new)?,
        bound: o.bound_key()?,
        step: o.id("step", StepName::new)?,
        limit: lim,
        owner_role: o.id("owner_role", RoleName::new)?,
    })
}

fn parse_bound_resolved(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["case_id", "bound", "step", "resolution", "note"])?;
    Ok(Fact::BoundResolved {
        case_id: o.id("case_id", CaseId::new)?,
        bound: o.bound_key()?,
        step: o.id("step", StepName::new)?,
        resolution: o.pick(
            "resolution",
            ("hold", BoundResolutionKind::Hold),
            ("abort", BoundResolutionKind::Abort),
        )?,
        note: o.id("note", NonEmptyString::new)?,
    })
}

fn parse_child_ended(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["parent_case_id", "child_case_id", "protocol", "outcome"])?;
    Ok(Fact::ChildEnded {
        parent_case_id: o.id("parent_case_id", CaseId::new)?,
        child_case_id: o.id("child_case_id", CaseId::new)?,
        protocol: o.id("protocol", ProtocolName::new)?,
        outcome: o.pick(
            "outcome",
            ("closed", ChildEndOutcome::Closed),
            ("cancelled", ChildEndOutcome::Cancelled),
        )?,
    })
}

pub(super) fn payload_pair(k1: &str, v1: &str, k2: &str, v2: &str) -> ExactJson {
    ex!(k1 => s(v1), k2 => s(v2))
}

pub(super) fn encode_open_origin(origin: &OpenOrigin) -> ExactJson {
    match origin {
        OpenOrigin::External => ex!("kind" => s("external")),
        OpenOrigin::ChildEffect {
            parent_case_id: p,
            parent_step: st,
        } => {
            ex!("kind" => s("child-effect"), "parent_case_id" => s(p.as_str()), "parent_step" => s(st.as_str()))
        }
    }
}

fn with_opt(mut v: ExactJson, key: &str, opt: Option<&str>) -> ExactJson {
    if let (Some(val), ExactJson::Object(obj)) = (opt, &mut v) {
        obj.insert(key.to_owned(), s(val));
    }
    v
}

fn enc_bound(bound: &BoundKey) -> ExactJson {
    match bound {
        BoundKey::Inline(st) => payload_pair("kind", "inline", "step", st.as_str()),
        BoundKey::Shared(n) => payload_pair("kind", "shared", "name", n.as_str()),
    }
}

fn enc_binding(binding: &SeatBinding) -> ExactJson {
    match binding {
        SeatBinding::Case { case_id } => payload_pair("kind", "case", "case_id", case_id.as_str()),
        SeatBinding::Scope { scope } => payload_pair("kind", "scope", "scope", scope.as_str()),
        SeatBinding::All => ex!("kind" => s("all")),
    }
}

pub(super) fn encode_t5a_payload(fact: &Fact) -> ExactJson {
    if let Fact::SeatBound {
        seat_id: sid,
        role: r,
        binding,
    } = fact
    {
        return ex!("seat_id" => s(sid.as_str()), "role" => s(r.as_str()), "binding" => enc_binding(binding));
    }
    if let Fact::SeatClosed { seat_id: sid } = fact {
        return ex!("seat_id" => s(sid.as_str()));
    }
    if let Fact::RoleAvailabilityChanged {
        role: r,
        available: a,
        reason,
    } = fact
    {
        let base = ex!("role" => s(r.as_str()), "available" => ExactJson::Bool(*a));
        return with_opt(base, "reason", reason.as_ref().map(NonEmptyString::as_str));
    }
    if let Fact::AnswerRecorded {
        case_id: c,
        seat_id: sid,
        role: r,
        shape: sh,
        payload,
    } = fact
    {
        return ex!("case_id" => s(c.as_str()), "seat_id" => s(sid.as_str()), "role" => s(r.as_str()), "shape" => s(sh.as_str()), "payload" => ExactJson::Object(payload.clone()));
    }
    if let Fact::AuthorizationRecorded {
        case_id: c,
        class: cl,
        by_seat: bs,
        by_role: br,
        on_behalf_of: ob,
    } = fact
    {
        let base = ex!("case_id" => s(c.as_str()), "class" => s(cl.as_str()), "by_seat" => s(bs.as_str()), "by_role" => s(br.as_str()));
        return with_opt(base, "on_behalf_of", ob.as_ref().map(RoleName::as_str));
    }
    encode_msg_or_state(fact)
}

fn encode_msg_or_state(fact: &Fact) -> ExactJson {
    if let Fact::MessageRecorded {
        case_id: c,
        origin,
        from_role: fr,
        to_role: tr,
        message_kind: mk,
        payload,
        rendered: rd,
    } = fact
    {
        let orig = match origin {
            MessageOrigin::DirectSeat { from_seat: f } => {
                payload_pair("kind", "direct-seat", "from_seat", f.as_str())
            }
            MessageOrigin::StepEffect { step: st } => {
                payload_pair("kind", "step-effect", "step", st.as_str())
            }
        };
        let base = ex!("case_id" => s(c.as_str()), "origin" => orig, "to_role" => s(tr.as_str()), "message_kind" => s(mk.as_str()), "payload" => ExactJson::Object(payload.clone()), "rendered" => s(rd));
        return with_opt(base, "from_role", fr.as_ref().map(RoleName::as_str));
    }
    encode_data_or_bound(fact)
}

fn encode_data_or_bound(fact: &Fact) -> ExactJson {
    if let Fact::CaseDataRecorded {
        case_id: c,
        field: f,
        mode,
        value,
    } = fact
    {
        let m = match mode {
            RecordMode::Set => "set",
            RecordMode::Append => "append",
        };
        return ex!("case_id" => s(c.as_str()), "field" => s(f), "mode" => s(m), "value" => value.clone());
    }
    if let Fact::BoundLimitReached {
        case_id: c,
        bound,
        step: st,
        limit,
        owner_role: o,
    } = fact
    {
        return ex!("case_id" => s(c.as_str()), "bound" => enc_bound(bound), "step" => s(st.as_str()), "limit" => ExactJson::Number(JsonNumber::from_json_integer(limit.as_json_integer())), "owner_role" => s(o.as_str()));
    }
    if let Fact::BoundResolved {
        case_id: c,
        bound,
        step: st,
        resolution: r,
        note: n,
    } = fact
    {
        return ex!("case_id" => s(c.as_str()), "bound" => enc_bound(bound), "step" => s(st.as_str()), "resolution" => s(r.as_str()), "note" => s(n.as_str()));
    }
    if let Fact::ChildEnded {
        parent_case_id: p,
        child_case_id: c,
        protocol: pr,
        outcome: o,
    } = fact
    {
        return ex!("parent_case_id" => s(p.as_str()), "child_case_id" => s(c.as_str()), "protocol" => s(pr.as_str()), "outcome" => s(o.as_str()));
    }
    ExactJson::Null
}
