use super::ids::{
    ActionId, CheckId, ClassName, MessageKindName, ProtocolName, RoleName, SchemaName, StateName,
    StepName, is_identifier, is_namespaced_or_id,
};
use super::schema::{FieldSchema, TypeSchema, reject_unknown_keys, resolve_struct_fields};
use super::spec::{
    AckDecl, ActionDecl, ArgValue, AuthorizationTarget, BoundByField, BoundSpec, CheckDecl,
    ChildrenCondition, ClassDecl, DelegationDecl, EffectSpec, EffortLevel, MessageDecl, NeedSpec,
    ProtocolSpec, RecordMode, RosterSpec, SeatBinding, SpecProblem, SpecProblemKind, StepSpec,
};
use crate::seat::{ViewKind, ViewPolicy};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct KnownSymbols<'a> {
    pub schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    pub classes: &'a BTreeMap<ClassName, ClassDecl>,
    pub roles: &'a BTreeMap<RoleName, ViewPolicy>,
    pub checks: &'a BTreeMap<CheckId, CheckDecl>,
    pub actions: &'a BTreeMap<ActionId, ActionDecl>,
    pub messages: &'a BTreeMap<MessageKindName, MessageDecl>,
    pub protocol_names: &'a BTreeSet<ProtocolName>,
}

pub(super) fn path_join(base: &str, seg: &str) -> String {
    if base.is_empty() {
        seg.to_owned()
    } else {
        format!("{base}.{seg}")
    }
}

pub(super) fn parse_view_policy(
    raw: &Value,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<ViewPolicy> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected view policy object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, &["view", "includePredecessor"], path, problems);
    let kind = match obj.get("view").and_then(Value::as_str) {
        Some("lineage") => Some(ViewKind::Lineage),
        Some("blind") => Some(ViewKind::Blind),
        Some("all") => Some(ViewKind::All),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, "view"),
                "view must be lineage, blind, or all",
            ));
            None
        }
    };
    let include_pred = match obj.get("includePredecessor") {
        None => Some(false),
        Some(Value::Bool(flag)) => Some(*flag),
        Some(_) => {
            problems.push(SpecProblem::schema(
                &path_join(path, "includePredecessor"),
                "expected boolean",
            ));
            None
        }
    };
    if !keys_ok {
        return None;
    }
    let policy = ViewPolicy::new(kind?);
    Some(if include_pred? {
        policy.with_predecessor()
    } else {
        policy
    })
}

pub(super) fn admit_roles(
    root: &Map<String, Value>,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<RoleName, ViewPolicy> {
    let mut out = BTreeMap::new();
    let Some(obj) = root.get("roles").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("roles", "expected roles object"));
        return out;
    };
    for (name, val) in obj {
        let rpath = format!("roles.{name}");
        let Ok(role) = RoleName::new(name) else {
            problems.push(SpecProblem::schema(&rpath, "invalid role identifier"));
            continue;
        };
        if let Some(policy) = parse_view_policy(val, &rpath, problems) {
            out.insert(role, policy);
        }
    }
    out
}

pub(super) fn admit_checks(
    root: &Map<String, Value>,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<CheckId, CheckDecl> {
    let mut out = BTreeMap::new();
    let Some(obj) = root.get("checks").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("checks", "expected checks object"));
        return out;
    };
    for (name, val) in obj {
        let cpath = format!("checks.{name}");
        let Ok(id) = CheckId::new(name) else {
            problems.push(SpecProblem::schema(&cpath, "invalid check id"));
            continue;
        };
        let Some(decl) = val.as_object() else {
            problems.push(SpecProblem::schema(&cpath, "expected check object"));
            continue;
        };
        let keys_ok = reject_unknown_keys(decl, &["input"], &cpath, problems);
        let input = require_schema_ref(decl, "input", &cpath, schemas, problems);
        if keys_ok && let Some(input_schema) = input {
            out.insert(id, CheckDecl { input_schema });
        }
    }
    out
}

pub(super) fn admit_classes(
    root: &Map<String, Value>,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    checks: &BTreeMap<CheckId, CheckDecl>,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<ClassName, ClassDecl> {
    let mut out = BTreeMap::new();
    let Some(obj) = root.get("classes").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("classes", "expected classes object"));
        return out;
    };
    for (name, val) in obj {
        let cpath = format!("classes.{name}");
        let Ok(class_name) = ClassName::new(name) else {
            problems.push(SpecProblem::schema(&cpath, "invalid class identifier"));
            continue;
        };
        if let Some(decl) = parse_class_decl(val, &cpath, roles, checks, problems) {
            out.insert(class_name, decl);
        }
    }
    out
}

