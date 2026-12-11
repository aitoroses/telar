use super::evidence::parse_evidence_refs;
use super::{
    AnswerShape, Attempt, BoundResolution, BoundResolutionKind, ChildEndOutcome, EvidenceRef, Fact,
    FactId, MessageDelivery, MessageOrigin, OpenOrigin, SourceEvent, TrailError,
    check_allowed_fields, malformed, opt_str, req_data_map, req_str,
};
use crate::protocol::{
    BoundKey, BoundLimit, BoundName, CaseId, ClassName, DataMap, ExactJson, FieldName, JsonInteger,
    JsonNumber, LabelKey, LabelValue, MessageKindName, NonEmptyString, ProtocolName, RecordMode,
    RoleName, SlotLimit, SlotName, StepName,
};
use crate::seat::{LEGACY_SCOPE_FIELD, SeatHolder, SeatId, SeatIdentity, SeatKey, SeatLabels};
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
pub(super) struct Obj<'a>(
    pub(super) &'a BTreeMap<String, ExactJson>,
    pub(super) &'a str,
);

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
        "ack-missed" => {
            o.allow(&["kind", "message", "attempt"])?;
            Ok(OpenOrigin::AckMissed {
                message: o.id("message", FactId::new)?,
                attempt: parse_attempt(o)?,
            })
        }
        "child-effect" => {
            o.allow(&["kind", "parent_case_id", "parent_step"])?;
            if parent.is_none() {
                return Err(malformed(o.1, "child-effect origin requires a parent"));
            }
            Ok(OpenOrigin::ChildEffect {
                parent_case_id: o.id("parent_case_id", CaseId::new)?,
                parent_step: o.id("parent_step", StepName::new)?,
            })
        }
        "source" => {
            o.allow(&["kind", "instance", "source", "key", "at"])?;
            Ok(OpenOrigin::Source(SourceEvent {
                instance: o.id("instance", NonEmptyString::new)?,
                source: o.id("source", NonEmptyString::new)?,
                key: o.id("key", NonEmptyString::new)?,
                at: o.id("at", NonEmptyString::new)?,
            }))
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
        "role-availability-changed" => parse_role_availability(o),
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
        "authorization-recorded" => parse_authorization(o),
        "message-recorded" => parse_message(o),
        "message-delivered" => parse_message_delivered(o),
        "message-withheld" => parse_message_withheld(o),
        "case-data-recorded" => parse_case_data(o),
        "bound-limit-reached" => parse_bound_limit(o),
        "bound-resolved" => parse_bound_resolved(o),
        "child-ended" => parse_child_ended(o),
        other => Err(TrailError::UnknownFactKind {
            kind: other.to_owned(),
        }),
    }
}

fn parse_authorization(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&[
        "case_id",
        "class",
        "by_seat",
        "by_role",
        "on_behalf_of",
        "evidence",
    ])?;
    let evidence = match o.0.get("evidence") {
        None => Vec::new(),
        Some(raw) => parse_evidence_refs(raw, o.1, "evidence")?,
    };
    Ok(Fact::AuthorizationRecorded {
        case_id: o.id("case_id", CaseId::new)?,
        class: o.id("class", ClassName::new)?,
        by_seat: o.id("by_seat", SeatId::new)?,
        by_role: o.id("by_role", RoleName::new)?,
        on_behalf_of: o.opt("on_behalf_of", RoleName::new)?,
        evidence,
    })
}

fn parse_role_availability(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["role", "available", "reason"])?;
    let available =
        o.0.get("available")
            .and_then(ExactJson::as_bool)
            .ok_or_else(|| malformed(o.1, "missing bool available"))?;
    Ok(Fact::RoleAvailabilityChanged {
        role: o.id("role", RoleName::new)?,
        available,
        reason: o.opt("reason", NonEmptyString::new)?,
    })
}

fn parse_seat_bound(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["seat_id", "role", "binding", "labels", "holder", "identity"])?;
    let b = o.obj("binding")?;
    let binding = match b.str("kind")? {
        "case" => SeatKey::Case {
            case_id: b.kind_id("case_id", CaseId::new)?,
        },
        "all" => b.allow(&["kind"]).map(|()| SeatKey::All)?,
        "field" => {
            b.allow(&["kind", "field", "value"])?;
            SeatKey::Field {
                field: b.id("field", FieldName::new)?,
                value: b.id("value", NonEmptyString::new)?,
            }
        }
        "ancestor" => {
            b.allow(&["kind", "protocol", "case_id"])?;
            SeatKey::Ancestor {
                protocol: b.id("protocol", ProtocolName::new)?,
                case_id: b.id("case_id", CaseId::new)?,
            }
        }
        "scope" => SeatKey::Field {
            field: FieldName::new(LEGACY_SCOPE_FIELD).map_err(|e| malformed(o.1, e.to_string()))?,
            value: b.kind_id("scope", NonEmptyString::new)?,
        },
        other => return Err(malformed(o.1, format!("unknown binding kind {other:?}"))),
    };
    Ok(Fact::SeatBound {
        seat_id: o.id("seat_id", SeatId::new)?,
        role: o.id("role", RoleName::new)?,
        binding,
        labels: parse_seat_labels(o)?,
        holder: parse_seat_holder(o)?,
        identity: parse_seat_identity(o)?,
    })
}

