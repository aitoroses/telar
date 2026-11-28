use super::ids::{is_identifier, is_namespaced_or_id, is_validator_id};
use super::jcs::{ExactJson, JsonNumber};
use core::cmp::Ordering;
use core::fmt;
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

const MAX_SAFE_INT_U64: u64 = 9_007_199_254_740_991;
const MAX_SAFE_INT_I64: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JsonInteger(i64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedInt {
    Safe(i64),
    OutOfRange,
    NotInteger,
}

enum ExpShift {
    Finite(i128),
    HugePositive,
    HugeNegative,
}

impl JsonInteger {
    pub const MIN: i64 = -MAX_SAFE_INT_I64;
    pub const MAX: u64 = MAX_SAFE_INT_U64;

    #[must_use]
    pub fn from_number(num: &JsonNumber) -> Option<Self> {
        match parse_exact_int(num.as_str()) {
            ParsedInt::Safe(val) => Some(Self(val)),
            ParsedInt::OutOfRange | ParsedInt::NotInteger => None,
        }
    }

    #[must_use]
    pub fn from_exact(value: &ExactJson) -> Option<Self> {
        value.as_number().and_then(Self::from_number)
    }

    #[must_use]
    pub fn from_u64(value: u64) -> Option<Self> {
        (value <= Self::MAX)
            .then(|| i64::try_from(value).ok().map(Self))
            .flatten()
    }

    #[must_use]
    pub const fn from_i64(value: i64) -> Option<Self> {
        if value >= Self::MIN && value <= MAX_SAFE_INT_I64 {
            Some(Self(value))
        } else {
            None
        }
    }

    #[must_use]
    pub fn from_usize(value: usize) -> Option<Self> {
        u64::try_from(value).ok().and_then(Self::from_u64)
    }

    #[must_use]
    pub const fn as_i64(self) -> i64 {
        self.0
    }

    #[must_use]
    pub fn to_u64(self) -> Option<u64> {
        u64::try_from(self.0).ok()
    }

    #[must_use]
    pub fn to_usize(self) -> Option<usize> {
        usize::try_from(self.0).ok()
    }

    #[must_use]
    pub const fn is_positive(self) -> bool {
        self.0 > 0
    }

    #[must_use]
    pub const fn is_non_negative(self) -> bool {
        self.0 >= 0
    }
}

impl fmt::Display for JsonInteger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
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

fn digits_to_safe_u64(
    int_part: &str,
    frac_part: &str,
    first_nz: usize,
    sig_len: usize,
    scale: i128,
) -> Option<u64> {
    let sig_i = i128::try_from(sig_len).ok()?;
    if scale > 16 || sig_i.checked_add(scale).is_none_or(|total| total > 16) {
        return None;
    }
    let zeros = usize::try_from(scale).ok()?;
    let mut acc: u64 = 0;
    for byte in int_part
        .bytes()
        .chain(frac_part.bytes())
        .skip(first_nz)
        .take(sig_len)
    {
        let digit = byte.checked_sub(b'0')?;
        acc = acc.checked_mul(10)?.checked_add(u64::from(digit))?;
    }
    for _ in 0..zeros {
        acc = acc.checked_mul(10)?;
    }
    (acc <= MAX_SAFE_INT_U64).then_some(acc)
}

fn scan_digits(int_part: &str, frac_part: &str) -> Option<(usize, usize, usize)> {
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
    Some((first_nz?, last_nz, total_len))
}

fn compute_scale(
    exp_raw: Option<&str>,
    frac_len: usize,
    trailing_zeros: usize,
) -> Option<Result<i128, ()>> {
    match parse_exp(exp_raw) {
        ExpShift::HugeNegative => None,
        ExpShift::HugePositive => Some(Err(())),
        ExpShift::Finite(exp) => {
            let frac_i = i128::try_from(frac_len).ok()?;
            let trail_i = i128::try_from(trailing_zeros).ok()?;
            Some(Ok(exp.checked_sub(frac_i)?.checked_add(trail_i)?))
        }
    }
}

fn parse_exact_int(raw: &str) -> ParsedInt {
    let (neg, body) = raw.strip_prefix('-').map_or((false, raw), |r| (true, r));
    let (mantissa, exp_raw) = body
        .split_once(['e', 'E'])
        .map_or((body, None), |(m, e)| (m, Some(e)));
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let Some((first, last, total)) = scan_digits(int_part, frac_part) else {
        return ParsedInt::Safe(0);
    };
    let trailing = total.saturating_sub(last.saturating_add(1));
    let Some(scale) = compute_scale(exp_raw, frac_part.len(), trailing) else {
        return ParsedInt::NotInteger;
    };
    match scale {
        Ok(s) if s < 0 => ParsedInt::NotInteger,
        Ok(s) => {
            let sig_len = last.saturating_sub(first).saturating_add(1);
            let Some(mag) = digits_to_safe_u64(int_part, frac_part, first, sig_len, s)
                .and_then(|u| i64::try_from(u).ok())
            else {
                return ParsedInt::OutOfRange;
            };
            ParsedInt::Safe(if neg { mag.saturating_neg() } else { mag })
        }
        Err(()) => ParsedInt::OutOfRange,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum OrderExp {
    HugeNeg,
    Finite(i128),
    HugePos,
}

#[derive(Debug, PartialEq, Eq)]
enum CanonicalDecimal {
    Zero,
    NonZero {
        neg: bool,
        mag: OrderExp,
        sig: String,
    },
}

impl CanonicalDecimal {
    fn cmp_decimal(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Zero, Self::Zero) => Ordering::Equal,
            (Self::Zero, Self::NonZero { neg, .. }) => {
                if *neg {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (Self::NonZero { neg, .. }, Self::Zero) => {
                if *neg {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (
                Self::NonZero {
                    neg: n1,
                    mag: m1,
                    sig: s1,
                },
                Self::NonZero {
                    neg: n2,
                    mag: m2,
                    sig: s2,
                },
            ) => {
                if n1 != n2 {
                    return n2.cmp(n1);
                }
                let abs_ord = m1.cmp(m2).then_with(|| s1.cmp(s2));
                if *n1 { abs_ord.reverse() } else { abs_ord }
            }
        }
    }
}

fn canonical_decimal(raw: &str) -> CanonicalDecimal {
    let (neg, body) = raw.strip_prefix('-').map_or((false, raw), |r| (true, r));
    let (mantissa, exp_raw) = body
        .split_once(['e', 'E'])
        .map_or((body, None), |(m, e)| (m, Some(e)));
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let Some((first, last, _)) = scan_digits(int_part, frac_part) else {
        return CanonicalDecimal::Zero;
    };
    let sig_len = last.saturating_sub(first).saturating_add(1);
    let sig: String = int_part
        .bytes()
        .chain(frac_part.bytes())
        .skip(first)
        .take(sig_len)
        .map(char::from)
        .collect();
    let mag = match parse_exp(exp_raw) {
        ExpShift::HugeNegative => OrderExp::HugeNeg,
        ExpShift::HugePositive => OrderExp::HugePos,
        ExpShift::Finite(exp) => {
            let int_len = i128::try_from(int_part.len()).unwrap_or(0);
            let first_i = i128::try_from(first).unwrap_or(0);
            let overflow = if exp < 0 {
                OrderExp::HugeNeg
            } else {
                OrderExp::HugePos
            };
            exp.checked_add(int_len)
                .and_then(|v| v.checked_sub(1))
                .and_then(|v| v.checked_sub(first_i))
                .map_or(overflow, OrderExp::Finite)
        }
    };
    CanonicalDecimal::NonZero { neg, mag, sig }
}

pub(super) fn cmp_exact_number(a: &JsonNumber, b: &JsonNumber) -> Ordering {
    canonical_decimal(a.as_str()).cmp_decimal(&canonical_decimal(b.as_str()))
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
                    .is_some_and(|n| matches!(parse_exact_int(n.as_str()), ParsedInt::OutOfRange))
            {
                format!("integer exceeds safe range +/-{MAX_SAFE_INT_U64}")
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
        "^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)*/[a-z][a-z0-9-]*/[1-9][0-9]*$" => {
            is_validator_id(value)
        }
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