fn parse_class_decl(
    val: &Value,
    path: &str,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    checks: &BTreeMap<CheckId, CheckDecl>,
    problems: &mut Vec<SpecProblem>,
) -> Option<ClassDecl> {
    let Some(obj) = val.as_object() else {
        problems.push(SpecProblem::schema(path, "expected class object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(
        obj,
        &[
            "authorizedRoles",
            "delegatedWhenAway",
            "requires",
            "admitsImpossible",
        ],
        path,
        problems,
    );
    let authorized_roles = parse_role_list(obj, "authorizedRoles", path, roles, problems);
    let delegated = parse_delegations(obj, path, roles, problems);
    let requires = parse_requires_checks(obj, path, checks, problems);
    let admits_impossible = obj
        .get("admitsImpossible")
        .and_then(Value::as_bool)
        .map_or_else(
            || {
                problems.push(SpecProblem::schema(
                    &path_join(path, "admitsImpossible"),
                    "expected boolean",
                ));
                None
            },
            Some,
        );
    if !keys_ok {
        return None;
    }
    Some(ClassDecl {
        authorized_roles: authorized_roles?,
        delegated_when_away: delegated?,
        requires: requires?,
        admits_impossible: admits_impossible?,
    })
}

fn parse_role_list(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<RoleName>> {
    let lpath = path_join(path, key);
    let Some(arr) = obj.get(key).and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&lpath, "expected non-empty array"));
        return None;
    };
    if arr.is_empty() {
        problems.push(SpecProblem::schema(&lpath, "must not be empty"));
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{lpath}[{idx}]");
        let Some(name) = item.as_str() else {
            problems.push(SpecProblem::schema(&ipath, "expected role string"));
            continue;
        };
        let Ok(role) = RoleName::new(name) else {
            problems.push(SpecProblem::schema(&ipath, "invalid role identifier"));
            continue;
        };
        if !roles.contains_key(&role) {
            problems.push(SpecProblem::new(
                &ipath,
                format!("unknown role {role}"),
                SpecProblemKind::UnknownReference,
            ));
            continue;
        }
        if !seen.insert(role.clone()) {
            problems.push(SpecProblem::schema(
                &ipath,
                format!("duplicate role {role}"),
            ));
            continue;
        }
        out.push(role);
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_delegations(
    obj: &Map<String, Value>,
    path: &str,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<DelegationDecl>> {
    let Some(raw) = obj.get("delegatedWhenAway") else {
        return Some(Vec::new());
    };
    let dpath = path_join(path, "delegatedWhenAway");
    let Some(arr) = raw.as_array() else {
        problems.push(SpecProblem::schema(&dpath, "expected array"));
        return None;
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{dpath}[{idx}]");
        let Some(entry) = item.as_object() else {
            problems.push(SpecProblem::schema(&ipath, "expected delegation object"));
            continue;
        };
        let ok = reject_unknown_keys(entry, &["role", "forRole"], &ipath, problems);
        let role = require_role_ref(entry, "role", &ipath, roles, problems);
        let for_role = require_role_ref(entry, "forRole", &ipath, roles, problems);
        if ok && let (Some(role), Some(for_role)) = (role, for_role) {
            out.push(DelegationDecl { role, for_role });
        }
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_requires_checks(
    obj: &Map<String, Value>,
    path: &str,
    checks: &BTreeMap<CheckId, CheckDecl>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<CheckId>> {
    let rpath = path_join(path, "requires");
    let Some(arr) = obj.get("requires").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&rpath, "expected array"));
        return None;
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{rpath}[{idx}]");
        let Some(name) = item.as_str() else {
            problems.push(SpecProblem::schema(&ipath, "expected check id string"));
            continue;
        };
        let Ok(check) = CheckId::new(name) else {
            problems.push(SpecProblem::schema(&ipath, "invalid check id"));
            continue;
        };
        if !checks.contains_key(&check) {
            problems.push(SpecProblem::new(
                &ipath,
                format!("unknown check {check}"),
                SpecProblemKind::UnknownReference,
            ));
            continue;
        }
        out.push(check);
    }
    (out.len() == arr.len()).then_some(out)
}

struct ActionContext<'a> {
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    classes: &'a BTreeMap<ClassName, ClassDecl>,
    declared_actions: &'a BTreeSet<ActionId>,
}

pub(super) fn admit_actions(
    root: &Map<String, Value>,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    classes: &BTreeMap<ClassName, ClassDecl>,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<ActionId, ActionDecl> {
    let mut out = BTreeMap::new();
    let Some(obj) = root.get("actions").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("actions", "expected actions object"));
        return out;
    };
    let declared: BTreeSet<ActionId> = obj.keys().filter_map(|k| ActionId::new(k).ok()).collect();
    let ctx = ActionContext {
        schemas,
        classes,
        declared_actions: &declared,
    };
    for (name, val) in obj {
        let apath = format!("actions.{name}");
        let Ok(id) = ActionId::new(name) else {
            problems.push(SpecProblem::schema(&apath, "invalid action id"));
            continue;
        };
        if let Some(decl) = parse_action_decl(val, &apath, &ctx, problems) {
            out.insert(id, decl);
        }
    }
    out
}

fn parse_action_decl(
    val: &Value,
    path: &str,
    ctx: &ActionContext<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<ActionDecl> {
    let Some(obj) = val.as_object() else {
        problems.push(SpecProblem::schema(path, "expected action object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(
        obj,
        &[
            "input",
            "output",
            "class",
            "revert",
            "release",
            "reversible",
        ],
        path,
        problems,
    );
    let input = require_schema_ref(obj, "input", path, ctx.schemas, problems);
    let output = require_schema_ref(obj, "output", path, ctx.schemas, problems);
    let class = optional_class_ref(obj, "class", path, ctx.classes, problems).ok();
    let revert = optional_action_ref(obj, "revert", path, ctx.declared_actions, problems).ok();
    let release = optional_action_ref(obj, "release", path, ctx.declared_actions, problems).ok();
    let reversible = match obj.get("reversible") {
        None => Some(false),
        Some(Value::Bool(flag)) => Some(*flag),
        Some(_) => {
            problems.push(SpecProblem::schema(
                &path_join(path, "reversible"),
                "expected boolean",
            ));
            None
        }
    };
    if !keys_ok {
        return None;
    }
    Some(ActionDecl {
        input_schema: input?,
        output_schema: output?,
        class: class?,
        revert: revert?,
        release: release?,
        reversible: reversible?,
    })
}

pub(super) fn admit_messages(
    root: &Map<String, Value>,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) -> BTreeMap<MessageKindName, MessageDecl> {
    let mut out = BTreeMap::new();
    let Some(obj) = root.get("messages").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("messages", "expected messages object"));
        return out;
    };
    for (name, val) in obj {
        let mpath = format!("messages.{name}");
        let Ok(kind_name) = MessageKindName::new(name) else {
            problems.push(SpecProblem::schema(&mpath, "invalid message identifier"));
            continue;
        };
        if let Some(decl) = parse_message_decl(val, &mpath, schemas, problems) {
            out.insert(kind_name, decl);
        }
    }
    out
}

fn parse_message_decl(
    val: &Value,
    path: &str,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) -> Option<MessageDecl> {
    let Some(obj) = val.as_object() else {
        problems.push(SpecProblem::schema(path, "expected message object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, &["payload", "template", "ack"], path, problems);
    let payload = require_schema_ref(obj, "payload", path, schemas, problems);
    let template = match obj.get("template").and_then(Value::as_str) {
        Some(t) if !t.is_empty() => Some(t.to_owned()),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, "template"),
                "expected non-empty template string",
            ));
            None
        }
    };
    let ack = parse_ack_decl(obj, path, problems);
    if let (Some(payload_name), Some(tpl)) = (&payload, &template) {
        check_template_placeholders(
            tpl,
            payload_name,
            schemas,
            &path_join(path, "template"),
            problems,
        );
    }
    if !keys_ok {
        return None;
    }
    Some(MessageDecl {
        payload_schema: payload?,
        template: template?,
        ack: ack?,
    })
}

fn parse_ack_decl(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<AckDecl> {
    let apath = path_join(path, "ack");
    let Some(ack) = obj.get("ack").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema(&apath, "expected ack object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(ack, &["kind"], &apath, problems);
    if ack.get("kind").and_then(Value::as_str) != Some("none") {
        problems.push(SpecProblem::schema(
            &path_join(&apath, "kind"),
            "ack.kind must be \"none\"",
        ));
        return None;
    }
    keys_ok.then_some(AckDecl::None)
}

fn check_template_placeholders(
    template: &str,
    payload: &SchemaName,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    let Some(fields) = resolve_struct_fields(payload, schemas) else {
        problems.push(SpecProblem::new(
            path,
            format!("message payload {payload} must resolve to a struct schema"),
            SpecProblemKind::InvalidTemplate,
        ));
        return;
    };
    validate_placeholder_tokens(template, fields, path, problems);
}

fn validate_placeholder_tokens(
    template: &str,
    fields: &BTreeMap<String, FieldSchema>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    let mut rest = template;
    while let Some((_, after_open)) = rest.split_once("{{") {
        let Some((token, tail)) = after_open.split_once("}}") else {
            problems.push(SpecProblem::new(
                path,
                "unclosed template placeholder",
                SpecProblemKind::InvalidTemplate,
            ));
            return;
        };
        if token.is_empty() || token.contains('{') || token.contains('}') {
            problems.push(SpecProblem::new(
                path,
                format!("malformed template placeholder {token:?}"),
                SpecProblemKind::InvalidTemplate,
            ));
        } else if !fields.contains_key(token) {
            problems.push(SpecProblem::new(
                path,
                format!("template placeholder {token:?} not found in payload struct"),
                SpecProblemKind::InvalidTemplate,
            ));
        }
        rest = tail;
    }
}

pub(super) fn parse_arg_map(
    raw: &Value,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<BTreeMap<String, ArgValue>> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected arg map object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (k, v) in obj {
        let vpath = path_join(path, k);
        match parse_arg_value(v, &vpath, problems) {
            Some(arg) => {
                out.insert(k.clone(), arg);
            }
            None => all_ok = false,
        }
    }
    all_ok.then_some(out)
}

fn parse_arg_value(raw: &Value, path: &str, problems: &mut Vec<SpecProblem>) -> Option<ArgValue> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected argValue object"));
        return None;
    };
    if obj.len() != 1 {
        problems.push(SpecProblem::schema(
            path,
            "argValue must have exactly one of $field, $answer, or $literal",
        ));
        return None;
    }
    if let Some(val) = obj.get("$field") {
        return match val.as_str() {
            Some(s) if !s.is_empty() => Some(ArgValue::Field(s.to_owned())),
            _ => {
                problems.push(SpecProblem::schema(
                    &path_join(path, "$field"),
                    "expected non-empty field name",
                ));
                None
            }
        };
    }
    if let Some(val) = obj.get("$answer") {
        return match val.as_str() {
            Some(s) if !s.is_empty() => Some(ArgValue::Answer(s.to_owned())),
            _ => {
                problems.push(SpecProblem::schema(
                    &path_join(path, "$answer"),
                    "expected non-empty answer field name",
                ));
                None
            }
        };
    }
    if let Some(val) = obj.get("$literal") {
        return Some(ArgValue::Literal(val.clone()));
    }
    problems.push(SpecProblem::schema(
        path,
        "argValue key must be $field, $answer, or $literal",
    ));
    None
}

pub(super) fn parse_need_decl(
    raw: &Value,
    path: &str,
    symbols: &KnownSymbols<'_>,
    step_names: &BTreeSet<StepName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected need object"));
        return None;
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        problems.push(SpecProblem::schema(
            &path_join(path, "kind"),
            "missing kind",
        ));
        return None;
    };
    match kind {
        "check" => parse_check_need(obj, path, symbols, problems),
        "any" => parse_any_need(obj, path, symbols, step_names, problems),
        "answer" => parse_answer_need(obj, path, symbols, problems),
        "authorization" => parse_auth_need(obj, path, symbols, problems),
        "children" => parse_children_need(obj, path, symbols, problems),
        "message" => parse_message_need(obj, path, symbols, problems),
        "bound-reached" => parse_bound_reached_need(obj, path, step_names, problems),
        other => {
            problems.push(SpecProblem::schema(
                &path_join(path, "kind"),
                format!("unknown need kind {other:?}"),
            ));
            None
        }
    }
}