fn parse_seat_identity(o: Obj<'_>) -> Result<Option<SeatIdentity>, TrailError> {
    if !o.0.contains_key("identity") {
        return Ok(None);
    }
    let identity = o.obj("identity")?;
    identity.allow(&["env", "value"])?;
    Ok(Some(SeatIdentity {
        env: identity.id("env", NonEmptyString::new)?,
        value: identity.id("value", NonEmptyString::new)?,
    }))
}

fn parse_seat_holder(o: Obj<'_>) -> Result<SeatHolder, TrailError> {
    if !o.0.contains_key("holder") {
        return Ok(SeatHolder::new());
    }
    let holder = o.obj("holder")?;
    if holder.0.is_empty() {
        return Err(malformed(o.1, "holder must not be empty when present"));
    }
    holder
        .0
        .keys()
        .map(|key| {
            Ok((
                NonEmptyString::new(key.as_str()).map_err(|e| malformed(o.1, e.to_string()))?,
                holder.id(key, NonEmptyString::new)?,
            ))
        })
        .collect()
}

fn parse_seat_labels(o: Obj<'_>) -> Result<SeatLabels, TrailError> {
    if !o.0.contains_key("labels") {
        return Ok(SeatLabels::new());
    }
    let labels = o.obj("labels")?;
    labels
        .0
        .keys()
        .map(|key| {
            Ok((
                LabelKey::new(key).map_err(|e| malformed(o.1, e.to_string()))?,
                labels.id(key, LabelValue::new)?,
            ))
        })
        .collect()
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
        "system" => MessageOrigin::System,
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

pub(super) fn encode_attempt(attempt: Attempt) -> ExactJson {
    ExactJson::Number(JsonNumber::from_json_integer(
        JsonInteger::from_i64(i64::from(attempt.get())).unwrap_or(JsonInteger::ONE),
    ))
}

pub(super) fn parse_attempt(o: Obj<'_>) -> Result<Attempt, TrailError> {
    o.0.get("attempt")
        .and_then(Attempt::from_exact)
        .ok_or_else(|| malformed(o.1, "attempt must be a positive 32-bit integer"))
}

fn parse_message_delivered(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["case_id", "message", "seat_id", "attempt"])?;
    Ok(Fact::MessageDelivered(MessageDelivery::from_stored(
        o.id("case_id", CaseId::new)?,
        o.id("message", FactId::new)?,
        o.id("seat_id", SeatId::new)?,
        parse_attempt(o)?,
    )))
}

fn parse_message_withheld(o: Obj<'_>) -> Result<Fact, TrailError> {
    o.allow(&["case_id", "message", "seat_id", "attempt", "reason"])?;
    Ok(Fact::MessageWithheld {
        case_id: o.id("case_id", CaseId::new)?,
        message: o.id("message", FactId::new)?,
        seat_id: o.id("seat_id", SeatId::new)?,
        attempt: parse_attempt(o)?,
        reason: o.id("reason", NonEmptyString::new)?,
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
        OpenOrigin::AckMissed { message, attempt } => {
            ex!("kind" => s("ack-missed"), "message" => s(message.as_str()), "attempt" => encode_attempt(*attempt))
        }
        OpenOrigin::Source(event) => {
            ex!("kind" => s("source"), "instance" => s(event.instance.as_str()), "source" => s(event.source.as_str()), "key" => s(event.key.as_str()), "at" => s(event.at.as_str()))
        }
    }
}

fn insert_opt(map: &mut BTreeMap<String, ExactJson>, key: &str, opt: Option<&str>) {
    if let Some(val) = opt {
        map.insert(key.to_owned(), s(val));
    }
}

fn enc_bound(bound: &BoundKey) -> ExactJson {
    match bound {
        BoundKey::Inline(st) => payload_pair("kind", "inline", "step", st.as_str()),
        BoundKey::Shared(n) => payload_pair("kind", "shared", "name", n.as_str()),
    }
}

fn enc_binding(binding: &SeatKey) -> ExactJson {
    match binding {
        SeatKey::Case { case_id } => payload_pair("kind", "case", "case_id", case_id.as_str()),
        SeatKey::All => ex!("kind" => s("all")),
        SeatKey::Field { field, value } => {
            ex!("kind" => s("field"), "field" => s(field.as_str()), "value" => s(value.as_str()))
        }
        SeatKey::Ancestor { protocol, case_id } => ex!(
            "kind" => s("ancestor"),
            "protocol" => s(protocol.as_str()),
            "case_id" => s(case_id.as_str())
        ),
    }
}

fn insert_strings<'a>(
    map: &mut BTreeMap<String, ExactJson>,
    key: &str,
    pairs: impl Iterator<Item = (&'a str, &'a str)>,
) {
    let body: BTreeMap<String, ExactJson> = pairs.map(|(k, v)| (k.to_owned(), s(v))).collect();
    if !body.is_empty() {
        map.insert(key.to_owned(), ExactJson::Object(body));
    }
}

