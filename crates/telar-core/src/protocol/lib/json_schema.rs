use super::grants::{is_valid_instance_grant, parse_secret_ref};
use super::ids::{
    is_action_or_retired_id, is_evaluator_id, is_identifier, is_namespaced, is_namespaced_or_id,
    is_observer_id, is_upcaster_id, is_validator_id,
};
use super::jcs::{ExactJson, JsonInteger, JsonNumber, ParsedInt, parse_exact_int};
use core::cmp::Ordering;
use std::collections::BTreeMap;

pub type PatternMatcher = fn(&str) -> bool;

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

pub(super) fn cmp_exact_number(a: &JsonNumber, b: &JsonNumber) -> Ordering {
    a.normalized().cmp_decimal(b.normalized())
}

const fn exact_rank(value: &ExactJson) -> u8 {
    match value {
        ExactJson::Null => 0,
        ExactJson::Bool(_) => 1,
        ExactJson::Number(_) => 2,
        ExactJson::String(_) => 3,
        ExactJson::Array(_) => 4,
        ExactJson::Object(_) => 5,
    }
}

#[must_use]
pub fn cmp_exact_json(a: &ExactJson, b: &ExactJson) -> Ordering {
    match (a, b) {
        (ExactJson::Null, ExactJson::Null) => Ordering::Equal,
        (ExactJson::Bool(x), ExactJson::Bool(y)) => x.cmp(y),
        (ExactJson::Number(x), ExactJson::Number(y)) => cmp_exact_number(x, y),
        (ExactJson::String(x), ExactJson::String(y)) => x.cmp(y),
        (ExactJson::Array(x), ExactJson::Array(y)) => cmp_exact_slice(x, y),
        (ExactJson::Object(x), ExactJson::Object(y)) => cmp_data_map(x, y),
        (l, r) => exact_rank(l).cmp(&exact_rank(r)),
    }
}

fn cmp_exact_slice(a: &[ExactJson], b: &[ExactJson]) -> Ordering {
    for (l, r) in a.iter().zip(b.iter()) {
        let ord = cmp_exact_json(l, r);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

#[must_use]
pub fn cmp_data_map(a: &BTreeMap<String, ExactJson>, b: &BTreeMap<String, ExactJson>) -> Ordering {
    for ((lk, lv), (rk, rv)) in a.iter().zip(b.iter()) {
        let ord = lk.cmp(rk).then_with(|| cmp_exact_json(lv, rv));
        if ord != Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

fn exact_json_eq(a: &ExactJson, b: &ExactJson) -> bool {
    cmp_exact_json(a, b) == Ordering::Equal
}

#[derive(Clone, Copy)]
struct SchemaCtx<'a> {
    doc: &'a ExactJson,
    externals: &'a [(&'a str, &'a ExactJson)],
    extra_patterns: &'a [(&'a str, PatternMatcher)],
}

#[must_use]
pub fn validate_json_schema(
    root_schema: &ExactJson,
    external_refs: &[(&str, &ExactJson)],
    value: &ExactJson,
) -> Vec<JsonSchemaError> {
    validate_json_schema_with_patterns(root_schema, external_refs, &[], value)
}

#[must_use]
pub fn validate_json_schema_with_patterns(
    root_schema: &ExactJson,
    external_refs: &[(&str, &ExactJson)],
    extra_patterns: &[(&str, PatternMatcher)],
    value: &ExactJson,
) -> Vec<JsonSchemaError> {
    let ctx = SchemaCtx {
        doc: root_schema,
        externals: external_refs,
        extra_patterns,
    };
    if matches_node(ctx, root_schema, value) {
        return Vec::new();
    }
    let mut errors = Vec::new();
    check_node(ctx, root_schema, value, "", &mut errors);
    errors
}

pub(super) fn join_path(base: &str, seg: &str) -> String {
    if base.is_empty() {
        seg.to_owned()
    } else {
        format!("{base}.{seg}")
    }
}

fn resolve_ref<'a>(ctx: SchemaCtx<'a>, ref_str: &str) -> Option<(SchemaCtx<'a>, &'a ExactJson)> {
    if let Some(def_name) = ref_str.strip_prefix("#/$defs/") {
        let target = ctx.doc.get("$defs").and_then(|defs| defs.get(def_name))?;
        return Some((ctx, target));
    }
    let (_, ext_doc) = ctx.externals.iter().find(|(id, _)| *id == ref_str)?;
    Some((
        SchemaCtx {
            doc: ext_doc,
            externals: ctx.externals,
            extra_patterns: ctx.extra_patterns,
        },
        ext_doc,
    ))
}