fn parse_check_need(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "check", "args"], path, problems);
    let cpath = path_join(path, "check");
    let check = match obj.get("check").and_then(Value::as_str) {
        Some(id) if is_namespaced_or_id(id) => match CheckId::new(id) {
            Ok(cid) if symbols.checks.contains_key(&cid) => Some(cid),
            Ok(cid) => {
                problems.push(SpecProblem::new(
                    &cpath,
                    format!("unknown check {cid}"),
                    SpecProblemKind::UnknownReference,
                ));
                None
            }
            Err(_) => None,
        },
        _ => {
            problems.push(SpecProblem::schema(&cpath, "invalid check id"));
            None
        }
    };
    let apath = path_join(path, "args");
    let args = if let Some(raw) = obj.get("args") {
        parse_arg_map(raw, &apath, problems)
    } else {
        problems.push(SpecProblem::schema(&apath, "missing check args"));
        None
    };
    if !keys_ok {
        return None;
    }
    Some(NeedSpec::Check {
        check: check?,
        args: args?,
    })
}

fn parse_any_need(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    step_names: &BTreeSet<StepName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "of"], path, problems);
    let opath = path_join(path, "of");
    let Some(arr) = obj.get("of").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&opath, "expected array"));
        return None;
    };
    if arr.len() < 2 {
        problems.push(SpecProblem::schema(
            &opath,
            "any.of requires at least 2 needs",
        ));
        return None;
    }
    let mut of = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{opath}[{idx}]");
        if let Some(need) = parse_need_decl(item, &ipath, symbols, step_names, problems) {
            of.push(need);
        }
    }
    if !keys_ok || of.len() != arr.len() {
        return None;
    }
    Some(NeedSpec::Any { of })
}