fn write_seat_bound(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    let Fact::SeatBound {
        seat_id: sid,
        role: r,
        binding,
        labels,
        holder,
        identity,
    } = fact
    else {
        return;
    };
    map.insert("seat_id".to_owned(), s(sid.as_str()));
    map.insert("role".to_owned(), s(r.as_str()));
    map.insert("binding".to_owned(), enc_binding(binding));
    let labels = labels.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    insert_strings(map, "labels", labels);
    let holder = holder.iter().map(|(k, v)| (k.as_str(), v.as_str()));
    insert_strings(map, "holder", holder);
    if let Some(identity) = identity {
        let pair = [
            ("env", identity.env.as_str()),
            ("value", identity.value.as_str()),
        ];
        insert_strings(map, "identity", pair.into_iter());
    }
}

pub(super) fn write_t5a_fields(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    if let Fact::SeatBound { .. } = fact {
        write_seat_bound(fact, map);
        return;
    }
    if let Fact::SeatClosed { seat_id: sid } = fact {
        map.insert("seat_id".to_owned(), s(sid.as_str()));
        return;
    }
    if let Fact::RoleAvailabilityChanged {
        role: r,
        available: a,
        reason,
    } = fact
    {
        map.insert("role".to_owned(), s(r.as_str()));
        map.insert("available".to_owned(), ExactJson::Bool(*a));
        insert_opt(map, "reason", reason.as_ref().map(NonEmptyString::as_str));
        return;
    }
    if let Fact::AnswerRecorded {
        case_id: c,
        seat_id: sid,
        role: r,
        shape: sh,
        payload,
    } = fact
    {
        map.insert("case_id".to_owned(), s(c.as_str()));
        map.insert("seat_id".to_owned(), s(sid.as_str()));
        map.insert("role".to_owned(), s(r.as_str()));
        map.insert("shape".to_owned(), s(sh.as_str()));
        map.insert("payload".to_owned(), ExactJson::Object(payload.clone()));
        return;
    }
    write_t5a_more(fact, map);
}

fn write_authorization(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) -> bool {
    let Fact::AuthorizationRecorded {
        case_id: c,
        class: cl,
        by_seat: bs,
        by_role: br,
        on_behalf_of: ob,
        evidence,
    } = fact
    else {
        return false;
    };
    map.insert("case_id".to_owned(), s(c.as_str()));
    map.insert("class".to_owned(), s(cl.as_str()));
    map.insert("by_seat".to_owned(), s(bs.as_str()));
    map.insert("by_role".to_owned(), s(br.as_str()));
    insert_opt(map, "on_behalf_of", ob.as_ref().map(RoleName::as_str));
    if !evidence.is_empty() {
        let items = evidence.iter().map(EvidenceRef::to_exact_json).collect();
        map.insert("evidence".to_owned(), ExactJson::Array(items));
    }
    true
}

fn write_t5a_more(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    if write_authorization(fact, map) {
        return;
    }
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
            MessageOrigin::System => {
                ExactJson::Object(BTreeMap::from([(String::from("kind"), s("system"))]))
            }
        };
        map.insert("case_id".to_owned(), s(c.as_str()));
        map.insert("origin".to_owned(), orig);
        map.insert("to_role".to_owned(), s(tr.as_str()));
        map.insert("message_kind".to_owned(), s(mk.as_str()));
        map.insert("payload".to_owned(), ExactJson::Object(payload.clone()));
        map.insert("rendered".to_owned(), s(rd));
        insert_opt(map, "from_role", fr.as_ref().map(RoleName::as_str));
        return;
    }
    write_t5a_tail(fact, map);
}