fn check_node(
    ctx: SchemaCtx<'_>,
    schema: &ExactJson,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    let Some(sobj) = schema.as_object() else {
        return;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(ExactJson::as_str) {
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
        ExactJson::String(s) => check_string(ctx, sobj, s, path, errors),
        ExactJson::Number(n) => check_number(sobj, n, path, errors),
        ExactJson::Array(items) => check_array(ctx, sobj, items, path, errors),
        ExactJson::Object(map) => check_object(ctx, sobj, map, path, errors),
        ExactJson::Null | ExactJson::Bool(_) => {}
    }
    if let Some(branches) = sobj.get("oneOf").and_then(ExactJson::as_array) {
        check_one_of(ctx, branches, value, path, errors);
    }
}

fn check_basic_constraints(
    sobj: &BTreeMap<String, ExactJson>,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) -> bool {
    if let Some(expected) = sobj.get("const")
        && !exact_json_eq(value, expected)
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected constant {}", expected.to_json_string()),
        ));
        return false;
    }
    if let Some(allowed) = sobj.get("enum").and_then(ExactJson::as_array)
        && !allowed.iter().any(|cand| exact_json_eq(value, cand))
    {
        errors.push(JsonSchemaError::new(path, "value not in allowed enum set"));
        return false;
    }
    sobj.get("type")
        .is_none_or(|ty| check_type_constraint(ty, value, path, errors))
}

fn check_type_constraint(
    ty: &ExactJson,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) -> bool {
    match ty {
        ExactJson::String(expected) => {
            if matches_type(value, expected) {
                return true;
            }
            let msg = if expected == "integer"
                && value
                    .as_number()
                    .is_some_and(|n| matches!(parse_exact_int(n), ParsedInt::OutOfRange))
            {
                format!("integer exceeds safe range +/-{}", JsonInteger::MAX)
            } else {
                format!("expected {expected}")
            };
            errors.push(JsonSchemaError::new(path, msg));
            false
        }
        ExactJson::Array(types) => {
            let names: Vec<&str> = types.iter().filter_map(ExactJson::as_str).collect();
            if names.iter().any(|name| matches_type(value, name)) {
                return true;
            }
            errors.push(JsonSchemaError::new(
                path,
                format!("expected one of {}", names.join(", ")),
            ));
            false
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::Object(_) => true,
    }
}

fn matches_type(value: &ExactJson, expected: &str) -> bool {
    match expected {
        "object" => matches!(value, ExactJson::Object(_)),
        "array" => matches!(value, ExactJson::Array(_)),
        "string" => matches!(value, ExactJson::String(_)),
        "boolean" => matches!(value, ExactJson::Bool(_)),
        "null" => matches!(value, ExactJson::Null),
        "number" => matches!(value, ExactJson::Number(_)),
        "integer" => JsonInteger::from_exact(value).is_some(),
        _ => false,
    }
}

fn schema_usize(sobj: &BTreeMap<String, ExactJson>, key: &str) -> Option<usize> {
    sobj.get(key)
        .and_then(JsonInteger::from_exact)
        .and_then(JsonInteger::to_usize)
}

fn check_string(
    ctx: SchemaCtx<'_>,
    sobj: &BTreeMap<String, ExactJson>,
    s: &str,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    if let Some(min_len) = schema_usize(sobj, "minLength")
        && s.chars().count() < min_len
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("string shorter than minLength {min_len}"),
        ));
    }
    if let Some(pat) = sobj.get("pattern").and_then(ExactJson::as_str)
        && !matches_known_pattern(ctx, pat, s)
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("string does not match pattern {pat}"),
        ));
    }
}

