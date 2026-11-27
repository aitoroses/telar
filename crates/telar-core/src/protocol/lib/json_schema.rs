use super::ids::{is_identifier, is_namespaced_or_id, is_validator_id};
use super::jcs::{ExactJson, JsonNumber, StrictJsonError};
use core::str::FromStr;
use serde_json::{Map, Value};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JsonInteger(ExactInt);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExactInt {
    U64(u64),
    PositiveOverflow,
    Negative,
}

enum ExpShift {
    Finite(i128),
    HugePositive,
    HugeNegative,
}

impl JsonInteger {
    #[must_use]
    pub fn from_number(num: &JsonNumber) -> Option<Self> {
        parse_exact_int(num.as_str()).map(Self)
    }

    #[must_use]
    pub fn from_exact(value: &ExactJson) -> Option<Self> {
        value.as_number().and_then(Self::from_number)
    }

    #[must_use]
    pub const fn to_u64(self) -> Option<u64> {
        if let ExactInt::U64(u) = self.0 {
            Some(u)
        } else {
            None
        }
    }

    #[must_use]
    pub fn to_usize(self) -> Option<usize> {
        self.to_u64().and_then(|u| usize::try_from(u).ok())
    }

    #[must_use]
    pub const fn is_positive(self) -> bool {
        matches!(self.0, ExactInt::U64(1..) | ExactInt::PositiveOverflow)
    }
}

impl FromStr for JsonInteger {
    type Err = StrictJsonError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let num = JsonNumber::parse(raw)?;
        Self::from_number(&num).ok_or_else(|| StrictJsonError::Invalid {
            message: format!("JSON number `{raw}` is not an exact integer"),
        })
    }
}

fn parse_exp(raw: Option<&str>) -> ExpShift {
    let Some(text) = raw else {
        return ExpShift::Finite(0);
    };
    let (neg, rest) = text.strip_prefix('-').map_or_else(
        || (false, text.strip_prefix('+').unwrap_or(text)),
        |r| (true, r),
    );
    let trimmed = rest.trim_start_matches('0');
    if trimmed.is_empty() {
        return ExpShift::Finite(0);
    }
    match trimmed.parse::<i128>() {
        Ok(val) if neg => 0_i128
            .checked_sub(val)
            .map_or(ExpShift::HugeNegative, ExpShift::Finite),
        Ok(val) => ExpShift::Finite(val),
        Err(_) if neg => ExpShift::HugeNegative,
        Err(_) => ExpShift::HugePositive,
    }
}

fn digits_to_u64(
    int_part: &str,
    frac_part: &str,
    first_nz: usize,
    sig_len: usize,
    scale: i128,
) -> ExactInt {
    let Ok(sig_i) = i128::try_from(sig_len) else {
        return ExactInt::PositiveOverflow;
    };
    if scale > 20 || sig_i.checked_add(scale).is_none_or(|total| total > 20) {
        return ExactInt::PositiveOverflow;
    }
    let Ok(zeros) = usize::try_from(scale) else {
        return ExactInt::PositiveOverflow;
    };
    let mut acc: u64 = 0;
    for byte in int_part
        .bytes()
        .chain(frac_part.bytes())
        .skip(first_nz)
        .take(sig_len)
    {
        let Some(digit) = byte.checked_sub(b'0') else {
            return ExactInt::PositiveOverflow;
        };
        let Some(next) = acc
            .checked_mul(10)
            .and_then(|v| v.checked_add(u64::from(digit)))
        else {
            return ExactInt::PositiveOverflow;
        };
        acc = next;
    }
    for _ in 0..zeros {
        let Some(next) = acc.checked_mul(10) else {
            return ExactInt::PositiveOverflow;
        };
        acc = next;
    }
    ExactInt::U64(acc)
}

fn parse_exact_int(raw: &str) -> Option<ExactInt> {
    let (neg, body) = raw.strip_prefix('-').map_or((false, raw), |r| (true, r));
    let (mantissa, exp_raw) = body
        .split_once(['e', 'E'])
        .map_or((body, None), |(m, e)| (m, Some(e)));
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let mut first_nz: Option<usize> = None;
    let mut last_nz: usize = 0;
    let mut total_len: usize = 0;
    for (idx, byte) in int_part.bytes().chain(frac_part.bytes()).enumerate() {
        total_len = idx.checked_add(1)?;
        if byte != b'0' {
            if first_nz.is_none() {
                first_nz = Some(idx);
            }
            last_nz = idx;
        }
    }
    let Some(first) = first_nz else {
        return Some(ExactInt::U64(0));
    };
    let trailing_zeros = total_len.checked_sub(last_nz.checked_add(1)?)?;
    let scale = match parse_exp(exp_raw) {
        ExpShift::HugeNegative => return None,
        ExpShift::HugePositive => {
            return Some(if neg {
                ExactInt::Negative
            } else {
                ExactInt::PositiveOverflow
            });
        }
        ExpShift::Finite(exp) => exp
            .checked_sub(i128::try_from(frac_part.len()).ok()?)?
            .checked_add(i128::try_from(trailing_zeros).ok()?)?,
    };
    if scale < 0 {
        return None;
    }
    if neg {
        return Some(ExactInt::Negative);
    }
    let sig_len = last_nz.checked_sub(first)?.checked_add(1)?;
    Some(digits_to_u64(int_part, frac_part, first, sig_len, scale))
}

