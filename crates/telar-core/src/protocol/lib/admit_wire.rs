use super::ids::{
    ActionId, CheckId, ClassName, IdError, MessageKindName, ProtocolName, RoleName, SchemaName,
    StateName, StepName,
};
use super::json_schema::json_number_u64;
use super::spec::{
    AckDecl, ActionDecl, ArgValue, AuthorizationTarget, BoundByField, BoundLimit, BoundSpec,
    CheckDecl, ChildrenCondition, ClassDecl, DelegationDecl, EffectSpec, EffortLevel,
    EngineManagedFieldPolicy, FallbackSeatBinding, MessageDecl, NeedSpec, ProtocolSpec,
    RecordDataSource, RecordMode, SeatBinding, SpecProblem, SpecProblemKind, StepSpec,
};
use crate::seat::{ViewKind, ViewPolicy};
use core::num::NonZeroU64;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer};
use serde_json::{Number, Value};
use std::collections::BTreeMap;

pub(super) trait FromWire: Sized {
    fn from_wire(raw: String) -> Result<Self, IdError>;
}

macro_rules! impl_from_wire {
    ($($ty:ty),* $(,)?) => {
        $(impl FromWire for $ty {
            fn from_wire(raw: String) -> Result<Self, IdError> {
                Self::new(raw)
            }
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
pub(super) struct Wire<T>(pub T);

impl<'de, T: FromWire> Deserialize<'de> for Wire<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        T::from_wire(raw).map(Self).map_err(D::Error::custom)
    }
}

fn unwrap_vec<T>(items: Vec<Wire<T>>) -> Vec<T> {
    items.into_iter().map(|w| w.0).collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawSpec {
    #[serde(rename = "format")]
    pub _format: String,
    #[serde(default, rename = "profile")]
    pub _profile: Option<String>,
    pub name: String,
    pub governed_by: Wire<ClassName>,
    pub schemas: BTreeMap<Wire<SchemaName>, Value>,
    pub classes: BTreeMap<Wire<ClassName>, RawClass>,
    pub roles: BTreeMap<Wire<RoleName>, RawViewPolicy>,
    pub checks: BTreeMap<Wire<CheckId>, RawCheck>,
    pub actions: BTreeMap<Wire<ActionId>, RawAction>,
    pub messages: BTreeMap<Wire<MessageKindName>, RawMessage>,
    pub root: Wire<ProtocolName>,
    pub protocols: BTreeMap<Wire<ProtocolName>, RawProtocol>,
    pub roster: RawRoster,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum RawViewKind {
    All,
    Lineage,
    Blind,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawViewPolicy {
    pub view: RawViewKind,
    #[serde(default)]
    pub include_predecessor: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawDelegation {
    pub role: Wire<RoleName>,
    pub for_role: Wire<RoleName>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawClass {
    pub authorized_roles: Vec<Wire<RoleName>>,
    #[serde(default)]
    pub delegated_when_away: Vec<RawDelegation>,
    pub requires: Vec<Wire<CheckId>>,
    pub admits_impossible: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawCheck {
    pub input: Wire<SchemaName>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawAction {
    pub input: Wire<SchemaName>,
    pub output: Wire<SchemaName>,
    pub class: Option<Wire<ClassName>>,
    pub revert: Option<Wire<ActionId>>,
    pub release: Option<Wire<ActionId>>,
    #[serde(default)]
    pub reversible: bool,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(super) enum RawAckKind {
    None,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawAck {
    pub kind: RawAckKind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawMessage {
    pub payload: Wire<SchemaName>,
    pub template: String,
    pub ack: RawAck,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawProtocol {
    pub states: Vec<Wire<StateName>>,
    pub start: Wire<StateName>,
    #[serde(rename = "final")]
    pub final_states: Vec<Wire<StateName>>,
    pub data: Wire<SchemaName>,
    pub open_data: Option<Wire<SchemaName>>,
    #[serde(default)]
    pub engine_managed_fields: BTreeMap<String, RawEngineManaged>,
    pub predecessor_field: Option<String>,
    #[serde(default)]
    pub role_views: BTreeMap<Wire<RoleName>, RawViewPolicy>,
    pub children: Vec<Wire<ProtocolName>>,
    pub steps: Vec<RawStep>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawEngineManaged {
    pub default: Option<Value>,
    #[serde(default)]
    pub allow_from_parent_effect: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawStep {
    pub name: Wire<StepName>,
    pub from: Wire<StateName>,
    pub to: Wire<StateName>,
    pub needs: Vec<RawNeed>,
    pub then: Vec<RawEffect>,
    pub bound: Option<RawBound>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawBound {
    pub max: Number,
    pub by_field: Option<RawBoundByField>,
    pub on_limit: Wire<RoleName>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawBoundByField {
    pub field: String,
    pub values: BTreeMap<String, Number>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum RawNeed {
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
        #[serde(rename = "classFromCaseField")]
        class_from_case_field: Option<String>,
        #[serde(default, rename = "allowedClasses")]
        allowed_classes: Vec<Wire<ClassName>>,
    },
    Children {
        protocol: Option<Wire<ProtocolName>>,
        condition: String,
        state: Option<Wire<StateName>>,
        #[serde(rename = "allowEmpty")]
        allow_empty: bool,
    },
    Message {
        #[serde(rename = "messageKind")]
        message_kind: Wire<MessageKindName>,
        #[serde(rename = "fromRoles")]
        from_roles: Vec<Wire<RoleName>>,
    },
    BoundReached {
        step: Wire<StepName>,
    },
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum RawRecordMode {
    Set,
    Append,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum RawEffect {
    RecordData {
        mode: RawRecordMode,
        #[serde(rename = "targetField")]
        target_field: String,
        #[serde(rename = "fromAnswerField")]
        from_answer_field: Option<String>,
        value: Option<RawArgValue>,
        #[serde(rename = "valueMap")]
        value_map: Option<BTreeMap<String, RawArgValue>>,
    },
    OpenChild {
        protocol: Wire<ProtocolName>,
        #[serde(rename = "forRole")]
        for_role: Wire<RoleName>,
        #[serde(rename = "seatScopeFromField")]
        seat_scope_from_field: Option<String>,
        #[serde(rename = "dataMap")]
        data_map: BTreeMap<String, RawArgValue>,
    },
    EmitMessage {
        #[serde(rename = "messageKind")]
        message_kind: Wire<MessageKindName>,
        #[serde(rename = "toRole")]
        to_role: Wire<RoleName>,
        #[serde(default, rename = "payloadMap")]
        payload_map: BTreeMap<String, RawArgValue>,
    },
    CallAction {
        action: Wire<ActionId>,
        args: BTreeMap<String, RawArgValue>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) enum RawArgValue {
    #[serde(rename = "$field")]
    Field(String),
    #[serde(rename = "$answer")]
    Answer(String),
    #[serde(rename = "$literal")]
    Literal(Value),
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum RawEffort {
    Low,
    Medium,
    High,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawFallbackSeatBinding {
    pub provider: String,
    pub model: String,
    pub effort: RawEffort,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawSeatBinding {
    pub provider: String,
    pub model: String,
    pub effort: RawEffort,
    pub fallback: Option<RawFallbackSeatBinding>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawRoster {
    pub seating: BTreeMap<Wire<RoleName>, RawSeatBinding>,
    pub caps: BTreeMap<String, f64>,
    pub spend_cap_usd: Option<f64>,
    pub grants: BTreeMap<String, Value>,
}

fn wire_err(path: &str, msg: impl Into<String>) -> SpecProblem {
    SpecProblem::new(path, msg, SpecProblemKind::SchemaViolation)
}

pub(super) const fn convert_view_policy(raw: &RawViewPolicy) -> ViewPolicy {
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

pub(super) fn convert_class(raw: RawClass) -> ClassDecl {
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

pub(super) fn convert_check(raw: RawCheck) -> CheckDecl {
    CheckDecl {
        input_schema: raw.input.0,
    }
}

pub(super) fn convert_action(raw: RawAction) -> ActionDecl {
    ActionDecl {
        input_schema: raw.input.0,
        output_schema: raw.output.0,
        class: raw.class.map(|w| w.0),
        revert: raw.revert.map(|w| w.0),
        release: raw.release.map(|w| w.0),
        reversible: raw.reversible,
    }
}

pub(super) fn convert_message(raw: RawMessage) -> MessageDecl {
    let ack = match raw.ack.kind {
        RawAckKind::None => AckDecl::None,
    };
    MessageDecl {
        payload_schema: raw.payload.0,
        template: raw.template,
        ack,
    }
}

pub(super) fn convert_protocol(
    pname: &ProtocolName,
    raw: RawProtocol,
) -> Result<ProtocolSpec, SpecProblem> {
    let ppath = format!("protocols.{pname}");
    let role_views = raw
        .role_views
        .into_iter()
        .map(|(r, v)| (r.0, convert_view_policy(&v)))
        .collect();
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
        role_views,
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
            condition: convert_children_condition(&condition, state, npath)?,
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

fn convert_children_condition(
    condition: &str,
    state: Option<Wire<StateName>>,
    npath: &str,
) -> Result<ChildrenCondition, SpecProblem> {
    match condition {
        "ended" => Ok(ChildrenCondition::Ended),
        "state" => state.map(|s| ChildrenCondition::State(s.0)).ok_or_else(|| {
            wire_err(
                &format!("{npath}.state"),
                "children condition \"state\" requires field \"state\"",
            )
        }),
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

pub(super) fn convert_seat_binding(raw: RawSeatBinding) -> SeatBinding {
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