fn matches_known_pattern(ctx: SchemaCtx<'_>, pattern: &str, value: &str) -> bool {
    if let Some((_, matcher)) = ctx.extra_patterns.iter().find(|(pat, _)| *pat == pattern) {
        return matcher(value);
    }
    match pattern {
        "^[a-z][a-z0-9-]*$" => is_identifier(value),
        "^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)?$" => is_namespaced_or_id(value),
        "^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$" => is_namespaced(value),
        "^[a-z][a-z0-9-]*/evaluator/[a-z][a-z0-9-]*/[1-9][0-9]*$" => is_evaluator_id(value),
        "^[a-z][a-z0-9-]*/upcaster/[a-z][a-z0-9-]*/[1-9][0-9]*$" => is_upcaster_id(value),
        "^([a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)?|[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)*/action/[a-z][a-z0-9-]*/[1-9][0-9]*)$" => {
            is_action_or_retired_id(value)
        }
        "^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)*/[a-z][a-z0-9-]*/[1-9][0-9]*$" => {
            is_validator_id(value)
        }
        "^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)*/([a-z][a-z0-9-]*/)+[1-9][0-9]*$" => {
            is_observer_id(value)
        }
        "^(env:[A-Za-z_][A-Za-z0-9_]*|github:token)$" => parse_secret_ref(value).is_some(),
        "^(\\*|[a-z][a-z0-9-]*)$" => is_valid_instance_grant(value),
        "^[0-9a-f]{64}$" => {
            value.len() == 64
                && value
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        }
        "Z$" => value.ends_with('Z'),
        _ => false,
    }
}

fn check_number(
    sobj: &BTreeMap<String, ExactJson>,
    num: &JsonNumber,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    if let Some(min) = sobj.get("minimum").and_then(ExactJson::as_number)
        && cmp_exact_number(num, min) == Ordering::Less
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("number must be >= {}", min.as_str()),
        ));
    }
    if let Some(emin) = sobj.get("exclusiveMinimum").and_then(ExactJson::as_number)
        && cmp_exact_number(num, emin) != Ordering::Greater
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("number must be > {}", emin.as_str()),
        ));
    }
    if let Some(max) = sobj.get("maximum").and_then(ExactJson::as_number)
        && cmp_exact_number(num, max) == Ordering::Greater
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("number must be <= {}", max.as_str()),
        ));
    }
}

