use super::ids::{SchemaName, is_identifier, is_validator_id};
use super::spec::{SpecProblem, SpecProblemKind};
use core::fmt;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

pub type DataMap = BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq)]
pub enum LiteralValue {
    String(String),
    Number(f64),
    Boolean(bool),
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldSchema {
    schema: TypeSchema,
    optional: bool,
}

impl FieldSchema {
    #[must_use]
    pub const fn required(schema: TypeSchema) -> Self {
        Self {
            schema,
            optional: false,
        }
    }

    #[must_use]
    pub const fn optional(schema: TypeSchema) -> Self {
        Self {
            schema,
            optional: true,
        }
    }

    #[must_use]
    pub const fn schema(&self) -> &TypeSchema {
        &self.schema
    }

    #[must_use]
    pub const fn is_optional(&self) -> bool {
        self.optional
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeSchema {
    String {
        brand: Option<String>,
        non_empty: bool,
    },
    Number {
        brand: Option<String>,
        integer: bool,
        min: Option<f64>,
        max: Option<f64>,
    },
    Boolean {
        brand: Option<String>,
    },
    Literal(LiteralValue),
    Enum {
        values: Vec<String>,
    },
    Array {
        item: Box<Self>,
        non_empty: bool,
    },
    Struct {
        fields: BTreeMap<String, FieldSchema>,
        validator: Option<String>,
    },
    Union {
        tag: String,
        variants: BTreeMap<String, Self>,
    },
    Ref(SchemaName),
}

pub trait ValueValidator: Send + Sync {
    fn validate(&self, value: &Value) -> Result<(), String>;
}

#[derive(Default)]
pub struct ValidatorRegistry {
    validators: BTreeMap<String, Box<dyn ValueValidator>>,
}

impl fmt::Debug for ValidatorRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidatorRegistry")
            .field("ids", &self.validators.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ValidatorRegistry {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            validators: BTreeMap::new(),
        }
    }

    pub fn register(&mut self, id: String, validator: Box<dyn ValueValidator>) {
        self.validators.insert(id, validator);
    }

    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.validators.contains_key(id)
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&dyn ValueValidator> {
        self.validators.get(id).map(Box::as_ref)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ValueError {
    #[error("invalid value at {field}: {message}")]
    Invalid { field: String, message: String },
    #[error("unknown schema: {name}")]
    UnknownSchema { name: String },
    #[error("unregistered validator: {id}")]
    UnregisteredValidator { id: String },
}

impl ValueError {
    #[must_use]
    pub fn field(&self) -> &str {
        match self {
            Self::Invalid { field, .. } => field,
            Self::UnknownSchema { name } => name,
            Self::UnregisteredValidator { id } => id,
        }
    }
}

struct ValidationCtx<'a> {
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    validators: &'a ValidatorRegistry,
}

pub fn validate_data_map(
    schema_name: &SchemaName,
    data: &DataMap,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    validators: &ValidatorRegistry,
) -> Result<(), ValueError> {
    let schema = schemas
        .get(schema_name)
        .ok_or_else(|| ValueError::UnknownSchema {
            name: schema_name.as_str().to_owned(),
        })?;
    let mut obj = Map::new();
    for (k, v) in data {
        obj.insert(k.clone(), v.clone());
    }
    let ctx = ValidationCtx {
        schemas,
        validators,
    };
    validate_node(schema, &Value::Object(obj), "", &ctx)
}

pub fn validate_value(
    schema: &TypeSchema,
    value: &Value,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    validators: &ValidatorRegistry,
) -> Result<(), ValueError> {
    let ctx = ValidationCtx {
        schemas,
        validators,
    };
    validate_node(schema, value, "", &ctx)
}

fn child_path(base: &str, segment: &str) -> String {
    if base.is_empty() {
        segment.to_owned()
    } else {
        format!("{base}.{segment}")
    }
}

#[derive(Clone, Copy)]
enum NonEmpty {
    Required,
    AllowEmpty,
}

fn validate_node(
    schema: &TypeSchema,
    value: &Value,
    path: &str,
    ctx: &ValidationCtx<'_>,
) -> Result<(), ValueError> {
    match schema {
        TypeSchema::String { non_empty, .. } => validate_string(
            value,
            path,
            if *non_empty {
                NonEmpty::Required
            } else {
                NonEmpty::AllowEmpty
            },
        ),
        TypeSchema::Number {
            integer, min, max, ..
        } => validate_number(
            value,
            path,
            NumberRule {
                integer: *integer,
                min: *min,
                max: *max,
            },
        ),
        TypeSchema::Boolean { .. } => validate_bool(value, path),
        TypeSchema::Literal(expected) => validate_literal(expected, value, path),
        TypeSchema::Enum { values } => validate_enum(values, value, path),
        TypeSchema::Array { item, non_empty } => validate_array(
            item,
            if *non_empty {
                NonEmpty::Required
            } else {
                NonEmpty::AllowEmpty
            },
            value,
            path,
            ctx,
        ),
        TypeSchema::Struct { fields, validator } => {
            validate_struct(fields, validator.as_deref(), value, path, ctx)
        }
        TypeSchema::Union { tag, variants } => validate_union(tag, variants, value, path, ctx),
        TypeSchema::Ref(name) => {
            let target = ctx
                .schemas
                .get(name)
                .ok_or_else(|| ValueError::UnknownSchema {
                    name: name.as_str().to_owned(),
                })?;
            validate_node(target, value, path, ctx)
        }
    }
}

#[derive(Clone, Copy)]
struct NumberRule {
    integer: bool,
    min: Option<f64>,
    max: Option<f64>,
}

fn invalid(path: &str, message: impl Into<String>) -> ValueError {
    ValueError::Invalid {
        field: path.to_owned(),
        message: message.into(),
    }
}

fn validate_string(value: &Value, path: &str, non_empty: NonEmpty) -> Result<(), ValueError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(path, "expected string"));
    };
    if matches!(non_empty, NonEmpty::Required) && text.is_empty() {
        return Err(invalid(path, "string must not be empty"));
    }
    Ok(())
}