fn parse_answer_need(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "roles", "shape", "variants"], path, problems);
    let roles = parse_role_list(obj, "roles", path, symbols.roles, problems);
    let shape = require_schema_ref(obj, "shape", path, symbols.schemas, problems);
    let variants = parse_optional_unique_strings(obj, "variants", path, problems).ok();
    if !keys_ok {
        return None;
    }
    Some(NeedSpec::Answer {
        roles: roles?,
        shape: shape?,
        variants: variants?,
    })
}

fn parse_auth_need(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    if obj.contains_key("class") {
        let keys_ok = reject_unknown_keys(obj, &["kind", "class"], path, problems);
        let class = optional_class_ref(obj, "class", path, symbols.classes, problems)
            .ok()
            .flatten();
        if !keys_ok {
            return None;
        }
        return Some(NeedSpec::Authorization(AuthorizationTarget::Fixed(class?)));
    }
    let keys_ok = reject_unknown_keys(
        obj,
        &["kind", "classFromCaseField", "allowedClasses"],
        path,
        problems,
    );
    let field = match obj.get("classFromCaseField").and_then(Value::as_str) {
        Some(s) if !s.is_empty() => Some(s.to_owned()),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, "classFromCaseField"),
                "expected non-empty field name",
            ));
            None
        }
    };
    let allowed = parse_class_list(obj, "allowedClasses", path, symbols.classes, problems);
    if !keys_ok {
        return None;
    }
    Some(NeedSpec::Authorization(
        AuthorizationTarget::FromCaseField {
            field: field?,
            allowed_classes: allowed?,
        },
    ))
}

fn parse_children_need(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    let keys_ok = reject_unknown_keys(
        obj,
        &["kind", "protocol", "condition", "state", "allowEmpty"],
        path,
        problems,
    );
    let protocol = parse_optional_protocol_ref(obj, path, symbols.protocol_names, problems).ok();
    let allow_empty = obj.get("allowEmpty").and_then(Value::as_bool).map_or_else(
        || {
            problems.push(SpecProblem::schema(
                &path_join(path, "allowEmpty"),
                "expected boolean",
            ));
            None
        },
        Some,
    );
    let condition = parse_children_condition(obj, path, problems);
    if !keys_ok {
        return None;
    }
    Some(NeedSpec::Children {
        protocol: protocol?,
        condition: condition?,
        allow_empty: allow_empty?,
    })
}

fn parse_optional_protocol_ref(
    obj: &Map<String, Value>,
    path: &str,
    protocol_names: &BTreeSet<ProtocolName>,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<ProtocolName>, ()> {
    let Some(raw) = obj.get("protocol") else {
        return Ok(None);
    };
    let ppath = path_join(path, "protocol");
    match raw.as_str().and_then(|s| ProtocolName::new(s).ok()) {
        Some(p) if protocol_names.contains(&p) => Ok(Some(p)),
        Some(p) => {
            problems.push(SpecProblem::new(
                &ppath,
                format!("unknown protocol {p}"),
                SpecProblemKind::UnknownReference,
            ));
            Err(())
        }
        None => {
            problems.push(SpecProblem::schema(&ppath, "invalid protocol identifier"));
            Err(())
        }
    }
}

fn parse_children_condition(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<ChildrenCondition> {
    match obj.get("condition").and_then(Value::as_str) {
        Some("ended") => Some(ChildrenCondition::Ended),
        Some("state") => obj
            .get("state")
            .and_then(Value::as_str)
            .and_then(|s| StateName::new(s).ok())
            .map_or_else(
                || {
                    problems.push(SpecProblem::schema(
                        &path_join(path, "state"),
                        "expected valid state identifier",
                    ));
                    None
                },
                |state| Some(ChildrenCondition::State(state)),
            ),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, "condition"),
                "condition must be ended or state",
            ));
            None
        }
    }
}

fn parse_message_need(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "messageKind", "fromRoles"], path, problems);
    let mpath = path_join(path, "messageKind");
    let message_kind = match obj
        .get("messageKind")
        .and_then(Value::as_str)
        .and_then(|s| MessageKindName::new(s).ok())
    {
        Some(m) if symbols.messages.contains_key(&m) => Some(m),
        Some(m) => {
            problems.push(SpecProblem::new(
                &mpath,
                format!("unknown messageKind {m}"),
                SpecProblemKind::UnknownReference,
            ));
            None
        }
        None => {
            problems.push(SpecProblem::schema(&mpath, "invalid messageKind"));
            None
        }
    };
    let from_roles = parse_role_list(obj, "fromRoles", path, symbols.roles, problems);
    if !keys_ok {
        return None;
    }
    Some(NeedSpec::Message {
        message_kind: message_kind?,
        from_roles: from_roles?,
    })
}

fn parse_bound_reached_need(
    obj: &Map<String, Value>,
    path: &str,
    step_names: &BTreeSet<StepName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<NeedSpec> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "step"], path, problems);
    let spath = path_join(path, "step");
    let step = match obj
        .get("step")
        .and_then(Value::as_str)
        .and_then(|s| StepName::new(s).ok())
    {
        Some(s) if step_names.contains(&s) => Some(s),
        Some(s) => {
            problems.push(SpecProblem::new(
                &spath,
                format!("unknown step {s}"),
                SpecProblemKind::UnknownReference,
            ));
            None
        }
        None => {
            problems.push(SpecProblem::schema(&spath, "invalid step identifier"));
            None
        }
    };
    if !keys_ok {
        return None;
    }
    Some(NeedSpec::BoundReached { step: step? })
}

pub(super) fn parse_effect_decl(
    raw: &Value,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<EffectSpec> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected effect object"));
        return None;
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        problems.push(SpecProblem::schema(
            &path_join(path, "kind"),
            "missing kind",
        ));
        return None;
    };
    match kind {
        "record-data" => parse_record_data_effect(obj, path, problems),
        "open-child" => parse_open_child_effect(obj, path, symbols, problems),
        "emit-message" => parse_emit_message_effect(obj, path, symbols, problems),
        "call-action" => parse_call_action_effect(obj, path, symbols, problems),
        other => {
            problems.push(SpecProblem::schema(
                &path_join(path, "kind"),
                format!("unknown effect kind {other:?}"),
            ));
            None
        }
    }
}