#[derive(Clone, Copy)]
struct SchemaCtx<'a> {
    doc: &'a Value,
    externals: &'a [(&'a str, &'a Value)],
    extra_patterns: &'a [(&'a str, PatternMatcher)],
}

#[must_use]
pub fn validate_json_schema(
    root_schema: &Value,
    external_refs: &[(&str, &Value)],
    value: &ExactJson,
) -> Vec<JsonSchemaError> {
    validate_json_schema_with_patterns(root_schema, external_refs, &[], value)
}

#[must_use]
pub fn validate_json_schema_with_patterns(
    root_schema: &Value,
    external_refs: &[(&str, &Value)],
    extra_patterns: &[(&str, PatternMatcher)],
    value: &ExactJson,
) -> Vec<JsonSchemaError> {
    let ctx = SchemaCtx {
        doc: root_schema,
        externals: external_refs,
        extra_patterns,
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
            extra_patterns: ctx.extra_patterns,
        },
        ext_doc,
    ))
}

fn check_node(
    ctx: SchemaCtx<'_>,
    schema: &Value,
    value: &ExactJson,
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
        ExactJson::String(s) => check_string(ctx, sobj, s, path, errors),
        ExactJson::Number(n) => check_number(sobj, n, path, errors),
        ExactJson::Array(items) => check_array(ctx, sobj, items, path, errors),
        ExactJson::Object(map) => check_object(ctx, sobj, map, path, errors),
        ExactJson::Null | ExactJson::Bool(_) => {}
    }
    if let Some(branches) = sobj.get("oneOf").and_then(Value::as_array) {
        check_one_of(ctx, branches, value, path, errors);
    }
}

fn check_basic_constraints(
    sobj: &Map<String, Value>,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) -> bool {
    if let Some(expected) = sobj.get("const")
        && &value.to_value() != expected
    {
        errors.push(JsonSchemaError::new(
            path,
            format!("expected constant {expected}"),
        ));
        return false;
    }
    if let Some(allowed) = sobj.get("enum").and_then(Value::as_array)
        && !allowed.contains(&value.to_value())
    {
        errors.push(JsonSchemaError::new(path, "value not in allowed enum set"));
        return false;
    }
    sobj.get("type")
        .is_none_or(|ty| check_type_constraint(ty, value, path, errors))
}

fn check_type_constraint(
    ty: &Value,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) -> bool {
    match ty {
        Value::String(expected) => {
            if matches_type(value, expected) {
                return true;
            }
            errors.push(JsonSchemaError::new(path, format!("expected {expected}")));
            false
        }
        Value::Array(types) => {
            let names: Vec<&str> = types.iter().filter_map(Value::as_str).collect();
            if names.iter().any(|name| matches_type(value, name)) {
                return true;
            }
            errors.push(JsonSchemaError::new(
                path,
                format!("expected one of {}", names.join(", ")),
            ));
            false
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => true,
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

fn check_string(
    ctx: SchemaCtx<'_>,
    sobj: &Map<String, Value>,
    s: &str,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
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
        "^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)*/[a-z][a-z0-9-]*/[1-9][0-9]*$" => {
            is_validator_id(value)
        }
        _ => false,
    }
}

fn check_number(
    sobj: &Map<String, Value>,
    num: &JsonNumber,
    path: &str,
    errors: &mut Vec<JsonSchemaError>,
) {
    let val = num.as_f64();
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
    items: &[ExactJson],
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
    map: &BTreeMap<String, ExactJson>,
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
    map: &BTreeMap<String, ExactJson>,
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
                &ExactJson::String(key.clone()),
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

fn pick_best_branch(
    ctx: SchemaCtx<'_>,
    branches: &[Value],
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
    branch: &Value,
    obj: &BTreeMap<String, ExactJson>,
) -> usize {
    let Some(sobj) = branch.as_object() else {
        return 0;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(Value::as_str) {
        return resolve_ref(ctx, ref_str).map_or(0, |(next_ctx, target)| {
            branch_const_score(next_ctx, target, obj)
        });
    }
    let own = sobj
        .get("properties")
        .and_then(Value::as_object)
        .map_or(0, |props| {
            props
                .iter()
                .filter(|(k, p)| {
                    p.get("const")
                        .is_some_and(|c| obj.get(k.as_str()).is_some_and(|v| &v.to_value() == c))
                })
                .count()
        });
    let nested = sobj
        .get("oneOf")
        .and_then(Value::as_array)
        .map_or(0, |subs| {
            subs.iter()
                .map(|sub| branch_const_score(ctx, sub, obj))
                .max()
                .unwrap_or(0)
        });
    own.saturating_add(nested)
}

fn branch_matches_value_type(ctx: SchemaCtx<'_>, branch: &Value, value: &ExactJson) -> bool {
    let Some(sobj) = branch.as_object() else {
        return false;
    };
    if let Some(ref_str) = sobj.get("$ref").and_then(Value::as_str) {
        return resolve_ref(ctx, ref_str)
            .is_some_and(|(next_ctx, target)| branch_matches_value_type(next_ctx, target, value));
    }
    match sobj.get("type") {
        Some(Value::String(ty)) => return matches_type(value, ty),
        Some(Value::Array(types)) => {
            return types
                .iter()
                .filter_map(Value::as_str)
                .any(|ty| matches_type(value, ty));
        }
        Some(Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_)) | None => {}
    }
    sobj.get("oneOf")
        .and_then(Value::as_array)
        .is_some_and(|nested| {
            nested
                .iter()
                .any(|sub| branch_matches_value_type(ctx, sub, value))
        })
}
