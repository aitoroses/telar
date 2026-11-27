use super::ids::{
    is_identifier, is_namespaced_kind, is_namespaced_or_id, is_scenario_id, is_validator_id,
};
use serde_json::{Map, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonSchemaError {
    pub path: String,
    pub message: String,
}

impl JsonSchemaError {
    fn new(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Copy)]
struct SchemaCtx<'a> {
    doc: &'a Value,
    externals: &'a [(&'a str, &'a Value)],
}

#[must_use]
pub fn validate_json_schema(
    root_schema: &Value,
    external_refs: &[(&str, &Value)],
    value: &Value,
) -> Vec<JsonSchemaError> {
    let ctx = SchemaCtx {
        doc: root_schema,
        externals: external_refs,
    };
    let mut errors = Vec::new();
    check_node(ctx, root_schema, value, "", &mut errors);
    errors
}

fn join_path(base: &str, seg: &str) -> String {
    if base.is_empty() {
        seg.to_owned()
    } else {
        format!("{base}.{seg}")
    }
}

fn resolve_ref<'a>(ctx: SchemaCtx<'a>, ref_str: &str) -> Option<(SchemaCtx<'a>, &'a Value)> {
    if let Some(def_name) = ref_str.strip_prefix("#/$defs/") {
        let target = ctx.doc.get("$defs").and_then(|defs| defs.get(def_name))?;
        return Some((ctx, target));
    }
    let (_, ext_doc) = ctx.externals.iter().find(|(id, _)| *id == ref_str)?;
    Some((
        SchemaCtx {
            doc: ext_doc,
            externals: ctx.externals,
        },
        ext_doc,
    ))
}

fn check_node(
    ctx: SchemaCtx<'_>,
    schema: &Value,
    value: &Value,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    let Some(sobj) = schema.as_object() else {
        return;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(Value::as_str) {
        if let Some((next_ctx, target)) = resolve_ref(ctx, ref_str) {
            check_node(next_ctx, target, value, path, errors);
        } else {
            errors.push(JsonSchemaError::new(
                path,
                format!("unresolved schema reference {ref_str:?}"),
            ));
        }
        return;
    }
    if !check_basic_constraints(sobj, value, path, errors) {
        return;
    }
    match value {
        Value::String(s) => check_string(sobj, s, path, errors),
        Value::Number(n) => check_number(sobj, n, path, errors),
        Value::Array(items) => check_array(ctx, sobj, items, path, errors),
        Value::Object(map) => check_object(ctx, sobj, map, path, errors),
        Value::Null | Value::Bool(_) => {}
    }
    if let Some(branches) = sobj.get("oneOf").and_then(Value::as_array) {
        check_one_of(ctx, branches, value, path, errors);
    }
}

fn check_basic_constraints(
    sobj: &Map<String, Value>,
    value: &Value,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) -> bool {
    if let Some(expected) = sobj.get("const")
        && value != expected
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected constant {expected}"),
        ));
        return false;
    }
    if let Some(allowed) = sobj.get("enum").and_then(Value::as_array)
        && !allowed.contains(value)
    {
        errors.push(JsonSchemaError::new(path, "value not in allowed enum set"));
        return false;
    }
    if let Some(expected_ty) = sobj.get("type").and_then(Value::as_str)
        && !matches_type(value, expected_ty)
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected {expected_ty}"),
        ));
        return false;
    }
    true
}

fn matches_type(value: &Value, expected: &str) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        "number" => value.is_number(),
        "integer" => value.as_number().is_some_and(|n| {
            n.is_i64()
                || n.is_u64()
                || n.as_f64()
                    .is_some_and(|f| f.is_finite() && f.fract() == 0.0)
        }),
        _ => false,
    }
}

fn check_string(sobj: &Map<String, Value>, s: &str, path: &str, errors: &mut Vec<JsonSchemaError>) {
    if let Some(min_len) = sobj
        .get("minLength")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        && s.chars().count() < min_len
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("string shorter than minLength {min_len}"),
        ));
    }
    if let Some(pat) = sobj.get("pattern").and_then(Value::as_str)
        && !matches_known_pattern(pat, s)
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("string does not match pattern {pat}"),
        ));
    }
}

fn matches_known_pattern(pattern: &str, value: &str) -> bool {
    match pattern {
        "^[a-z][a-z0-9-]*$" => is_identifier(value),
        "^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)?$" => is_namespaced_or_id(value),
        "^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$" => is_namespaced_kind(value),
        "^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)*/[a-z][a-z0-9-]*/[1-9][0-9]*$" => {
            is_validator_id(value)
        }
        "^[a-z0-9][a-z0-9/_.-]*$" => is_scenario_id(value),
        _ => false,
    }
}

fn check_number(
    sobj: &Map<String, Value>,
    num: &serde_json::Number,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    let Some(val) = num.as_f64() else {
        return;
    };
    if let Some(min) = sobj.get("minimum").and_then(Value::as_f64)
        && val < min
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("number must be >= {min}"),
        ));
    }
    if let Some(emin) = sobj.get("exclusiveMinimum").and_then(Value::as_f64)
        && val <= emin
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("number must be > {emin}"),
        ));
    }
    if let Some(max) = sobj.get("maximum").and_then(Value::as_f64)
        && val > max
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("number must be <= {max}"),
        ));
    }
}