fn parse_record_data_effect(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<EffectSpec> {
    let keys_ok = reject_unknown_keys(
        obj,
        &[
            "kind",
            "mode",
            "targetField",
            "fromAnswerField",
            "value",
            "valueMap",
        ],
        path,
        problems,
    );
    let mode = match obj.get("mode").and_then(Value::as_str) {
        Some("set") => Some(RecordMode::Set),
        Some("append") => Some(RecordMode::Append),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, "mode"),
                "mode must be set or append",
            ));
            None
        }
    };
    let target = require_non_empty_str(obj, "targetField", path, problems);
    let source = parse_record_data_source(obj, path, problems);
    if !keys_ok {
        return None;
    }
    Some(EffectSpec::RecordData {
        mode: mode?,
        target_field: target?,
        source: source?,
    })
}

fn parse_record_data_source(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<super::spec::RecordDataSource> {
    let count = usize::from(obj.contains_key("fromAnswerField"))
        .saturating_add(usize::from(obj.contains_key("value")))
        .saturating_add(usize::from(obj.contains_key("valueMap")));
    if count != 1 {
        problems.push(SpecProblem::schema(
            path,
            "record-data requires exactly one of fromAnswerField, value, or valueMap",
        ));
        return None;
    }
    if obj.contains_key("fromAnswerField") {
        return require_non_empty_str(obj, "fromAnswerField", path, problems)
            .map(super::spec::RecordDataSource::FromAnswerField);
    }
    if let Some(raw_val) = obj.get("value") {
        return parse_arg_value(raw_val, &path_join(path, "value"), problems)
            .map(super::spec::RecordDataSource::Value);
    }
    obj.get("valueMap")
        .and_then(|raw_map| parse_arg_map(raw_map, &path_join(path, "valueMap"), problems))
        .map(super::spec::RecordDataSource::ValueMap)
}

const OPEN_CHILD_KEYS: &[&str] = &[
    "kind",
    "protocol",
    "forRole",
    "seatScopeFromField",
    "dataMap",
];

fn parse_open_child_effect(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<EffectSpec> {
    let keys_ok = reject_unknown_keys(obj, OPEN_CHILD_KEYS, path, problems);
    let protocol = require_protocol_ref(obj, path, symbols.protocol_names, problems);
    let for_role = require_role_ref(obj, "forRole", path, symbols.roles, problems);
    let scope = parse_optional_non_empty(obj, "seatScopeFromField", path, problems).ok();
    let dpath = path_join(path, "dataMap");
    let data_map = if let Some(raw) = obj.get("dataMap") {
        parse_arg_map(raw, &dpath, problems)
    } else {
        problems.push(SpecProblem::schema(&dpath, "missing dataMap"));
        None
    };
    if !keys_ok {
        return None;
    }
    Some(EffectSpec::OpenChild {
        protocol: protocol?,
        for_role: for_role?,
        seat_scope_from_field: scope?,
        data_map: data_map?,
    })
}

fn require_protocol_ref(
    obj: &Map<String, Value>,
    path: &str,
    protocol_names: &BTreeSet<ProtocolName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<ProtocolName> {
    let ppath = path_join(path, "protocol");
    match obj
        .get("protocol")
        .and_then(Value::as_str)
        .and_then(|s| ProtocolName::new(s).ok())
    {
        Some(p) if protocol_names.contains(&p) => Some(p),
        Some(p) => {
            problems.push(SpecProblem::new(
                &ppath,
                format!("unknown protocol {p}"),
                SpecProblemKind::UnknownReference,
            ));
            None
        }
        None => {
            problems.push(SpecProblem::schema(&ppath, "invalid protocol identifier"));
            None
        }
    }
}

fn parse_optional_non_empty(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<String>, ()> {
    let Some(v) = obj.get(key) else {
        return Ok(None);
    };
    match v.as_str() {
        Some(s) if !s.is_empty() => Ok(Some(s.to_owned())),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, key),
                "expected non-empty string",
            ));
            Err(())
        }
    }
}

fn parse_emit_message_effect(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<EffectSpec> {
    let keys_ok = reject_unknown_keys(
        obj,
        &["kind", "messageKind", "toRole", "payloadMap"],
        path,
        problems,
    );
    let mpath = path_join(path, "messageKind");
    let message_kind = match obj
        .get("messageKind")
        .and_then(Value::as_str)
        .and_then(|s| MessageKindName::new(s).ok())
    {
        Some(m) if symbols.messages.contains_key(&m) => Some(m),
        Some(m) => {
            problems.push(SpecProblem::new(
                &mpath,
                format!("unknown messageKind {m}"),
                SpecProblemKind::UnknownReference,
            ));
            None
        }
        None => {
            problems.push(SpecProblem::schema(&mpath, "invalid messageKind"));
            None
        }
    };
    let to_role = require_role_ref(obj, "toRole", path, symbols.roles, problems);
    let payload_map = obj.get("payloadMap").map_or_else(
        || Some(BTreeMap::new()),
        |raw| parse_arg_map(raw, &path_join(path, "payloadMap"), problems),
    );
    if !keys_ok {
        return None;
    }
    Some(EffectSpec::EmitMessage {
        message_kind: message_kind?,
        to_role: to_role?,
        payload_map: payload_map?,
    })
}

fn parse_call_action_effect(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<EffectSpec> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "action", "args"], path, problems);
    let apath = path_join(path, "action");
    let action = match obj
        .get("action")
        .and_then(Value::as_str)
        .and_then(|s| ActionId::new(s).ok())
    {
        Some(a) if symbols.actions.contains_key(&a) => Some(a),
        Some(a) => {
            problems.push(SpecProblem::new(
                &apath,
                format!("unknown action {a}"),
                SpecProblemKind::UnknownReference,
            ));
            None
        }
        None => {
            problems.push(SpecProblem::schema(&apath, "invalid action id"));
            None
        }
    };
    let args = if let Some(raw) = obj.get("args") {
        parse_arg_map(raw, &path_join(path, "args"), problems)
    } else {
        problems.push(SpecProblem::schema(
            &path_join(path, "args"),
            "missing args",
        ));
        None
    };
    if !keys_ok {
        return None;
    }
    Some(EffectSpec::CallAction {
        action: action?,
        args: args?,
    })
}