fn validate_number(value: &Value, path: &str, rule: NumberRule) -> Result<(), ValueError> {
    let Some(num) = value.as_f64() else {
        return Err(invalid(path, "expected number"));
    };
    if !num.is_finite() {
        return Err(invalid(path, "number must be finite"));
    }
    if rule.integer && num.fract() != 0.0 {
        return Err(invalid(path, "expected integer"));
    }
    if let Some(lo) = rule.min
        && num < lo
    {
        return Err(invalid(path, format!("number {num} is below min {lo}")));
    }
    if let Some(hi) = rule.max
        && num > hi
    {
        return Err(invalid(path, format!("number {num} exceeds max {hi}")));
    }
    Ok(())
}

fn validate_bool(value: &Value, path: &str) -> Result<(), ValueError> {
    if value.is_boolean() {
        Ok(())
    } else {
        Err(invalid(path, "expected boolean"))
    }
}

fn validate_literal(expected: &LiteralValue, value: &Value, path: &str) -> Result<(), ValueError> {
    let matched = match expected {
        LiteralValue::String(s) => value.as_str() == Some(s.as_str()),
        LiteralValue::Number(n) => value.as_f64().is_some_and(|v| (v - n).abs() == 0.0),
        LiteralValue::Boolean(b) => value.as_bool() == Some(*b),
    };
    if matched {
        Ok(())
    } else {
        Err(invalid(path, "literal value mismatch"))
    }
}

fn validate_enum(values: &[String], value: &Value, path: &str) -> Result<(), ValueError> {
    let Some(text) = value.as_str() else {
        return Err(invalid(path, "expected enum string"));
    };
    if values.iter().any(|allowed| allowed == text) {
        Ok(())
    } else {
        Err(invalid(path, format!("unexpected enum value {text:?}")))
    }
}

