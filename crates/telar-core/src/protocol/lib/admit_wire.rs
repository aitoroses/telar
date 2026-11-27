use super::ids::{
    ActionId, CheckId, ClassName, IdError, MessageKindName, ProtocolName, RoleName, SchemaName,
    StateName, StepName,
};
use super::json_schema::json_number_u64;
use super::schema::decode_type_schema;
use super::spec::{
    AckDecl, ActionDecl, ArgValue, AuthorizationTarget, BoundByField, BoundLimit, BoundSpec,
    CasesSpec, CasesSpecParts, CheckDecl, ChildrenCondition, ClassDecl, DelegationDecl, EffectSpec,
    EffortLevel, EngineManagedFieldPolicy, FallbackSeatBinding, MessageDecl, NeedSpec,
    ProtocolSpec, RecordDataSource, RecordMode, RosterSpec, SeatBinding, SpecProblem,
    SpecProblemKind, StepSpec,
};
use crate::seat::{ViewKind, ViewPolicy};
use core::num::NonZeroU64;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::{Number, Value};
use std::collections::BTreeMap;

trait FromWire: Sized {
    fn from_wire(raw: String) -> Result<Self, IdError>;
}

macro_rules! impl_from_wire {
    ($($ty:ty),* $(,)?) => {
        $(impl FromWire for $ty {
            fn from_wire(raw: String) -> Result<Self, IdError> { Self::new(raw) }
        })*
    };
}

