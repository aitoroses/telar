use super::ids::{
    ActionId, CheckId, ClassName, MessageKindName, ProtocolName, RoleName, SchemaName, StateName,
    StepName,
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
use serde::Deserialize;
use serde_json::{Number, Value};
use std::collections::BTreeMap;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawSpec {
    #[serde(rename = "format")]
    pub _format: String,
    #[serde(default, rename = "profile")]
    pub _profile: Option<String>,
    pub name: String,
    #[serde(rename = "governedBy")]
    pub governed_by: String,
    pub schemas: BTreeMap<String, Value>,
    pub classes: BTreeMap<String, RawClass>,
    pub roles: BTreeMap<String, RawViewPolicy>,
    pub checks: BTreeMap<String, RawCheck>,
    pub actions: BTreeMap<String, RawAction>,
    pub messages: BTreeMap<String, RawMessage>,
    pub root: String,
    pub protocols: BTreeMap<String, RawProtocol>,
    pub roster: RawRoster,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum RawViewKind {
    All,
    Lineage,
    Blind,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawViewPolicy {
    pub view: RawViewKind,
    #[serde(default, rename = "includePredecessor")]
    pub include_predecessor: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawDelegation {
    pub role: String,
    #[serde(rename = "forRole")]
    pub for_role: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawClass {
    #[serde(rename = "authorizedRoles")]
    pub authorized_roles: Vec<String>,
    #[serde(default, rename = "delegatedWhenAway")]
    pub delegated_when_away: Vec<RawDelegation>,
    pub requires: Vec<String>,
    #[serde(rename = "admitsImpossible")]
    pub admits_impossible: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawCheck {
    pub input: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawAction {
    pub input: String,
    pub output: String,
    pub class: Option<String>,
    pub revert: Option<String>,
    pub release: Option<String>,
    #[serde(default)]
    pub reversible: bool,
}

#[derive(Deserialize)]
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
    pub payload: String,
    pub template: String,
    pub ack: RawAck,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawProtocol {
    pub states: Vec<String>,
    pub start: String,
    #[serde(rename = "final")]
    pub final_states: Vec<String>,
    pub data: String,
    #[serde(rename = "openData")]
    pub open_data: Option<String>,
    #[serde(default, rename = "engineManagedFields")]
    pub engine_managed_fields: BTreeMap<String, RawEngineManaged>,
    #[serde(rename = "predecessorField")]
    pub predecessor_field: Option<String>,
    #[serde(default, rename = "roleViews")]
    pub role_views: BTreeMap<String, RawViewPolicy>,
    pub children: Vec<String>,
    pub steps: Vec<RawStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawEngineManaged {
    pub default: Option<Value>,
    #[serde(default, rename = "allowFromParentEffect")]
    pub allow_from_parent_effect: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawStep {
    pub name: String,
    pub from: String,
    pub to: String,
    pub needs: Vec<RawNeed>,
    pub then: Vec<RawEffect>,
    pub bound: Option<RawBound>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawBound {
    pub max: Number,
    #[serde(rename = "byField")]
    pub by_field: Option<RawBoundByField>,
    #[serde(rename = "onLimit")]
    pub on_limit: String,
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
        check: String,
        args: BTreeMap<String, RawArgValue>,
    },
    Any {
        of: Vec<Self>,
    },
    Answer {
        roles: Vec<String>,
        shape: String,
        variants: Option<Vec<String>>,
    },
    Authorization {
        class: Option<String>,
        #[serde(rename = "classFromCaseField")]
        class_from_case_field: Option<String>,
        #[serde(default, rename = "allowedClasses")]
        allowed_classes: Vec<String>,
    },
    Children {
        protocol: Option<String>,
        condition: String,
        state: Option<String>,
        #[serde(rename = "allowEmpty")]
        allow_empty: bool,
    },
    Message {
        #[serde(rename = "messageKind")]
        message_kind: String,
        #[serde(rename = "fromRoles")]
        from_roles: Vec<String>,
    },
    BoundReached {
        step: String,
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
        protocol: String,
        #[serde(rename = "forRole")]
        for_role: String,
        #[serde(rename = "seatScopeFromField")]
        seat_scope_from_field: Option<String>,
        #[serde(rename = "dataMap")]
        data_map: BTreeMap<String, RawArgValue>,
    },
    EmitMessage {
        #[serde(rename = "messageKind")]
        message_kind: String,
        #[serde(rename = "toRole")]
        to_role: String,
        #[serde(default, rename = "payloadMap")]
        payload_map: BTreeMap<String, RawArgValue>,
    },
    CallAction {
        action: String,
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
#[serde(deny_unknown_fields)]
pub(super) struct RawRoster {
    pub seating: BTreeMap<String, RawSeatBinding>,
    pub caps: BTreeMap<String, f64>,
    #[serde(rename = "spendCapUsd")]
    pub spend_cap_usd: Option<f64>,
    pub grants: BTreeMap<String, Value>,
}

fn wire_err(path: &str, msg: impl Into<String>) -> SpecProblem {
    SpecProblem::new(path, msg, SpecProblemKind::SchemaViolation)
}

fn id<T, E: ToString>(
    raw: String,
    f: impl FnOnce(String) -> Result<T, E>,
) -> Result<T, SpecProblem> {
    f(raw).map_err(|e| wire_err("", e.to_string()))
}

fn opt_id<T, E: ToString>(
    raw: Option<String>,
    f: impl FnOnce(String) -> Result<T, E>,
) -> Result<Option<T>, SpecProblem> {
    raw.map(|s| id(s, f)).transpose()
}

fn vec_id<T, E: ToString>(
    raw: Vec<String>,
    f: impl Fn(String) -> Result<T, E>,
) -> Result<Vec<T>, SpecProblem> {
    raw.into_iter().map(|s| id(s, &f)).collect()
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

pub(super) fn convert_class(raw: RawClass) -> Result<ClassDecl, SpecProblem> {
    let delegated_when_away = raw
        .delegated_when_away
        .into_iter()
        .map(|d| {
            Ok(DelegationDecl {
                role: id(d.role, RoleName::new)?,
                for_role: id(d.for_role, RoleName::new)?,
            })
        })
        .collect::<Result<Vec<_>, SpecProblem>>()?;
    Ok(ClassDecl {
        authorized_roles: vec_id(raw.authorized_roles, RoleName::new)?,
        delegated_when_away,
        requires: vec_id(raw.requires, CheckId::new)?,
        admits_impossible: raw.admits_impossible,
    })
}

pub(super) fn convert_check(raw: RawCheck) -> Result<CheckDecl, SpecProblem> {
    Ok(CheckDecl {
        input_schema: id(raw.input, SchemaName::new)?,
    })
}

pub(super) fn convert_action(raw: RawAction) -> Result<ActionDecl, SpecProblem> {
    Ok(ActionDecl {
        input_schema: id(raw.input, SchemaName::new)?,
        output_schema: id(raw.output, SchemaName::new)?,
        class: opt_id(raw.class, ClassName::new)?,
        revert: opt_id(raw.revert, ActionId::new)?,
        release: opt_id(raw.release, ActionId::new)?,
        reversible: raw.reversible,
    })
}

pub(super) fn convert_message(raw: RawMessage) -> Result<MessageDecl, SpecProblem> {
    let ack = match raw.ack.kind {
        RawAckKind::None => AckDecl::None,
    };
    Ok(MessageDecl {
        payload_schema: id(raw.payload, SchemaName::new)?,
        template: raw.template,
        ack,
    })
}

pub(super) fn convert_protocol(pname: &str, raw: RawProtocol) -> Result<ProtocolSpec, SpecProblem> {
    let ppath = format!("protocols.{pname}");
    let role_views = raw
        .role_views
        .into_iter()
        .map(|(r, v)| Ok((id(r, RoleName::new)?, convert_view_policy(&v))))
        .collect::<Result<BTreeMap<_, _>, SpecProblem>>()?;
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
        states: vec_id(raw.states, StateName::new)?,
        start: id(raw.start, StateName::new)?,
        final_states: vec_id(raw.final_states, StateName::new)?,
        data_schema: id(raw.data, SchemaName::new)?,
        open_data: opt_id(raw.open_data, SchemaName::new)?,
        engine_managed_fields,
        predecessor_field: raw.predecessor_field,
        role_views,
        children: vec_id(raw.children, ProtocolName::new)?,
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
        name: id(raw.name, StepName::new)?,
        from: id(raw.from, StateName::new)?,
        to: id(raw.to, StateName::new)?,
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
                    let lim = parse_bound_limit(&n, &format!("{bpath}.byField.values.{k}"))?;
                    Ok((k, lim))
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
        on_limit: id(raw.on_limit, RoleName::new)?,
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
            check: id(check, CheckId::new)?,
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
            roles: vec_id(roles, RoleName::new)?,
            shape: id(shape, SchemaName::new)?,
            variants,
        }),
        RawNeed::Authorization {
            class,
            class_from_case_field,
            allowed_classes,
        } => convert_auth_need(class, class_from_case_field, allowed_classes, npath),
        RawNeed::Children {
            protocol,
            condition,
            state,
            allow_empty,
        } => Ok(NeedSpec::Children {
            protocol: opt_id(protocol, ProtocolName::new)?,
            condition: convert_children_condition(&condition, state, npath)?,
            allow_empty,
        }),
        RawNeed::Message {
            message_kind,
            from_roles,
        } => Ok(NeedSpec::Message {
            message_kind: id(message_kind, MessageKindName::new)?,
            from_roles: vec_id(from_roles, RoleName::new)?,
        }),
        RawNeed::BoundReached { step } => Ok(NeedSpec::BoundReached {
            step: id(step, StepName::new)?,
        }),
    }
}

fn convert_children_condition(
    condition: &str,
    state: Option<String>,
    npath: &str,
) -> Result<ChildrenCondition, SpecProblem> {
    match condition {
        "ended" => Ok(ChildrenCondition::Ended),
        "state" => {
            let st = state.ok_or_else(|| {
                wire_err(
                    &format!("{npath}.state"),
                    "children condition \"state\" requires field \"state\"",
                )
            })?;
            Ok(ChildrenCondition::State(id(st, StateName::new)?))
        }
        other => Err(wire_err(
            &format!("{npath}.condition"),
            format!("invalid children condition {other:?}"),
        )),
    }
}

fn convert_auth_need(
    class: Option<String>,
    field: Option<String>,
    allowed: Vec<String>,
    npath: &str,
) -> Result<NeedSpec, SpecProblem> {
    if let Some(c) = class {
        return Ok(NeedSpec::Authorization(AuthorizationTarget::Fixed(id(
            c,
            ClassName::new,
        )?)));
    }
    Ok(NeedSpec::Authorization(
        AuthorizationTarget::FromCaseField {
            field: field.ok_or_else(|| wire_err(npath, "missing classFromCaseField"))?,
            allowed_classes: vec_id(allowed, ClassName::new)?,
        },
    ))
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
            protocol: id(protocol, ProtocolName::new)?,
            for_role: id(for_role, RoleName::new)?,
            seat_scope_from_field,
            data_map: convert_args(data_map),
        }),
        RawEffect::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => Ok(EffectSpec::EmitMessage {
            message_kind: id(message_kind, MessageKindName::new)?,
            to_role: id(to_role, RoleName::new)?,
            payload_map: convert_args(payload_map),
        }),
        RawEffect::CallAction { action, args } => Ok(EffectSpec::CallAction {
            action: id(action, ActionId::new)?,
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