pub(super) fn parse_bound_decl(
    raw: &Value,
    path: &str,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    problems: &mut Vec<SpecProblem>,
) -> Option<BoundSpec> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected bound object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, &["max", "byField", "onLimit"], path, problems);
    let max = parse_positive_u32(obj.get("max"), &path_join(path, "max"), problems);
    let on_limit = require_role_ref(obj, "onLimit", path, roles, problems);
    let by_field = obj.get("byField").map_or(Some(None), |val| {
        parse_bound_by_field(val, &path_join(path, "byField"), problems).map(Some)
    });
    if !keys_ok {
        return None;
    }
    Some(BoundSpec {
        max: max?,
        by_field: by_field?,
        on_limit: on_limit?,
    })
}

fn parse_bound_by_field(
    raw: &Value,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<BoundByField> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected byField object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, &["field", "values"], path, problems);
    let field = require_non_empty_str(obj, "field", path, problems);
    let vpath = path_join(path, "values");
    let Some(raw_vals) = obj.get("values").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema(&vpath, "expected values object"));
        return None;
    };
    let mut values = BTreeMap::new();
    let mut all_ok = keys_ok && field.is_some();
    for (k, v) in raw_vals {
        match parse_positive_u32(Some(v), &path_join(&vpath, k), problems) {
            Some(n) => {
                values.insert(k.clone(), n);
            }
            None => all_ok = false,
        }
    }
    all_ok.then_some(BoundByField {
        field: field?,
        values,
    })
}

fn parse_positive_u32(
    raw: Option<&Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<u32> {
    let val = raw
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    match val {
        Some(n) if n >= 1 => Some(n),
        _ => {
            problems.push(SpecProblem::schema(path, "expected integer >= 1"));
            None
        }
    }
}

pub(super) fn admit_roster(
    raw: &Value,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    problems: &mut Vec<SpecProblem>,
) -> Option<RosterSpec> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema("roster", "expected roster object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(
        obj,
        &["seating", "caps", "spendCapUsd", "grants"],
        "roster",
        problems,
    );
    let seating = parse_seating(obj, roles, problems);
    let caps = parse_caps(obj, problems);
    let spend_cap_usd = parse_spend_cap(obj, problems).ok();
    let grants = obj.get("grants").and_then(Value::as_object).map_or_else(
        || {
            problems.push(SpecProblem::schema("roster.grants", "expected object"));
            None
        },
        |g| Some(g.clone()),
    );
    if !keys_ok {
        return None;
    }
    Some(RosterSpec {
        seating: seating?,
        caps: caps?,
        spend_cap_usd: spend_cap_usd?,
        grants: grants?,
    })
}

fn parse_seating(
    obj: &Map<String, Value>,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    problems: &mut Vec<SpecProblem>,
) -> Option<BTreeMap<RoleName, SeatBinding>> {
    let Some(raw) = obj.get("seating").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("roster.seating", "expected object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (k, v) in raw {
        let spath = format!("roster.seating.{k}");
        let Ok(role) = RoleName::new(k) else {
            problems.push(SpecProblem::schema(&spath, "invalid role identifier"));
            all_ok = false;
            continue;
        };
        if !roles.contains_key(&role) {
            problems.push(SpecProblem::new(
                &spath,
                format!("unknown role {role}"),
                SpecProblemKind::UnknownReference,
            ));
            all_ok = false;
            continue;
        }
        match parse_seat_binding(v, &spath, problems) {
            Some(binding) => {
                out.insert(role, binding);
            }
            None => all_ok = false,
        }
    }
    all_ok.then_some(out)
}

fn parse_seat_binding(
    raw: &Value,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<SeatBinding> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected seat binding object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(
        obj,
        &["provider", "model", "effort", "fallback"],
        path,
        problems,
    );
    let provider = require_non_empty_str(obj, "provider", path, problems);
    let model = require_non_empty_str(obj, "model", path, problems);
    let effort = parse_effort(obj, path, problems);
    let fallback = obj.get("fallback").map_or(Some(None), |val| {
        parse_fallback_binding(val, &path_join(path, "fallback"), problems)
            .map(|b| Some(Box::new(b)))
    });
    if !keys_ok {
        return None;
    }
    Some(SeatBinding {
        provider: provider?,
        model: model?,
        effort: effort?,
        fallback: fallback?,
    })
}

fn parse_fallback_binding(
    raw: &Value,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<SeatBinding> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected fallback object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, &["provider", "model", "effort"], path, problems);
    let provider = require_non_empty_str(obj, "provider", path, problems);
    let model = require_non_empty_str(obj, "model", path, problems);
    let effort = parse_effort(obj, path, problems);
    if !keys_ok {
        return None;
    }
    Some(SeatBinding {
        provider: provider?,
        model: model?,
        effort: effort?,
        fallback: None,
    })
}

fn parse_effort(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<EffortLevel> {
    match obj.get("effort").and_then(Value::as_str) {
        Some("low") => Some(EffortLevel::Low),
        Some("medium") => Some(EffortLevel::Medium),
        Some("high") => Some(EffortLevel::High),
        _ => {
            problems.push(SpecProblem::schema(
                &path_join(path, "effort"),
                "effort must be low, medium, or high",
            ));
            None
        }
    }
}

fn parse_caps(
    obj: &Map<String, Value>,
    problems: &mut Vec<SpecProblem>,
) -> Option<BTreeMap<String, f64>> {
    let Some(raw) = obj.get("caps").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema("roster.caps", "expected object"));
        return None;
    };
    let mut out = BTreeMap::new();
    let mut all_ok = true;
    for (k, v) in raw {
        match v.as_f64() {
            Some(num) if num.is_finite() && num > 0.0 && num <= 1.0 => {
                out.insert(k.clone(), num);
            }
            _ => {
                problems.push(SpecProblem::schema(
                    &format!("roster.caps.{k}"),
                    "cap must be in (0, 1]",
                ));
                all_ok = false;
            }
        }
    }
    all_ok.then_some(out)
}