fn write_t5a_tail(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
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
        map.insert("case_id".to_owned(), s(c.as_str()));
        map.insert("field".to_owned(), s(f));
        map.insert("mode".to_owned(), s(m));
        map.insert("value".to_owned(), value.clone());
        return;
    }
    if let Fact::BoundLimitReached {
        case_id: c,
        bound,
        step: st,
        limit,
        owner_role: o,
    } = fact
    {
        map.insert("case_id".to_owned(), s(c.as_str()));
        map.insert("bound".to_owned(), enc_bound(bound));
        map.insert("step".to_owned(), s(st.as_str()));
        map.insert(
            "limit".to_owned(),
            ExactJson::Number(JsonNumber::from_json_integer(limit.as_json_integer())),
        );
        map.insert("owner_role".to_owned(), s(o.as_str()));
        return;
    }
    write_t5a_end(fact, map);
}

fn write_t5a_end(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    if let Fact::BoundResolved {
        case_id: c,
        bound,
        step: st,
        resolution: r,
        note: n,
    } = fact
    {
        map.insert("case_id".to_owned(), s(c.as_str()));
        map.insert("bound".to_owned(), enc_bound(bound));
        map.insert("step".to_owned(), s(st.as_str()));
        map.insert("resolution".to_owned(), s(r.as_str()));
        map.insert("note".to_owned(), s(n.as_str()));
        return;
    }
    if let Fact::ChildEnded {
        parent_case_id: p,
        child_case_id: c,
        protocol: pr,
        outcome: o,
    } = fact
    {
        map.insert("parent_case_id".to_owned(), s(p.as_str()));
        map.insert("child_case_id".to_owned(), s(c.as_str()));
        map.insert("protocol".to_owned(), s(pr.as_str()));
        map.insert("outcome".to_owned(), s(o.as_str()));
        return;
    }
    if let Fact::SpecAdopted {
        previous,
        roster,
        slots,
    } = fact
    {
        map.insert("previous".to_owned(), s(previous.as_str()));
        map.insert("roster".to_owned(), s(roster.as_str()));
        write_adoption_slots(slots, map);
        return;
    }
    if let Fact::CaseMoved { .. } = fact {
        write_case_moved(fact, map);
        return;
    }
    write_delivery_fields(fact, map);
}

fn write_adoption_slots(
    slots: &BTreeMap<SlotName, SlotLimit>,
    map: &mut BTreeMap<String, ExactJson>,
) {
    if slots.is_empty() {
        return;
    }
    let encoded = slots
        .iter()
        .map(|(name, limit)| {
            (
                name.as_str().to_owned(),
                ExactJson::Number(JsonNumber::from_json_integer(limit.as_json_integer())),
            )
        })
        .collect();
    map.insert("slots".to_owned(), ExactJson::Object(encoded));
}

fn write_case_moved(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    let Fact::CaseMoved {
        case_id,
        from,
        to,
        upcast,
    } = fact
    else {
        return;
    };
    map.insert("case_id".to_owned(), s(case_id.as_str()));
    map.insert("from".to_owned(), s(from.as_str()));
    map.insert("to".to_owned(), s(to.as_str()));
    if let Some(up) = upcast {
        let fields = [
            ("upcaster".to_owned(), s(up.upcaster.as_str())),
            ("data".to_owned(), ExactJson::Object(up.data.clone())),
        ];
        map.insert("upcast".to_owned(), ExactJson::Object(fields.into()));
    }
}

fn write_delivery_fields(fact: &Fact, map: &mut BTreeMap<String, ExactJson>) {
    if let Fact::MessageDelivered(delivery) = fact {
        map.insert("case_id".to_owned(), s(delivery.case_id().as_str()));
        map.insert("message".to_owned(), s(delivery.message().as_str()));
        map.insert("seat_id".to_owned(), s(delivery.seat_id().as_str()));
        map.insert("attempt".to_owned(), encode_attempt(delivery.attempt()));
    } else if let Fact::MessageWithheld {
        case_id,
        message,
        seat_id,
        attempt,
        reason,
    } = fact
    {
        map.insert("case_id".to_owned(), s(case_id.as_str()));
        map.insert("message".to_owned(), s(message.as_str()));
        map.insert("seat_id".to_owned(), s(seat_id.as_str()));
        map.insert("attempt".to_owned(), encode_attempt(*attempt));
        map.insert("reason".to_owned(), s(reason.as_str()));
    }
}