fn check_array(
    ctx: SchemaCtx<'_>,
    sobj: &BTreeMap<String, ExactJson>,
    items: &[ExactJson],
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    if let Some(min) = schema_usize(sobj, "minItems")
        && items.len() < min
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected at least {min} items"),
        ));
    }
    if let Some(max) = schema_usize(sobj, "maxItems")
        && items.len() > max
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected at most {max} items"),
        ));
    }
    if sobj.get("uniqueItems").and_then(ExactJson::as_bool) == Some(true) {
        for (idx, item) in items.iter().enumerate() {
            if items
                .get(..idx)
                .is_some_and(|prev| prev.iter().any(|p| exact_json_eq(p, item)))
            {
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
    sobj: &BTreeMap<String, ExactJson>,
    map: &BTreeMap<String, ExactJson>,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    if let Some(min) = schema_usize(sobj, "minProperties")
        && map.len() < min
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected at least {min} properties"),
        ));
    }
    if let Some(req) = sobj.get("required").and_then(ExactJson::as_array) {
        for key in req.iter().filter_map(ExactJson::as_str) {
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
    sobj: &BTreeMap<String, ExactJson>,
    map: &BTreeMap<String, ExactJson>,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    let props = sobj.get("properties").and_then(ExactJson::as_object);
    let prop_names = sobj.get("propertyNames");
    let addl = sobj.get("additionalProperties");
    for (key, val) in map {
        let kpath = join_path(path, key);
        if let Some(name_schema) = prop_names {
            check_node(
                ctx,
                name_schema,
                &ExactJson::String(key.clone()),
                &kpath,
                errors,
            );
        }
        if let Some(prop_schema) = props.and_then(|p| p.get(key)) {
            check_node(ctx, prop_schema, val, &kpath, errors);
        } else if let Some(addl_schema) = addl {
            match addl_schema {
                ExactJson::Bool(false) => {
                    errors.push(JsonSchemaError::new(
                        &kpath,
                        format!("unknown field {key:?}"),
                    ));
                }
                ExactJson::Object(_) => check_node(ctx, addl_schema, val, &kpath, errors),
                ExactJson::Bool(true)
                | ExactJson::Null
                | ExactJson::Number(_)
                | ExactJson::String(_)
                | ExactJson::Array(_) => {}
            }
        }
    }
}

type BranchResult = (usize, Vec<JsonSchemaError>);

fn check_one_of(
    ctx: SchemaCtx<'_>,
    branches: &[ExactJson],
    value: &ExactJson,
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

fn matches_node(ctx: SchemaCtx<'_>, schema: &ExactJson, value: &ExactJson) -> bool {
    let Some(s) = schema.as_object() else {
        return true;
    };
    if let Some(r) = s.get("$ref").and_then(ExactJson::as_str) {
        return resolve_ref(ctx, r).is_some_and(|(n, t)| matches_node(n, t, value));
    }
    let ty_ok = match s.get("type") {
        Some(ExactJson::String(e)) => matches_type(value, e),
        Some(ExactJson::Array(a)) => a
            .iter()
            .filter_map(ExactJson::as_str)
            .any(|e| matches_type(value, e)),
        Some(
            ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::Object(_),
        )
        | None => true,
    };
    if !ty_ok
        || s.get("const").is_some_and(|c| !exact_json_eq(value, c))
        || s.get("enum")
            .and_then(ExactJson::as_array)
            .is_some_and(|a| !a.iter().any(|c| exact_json_eq(value, c)))
    {
        return false;
    }
    let kind_ok = match value {
        ExactJson::String(v) => {
            schema_usize(s, "minLength").is_none_or(|m| v.chars().count() >= m)
                && s.get("pattern")
                    .and_then(ExactJson::as_str)
                    .is_none_or(|p| matches_known_pattern(ctx, p, v))
        }
        ExactJson::Number(n) => {
            let num = |k| s.get(k).and_then(ExactJson::as_number);
            num("minimum").is_none_or(|m| cmp_exact_number(n, m) != Ordering::Less)
                && num("exclusiveMinimum")
                    .is_none_or(|m| cmp_exact_number(n, m) == Ordering::Greater)
                && num("maximum").is_none_or(|m| cmp_exact_number(n, m) != Ordering::Greater)
        }
        ExactJson::Array(xs) => matches_array(ctx, s, xs),
        ExactJson::Object(map) => matches_object(ctx, s, map),
        ExactJson::Null | ExactJson::Bool(_) => true,
    };
    kind_ok
        && s.get("oneOf")
            .and_then(ExactJson::as_array)
            .is_none_or(|branches| matches_one_of(ctx, branches, value))
}

fn matches_one_of(ctx: SchemaCtx<'_>, branches: &[ExactJson], value: &ExactJson) -> bool {
    let kind = value.get("kind").and_then(ExactJson::as_str);
    branches
        .iter()
        .filter(|branch| kind.is_none_or(|tag| !excludes_kind(branch, tag)))
        .filter(|branch| matches_node(ctx, branch, value))
        .count()
        == 1
}

fn excludes_kind(branch: &ExactJson, kind: &str) -> bool {
    let Some(field) = branch.get("properties").and_then(|props| props.get("kind")) else {
        return false;
    };
    field
        .get("const")
        .and_then(ExactJson::as_str)
        .is_some_and(|expected| {
            kind != expected && branch.get("$ref").is_none() && field.get("$ref").is_none()
        })
}

fn matches_array(ctx: SchemaCtx<'_>, s: &BTreeMap<String, ExactJson>, xs: &[ExactJson]) -> bool {
    let dup = |i, x| {
        xs.get(..i)
            .is_some_and(|p| p.iter().any(|y| exact_json_eq(y, x)))
    };
    schema_usize(s, "minItems").is_none_or(|m| xs.len() >= m)
        && schema_usize(s, "maxItems").is_none_or(|m| xs.len() <= m)
        && (s.get("uniqueItems").and_then(ExactJson::as_bool) != Some(true)
            || !xs.iter().enumerate().any(|(i, x)| dup(i, x)))
        && s.get("items")
            .is_none_or(|it| xs.iter().all(|x| matches_node(ctx, it, x)))
}

fn matches_object(
    ctx: SchemaCtx<'_>,
    s: &BTreeMap<String, ExactJson>,
    map: &BTreeMap<String, ExactJson>,
) -> bool {
    let has_req = |r: &[ExactJson]| {
        r.iter()
            .filter_map(ExactJson::as_str)
            .all(|k| map.contains_key(k))
    };
    if schema_usize(s, "minProperties").is_some_and(|m| map.len() < m)
        || s.get("required")
            .and_then(ExactJson::as_array)
            .is_some_and(|r| !has_req(r))
    {
        return false;
    }
    let props = s.get("properties").and_then(ExactJson::as_object);
    let (pnames, addl) = (s.get("propertyNames"), s.get("additionalProperties"));
    map.iter().all(|(k, v)| {
        let name_ok = pnames.is_none_or(|ns| matches_string_node(ctx, ns, k));
        let val_ok = props.and_then(|p| p.get(k)).map_or_else(
            || {
                !matches!(addl, Some(ExactJson::Bool(false)))
                    && addl
                        .filter(|a| a.as_object().is_some())
                        .is_none_or(|a| matches_node(ctx, a, v))
            },
            |ps| matches_node(ctx, ps, v),
        );
        name_ok && val_ok
    })
}

fn matches_string_node(ctx: SchemaCtx<'_>, schema: &ExactJson, value: &str) -> bool {
    let Some(s) = schema.as_object() else {
        return true;
    };
    if let Some(r) = s.get("$ref").and_then(ExactJson::as_str) {
        return resolve_ref(ctx, r).is_some_and(|(n, t)| matches_string_node(n, t, value));
    }
    let ty_ok = match s.get("type") {
        Some(ExactJson::String(e)) => e == "string",
        Some(ExactJson::Array(a)) => a
            .iter()
            .filter_map(ExactJson::as_str)
            .any(|e| e == "string"),
        Some(
            ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::Object(_),
        )
        | None => true,
    };
    if !ty_ok
        || s.get("const").is_some_and(|c| c.as_str() != Some(value))
        || s.get("enum")
            .and_then(ExactJson::as_array)
            .is_some_and(|a| !a.iter().any(|c| c.as_str() == Some(value)))
    {
        return false;
    }
    let str_ok = schema_usize(s, "minLength").is_none_or(|m| value.chars().count() >= m)
        && s.get("pattern")
            .and_then(ExactJson::as_str)
            .is_none_or(|p| matches_known_pattern(ctx, p, value));
    str_ok
        && s.get("oneOf")
            .and_then(ExactJson::as_array)
            .is_none_or(|bs| {
                bs.iter()
                    .filter(|b| matches_string_node(ctx, b, value))
                    .count()
                    == 1
            })
}

fn pick_best_branch(
    ctx: SchemaCtx<'_>,
    branches: &[ExactJson],
    value: &ExactJson,
    results: &[BranchResult],
) -> usize {
    if let Some(obj) = value.as_object() {
        let best_const = results
            .iter()
            .filter_map(|(idx, errs)| {
                let score = branch_const_score(ctx, branches.get(*idx)?, obj);
                (score > 0).then_some((*idx, score, errs.len()))
            })
            .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.2.cmp(&a.2)));
        if let Some((idx, _, _)) = best_const {
            return idx;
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

fn branch_const_score(
    ctx: SchemaCtx<'_>,
    branch: &ExactJson,
    obj: &BTreeMap<String, ExactJson>,
) -> usize {
    let Some(sobj) = branch.as_object() else {
        return 0;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(ExactJson::as_str) {
        return resolve_ref(ctx, ref_str).map_or(0, |(next_ctx, target)| {
            branch_const_score(next_ctx, target, obj)
        });
    }
    let own = sobj
        .get("properties")
        .and_then(ExactJson::as_object)
        .map_or(0, |props| {
            props
                .iter()
                .filter(|(k, p)| {
                    p.get("const")
                        .is_some_and(|c| obj.get(k.as_str()).is_some_and(|v| exact_json_eq(v, c)))
                })
                .count()
        });
    let nested = sobj
        .get("oneOf")
        .and_then(ExactJson::as_array)
        .map_or(0, |subs| {
            subs.iter()
                .map(|sub| branch_const_score(ctx, sub, obj))
                .max()
                .unwrap_or(0)
        });
    own.saturating_add(nested)
}

fn branch_matches_value_type(ctx: SchemaCtx<'_>, branch: &ExactJson, value: &ExactJson) -> bool {
    let Some(sobj) = branch.as_object() else {
        return false;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(ExactJson::as_str) {
        return resolve_ref(ctx, ref_str)
            .is_some_and(|(next_ctx, target)| branch_matches_value_type(next_ctx, target, value));
    }
    match sobj.get("type") {
        Some(ExactJson::String(ty)) => return matches_type(value, ty),
        Some(ExactJson::Array(types)) => {
            return types
                .iter()
                .filter_map(ExactJson::as_str)
                .any(|ty| matches_type(value, ty));
        }
        Some(
            ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::Object(_),
        )
        | None => {}
    }
    sobj.get("oneOf")
        .and_then(ExactJson::as_array)
        .is_some_and(|nested| {
            nested
                .iter()
                .any(|sub| branch_matches_value_type(ctx, sub, value))
        })
}