impl_from_wire!(
    ActionId,
    CheckId,
    ClassName,
    MessageKindName,
    ProtocolName,
    RoleName,
    SchemaName,
    StateName,
    StepName,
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

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawViewKind {
    All,
    Lineage,
    Blind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawViewPolicy {
    view: RawViewKind,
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

#[derive(Clone, Copy, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum RawAck {
    None,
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
    bound: Option<RawBound>,
    #[serde(default)]
    optional: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawBound {
    max: Number,
    by_field: Option<RawBoundByField>,
    on_limit: Wire<RoleName>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBoundByField {
    field: String,
    values: BTreeMap<String, Number>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawChildCond {
    Ended,
    State,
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
        condition: RawChildCond,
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

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawRecordMode {
    Set,
    Append,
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
        mode: RawRecordMode,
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

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawEffort {
    Low,
    Medium,
    High,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFallbackSeatBinding {
    provider: String,
    model: String,
    effort: RawEffort,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSeatBinding {
    provider: String,
    model: String,
    effort: RawEffort,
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

pub(super) fn convert_raw_spec(
    raw: RawSpec,
    canonical_cases_json: String,
    cases_hash: super::ids::CasesHash,
    canonical_roster_json: String,
    roster_hash: super::ids::RosterHash,
) -> Result<BuiltSpec, Vec<SpecProblem>> {
    let schemas = raw
        .schemas
        .into_iter()
        .map(|(k, v)| {
            decode_type_schema(&v)
                .map(|s| (k.0.clone(), s))
                .map_err(|e| vec![wire_err(&format!("schemas.{}", k.0), e)])
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let protocols = raw
        .protocols
        .into_iter()
        .map(|(k, v)| {
            convert_protocol(&k.0, v)
                .map(|p| (k.0, p))
                .map_err(|p| vec![p])
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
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
        messages: map_wire(raw.messages, convert_message),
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

const fn convert_view_policy(raw: &RawViewPolicy) -> ViewPolicy {
    let kind = match raw.view {
        RawViewKind::All => ViewKind::All,
        RawViewKind::Lineage => ViewKind::Lineage,
        RawViewKind::Blind => ViewKind::Blind,
    };
    let policy = ViewPolicy::new(kind);
    if raw.include_predecessor {
        policy.with_predecessor()
    } else {
        policy
    }
}

fn convert_class(raw: RawClass) -> ClassDecl {
    ClassDecl {
        authorized_roles: unwrap_vec(raw.authorized_roles),
        delegated_when_away: raw
            .delegated_when_away
            .into_iter()
            .map(|d| DelegationDecl {
                role: d.role.0,
                for_role: d.for_role.0,
            })
            .collect(),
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

fn convert_message(raw: RawMessage) -> MessageDecl {
    let RawAck::None = raw.ack;
    MessageDecl {
        payload_schema: raw.payload.0,
        template: raw.template,
        ack: AckDecl::None,
    }
}

fn convert_protocol(pname: &ProtocolName, raw: RawProtocol) -> Result<ProtocolSpec, SpecProblem> {
    let ppath = format!("protocols.{pname}");
    let engine_managed_fields = raw
        .engine_managed_fields
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                EngineManagedFieldPolicy {
                    default: v.default,
                    allow_from_parent_effect: v.allow_from_parent_effect,
                },
            )
        })
        .collect();
    let steps = raw
        .steps
        .into_iter()
        .enumerate()
        .map(|(idx, s)| convert_step(s, &format!("{ppath}.steps[{idx}]")))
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
        steps,
    })
}

fn convert_step(raw: RawStep, spath: &str) -> Result<StepSpec, SpecProblem> {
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
    let bound = raw
        .bound
        .map(|b| convert_bound(b, &format!("{spath}.bound")))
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

fn convert_bound(raw: RawBound, bpath: &str) -> Result<BoundSpec, SpecProblem> {
    let max = parse_bound_limit(&raw.max, &format!("{bpath}.max"))?;
    let by_field = raw
        .by_field
        .map(|bf| {
            let values = bf
                .values
                .into_iter()
                .map(|(k, n)| {
                    Ok((
                        k.clone(),
                        parse_bound_limit(&n, &format!("{bpath}.byField.values.{k}"))?,
                    ))
                })
                .collect::<Result<BTreeMap<_, _>, SpecProblem>>()?;
            Ok::<_, SpecProblem>(BoundByField {
                field: bf.field,
                values,
            })
        })
        .transpose()?;
    Ok(BoundSpec {
        max,
        by_field,
        on_limit: raw.on_limit.0,
    })
}

fn parse_bound_limit(num: &Number, path: &str) -> Result<BoundLimit, SpecProblem> {
    if let Some(u) = json_number_u64(num) {
        return NonZeroU64::new(u)
            .map(BoundLimit::U64)
            .ok_or_else(|| wire_err(path, "bound must be >= 1"));
    }
    if num
        .as_f64()
        .is_some_and(|f| f.is_finite() && f >= 1.0 && f.fract() == 0.0)
    {
        Ok(BoundLimit::ExceedsU64(num.to_string()))
    } else {
        Err(wire_err(path, "bound must be a positive integer"))
    }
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
            condition: convert_child_cond(condition, state, npath)?,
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
    if let Some(c) = class {
        return Ok(NeedSpec::Authorization(AuthorizationTarget::Fixed(c.0)));
    }
    Ok(NeedSpec::Authorization(
        AuthorizationTarget::FromCaseField {
            field: field.ok_or_else(|| wire_err(npath, "missing classFromCaseField"))?,
            allowed_classes: unwrap_vec(allowed),
        },
    ))
}

fn convert_child_cond(
    cond: RawChildCond,
    state: Option<Wire<StateName>>,
    npath: &str,
) -> Result<ChildrenCondition, SpecProblem> {
    match cond {
        RawChildCond::Ended => Ok(ChildrenCondition::Ended),
        RawChildCond::State => state.map(|s| ChildrenCondition::State(s.0)).ok_or_else(|| {
            wire_err(
                &format!("{npath}.state"),
                "children condition \"state\" requires field \"state\"",
            )
        }),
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
        } => convert_record_data(mode, target_field, from_answer_field, value, value_map),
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

fn convert_record_data(
    mode: RawRecordMode,
    target_field: String,
    from_answer_field: Option<String>,
    value: Option<RawArgValue>,
    value_map: Option<BTreeMap<String, RawArgValue>>,
) -> Result<EffectSpec, SpecProblem> {
    let mode = match mode {
        RawRecordMode::Set => RecordMode::Set,
        RawRecordMode::Append => RecordMode::Append,
    };
    let source = if let Some(field) = from_answer_field {
        RecordDataSource::FromAnswerField(field)
    } else if let Some(val) = value {
        RecordDataSource::Value(convert_arg(val))
    } else if let Some(map) = value_map {
        RecordDataSource::ValueMap(convert_args(map))
    } else {
        return Err(wire_err("", "missing record-data source"));
    };
    Ok(EffectSpec::RecordData {
        mode,
        target_field,
        source,
    })
}

const fn convert_effort(effort: RawEffort) -> EffortLevel {
    match effort {
        RawEffort::Low => EffortLevel::Low,
        RawEffort::Medium => EffortLevel::Medium,
        RawEffort::High => EffortLevel::High,
    }
}

fn convert_seat_binding(raw: RawSeatBinding) -> SeatBinding {
    SeatBinding {
        provider: raw.provider,
        model: raw.model,
        effort: convert_effort(raw.effort),
        fallback: raw.fallback.map(|fb| FallbackSeatBinding {
            provider: fb.provider,
            model: fb.model,
            effort: convert_effort(fb.effort),
        }),
    }
}
