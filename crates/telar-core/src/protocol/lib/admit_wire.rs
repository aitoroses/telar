use super::ids::{
    ActionId, BoundName, CasesHash, CheckId, ClassName, MessageKindName, ProtocolName, RoleName,
    RosterHash, SchemaName, StateName, StepName,
};
use super::jcs::ExactJson;
use super::json_schema::JsonInteger;
use super::schema::decode_type_schema;
use super::spec::{
    ActionDecl, ArgValue, AuthorizationTarget, BoundByField, BoundLimit, BoundSpec, CasesSpec,
    CasesSpecParts, CheckDecl, ChildrenCondition, ClassDecl, EffectSpec, EngineManagedFieldPolicy,
    MessageDecl, NeedSpec, ProtocolSpec, RecordDataSource, RecordMode, RosterSpec, SeatBinding,
    SpecProblem, SpecProblemKind, StepBound, StepSpec,
};
use crate::seat::{ViewKind, ViewPolicy};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

fn map_views(raw: BTreeMap<RoleName, RawViewPolicy>) -> BTreeMap<RoleName, ViewPolicy> {
    BTreeMap::from_iter(raw.into_iter().map(|(k, v)| (k, convert_view_policy(&v))))
}

type MapRes<K, V> = Result<BTreeMap<K, V>, Vec<SpecProblem>>;

