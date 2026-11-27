use super::ids::{
    ActionId, BoundName, CasesHash, CheckId, ClassName, IdError, MessageKindName, ProtocolName,
    RoleName, RosterHash, SchemaName, StateName, StepName,
};
use super::jcs::ExactJson;
use super::json_schema::JsonInteger;
use super::schema::decode_type_schema;
use super::spec::{
    AckDecl, ActionDecl, ArgValue, AuthorizationTarget, BoundByField, BoundLimit, BoundSpec,
    CasesSpec, CasesSpecParts, CheckDecl, ChildrenCondition, ClassDecl, DelegationDecl, EffectSpec,
    EffortLevel, EngineManagedFieldPolicy, FallbackSeatBinding, MessageDecl, NeedSpec,
    ProtocolSpec, RecordDataSource, RecordMode, RosterSpec, SeatBinding, SpecProblem,
    SpecProblemKind, StepBound, StepSpec,
};
use super::template::ParsedTemplate;
use crate::seat::{ViewKind, ViewPolicy};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::Value;
use std::collections::BTreeMap;

trait FromWire: Sized {
    fn from_wire(raw: String) -> Result<Self, IdError>;
}

macro_rules! impl_from_wire {
    ($($ty:ty),* $(,)?) => { $(impl FromWire for $ty {
        fn from_wire(raw: String) -> Result<Self, IdError> { Self::new(raw) }
    })* };
}

impl_from_wire!(
    ActionId,
    BoundName,
    CheckId,
    ClassName,
    MessageKindName,
    ProtocolName,
    RoleName,
    SchemaName,
    StateName,
    StepName
);

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Wire<T>(T);

impl<'de, T: FromWire> Deserialize<'de> for Wire<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::from_wire(String::deserialize(deserializer)?)
            .map(Self)
            .map_err(D::Error::custom)
    }
}

fn unwrap_vec<T>(items: Vec<Wire<T>>) -> Vec<T> {
    items.into_iter().map(|w| w.0).collect()
}

fn map_wire<K: Ord, R, V>(raw: BTreeMap<Wire<K>, R>, f: impl Fn(R) -> V) -> BTreeMap<K, V> {
    raw.into_iter().map(|(k, v)| (k.0, f(v))).collect()
}

type MapRes<K, V> = Result<BTreeMap<K, V>, Vec<SpecProblem>>;

