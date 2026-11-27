use super::ids::{
    ActionId, CheckId, ClassName, MessageKindName, ProtocolName, RoleName, SchemaName, StateName,
    StepName,
};
use super::spec::{
    AckDecl, ActionDecl, ArgValue, AuthorizationTarget, BoundByField, BoundSpec, CheckDecl,
    ChildrenCondition, ClassDecl, DelegationDecl, EffectSpec, EffortLevel,
    EngineManagedFieldPolicy, MessageDecl, NeedSpec, ProtocolSpec, RecordDataSource, RecordMode,
    SeatBinding, StepSpec,
};
use crate::seat::{ViewKind, ViewPolicy};
use core::num::NonZeroU32;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub(super) struct RawSpec {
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
pub(super) struct RawViewPolicy {
    pub view: String,
    #[serde(default, rename = "includePredecessor")]
    pub include_predecessor: bool,
}

#[derive(Deserialize)]
pub(super) struct RawDelegation {
    pub role: String,
    #[serde(rename = "forRole")]
    pub for_role: String,
}

#[derive(Deserialize)]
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
pub(super) struct RawCheck {
    pub input: String,
}

#[derive(Deserialize)]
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
pub(super) struct RawAck {
    #[serde(default)]
    pub required: bool,
    pub schema: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RawMessage {
    pub payload: String,
    pub template: String,
    pub ack: Option<RawAck>,
}

#[derive(Deserialize)]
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
pub(super) struct RawEngineManaged {
    pub default: Option<Value>,
    #[serde(default, rename = "allowFromParentEffect")]
    pub allow_from_parent_effect: bool,
}

#[derive(Deserialize)]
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
pub(super) struct RawBound {
    pub max: NonZeroU32,
    #[serde(rename = "byField")]
    pub by_field: Option<RawBoundByField>,
    #[serde(rename = "onLimit")]
    pub on_limit: String,
}

#[derive(Deserialize)]
pub(super) struct RawBoundByField {
    pub field: String,
    pub values: BTreeMap<String, NonZeroU32>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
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

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(super) enum RawEffect {
    RecordData {
        mode: String,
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
pub(super) enum RawArgValue {
    #[serde(rename = "$field")]
    Field(String),
    #[serde(rename = "$answer")]
    Answer(String),
    #[serde(rename = "$literal")]
    Literal(Value),
}

#[derive(Deserialize)]
pub(super) struct RawRoster {
    pub seating: BTreeMap<String, RawSeatBinding>,
    pub caps: BTreeMap<String, f64>,
    pub grants: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
pub(super) struct RawSeatBinding {
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub account: Option<String>,
}

pub(super) fn convert_view_policy(raw: &RawViewPolicy) -> Result<ViewPolicy, String> {
    let kind = match raw.view.as_str() {
        "all" => ViewKind::All,
        "lineage" => ViewKind::Lineage,
        "blind" => ViewKind::Blind,
        other => return Err(format!("invalid view kind {other:?}")),
    };
    let policy = ViewPolicy::new(kind);
    Ok(if raw.include_predecessor {
        policy.with_predecessor()
    } else {
        policy
    })
}

pub(super) fn convert_class(raw: RawClass) -> Result<ClassDecl, String> {
    let authorized_roles = raw
        .authorized_roles
        .into_iter()
        .map(RoleName::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let delegated_when_away = raw
        .delegated_when_away
        .into_iter()
        .map(|d| {
            Ok::<_, String>(DelegationDecl {
                role: RoleName::new(d.role).map_err(|e| e.to_string())?,
                for_role: RoleName::new(d.for_role).map_err(|e| e.to_string())?,
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let requires = raw
        .requires
        .into_iter()
        .map(CheckId::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(ClassDecl {
        authorized_roles,
        delegated_when_away,
        requires,
        admits_impossible: raw.admits_impossible,
    })
}

pub(super) fn convert_check(raw: RawCheck) -> Result<CheckDecl, String> {
    Ok(CheckDecl {
        input_schema: SchemaName::new(raw.input).map_err(|e| e.to_string())?,
    })
}

pub(super) fn convert_action(raw: RawAction) -> Result<ActionDecl, String> {
    Ok(ActionDecl {
        input_schema: SchemaName::new(raw.input).map_err(|e| e.to_string())?,
        output_schema: SchemaName::new(raw.output).map_err(|e| e.to_string())?,
        class: raw
            .class
            .map(ClassName::new)
            .transpose()
            .map_err(|e| e.to_string())?,
        revert: raw
            .revert
            .map(ActionId::new)
            .transpose()
            .map_err(|e| e.to_string())?,
        release: raw
            .release
            .map(ActionId::new)
            .transpose()
            .map_err(|e| e.to_string())?,
        reversible: raw.reversible,
    })
}

pub(super) fn convert_message(raw: RawMessage) -> Result<MessageDecl, String> {
    let ack = raw
        .ack
        .map(|a| {
            Ok::<_, String>(AckDecl {
                required: a.required,
                schema: a
                    .schema
                    .map(SchemaName::new)
                    .transpose()
                    .map_err(|e| e.to_string())?,
            })
        })
        .transpose()?;
    Ok(MessageDecl {
        payload_schema: SchemaName::new(raw.payload).map_err(|e| e.to_string())?,
        template: raw.template,
        ack,
    })
}

pub(super) fn convert_protocol(raw: RawProtocol) -> Result<ProtocolSpec, String> {
    let states = parse_ids(raw.states, StateName::new)?;
    let final_states = parse_ids(raw.final_states, StateName::new)?;
    let mut role_views = BTreeMap::new();
    for (r, v) in raw.role_views {
        role_views.insert(
            RoleName::new(r).map_err(|e| e.to_string())?,
            convert_view_policy(&v)?,
        );
    }
    let children = parse_ids(raw.children, ProtocolName::new)?;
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
        .map(convert_step)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ProtocolSpec {
        states,
        start: StateName::new(raw.start).map_err(|e| e.to_string())?,
        final_states,
        data_schema: SchemaName::new(raw.data).map_err(|e| e.to_string())?,
        open_data: raw
            .open_data
            .map(SchemaName::new)
            .transpose()
            .map_err(|e| e.to_string())?,
        engine_managed_fields,
        predecessor_field: raw.predecessor_field,
        role_views,
        children,
        steps,
    })
}

fn parse_ids<T, E: ToString>(
    raw: Vec<String>,
    f: impl Fn(String) -> Result<T, E>,
) -> Result<Vec<T>, String> {
    raw.into_iter()
        .map(|s| f(s).map_err(|e| e.to_string()))
        .collect()
}

fn convert_step(raw: RawStep) -> Result<StepSpec, String> {
    let needs = raw
        .needs
        .into_iter()
        .map(convert_need)
        .collect::<Result<Vec<_>, _>>()?;
    let then = raw
        .then
        .into_iter()
        .map(convert_effect)
        .collect::<Result<Vec<_>, _>>()?;
    let bound = raw
        .bound
        .map(|b| {
            Ok::<_, String>(BoundSpec {
                max: b.max,
                by_field: b.by_field.map(|bf| BoundByField {
                    field: bf.field,
                    values: bf.values,
                }),
                on_limit: RoleName::new(b.on_limit).map_err(|e| e.to_string())?,
            })
        })
        .transpose()?;
    Ok(StepSpec {
        name: StepName::new(raw.name).map_err(|e| e.to_string())?,
        from: StateName::new(raw.from).map_err(|e| e.to_string())?,
        to: StateName::new(raw.to).map_err(|e| e.to_string())?,
        needs,
        then,
        bound,
        optional: raw.optional,
    })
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

fn convert_need(raw: RawNeed) -> Result<NeedSpec, String> {
    match raw {
        RawNeed::Check { check, args } => Ok(NeedSpec::Check {
            check: CheckId::new(check).map_err(|e| e.to_string())?,
            args: convert_args(args),
        }),
        RawNeed::Any { of } => Ok(NeedSpec::Any {
            of: of
                .into_iter()
                .map(convert_need)
                .collect::<Result<Vec<_>, _>>()?,
        }),
        RawNeed::Answer {
            roles,
            shape,
            variants,
        } => Ok(NeedSpec::Answer {
            roles: parse_ids(roles, RoleName::new)?,
            shape: SchemaName::new(shape).map_err(|e| e.to_string())?,
            variants,
        }),
        RawNeed::Authorization {
            class,
            class_from_case_field,
            allowed_classes,
        } => convert_auth_need(class, class_from_case_field, allowed_classes),
        RawNeed::Children {
            protocol,
            condition,
            state,
            allow_empty,
        } => Ok(NeedSpec::Children {
            protocol: protocol
                .map(ProtocolName::new)
                .transpose()
                .map_err(|e| e.to_string())?,
            condition: convert_children_condition(&condition, state)?,
            allow_empty,
        }),
        RawNeed::Message {
            message_kind,
            from_roles,
        } => Ok(NeedSpec::Message {
            message_kind: MessageKindName::new(message_kind).map_err(|e| e.to_string())?,
            from_roles: parse_ids(from_roles, RoleName::new)?,
        }),
        RawNeed::BoundReached { step } => Ok(NeedSpec::BoundReached {
            step: StepName::new(step).map_err(|e| e.to_string())?,
        }),
    }
}

fn convert_children_condition(
    condition: &str,
    state: Option<String>,
) -> Result<ChildrenCondition, String> {
    match condition {
        "ended" => Ok(ChildrenCondition::Ended),
        "state" => Ok(ChildrenCondition::State(
            StateName::new(state.ok_or_else(|| String::from("missing children state"))?)
                .map_err(|e| e.to_string())?,
        )),
        other => Err(format!("invalid children condition {other:?}")),
    }
}

fn convert_auth_need(
    class: Option<String>,
    field: Option<String>,
    allowed: Vec<String>,
) -> Result<NeedSpec, String> {
    if let Some(c) = class {
        return Ok(NeedSpec::Authorization(AuthorizationTarget::Fixed(
            ClassName::new(c).map_err(|e| e.to_string())?,
        )));
    }
    let allowed_classes = allowed
        .into_iter()
        .map(ClassName::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(NeedSpec::Authorization(
        AuthorizationTarget::FromCaseField {
            field: field.ok_or_else(|| String::from("missing classFromCaseField"))?,
            allowed_classes,
        },
    ))
}

fn convert_effect(raw: RawEffect) -> Result<EffectSpec, String> {
    match raw {
        RawEffect::RecordData {
            mode,
            target_field,
            from_answer_field,
            value,
            value_map,
        } => convert_record_data(&mode, target_field, from_answer_field, value, value_map),
        RawEffect::OpenChild {
            protocol,
            for_role,
            seat_scope_from_field,
            data_map,
        } => Ok(EffectSpec::OpenChild {
            protocol: ProtocolName::new(protocol).map_err(|e| e.to_string())?,
            for_role: RoleName::new(for_role).map_err(|e| e.to_string())?,
            seat_scope_from_field,
            data_map: convert_args(data_map),
        }),
        RawEffect::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => Ok(EffectSpec::EmitMessage {
            message_kind: MessageKindName::new(message_kind).map_err(|e| e.to_string())?,
            to_role: RoleName::new(to_role).map_err(|e| e.to_string())?,
            payload_map: convert_args(payload_map),
        }),
        RawEffect::CallAction { action, args } => Ok(EffectSpec::CallAction {
            action: ActionId::new(action).map_err(|e| e.to_string())?,
            args: convert_args(args),
        }),
    }
}

fn convert_record_data(
    mode: &str,
    target_field: String,
    from_answer_field: Option<String>,
    value: Option<RawArgValue>,
    value_map: Option<BTreeMap<String, RawArgValue>>,
) -> Result<EffectSpec, String> {
    let mode = match mode {
        "set" => RecordMode::Set,
        "append" => RecordMode::Append,
        other => return Err(format!("invalid record mode {other:?}")),
    };
    let source = if let Some(field) = from_answer_field {
        RecordDataSource::FromAnswerField(field)
    } else if let Some(val) = value {
        RecordDataSource::Value(convert_arg(val))
    } else if let Some(map) = value_map {
        RecordDataSource::ValueMap(convert_args(map))
    } else {
        return Err(String::from("missing record-data source"));
    };
    Ok(EffectSpec::RecordData {
        mode,
        target_field,
        source,
    })
}

pub(super) fn convert_seat_binding(raw: RawSeatBinding) -> Result<SeatBinding, String> {
    let effort = match raw.effort.as_str() {
        "low" => EffortLevel::Low,
        "medium" => EffortLevel::Medium,
        "high" => EffortLevel::High,
        other => return Err(format!("invalid effort {other:?}")),
    };
    Ok(SeatBinding {
        provider: raw.provider,
        model: raw.model,
        effort,
        account: raw.account,
    })
}