fn validate_array(
    item: &TypeSchema,
    non_empty: NonEmpty,
    value: &Value,
    path: &str,
    ctx: &ValidationCtx<'_>,
) -> Result<(), ValueError> {
    let Some(items) = value.as_array() else {
        return Err(invalid(path, "expected array"));
    };
    if matches!(non_empty, NonEmpty::Required) && items.is_empty() {
        return Err(invalid(path, "array must not be empty"));
    }
    for (idx, elem) in items.iter().enumerate() {
        let item_path = format!("{path}[{idx}]");
        validate_node(item, elem, &item_path, ctx)?;
    }
    Ok(())
}

fn validate_struct(
    fields: &BTreeMap<String, FieldSchema>,
    validator: Option<&str>,
    value: &Value,
    path: &str,
    ctx: &ValidationCtx<'_>,
) -> Result<(), ValueError> {
    let Some(map) = value.as_object() else {
        return Err(invalid(path, "expected object"));
    };
    for key in map.keys() {
        if !fields.contains_key(key) {
            return Err(invalid(&child_path(path, key), "unknown field"));
        }
    }
    for (name, field_schema) in fields {
        let field_path = child_path(path, name);
        match map.get(name) {
            Some(val) => validate_node(&field_schema.schema, val, &field_path, ctx)?,
            None if field_schema.optional => {}
            None => return Err(invalid(&field_path, "missing required field")),
        }
    }
    if let Some(id) = validator {
        let checker = ctx
            .validators
            .get(id)
            .ok_or_else(|| ValueError::UnregisteredValidator { id: id.to_owned() })?;
        checker
            .validate(value)
            .map_err(|message| invalid(path, message))?;
    }
    Ok(())
}

fn validate_union(
    tag: &str,
    variants: &BTreeMap<String, TypeSchema>,
    value: &Value,
    path: &str,
    ctx: &ValidationCtx<'_>,
) -> Result<(), ValueError> {
    let Some(map) = value.as_object() else {
        return Err(invalid(path, "expected tagged union object"));
    };
    let Some(tag_val) = map.get(tag).and_then(Value::as_str) else {
        return Err(invalid(&child_path(path, tag), "missing union tag string"));
    };
    let Some(variant_schema) = variants.get(tag_val) else {
        return Err(invalid(
            &child_path(path, tag),
            format!("unknown union variant {tag_val:?}"),
        ));
    };
    validate_node(variant_schema, value, path, ctx)
}

pub(super) fn parse_type_schema(
    value: &Value,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let Some(obj) = value.as_object() else {
        problems.push(SpecProblem::schema(path, "expected typeSchema object"));
        return None;
    };
    let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
        problems.push(SpecProblem::schema(
            &child_path(path, "kind"),
            "missing string kind",
        ));
        return None;
    };
    match kind {
        "string" => parse_string_schema(obj, path, problems),
        "number" => parse_number_schema(obj, path, problems),
        "boolean" => parse_boolean_schema(obj, path, problems),
        "literal" => parse_literal_schema(obj, path, problems),
        "enum" => parse_enum_schema(obj, path, problems),
        "array" => parse_array_schema(obj, path, problems),
        "struct" => parse_struct_schema(obj, path, problems),
        "union" => parse_union_schema(obj, path, problems),
        "ref" => parse_ref_schema(obj, path, problems),
        other => {
            problems.push(SpecProblem::schema(
                &child_path(path, "kind"),
                format!("unknown typeSchema kind {other:?}"),
            ));
            None
        }
    }
}

pub(super) fn reject_unknown_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> bool {
    let mut ok = true;
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            problems.push(SpecProblem::new(
                &child_path(path, key),
                format!("unknown field {key:?}"),
                SpecProblemKind::UnknownField,
            ));
            ok = false;
        }
    }
    ok
}

fn parse_optional_non_empty_string(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<String>, ()> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    match raw.as_str() {
        Some(text) if !text.is_empty() => Ok(Some(text.to_owned())),
        _ => {
            problems.push(SpecProblem::schema(
                &child_path(path, key),
                "expected non-empty string",
            ));
            Err(())
        }
    }
}