fn try_map_wire<K: Ord, R, V>(
    raw: BTreeMap<Wire<K>, R>,
    f: impl Fn(&K, R) -> Result<V, SpecProblem>,
) -> MapRes<K, V> {
    raw.into_iter()
        .map(|(k, v)| f(&k.0, v).map(|val| (k.0, val)).map_err(|p| vec![p]))
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawSpec {
    #[serde(rename = "format")]
    _format: String,
    #[serde(default, rename = "profile")]
    _profile: Option<String>,
    name: String,
    governed_by: Wire<ClassName>,
    schemas: BTreeMap<Wire<SchemaName>, Value>,
    classes: BTreeMap<Wire<ClassName>, RawClass>,
    roles: BTreeMap<Wire<RoleName>, RawViewPolicy>,
    checks: BTreeMap<Wire<CheckId>, RawCheck>,
    actions: BTreeMap<Wire<ActionId>, RawAction>,
    messages: BTreeMap<Wire<MessageKindName>, RawMessage>,
    root: Wire<ProtocolName>,
    protocols: BTreeMap<Wire<ProtocolName>, RawProtocol>,
    roster: RawRoster,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawViewPolicy {
    view: String,
    #[serde(default)]
    include_predecessor: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawDelegation {
    role: Wire<RoleName>,
    for_role: Wire<RoleName>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawClass {
    authorized_roles: Vec<Wire<RoleName>>,
    #[serde(default)]
    delegated_when_away: Vec<RawDelegation>,
    requires: Vec<Wire<CheckId>>,
    admits_impossible: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawCheck {
    input: Wire<SchemaName>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAction {
    input: Wire<SchemaName>,
    output: Wire<SchemaName>,
    class: Option<Wire<ClassName>>,
    revert: Option<Wire<ActionId>>,
    release: Option<Wire<ActionId>>,
    #[serde(default)]
    reversible: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawAck {
    kind: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMessage {
    payload: Wire<SchemaName>,
    template: String,
    ack: RawAck,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawProtocol {
    states: Vec<Wire<StateName>>,
    start: Wire<StateName>,
    #[serde(rename = "final")]
    final_states: Vec<Wire<StateName>>,
    data: Wire<SchemaName>,
    open_data: Option<Wire<SchemaName>>,
    #[serde(default)]
    engine_managed_fields: BTreeMap<String, RawEngineManaged>,
    predecessor_field: Option<String>,
    #[serde(default)]
    role_views: BTreeMap<Wire<RoleName>, RawViewPolicy>,
    children: Vec<Wire<ProtocolName>>,
    #[serde(default, rename = "bounds")]
    _bounds: BTreeMap<Wire<BoundName>, Value>,
    steps: Vec<RawStep>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawEngineManaged {
    default: Option<Value>,
    #[serde(default)]
    allow_from_parent_effect: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    name: Wire<StepName>,
    from: Wire<StateName>,
    to: Wire<StateName>,
    needs: Vec<RawNeed>,
    then: Vec<RawEffect>,
    #[serde(rename = "bound")]
    _bound: Option<Value>,
    #[serde(default)]
    optional: bool,
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum RawNeed {
    Check {
        check: Wire<CheckId>,
        args: BTreeMap<String, RawArgValue>,
    },
    Any {
        of: Vec<Self>,
    },
    Answer {
        roles: Vec<Wire<RoleName>>,
        shape: Wire<SchemaName>,
        variants: Option<Vec<String>>,
    },
    Authorization {
        class: Option<Wire<ClassName>>,
        class_from_case_field: Option<String>,
        #[serde(default)]
        allowed_classes: Vec<Wire<ClassName>>,
    },
    Children {
        protocol: Option<Wire<ProtocolName>>,
        condition: String,
        state: Option<Wire<StateName>>,
        allow_empty: bool,
    },
    Message {
        message_kind: Wire<MessageKindName>,
        from_roles: Vec<Wire<RoleName>>,
    },
    BoundReached {
        step: Wire<StepName>,
    },
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum RawEffect {
    RecordData {
        mode: String,
        target_field: String,
        from_answer_field: Option<String>,
        value: Option<RawArgValue>,
        value_map: Option<BTreeMap<String, RawArgValue>>,
    },
    OpenChild {
        protocol: Wire<ProtocolName>,
        for_role: Wire<RoleName>,
        seat_scope_from_field: Option<String>,
        data_map: BTreeMap<String, RawArgValue>,
    },
    EmitMessage {
        message_kind: Wire<MessageKindName>,
        to_role: Wire<RoleName>,
        #[serde(default)]
        payload_map: BTreeMap<String, RawArgValue>,
    },
    CallAction {
        action: Wire<ActionId>,
        args: BTreeMap<String, RawArgValue>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
enum RawArgValue {
    #[serde(rename = "$field")]
    Field(String),
    #[serde(rename = "$answer")]
    Answer(String),
    #[serde(rename = "$literal")]
    Literal(Value),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFallbackSeatBinding {
    provider: String,
    model: String,
    effort: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSeatBinding {
    provider: String,
    model: String,
    effort: String,
    fallback: Option<RawFallbackSeatBinding>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawRoster {
    seating: BTreeMap<Wire<RoleName>, RawSeatBinding>,
    caps: BTreeMap<String, f64>,
    spend_cap_usd: Option<f64>,
    grants: BTreeMap<String, Value>,
}

fn wire_err(path: &str, msg: impl Into<String>) -> SpecProblem {
    SpecProblem::new(path, msg, SpecProblemKind::SchemaViolation)
}

pub(super) type BuiltSpec = (CasesSpec, RosterSpec);

pub(super) type HashParts = (String, CasesHash, String, RosterHash);

pub(super) fn convert_raw_spec(
    raw: RawSpec,
    exact: &ExactJson,
    (canonical_cases_json, cases_hash, canonical_roster_json, roster_hash): HashParts,
) -> Result<BuiltSpec, Vec<SpecProblem>> {
    let schemas = try_map_wire(raw.schemas, |k, v| {
        decode_type_schema(&v).map_err(|e| wire_err(&format!("schemas.{k}"), e))
    })?;
    let exact_protos = exact.get("protocols");
    let protocols = try_map_wire(raw.protocols, |k, v| {
        convert_protocol(k, v, exact_protos.and_then(|p| p.get(k.as_str())))
    })?;
    let messages = try_map_wire(raw.messages, convert_message)?;
    let cases = CasesSpec::from_parts(CasesSpecParts {
        name: raw.name,
        governed_by: raw.governed_by.0,
        schemas,
        roles: map_wire(raw.roles, |v| convert_view_policy(&v)),
        classes: map_wire(raw.classes, convert_class),
        checks: map_wire(raw.checks, |c| CheckDecl {
            input_schema: c.input.0,
        }),
        actions: map_wire(raw.actions, convert_action),
        messages,
        root: raw.root.0,
        protocols,
        canonical_cases_json,
        cases_hash,
    });
    let roster = RosterSpec {
        seating: map_wire(raw.roster.seating, convert_seat_binding),
        caps: raw.roster.caps,
        spend_cap_usd: raw.roster.spend_cap_usd,
        grants: raw.roster.grants,
        canonical_roster_json,
        roster_hash,
    };
    Ok((cases, roster))
}

fn convert_view_policy(raw: &RawViewPolicy) -> ViewPolicy {
    let kind = match raw.view.as_str() {
        "lineage" => ViewKind::Lineage,
        "blind" => ViewKind::Blind,
        _ => ViewKind::All,
    };
    let policy = ViewPolicy::new(kind);
    if raw.include_predecessor {
        policy.with_predecessor()
    } else {
        policy
    }
}

fn convert_class(raw: RawClass) -> ClassDecl {
    let delegated_when_away = raw
        .delegated_when_away
        .into_iter()
        .map(|d| DelegationDecl {
            role: d.role.0,
            for_role: d.for_role.0,
        })
        .collect();
    ClassDecl {
        authorized_roles: unwrap_vec(raw.authorized_roles),
        delegated_when_away,
        requires: unwrap_vec(raw.requires),
        admits_impossible: raw.admits_impossible,
    }
}

fn convert_action(raw: RawAction) -> ActionDecl {
    ActionDecl {
        input_schema: raw.input.0,
        output_schema: raw.output.0,
        class: raw.class.map(|w| w.0),
        revert: raw.revert.map(|w| w.0),
        release: raw.release.map(|w| w.0),
        reversible: raw.reversible,
    }
}

fn convert_message(mid: &MessageKindName, raw: RawMessage) -> Result<MessageDecl, SpecProblem> {
    if raw.ack.kind != "none" {
        return Err(wire_err(
            &format!("messages.{mid}.ack.kind"),
            "expected \"none\"",
        ));
    }
    Ok(MessageDecl {
        payload_schema: raw.payload.0,
        template: raw.template,
        parsed_template: ParsedTemplate::uninitialized(),
        ack: AckDecl::None,
    })
}

fn convert_protocol(
    pname: &ProtocolName,
    raw: RawProtocol,
    exact_proto: Option<&ExactJson>,
) -> Result<ProtocolSpec, SpecProblem> {
    let ppath = format!("protocols.{pname}");
    let engine_managed_fields = raw
        .engine_managed_fields
        .into_iter()
        .map(|(k, v)| {
            let p = EngineManagedFieldPolicy {
                default: v.default,
                allow_from_parent_effect: v.allow_from_parent_effect,
            };
            (k, p)
        })
        .collect();
    let bounds = convert_protocol_bounds(exact_proto, &ppath)?;
    let exact_steps = exact_proto.and_then(|p| p.get("steps")?.as_array());
    let steps = raw
        .steps
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            convert_step(
                s,
                exact_steps.and_then(|a| a.get(i)),
                &format!("{ppath}.steps[{i}]"),
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ProtocolSpec {
        states: unwrap_vec(raw.states),
        start: raw.start.0,
        final_states: unwrap_vec(raw.final_states),
        data_schema: raw.data.0,
        open_data: raw.open_data.map(|w| w.0),
        engine_managed_fields,
        predecessor_field: raw.predecessor_field,
        role_views: map_wire(raw.role_views, |v| convert_view_policy(&v)),
        children: unwrap_vec(raw.children),
        bounds,
        steps,
        role_answer_shapes: BTreeMap::new(),
    })
}

fn convert_protocol_bounds(
    exact_proto: Option<&ExactJson>,
    ppath: &str,
) -> Result<BTreeMap<BoundName, BoundSpec>, SpecProblem> {
    let Some(map) = exact_proto
        .and_then(|p| p.get("bounds"))
        .and_then(ExactJson::as_object)
    else {
        return Ok(BTreeMap::new());
    };
    let mut out = BTreeMap::new();
    for (name_raw, val) in map {
        let bpath = format!("{ppath}.bounds.{name_raw}");
        let name = BoundName::new(name_raw).map_err(|e| wire_err(&bpath, e.to_string()))?;
        out.insert(name, convert_bound(val, &bpath)?);
    }
    Ok(out)
}

fn convert_step(
    raw: RawStep,
    exact_step: Option<&ExactJson>,
    spath: &str,
) -> Result<StepSpec, SpecProblem> {
    let needs = raw
        .needs
        .into_iter()
        .enumerate()
        .map(|(i, n)| convert_need(n, &format!("{spath}.needs[{i}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let then = raw
        .then
        .into_iter()
        .map(convert_effect)
        .collect::<Result<Vec<_>, _>>()?;
    let bound = exact_step
        .and_then(|s| s.get("bound"))
        .map(|b| convert_step_bound(b, &format!("{spath}.bound")))
        .transpose()?;
    Ok(StepSpec {
        name: raw.name.0,
        from: raw.from.0,
        to: raw.to.0,
        needs,
        then,
        bound,
        optional: raw.optional,
    })
}

fn convert_step_bound(exact: &ExactJson, bpath: &str) -> Result<StepBound, SpecProblem> {
    if let Some(ref_val) = exact.get("ref") {
        let raw_name = ref_val
            .as_str()
            .ok_or_else(|| wire_err(&format!("{bpath}.ref"), "bound ref must be a string"))?;
        let name = BoundName::new(raw_name)
            .map_err(|e| wire_err(&format!("{bpath}.ref"), e.to_string()))?;
        return Ok(StepBound::Shared(name));
    }
    convert_bound(exact, bpath).map(StepBound::Inline)
}

fn convert_bound(exact: &ExactJson, bpath: &str) -> Result<BoundSpec, SpecProblem> {
    let max = parse_bound_limit(exact.get("max"), &format!("{bpath}.max"))?;
    let on_limit = exact
        .get("onLimit")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| wire_err(&format!("{bpath}.onLimit"), "missing onLimit"))
        .and_then(|s| {
            RoleName::new(s).map_err(|e| wire_err(&format!("{bpath}.onLimit"), e.to_string()))
        })?;
    let by_field = exact
        .get("byField")
        .map(|bf| -> Result<BoundByField, SpecProblem> {
            let field = bf
                .get("field")
                .and_then(ExactJson::as_str)
                .ok_or_else(|| wire_err(&format!("{bpath}.byField.field"), "missing field"))?
                .to_owned();
            let mut values = BTreeMap::new();
            if let Some(map) = bf.get("values").and_then(ExactJson::as_object) {
                for (k, v) in map {
                    let lim = parse_bound_limit(Some(v), &format!("{bpath}.byField.values.{k}"))?;
                    values.insert(k.clone(), lim);
                }
            }
            Ok(BoundByField { field, values })
        })
        .transpose()?;
    Ok(BoundSpec {
        max,
        by_field,
        on_limit,
    })
}

fn parse_bound_limit(raw: Option<&ExactJson>, path: &str) -> Result<BoundLimit, SpecProblem> {
    let err = || wire_err(path, "bound must be a positive safe integer");
    let num = raw.and_then(ExactJson::as_number).ok_or_else(err)?;
    let int = JsonInteger::from_number(num).ok_or_else(err)?;
    BoundLimit::from_json_integer(int).ok_or_else(|| wire_err(path, "bound must be >= 1"))
}

fn convert_arg(raw: RawArgValue) -> ArgValue {
    match raw {
        RawArgValue::Field(s) => ArgValue::Field(s),
        RawArgValue::Answer(s) => ArgValue::Answer(s),
        RawArgValue::Literal(v) => ArgValue::Literal(v),
    }
}

fn convert_args(raw: BTreeMap<String, RawArgValue>) -> BTreeMap<String, ArgValue> {
    raw.into_iter().map(|(k, v)| (k, convert_arg(v))).collect()
}

fn convert_need(raw: RawNeed, npath: &str) -> Result<NeedSpec, SpecProblem> {
    match raw {
        RawNeed::Check { check, args } => Ok(NeedSpec::Check {
            check: check.0,
            args: convert_args(args),
        }),
        RawNeed::Any { of } => Ok(NeedSpec::Any {
            of: of
                .into_iter()
                .enumerate()
                .map(|(i, n)| convert_need(n, &format!("{npath}.of[{i}]")))
                .collect::<Result<Vec<_>, _>>()?,
        }),
        RawNeed::Answer {
            roles,
            shape,
            variants,
        } => Ok(NeedSpec::Answer {
            roles: unwrap_vec(roles),
            shape: shape.0,
            variants,
        }),
        RawNeed::Authorization {
            class,
            class_from_case_field,
            allowed_classes,
        } => convert_auth(class, class_from_case_field, allowed_classes, npath),
        RawNeed::Children {
            protocol,
            condition,
            state,
            allow_empty,
        } => Ok(NeedSpec::Children {
            protocol: protocol.map(|w| w.0),
            condition: convert_child_cond(&condition, state, npath)?,
            allow_empty,
        }),
        RawNeed::Message {
            message_kind,
            from_roles,
        } => Ok(NeedSpec::Message {
            message_kind: message_kind.0,
            from_roles: unwrap_vec(from_roles),
        }),
        RawNeed::BoundReached { step } => Ok(NeedSpec::BoundReached { step: step.0 }),
    }
}

fn convert_auth(
    class: Option<Wire<ClassName>>,
    field: Option<String>,
    allowed: Vec<Wire<ClassName>>,
    npath: &str,
) -> Result<NeedSpec, SpecProblem> {
    let target = match class {
        Some(c) => AuthorizationTarget::Fixed(c.0),
        None => AuthorizationTarget::FromCaseField {
            field: field.ok_or_else(|| wire_err(npath, "missing classFromCaseField"))?,
            allowed_classes: unwrap_vec(allowed),
        },
    };
    Ok(NeedSpec::Authorization(target))
}

fn convert_child_cond(
    cond: &str,
    state: Option<Wire<StateName>>,
    npath: &str,
) -> Result<ChildrenCondition, SpecProblem> {
    match cond {
        "ended" if state.is_some() => Err(wire_err(
            &format!("{npath}.state"),
            "state is forbidden when children condition is \"ended\"",
        )),
        "ended" => Ok(ChildrenCondition::Ended),
        "state" => state
            .map(|s| ChildrenCondition::State(s.0))
            .ok_or_else(|| wire_err(&format!("{npath}.state"), "children state required")),
        other => Err(wire_err(
            &format!("{npath}.condition"),
            format!("invalid children condition {other:?}"),
        )),
    }
}

fn convert_effect(raw: RawEffect) -> Result<EffectSpec, SpecProblem> {
    match raw {
        RawEffect::RecordData {
            mode,
            target_field,
            from_answer_field,
            value,
            value_map,
        } => {
            let mode = if mode == "append" {
                RecordMode::Append
            } else {
                RecordMode::Set
            };
            let source = match (from_answer_field, value, value_map) {
                (Some(f), _, _) => RecordDataSource::FromAnswerField(f),
                (_, Some(v), _) => RecordDataSource::Value(convert_arg(v)),
                (_, _, Some(m)) => RecordDataSource::ValueMap(convert_args(m)),
                (None, None, None) => return Err(wire_err("", "missing record-data source")),
            };
            Ok(EffectSpec::RecordData {
                mode,
                target_field,
                source,
            })
        }
        RawEffect::OpenChild {
            protocol,
            for_role,
            seat_scope_from_field,
            data_map,
        } => Ok(EffectSpec::OpenChild {
            protocol: protocol.0,
            for_role: for_role.0,
            seat_scope_from_field,
            data_map: convert_args(data_map),
        }),
        RawEffect::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => Ok(EffectSpec::EmitMessage {
            message_kind: message_kind.0,
            to_role: to_role.0,
            payload_map: convert_args(payload_map),
        }),
        RawEffect::CallAction { action, args } => Ok(EffectSpec::CallAction {
            action: action.0,
            args: convert_args(args),
        }),
    }
}

fn convert_effort(effort: &str) -> EffortLevel {
    match effort {
        "low" => EffortLevel::Low,
        "high" => EffortLevel::High,
        _ => EffortLevel::Medium,
    }
}

fn convert_seat_binding(raw: RawSeatBinding) -> SeatBinding {
    SeatBinding {
        provider: raw.provider,
        model: raw.model,
        effort: convert_effort(&raw.effort),
        fallback: raw.fallback.map(|fb| FallbackSeatBinding {
            provider: fb.provider,
            model: fb.model,
            effort: convert_effort(&fb.effort),
        }),
    }
}