fn try_map<K: Ord, R, V>(
    raw: BTreeMap<K, R>,
    f: impl Fn(&K, R) -> Result<V, SpecProblem>,
) -> MapRes<K, V> {
    raw.into_iter()
        .map(|(k, v)| f(&k, v).map(|val| (k, val)).map_err(|p| vec![p]))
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
    governed_by: ClassName,
    schemas: BTreeMap<SchemaName, Value>,
    classes: BTreeMap<ClassName, ClassDecl>,
    roles: BTreeMap<RoleName, RawViewPolicy>,
    checks: BTreeMap<CheckId, CheckDecl>,
    actions: BTreeMap<ActionId, ActionDecl>,
    messages: BTreeMap<MessageKindName, MessageDecl>,
    root: ProtocolName,
    protocols: BTreeMap<ProtocolName, RawProtocol>,
    roster: RawRoster,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawViewPolicy {
    view: ViewKind,
    #[serde(default)]
    include_predecessor: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawProtocol {
    states: Vec<StateName>,
    start: StateName,
    #[serde(rename = "final")]
    final_states: Vec<StateName>,
    data: SchemaName,
    open_data: Option<SchemaName>,
    #[serde(default)]
    engine_managed_fields: BTreeMap<String, EngineManagedFieldPolicy>,
    predecessor_field: Option<String>,
    #[serde(default)]
    role_views: BTreeMap<RoleName, RawViewPolicy>,
    children: Vec<ProtocolName>,
    #[serde(default, rename = "bounds")]
    _bounds: BTreeMap<BoundName, Value>,
    steps: Vec<RawStep>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawStep {
    name: StepName,
    from: StateName,
    to: StateName,
    needs: Vec<RawNeed>,
    then: Vec<RawEffect>,
    #[serde(rename = "bound")]
    _bound: Option<Value>,
    #[serde(default)]
    optional: bool,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawChildrenCondition {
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
        check: CheckId,
        args: BTreeMap<String, ArgValue>,
    },
    Any {
        of: Vec<Self>,
    },
    Answer {
        roles: Vec<RoleName>,
        shape: SchemaName,
        variants: Option<Vec<String>>,
    },
    Authorization {
        class: Option<ClassName>,
        class_from_case_field: Option<String>,
        #[serde(default)]
        allowed_classes: Vec<ClassName>,
    },
    Children {
        protocol: Option<ProtocolName>,
        condition: RawChildrenCondition,
        state: Option<StateName>,
        allow_empty: bool,
    },
    Message {
        message_kind: MessageKindName,
        from_roles: Vec<RoleName>,
    },
    BoundReached {
        step: StepName,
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
        mode: RecordMode,
        target_field: String,
        from_answer_field: Option<String>,
        value: Option<ArgValue>,
        value_map: Option<BTreeMap<String, ArgValue>>,
    },
    OpenChild {
        protocol: ProtocolName,
        for_role: RoleName,
        seat_scope_from_field: Option<String>,
        data_map: BTreeMap<String, ArgValue>,
    },
    EmitMessage {
        message_kind: MessageKindName,
        to_role: RoleName,
        #[serde(default)]
        payload_map: BTreeMap<String, ArgValue>,
    },
    CallAction {
        action: ActionId,
        args: BTreeMap<String, ArgValue>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawRoster {
    seating: BTreeMap<RoleName, SeatBinding>,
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
    let schemas = try_map(raw.schemas, |k, v| {
        decode_type_schema(&v).map_err(|e| wire_err(&format!("schemas.{k}"), e))
    })?;
    let exact_protos = exact.get("protocols");
    let protocols = try_map(raw.protocols, |k, v| {
        convert_protocol(k, v, exact_protos.and_then(|p| p.get(k.as_str())))
    })?;
    let cases = CasesSpec::from_parts(CasesSpecParts {
        name: raw.name,
        governed_by: raw.governed_by,
        schemas,
        roles: map_views(raw.roles),
        classes: raw.classes,
        checks: raw.checks,
        actions: raw.actions,
        messages: raw.messages,
        root: raw.root,
        protocols,
        canonical_cases_json,
        cases_hash,
    });
    let roster = RosterSpec {
        seating: raw.roster.seating,
        caps: raw.roster.caps,
        spend_cap_usd: raw.roster.spend_cap_usd,
        grants: raw.roster.grants,
        canonical_roster_json,
        roster_hash,
    };
    Ok((cases, roster))
}

const fn convert_view_policy(raw: &RawViewPolicy) -> ViewPolicy {
    let policy = ViewPolicy::new(raw.view);
    if raw.include_predecessor {
        policy.with_predecessor()
    } else {
        policy
    }
}

fn convert_protocol(
    pname: &ProtocolName,
    raw: RawProtocol,
    exact_proto: Option<&ExactJson>,
) -> Result<ProtocolSpec, SpecProblem> {
    let ppath = format!("protocols.{pname}");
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
        states: raw.states,
        start: raw.start,
        final_states: raw.final_states,
        data_schema: raw.data,
        open_data: raw.open_data,
        engine_managed_fields: raw.engine_managed_fields,
        predecessor_field: raw.predecessor_field,
        role_views: map_views(raw.role_views),
        children: raw.children,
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
        name: raw.name,
        from: raw.from,
        to: raw.to,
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

fn convert_need(raw: RawNeed, npath: &str) -> Result<NeedSpec, SpecProblem> {
    match raw {
        RawNeed::Check { check, args } => Ok(NeedSpec::Check { check, args }),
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
            roles,
            shape,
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
            protocol,
            condition: convert_child_cond(condition, state, npath)?,
            allow_empty,
        }),
        RawNeed::Message {
            message_kind,
            from_roles,
        } => Ok(NeedSpec::Message {
            message_kind,
            from_roles,
        }),
        RawNeed::BoundReached { step } => Ok(NeedSpec::BoundReached { step }),
    }
}

fn convert_auth(
    class: Option<ClassName>,
    field: Option<String>,
    allowed_classes: Vec<ClassName>,
    npath: &str,
) -> Result<NeedSpec, SpecProblem> {
    let target = match class {
        Some(c) => AuthorizationTarget::Fixed(c),
        None => AuthorizationTarget::FromCaseField {
            field: field.ok_or_else(|| wire_err(npath, "missing classFromCaseField"))?,
            allowed_classes,
        },
    };
    Ok(NeedSpec::Authorization(target))
}

fn convert_child_cond(
    condition: RawChildrenCondition,
    state: Option<StateName>,
    npath: &str,
) -> Result<ChildrenCondition, SpecProblem> {
    match condition {
        RawChildrenCondition::Ended if state.is_some() => Err(wire_err(
            &format!("{npath}.state"),
            "state is forbidden when children condition is \"ended\"",
        )),
        RawChildrenCondition::Ended => Ok(ChildrenCondition::Ended),
        RawChildrenCondition::State => state
            .map(ChildrenCondition::State)
            .ok_or_else(|| wire_err(&format!("{npath}.state"), "children state required")),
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
            let source = match (from_answer_field, value, value_map) {
                (Some(f), _, _) => RecordDataSource::FromAnswerField(f),
                (_, Some(v), _) => RecordDataSource::Value(v),
                (_, _, Some(m)) => RecordDataSource::ValueMap(m),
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
            protocol,
            for_role,
            seat_scope_from_field,
            data_map,
        }),
        RawEffect::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        } => Ok(EffectSpec::EmitMessage {
            message_kind,
            to_role,
            payload_map,
        }),
        RawEffect::CallAction { action, args } => Ok(EffectSpec::CallAction { action, args }),
    }
}

#[cfg(test)]
mod tests {
    use super::{RawChildrenCondition, RawEffect, RawViewPolicy};
    use crate::protocol::lib::schema::decode_type_schema;
    use crate::protocol::lib::spec::{AckDecl, EffortLevel};
    use serde_json::from_str;

    #[test]
    fn closed_wire_enums_and_schema_reject_invalid_values() {
        assert!(from_str::<RawViewPolicy>(r#"{"view":"x"}"#).is_err());
        assert!(from_str::<EffortLevel>(r#""x""#).is_err());
        assert!(from_str::<AckDecl>(r#"{"kind":"x"}"#).is_err());
        assert!(from_str::<AckDecl>(r#"{"kind":"none","x":1}"#).is_err());
        assert!(from_str::<RawChildrenCondition>(r#""x""#).is_err());
        let e = r#"{"kind":"record-data","mode":"x","targetField":"a","fromAnswerField":"b"}"#;
        assert!(from_str::<RawEffect>(e).is_err());
        let bad = |s| assert!(decode_type_schema(&from_str(s).unwrap()).is_err());
        bad(r#"{"kind":"ref","target":"x"}"#);
        bad(r#"{"kind":"array","item":{"kind":"string"},"minItems":1}"#);
        bad(r#"{"kind":"array","item":{"kind":"string"},"unique":true}"#);
    }
}