fn parse_optional_bool(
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
                &child_path(path, key),
                "expected boolean",
            ));
            None
        },
        Some,
    )
}

fn parse_optional_finite_number(
    obj: &Map<String, Value>,
    key: &str,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<f64>, ()> {
    let Some(raw) = obj.get(key) else {
        return Ok(None);
    };
    match raw.as_f64() {
        Some(num) if num.is_finite() => Ok(Some(num)),
        _ => {
            problems.push(SpecProblem::schema(
                &child_path(path, key),
                "expected finite number",
            ));
            Err(())
        }
    }
}

fn parse_string_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "brand", "nonEmpty"], path, problems);
    let brand = parse_optional_non_empty_string(obj, "brand", path, problems).ok();
    let non_empty = parse_optional_bool(obj, "nonEmpty", path, problems);
    if !keys_ok {
        return None;
    }
    Some(TypeSchema::String {
        brand: brand?,
        non_empty: non_empty?,
    })
}

fn parse_number_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(
        obj,
        &["kind", "brand", "integer", "min", "max"],
        path,
        problems,
    );
    let brand = parse_optional_non_empty_string(obj, "brand", path, problems).ok();
    let integer = parse_optional_bool(obj, "integer", path, problems);
    let min = parse_optional_finite_number(obj, "min", path, problems).ok();
    let max = parse_optional_finite_number(obj, "max", path, problems).ok();
    if !keys_ok {
        return None;
    }
    Some(TypeSchema::Number {
        brand: brand?,
        integer: integer?,
        min: min?,
        max: max?,
    })
}

fn parse_boolean_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "brand"], path, problems);
    let brand = parse_optional_non_empty_string(obj, "brand", path, problems).ok();
    if !keys_ok {
        return None;
    }
    Some(TypeSchema::Boolean { brand: brand? })
}

fn parse_literal_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "value"], path, problems);
    let val_path = child_path(path, "value");
    let lit = match obj.get("value") {
        Some(Value::String(s)) => Some(LiteralValue::String(s.clone())),
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .map(LiteralValue::Number),
        Some(Value::Bool(b)) => Some(LiteralValue::Boolean(*b)),
        _ => {
            problems.push(SpecProblem::schema(
                &val_path,
                "literal value must be string, finite number, or boolean",
            ));
            None
        }
    };
    if !keys_ok {
        return None;
    }
    Some(TypeSchema::Literal(lit?))
}

fn parse_enum_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "values"], path, problems);
    let vals_path = child_path(path, "values");
    let Some(arr) = obj.get("values").and_then(Value::as_array) else {
        problems.push(SpecProblem::schema(&vals_path, "expected non-empty array"));
        return None;
    };
    if arr.is_empty() {
        problems.push(SpecProblem::schema(
            &vals_path,
            "enum values must not be empty",
        ));
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let item_path = format!("{vals_path}[{idx}]");
        match item.as_str() {
            Some(s) if !s.is_empty() && seen.insert(s.to_owned()) => out.push(s.to_owned()),
            Some(s) if !s.is_empty() => problems.push(SpecProblem::schema(
                &item_path,
                format!("duplicate enum value {s:?}"),
            )),
            _ => problems.push(SpecProblem::schema(&item_path, "expected non-empty string")),
        }
    }
    if !keys_ok || out.len() != arr.len() {
        return None;
    }
    Some(TypeSchema::Enum { values: out })
}

fn parse_array_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "item", "nonEmpty"], path, problems);
    let item_path = child_path(path, "item");
    let item = if let Some(raw) = obj.get("item") {
        parse_type_schema(raw, &item_path, problems)
    } else {
        problems.push(SpecProblem::schema(&item_path, "missing item schema"));
        None
    };
    let non_empty = parse_optional_bool(obj, "nonEmpty", path, problems);
    if !keys_ok {
        return None;
    }
    Some(TypeSchema::Array {
        item: Box::new(item?),
        non_empty: non_empty?,
    })
}