fn check_array(
    ctx: SchemaCtx<'_>,
    sobj: &Map<String, Value>,
    items: &[Value],
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    if let Some(min) = sobj
        .get("minItems")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        && items.len() < min
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected at least {min} items"),
        ));
    }
    if sobj.get("uniqueItems").and_then(Value::as_bool) == Some(true) {
        for (idx, item) in items.iter().enumerate() {
            if items.get(..idx).is_some_and(|prev| prev.contains(item)) {
                errors.push(JsonSchemaError::new(
                    &format!("{path}[{idx}]"),
                    "duplicate array item",
                ));
            }
        }
    }
    if let Some(item_schema) = sobj.get("items") {
        for (idx, item) in items.iter().enumerate() {
            check_node(ctx, item_schema, item, &format!("{path}[{idx}]"), errors);
        }
    }
}

fn check_object(
    ctx: SchemaCtx<'_>,
    sobj: &Map<String, Value>,
    map: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    if let Some(min) = sobj
        .get("minProperties")
        .and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
        && map.len() < min
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected at least {min} properties"),
        ));
    }
    if let Some(req) = sobj.get("required").and_then(Value::as_array) {
        for key in req.iter().filter_map(Value::as_str) {
            if !map.contains_key(key) {
                errors.push(JsonSchemaError::new(
                    &join_path(path, key),
                    format!("missing required field {key:?}"),
                ));
            }
        }
    }
    check_object_entries(ctx, sobj, map, path, errors);
}

fn check_object_entries(
    ctx: SchemaCtx<'_>,
    sobj: &Map<String, Value>,
    map: &Map<String, Value>,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    let props = sobj.get("properties").and_then(Value::as_object);
    let prop_names = sobj.get("propertyNames");
    let addl = sobj.get("additionalProperties");
    for (key, val) in map {
        let kpath = join_path(path, key);
        if let Some(name_schema) = prop_names {
            check_node(
                ctx,
                name_schema,
                &Value::String(key.clone()),
                &kpath,
                errors,
            );
        }
        if let Some(prop_schema) = props.and_then(|p| p.get(key)) {
            check_node(ctx, prop_schema, val, &kpath, errors);
        } else if let Some(addl_schema) = addl {
            match addl_schema {
                Value::Bool(false) => {
                    errors.push(JsonSchemaError::new(
                        &kpath,
                        format!("unknown field {key:?}"),
                    ));
                }
                Value::Object(_) => check_node(ctx, addl_schema, val, &kpath, errors),
                Value::Bool(true)
                | Value::Null
                | Value::Number(_)
                | Value::String(_)
                | Value::Array(_) => {}
            }
        }
    }
}

type BranchResult = (usize, Vec<JsonSchemaError>);

fn check_one_of(
    ctx: SchemaCtx<'_>,
    branches: &[Value],
    value: &Value,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    let mut results: Vec<BranchResult> = Vec::with_capacity(branches.len());
    let mut ok_count = 0_usize;
    for (idx, branch) in branches.iter().enumerate() {
        let mut branch_errs = Vec::new();
        check_node(ctx, branch, value, path, &mut branch_errs);
        if branch_errs.is_empty() {
            ok_count = ok_count.saturating_add(1);
        }
        results.push((idx, branch_errs));
    }
    if ok_count == 1 {
        return;
    }
    if ok_count > 1 {
        errors.push(JsonSchemaError::new(
            path,
            "value matched multiple oneOf schema branches",
        ));
        return;
    }
    let chosen = pick_best_branch(ctx, branches, value, &results);
    if let Some((_, best_errs)) = results.into_iter().find(|(idx, _)| *idx == chosen) {
        errors.extend(best_errs);
    }
}

fn pick_best_branch(
    ctx: SchemaCtx<'_>,
    branches: &[Value],
    value: &Value,
    results: &[BranchResult],
) -> usize {
    if let Some(obj) = value.as_object() {
        for disc in ["kind", "binding"] {
            if let Some(val) = obj.get(disc)
                && let Some(idx) = branches
                    .iter()
                    .position(|b| branch_matches_const(ctx, b, disc, val))
            {
                return idx;
            }
        }
    }
    let type_match = results
        .iter()
        .filter(|(idx, _)| {
            branches
                .get(*idx)
                .is_some_and(|b| branch_matches_value_type(ctx, b, value))
        })
        .min_by_key(|(_, errs)| errs.len());
    if let Some((idx, _)) = type_match {
        return *idx;
    }
    results
        .iter()
        .min_by_key(|(_, errs)| errs.len())
        .map_or(0, |(idx, _)| *idx)
}

fn branch_matches_const(ctx: SchemaCtx<'_>, branch: &Value, key: &str, value: &Value) -> bool {
    let Some(sobj) = branch.as_object() else {
        return false;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(Value::as_str) {
        return resolve_ref(ctx, ref_str)
            .is_some_and(|(next_ctx, target)| branch_matches_const(next_ctx, target, key, value));
    }
    if sobj
        .get("properties")
        .and_then(|p| p.get(key))
        .and_then(|k| k.get("const"))
        == Some(value)
    {
        return true;
    }
    sobj.get("oneOf")
        .and_then(Value::as_array)
        .is_some_and(|nested| {
            nested
                .iter()
                .any(|sub| branch_matches_const(ctx, sub, key, value))
        })
}

fn branch_matches_value_type(ctx: SchemaCtx<'_>, branch: &Value, value: &Value) -> bool {
    let Some(sobj) = branch.as_object() else {
        return false;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(Value::as_str) {
        return resolve_ref(ctx, ref_str)
            .is_some_and(|(next_ctx, target)| branch_matches_value_type(next_ctx, target, value));
    }
    if let Some(ty) = sobj.get("type").and_then(Value::as_str) {
        return matches_type(value, ty);
    }
    sobj.get("oneOf")
        .and_then(Value::as_array)
        .is_some_and(|nested| {
            nested
                .iter()
                .any(|sub| branch_matches_value_type(ctx, sub, value))
        })
}