fn parse_spend_cap(
    obj: &Map<String, Value>,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<f64>, ()> {
    let Some(raw) = obj.get("spendCapUsd") else {
        return Ok(None);
    };
    match raw.as_f64() {
        Some(num) if num.is_finite() && num > 0.0 => Ok(Some(num)),
        _ => {
            problems.push(SpecProblem::schema(
                "roster.spendCapUsd",
                "spendCapUsd must be > 0",
            ));
            Err(())
        }
    }
}

pub(super) fn require_schema_ref(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) -> Option<SchemaName> {
    let spath = path_join(path, key);
    let Some(raw) = obj.get(key).and_then(Value::as_str) else {
        problems.push(SpecProblem::schema(&spath, "missing schema reference"));
        return None;
    };
    let Ok(name) = SchemaName::new(raw) else {
        problems.push(SpecProblem::schema(&spath, "invalid schema identifier"));
        return None;
    };
    if !schemas.contains_key(&name) {
        problems.push(SpecProblem::new(
            &spath,
            format!("unknown schema {name}"),
            SpecProblemKind::UnknownReference,
        ));
        return None;
    }
    Some(name)
}

fn require_role_ref(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    roles: &BTreeMap<RoleName, ViewPolicy>,
    problems: &mut Vec<SpecProblem>,
) -> Option<RoleName> {
    let rpath = path_join(path, key);
    let Some(raw) = obj.get(key).and_then(Value::as_str) else {
        problems.push(SpecProblem::schema(&rpath, "missing role reference"));
        return None;
    };
    let Ok(role) = RoleName::new(raw) else {
        problems.push(SpecProblem::schema(&rpath, "invalid role identifier"));
        return None;
    };
    if !roles.contains_key(&role) {
        problems.push(SpecProblem::new(
            &rpath,
            format!("unknown role {role}"),
            SpecProblemKind::UnknownReference,
        ));
        return None;
    }
    Some(role)
}

fn optional_class_ref(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    classes: &BTreeMap<ClassName, ClassDecl>,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<ClassName>, ()> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    let cpath = path_join(path, key);
    let Some(text) = raw.as_str() else {
        problems.push(SpecProblem::schema(&cpath, "expected class string"));
        return Err(());
    };
    let Ok(name) = ClassName::new(text) else {
        problems.push(SpecProblem::schema(&cpath, "invalid class identifier"));
        return Err(());
    };
    if !classes.contains_key(&name) {
        problems.push(SpecProblem::new(
            &cpath,
            format!("unknown class {name}"),
            SpecProblemKind::UnknownReference,
        ));
        return Err(());
    }
    Ok(Some(name))
}

fn optional_action_ref(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    declared_actions: &BTreeSet<ActionId>,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<ActionId>, ()> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    let apath = path_join(path, key);
    let Some(text) = raw.as_str() else {
        problems.push(SpecProblem::schema(&apath, "expected action id string"));
        return Err(());
    };
    let Ok(id) = ActionId::new(text) else {
        problems.push(SpecProblem::schema(&apath, "invalid action id"));
        return Err(());
    };
    if !declared_actions.contains(&id) {
        problems.push(SpecProblem::new(
            &apath,
            format!("unknown action {id}"),
            SpecProblemKind::UnknownReference,
        ));
        return Err(());
    }
    Ok(Some(id))
}

fn parse_class_list(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    classes: &BTreeMap<ClassName, ClassDecl>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<ClassName>> {
    let lpath = path_join(path, key);
    let Some(arr) = obj.get(key).and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&lpath, "expected non-empty array"));
        return None;
    };
    if arr.is_empty() {
        problems.push(SpecProblem::schema(&lpath, "must not be empty"));
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{lpath}[{idx}]");
        let Some(name) = item.as_str().and_then(|s| ClassName::new(s).ok()) else {
            problems.push(SpecProblem::schema(&ipath, "invalid class identifier"));
            continue;
        };
        if !classes.contains_key(&name) {
            problems.push(SpecProblem::new(
                &ipath,
                format!("unknown class {name}"),
                SpecProblemKind::UnknownReference,
            ));
            continue;
        }
        if !seen.insert(name.clone()) {
            problems.push(SpecProblem::schema(
                &ipath,
                format!("duplicate class {name}"),
            ));
            continue;
        }
        out.push(name);
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_optional_unique_strings(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<Vec<String>>, ()> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    let lpath = path_join(path, key);
    let Some(arr) = raw.as_array() else {
        problems.push(SpecProblem::schema(&lpath, "expected array"));
        return Err(());
    };
    if arr.is_empty() {
        problems.push(SpecProblem::schema(&lpath, "must not be empty"));
        return Err(());
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{lpath}[{idx}]");
        match item.as_str() {
            Some(s) if !s.is_empty() && seen.insert(s.to_owned()) => out.push(s.to_owned()),
            Some(s) if !s.is_empty() => {
                problems.push(SpecProblem::schema(
                    &ipath,
                    format!("duplicate value {s:?}"),
                ));
            }
            _ => problems.push(SpecProblem::schema(&ipath, "expected non-empty string")),
        }
    }
    if out.len() == arr.len() {
        Ok(Some(out))
    } else {
        Err(())
    }
}

pub(super) fn require_non_empty_str(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<String> {
    let fpath = path_join(path, key);
    match obj.get(key).and_then(Value::as_str) {
        Some(s) if !s.is_empty() => Some(s.to_owned()),
        _ => {
            problems.push(SpecProblem::schema(&fpath, "expected non-empty string"));
            None
        }
    }
}

pub(super) fn parse_identifier_field(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<String> {
    let fpath = path_join(path, key);
    match obj.get(key).and_then(Value::as_str) {
        Some(s) if is_identifier(s) => Some(s.to_owned()),
        _ => {
            problems.push(SpecProblem::schema(&fpath, "invalid identifier"));
            None
        }
    }
}

pub(super) fn validate_protocol_children_state_refs(
    protocols: &BTreeMap<ProtocolName, ProtocolSpec>,
    problems: &mut Vec<SpecProblem>,
) {
    for (pname, proto) in protocols {
        for (sidx, step) in proto.steps.iter().enumerate() {
            let base = format!("protocols.{pname}.steps[{sidx}].needs");
            check_need_children_states(&step.needs, &base, protocols, problems);
        }
    }
}

fn check_need_children_states(
    needs: &[NeedSpec],
    base: &str,
    protocols: &BTreeMap<ProtocolName, ProtocolSpec>,
    problems: &mut Vec<SpecProblem>,
) {
    for (idx, need) in needs.iter().enumerate() {
        let npath = format!("{base}[{idx}]");
        match need {
            NeedSpec::Children {
                protocol: Some(target),
                condition: ChildrenCondition::State(state),
                ..
            } => {
                if let Some(proto) = protocols.get(target)
                    && !proto.states.contains(state)
                {
                    problems.push(SpecProblem::new(
                        &path_join(&npath, "state"),
                        format!("state {state} not declared on protocol {target}"),
                        SpecProblemKind::UnknownReference,
                    ));
                }
            }
            NeedSpec::Any { of } => {
                check_need_children_states(of, &path_join(&npath, "of"), protocols, problems);
            }
            NeedSpec::Check { .. }
            | NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

pub(super) struct StepsInput<'a> {
    pub state_set: &'a BTreeSet<StateName>,
    pub final_set: &'a BTreeSet<StateName>,
    pub symbols: &'a KnownSymbols<'a>,
}

pub(super) fn parse_steps(
    raw: &Value,
    path: &str,
    input: &StepsInput<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<StepSpec>> {
    let Some(arr) = raw.as_array() else {
        problems.push(SpecProblem::schema(path, "expected steps array"));
        return None;
    };
    if arr.is_empty() {
        problems.push(SpecProblem::schema(path, "steps must not be empty"));
        return None;
    }
    let step_names: BTreeSet<StepName> = arr
        .iter()
        .filter_map(|v| v.get("name").and_then(Value::as_str))
        .filter_map(|s| StepName::new(s).ok())
        .collect();
    let mut seen_names = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let spath = format!("{path}[{idx}]");
        if let Some(step) = parse_single_step(
            item,
            &spath,
            &StepContext {
                state_set: input.state_set,
                final_set: input.final_set,
                symbols: input.symbols,
                step_names: &step_names,
            },
            &mut seen_names,
            problems,
        ) {
            out.push(step);
        }
    }
    (out.len() == arr.len()).then_some(out)
}

struct StepContext<'a> {
    state_set: &'a BTreeSet<StateName>,
    final_set: &'a BTreeSet<StateName>,
    symbols: &'a KnownSymbols<'a>,
    step_names: &'a BTreeSet<StepName>,
}

const STEP_KEYS: &[&str] = &["name", "from", "to", "needs", "then", "bound", "optional"];

fn parse_single_step(
    raw: &Value,
    path: &str,
    ctx: &StepContext<'_>,
    seen_names: &mut BTreeSet<StepName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<StepSpec> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected step object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, STEP_KEYS, path, problems);
    let name = parse_step_name(obj, path, seen_names, problems);
    let from = parse_step_state(obj, "from", path, ctx.state_set, problems);
    let to = parse_step_state(obj, "to", path, ctx.state_set, problems);
    check_non_final_source(from.as_ref(), ctx.final_set, path, problems);
    let needs = parse_step_needs(obj, path, ctx.symbols, ctx.step_names, problems);
    let then = parse_step_effects(obj, path, ctx.symbols, problems);
    let bound = obj.get("bound").map_or(Some(None), |val| {
        parse_bound_decl(val, &path_join(path, "bound"), ctx.symbols.roles, problems).map(Some)
    });
    let optional = parse_optional_bool_field(obj, "optional", path, problems);
    if !keys_ok {
        return None;
    }
    Some(StepSpec {
        name: name?,
        from: from?,
        to: to?,
        needs: needs?,
        then: then?,
        bound: bound?,
        optional: optional?,
    })
}

fn check_non_final_source(
    from: Option<&StateName>,
    final_set: &BTreeSet<StateName>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) {
    if let Some(source) = from
        && final_set.contains(source)
    {
        problems.push(SpecProblem::new(
            &path_join(path, "from"),
            format!("final state {source} cannot have outgoing step"),
            SpecProblemKind::FinalHasOutgoingStep,
        ));
    }
}

fn parse_optional_bool_field(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<bool> {
    let Some(raw) = obj.get(key) else {
        return Some(false);
    };
    raw.as_bool().map_or_else(
        || {
            problems.push(SpecProblem::schema(
                &path_join(path, key),
                "expected boolean",
            ));
            None
        },
        Some,
    )
}

fn parse_step_name(
    obj: &Map<String, Value>,
    path: &str,
    seen_names: &mut BTreeSet<StepName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<StepName> {
    let npath = path_join(path, "name");
    let Some(name) = obj
        .get("name")
        .and_then(Value::as_str)
        .and_then(|s| StepName::new(s).ok())
    else {
        problems.push(SpecProblem::schema(&npath, "invalid step name"));
        return None;
    };
    if !seen_names.insert(name.clone()) {
        problems.push(SpecProblem::new(
            &npath,
            format!("duplicate step name {name}"),
            SpecProblemKind::DuplicateStepName,
        ));
        return None;
    }
    Some(name)
}

fn parse_step_state(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    state_set: &BTreeSet<StateName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<StateName> {
    let spath = path_join(path, key);
    let Some(state) = obj
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| StateName::new(s).ok())
    else {
        problems.push(SpecProblem::schema(&spath, "invalid state identifier"));
        return None;
    };
    if !state_set.contains(&state) {
        problems.push(SpecProblem::new(
            &spath,
            format!("unknown state {state}"),
            SpecProblemKind::UnknownReference,
        ));
        return None;
    }
    Some(state)
}

fn parse_step_needs(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    step_names: &BTreeSet<StepName>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<NeedSpec>> {
    let npath = path_join(path, "needs");
    let Some(arr) = obj.get("needs").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&npath, "expected needs array"));
        return None;
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{npath}[{idx}]");
        if let Some(need) = parse_need_decl(item, &ipath, symbols, step_names, problems) {
            out.push(need);
        }
    }
    (out.len() == arr.len()).then_some(out)
}

fn parse_step_effects(
    obj: &Map<String, Value>,
    path: &str,
    symbols: &KnownSymbols<'_>,
    problems: &mut Vec<SpecProblem>,
) -> Option<Vec<EffectSpec>> {
    let tpath = path_join(path, "then");
    let Some(arr) = obj.get("then").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&tpath, "expected then array"));
        return None;
    };
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let ipath = format!("{tpath}[{idx}]");
        if let Some(effect) = parse_effect_decl(item, &ipath, symbols, problems) {
            out.push(effect);
        }
    }
    (out.len() == arr.len()).then_some(out)
}