fn parse_struct_field(
    raw: &Value,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<FieldSchema> {
    let Some(obj) = raw.as_object() else {
        problems.push(SpecProblem::schema(path, "expected field schema object"));
        return None;
    };
    let keys_ok = reject_unknown_keys(obj, &["schema", "optional"], path, problems);
    let schema_path = child_path(path, "schema");
    let schema = if let Some(inner) = obj.get("schema") {
        parse_type_schema(inner, &schema_path, problems)
    } else {
        problems.push(SpecProblem::schema(&schema_path, "missing field schema"));
        None
    };
    let optional = match obj.get("optional") {
        None => Some(false),
        Some(Value::Bool(true)) => Some(true),
        Some(_) => {
            problems.push(SpecProblem::schema(
                &child_path(path, "optional"),
                "optional must be true when present",
            ));
            None
        }
    };
    if !keys_ok {
        return None;
    }
    Some(if optional? {
        FieldSchema::optional(schema?)
    } else {
        FieldSchema::required(schema?)
    })
}

fn parse_struct_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "fields", "validator"], path, problems);
    let fields_path = child_path(path, "fields");
    let validator = parse_validator_field(obj, path, problems).ok();
    let Some(raw_fields) = obj.get("fields").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema(&fields_path, "expected fields object"));
        return None;
    };
    let mut fields = BTreeMap::new();
    let mut all_ok = keys_ok && validator.is_some();
    for (name, field_val) in raw_fields {
        let fpath = child_path(&fields_path, name);
        match parse_struct_field(field_val, &fpath, problems) {
            Some(parsed) => {
                fields.insert(name.clone(), parsed);
            }
            None => all_ok = false,
        }
    }
    all_ok.then_some(TypeSchema::Struct {
        fields,
        validator: validator?,
    })
}

fn parse_validator_field(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Result<Option<String>, ()> {
    let Some(raw) = obj.get("validator") else {
        return Ok(None);
    };
    match raw.as_str() {
        Some(id) if is_validator_id(id) => Ok(Some(id.to_owned())),
        _ => {
            problems.push(SpecProblem::schema(
                &child_path(path, "validator"),
                "invalid validator id",
            ));
            Err(())
        }
    }
}

fn parse_union_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "tag", "variants"], path, problems);
    let tag = match obj.get("tag").and_then(Value::as_str) {
        Some(t) if !t.is_empty() => Some(t.to_owned()),
        _ => {
            problems.push(SpecProblem::schema(
                &child_path(path, "tag"),
                "expected non-empty tag string",
            ));
            None
        }
    };
    let variants_path = child_path(path, "variants");
    let Some(raw_variants) = obj.get("variants").and_then(Value::as_object) else {
        problems.push(SpecProblem::schema(
            &variants_path,
            "expected variants object",
        ));
        return None;
    };
    if raw_variants.is_empty() {
        problems.push(SpecProblem::schema(
            &variants_path,
            "variants must not be empty",
        ));
        return None;
    }
    let mut variants = BTreeMap::new();
    let mut all_ok = keys_ok && tag.is_some();
    for (name, variant_val) in raw_variants {
        let vpath = child_path(&variants_path, name);
        match parse_type_schema(variant_val, &vpath, problems) {
            Some(parsed) => {
                variants.insert(name.clone(), parsed);
            }
            None => all_ok = false,
        }
    }
    all_ok.then_some(TypeSchema::Union {
        tag: tag?,
        variants,
    })
}

fn parse_ref_schema(
    obj: &Map<String, Value>,
    path: &str,
    problems: &mut Vec<SpecProblem>,
) -> Option<TypeSchema> {
    let keys_ok = reject_unknown_keys(obj, &["kind", "schema"], path, problems);
    let spath = child_path(path, "schema");
    let target = match obj.get("schema").and_then(Value::as_str) {
        Some(name) if is_identifier(name) => SchemaName::new(name).ok(),
        _ => {
            problems.push(SpecProblem::schema(&spath, "invalid schema ref identifier"));
            None
        }
    };
    if !keys_ok {
        return None;
    }
    Some(TypeSchema::Ref(target?))
}

pub(super) fn check_schema_refs(
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) {
    for (name, schema) in schemas {
        let base = format!("schemas.{name}");
        collect_missing_refs(schema, &base, schemas, problems);
    }
    for name in schemas.keys() {
        let mut stack = BTreeSet::new();
        if has_cyclic_ref(name, schemas, &mut stack) {
            problems.push(SpecProblem::new(
                &format!("schemas.{name}"),
                format!("cyclic schema ref involving {name}"),
                SpecProblemKind::CyclicSchemaRef,
            ));
        }
    }
}

fn collect_missing_refs(
    schema: &TypeSchema,
    path: &str,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    problems: &mut Vec<SpecProblem>,
) {
    match schema {
        TypeSchema::Ref(target) => {
            if !schemas.contains_key(target) {
                problems.push(SpecProblem::new(
                    path,
                    format!("unknown schema ref {target}"),
                    SpecProblemKind::UnknownReference,
                ));
            }
        }
        TypeSchema::Array { item, .. } => {
            collect_missing_refs(item, &child_path(path, "item"), schemas, problems);
        }
        TypeSchema::Struct { fields, .. } => {
            for (field, fschema) in fields {
                let fp = format!("{path}.fields.{field}.schema");
                collect_missing_refs(&fschema.schema, &fp, schemas, problems);
            }
        }
        TypeSchema::Union { variants, .. } => {
            for (variant, vschema) in variants {
                let vp = format!("{path}.variants.{variant}");
                collect_missing_refs(vschema, &vp, schemas, problems);
            }
        }
        TypeSchema::String { .. }
        | TypeSchema::Number { .. }
        | TypeSchema::Boolean { .. }
        | TypeSchema::Literal(_)
        | TypeSchema::Enum { .. } => {}
    }
}

fn has_cyclic_ref(
    current: &SchemaName,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    stack: &mut BTreeSet<SchemaName>,
) -> bool {
    if !stack.insert(current.clone()) {
        return true;
    }
    let found = schemas
        .get(current)
        .is_some_and(|schema| schema_node_cycles(schema, schemas, stack));
    stack.remove(current);
    found
}

fn schema_node_cycles(
    schema: &TypeSchema,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    stack: &mut BTreeSet<SchemaName>,
) -> bool {
    match schema {
        TypeSchema::Ref(target) => has_cyclic_ref(target, schemas, stack),
        TypeSchema::Array { item, .. } => schema_node_cycles(item, schemas, stack),
        TypeSchema::Struct { fields, .. } => fields
            .values()
            .any(|f| schema_node_cycles(&f.schema, schemas, stack)),
        TypeSchema::Union { variants, .. } => variants
            .values()
            .any(|v| schema_node_cycles(v, schemas, stack)),
        TypeSchema::String { .. }
        | TypeSchema::Number { .. }
        | TypeSchema::Boolean { .. }
        | TypeSchema::Literal(_)
        | TypeSchema::Enum { .. } => false,
    }
}

pub(super) fn resolve_struct_fields<'a>(
    schema_name: &SchemaName,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
) -> Option<&'a BTreeMap<String, FieldSchema>> {
    let mut current = schemas.get(schema_name)?;
    let mut depth = 0_usize;
    while depth <= schemas.len() {
        match current {
            TypeSchema::Struct { fields, .. } => return Some(fields),
            TypeSchema::Ref(next) => {
                current = schemas.get(next)?;
                depth = depth.saturating_add(1);
            }
            TypeSchema::String { .. }
            | TypeSchema::Number { .. }
            | TypeSchema::Boolean { .. }
            | TypeSchema::Literal(_)
            | TypeSchema::Enum { .. }
            | TypeSchema::Array { .. }
            | TypeSchema::Union { .. } => return None,
        }
    }
    None
}
