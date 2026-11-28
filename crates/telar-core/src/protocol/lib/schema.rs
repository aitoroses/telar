use super::ids::SchemaName;
use super::jcs::{ExactJson, JsonInteger, JsonNumber};
use super::json_schema::{cmp_exact_number, join_path as join};
use core::cmp::Ordering;
use core::fmt;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub type DataMap = BTreeMap<String, ExactJson>;

#[must_use]
pub fn data_map_to_value(data: &DataMap) -> Value {
    Value::Object(
        data.iter()
            .map(|(k, v)| (k.clone(), v.to_value()))
            .collect(),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiteralValue {
    String(String),
    Number(JsonNumber),
    Bool(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldSchema {
    pub schema: TypeSchema,
    pub optional: bool,
}

impl FieldSchema {
    #[must_use]
    pub const fn schema(&self) -> &TypeSchema {
        &self.schema
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeSchema {
    String {
        brand: Option<String>,
        non_empty: bool,
    },
    Number {
        brand: Option<String>,
        integer: bool,
        min: Option<JsonNumber>,
        max: Option<JsonNumber>,
        exclusive_min: Option<JsonNumber>,
        exclusive_max: Option<JsonNumber>,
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

#[must_use]
pub fn builtin_ack_schema() -> TypeSchema {
    let empty = || TypeSchema::Struct {
        fields: BTreeMap::new(),
        validator: None,
    };
    let reason = FieldSchema {
        schema: TypeSchema::String {
            brand: None,
            non_empty: true,
        },
        optional: false,
    };
    let cannot = TypeSchema::Struct {
        fields: BTreeMap::from([(String::from("reason"), reason)]),
        validator: None,
    };
    TypeSchema::Union {
        tag: String::from("_tag"),
        variants: BTreeMap::from([
            (String::from("Understood"), empty()),
            (String::from("WillDo"), empty()),
            (String::from("Cannot"), cannot),
        ]),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueError {
    pub path: String,
    pub message: String,
}

impl ValueError {
    #[must_use]
    pub fn new(path: &str, message: impl Into<String>) -> Self {
        Self {
            path: path.to_owned(),
            message: message.into(),
        }
    }
}

impl fmt::Display for ValueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            f.write_str(&self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

pub trait ValueValidator: Send + Sync {
    fn validate(&self, value: &ExactJson) -> Result<(), String>;
}

#[derive(Default)]
pub struct ValidatorRegistry {
    entries: BTreeMap<String, Box<dyn ValueValidator>>,
}

impl fmt::Debug for ValidatorRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ValidatorRegistry")
            .field("ids", &self.entries.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl ValidatorRegistry {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    pub fn register(&mut self, id: impl Into<String>, validator: Box<dyn ValueValidator>) {
        self.entries.insert(id.into(), validator);
    }

    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&dyn ValueValidator> {
        self.entries.get(id).map(Box::as_ref)
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
enum RawTypeSchema {
    String {
        brand: Option<String>,
        #[serde(default, rename = "nonEmpty")]
        non_empty: bool,
    },
    Number {
        brand: Option<String>,
        #[serde(default)]
        integer: bool,
        #[serde(rename = "min")]
        _min: Option<f64>,
        #[serde(rename = "max")]
        _max: Option<f64>,
        #[serde(rename = "exclusiveMin")]
        _exclusive_min: Option<f64>,
        #[serde(rename = "exclusiveMax")]
        _exclusive_max: Option<f64>,
    },
    Boolean {
        brand: Option<String>,
    },
    Literal {
        #[serde(rename = "value")]
        _value: Value,
    },
    Enum {
        values: Vec<String>,
    },
    Array {
        item: Box<Self>,
        #[serde(default, rename = "nonEmpty")]
        non_empty: bool,
    },
    Struct {
        fields: BTreeMap<String, RawFieldSchema>,
        validator: Option<String>,
    },
    Union {
        tag: String,
        variants: BTreeMap<String, Self>,
    },
    Ref {
        schema: SchemaName,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFieldSchema {
    schema: RawTypeSchema,
    #[serde(default)]
    optional: bool,
}

pub(super) fn decode_type_schema(value: &ExactJson) -> Result<TypeSchema, String> {
    let raw: RawTypeSchema =
        serde_json::from_value(value.to_value()).map_err(|err| err.to_string())?;
    convert_raw_schema(raw, Some(value))
}

fn convert_raw_schema(raw: RawTypeSchema, exact: Option<&ExactJson>) -> Result<TypeSchema, String> {
    match raw {
        RawTypeSchema::String { brand, non_empty } => Ok(TypeSchema::String { brand, non_empty }),
        RawTypeSchema::Number { brand, integer, .. } => Ok(TypeSchema::Number {
            brand,
            integer,
            min: exact.and_then(|e| e.get("min")?.as_number()).cloned(),
            max: exact.and_then(|e| e.get("max")?.as_number()).cloned(),
            exclusive_min: exact
                .and_then(|e| e.get("exclusiveMin")?.as_number())
                .cloned(),
            exclusive_max: exact
                .and_then(|e| e.get("exclusiveMax")?.as_number())
                .cloned(),
        }),
        RawTypeSchema::Boolean { brand } => Ok(TypeSchema::Boolean { brand }),
        RawTypeSchema::Literal { .. } => convert_literal(exact.and_then(|e| e.get("value"))),
        RawTypeSchema::Enum { values } => Ok(TypeSchema::Enum { values }),
        RawTypeSchema::Array { item, non_empty } => Ok(TypeSchema::Array {
            item: Box::new(convert_raw_schema(
                *item,
                exact.and_then(|e| e.get("item")),
            )?),
            non_empty,
        }),
        RawTypeSchema::Struct { fields, validator } => {
            convert_raw_struct(fields, validator, exact.and_then(|e| e.get("fields")))
        }
        RawTypeSchema::Union { tag, variants } => {
            let exact_vars = exact.and_then(|e| e.get("variants"));
            let mut out = BTreeMap::new();
            for (name, variant) in variants {
                let v_exact = exact_vars.and_then(|m| m.get(&name));
                out.insert(name, convert_raw_schema(variant, v_exact)?);
            }
            Ok(TypeSchema::Union { tag, variants: out })
        }
        RawTypeSchema::Ref { schema } => Ok(TypeSchema::Ref(schema)),
    }
}

fn convert_raw_struct(
    fields: BTreeMap<String, RawFieldSchema>,
    validator: Option<String>,
    exact_fields: Option<&ExactJson>,
) -> Result<TypeSchema, String> {
    let mut out = BTreeMap::new();
    for (name, field) in fields {
        let f_exact = exact_fields
            .and_then(|m| m.get(&name))
            .and_then(|f| f.get("schema"));
        out.insert(
            name,
            FieldSchema {
                schema: convert_raw_schema(field.schema, f_exact)?,
                optional: field.optional,
            },
        );
    }
    Ok(TypeSchema::Struct {
        fields: out,
        validator,
    })
}

fn convert_literal(value: Option<&ExactJson>) -> Result<TypeSchema, String> {
    match value {
        Some(ExactJson::String(s)) => Ok(TypeSchema::Literal(LiteralValue::String(s.clone()))),
        Some(ExactJson::Bool(b)) => Ok(TypeSchema::Literal(LiteralValue::Bool(*b))),
        Some(ExactJson::Number(n)) => Ok(TypeSchema::Literal(LiteralValue::Number(n.clone()))),
        None | Some(ExactJson::Null | ExactJson::Array(_) | ExactJson::Object(_)) => Err(
            String::from("literal value must be string, integer, or boolean"),
        ),
    }
}

#[must_use]
pub(super) fn find_schema_ref_issues(
    schemas: &BTreeMap<SchemaName, TypeSchema>,
) -> Vec<ValueError> {
    let mut errors = Vec::new();
    for (name, schema) in schemas {
        let mut refs = Vec::new();
        collect_refs(schema, &mut refs);
        for target in refs {
            if !schemas.contains_key(&target) {
                errors.push(ValueError::new(
                    &format!("schemas.{name}"),
                    format!("unknown schema ref {target}"),
                ));
            }
        }
    }
    let mut visited = BTreeSet::new();
    let mut stack = BTreeSet::new();
    let mut cyclic = BTreeSet::new();
    for name in schemas.keys() {
        detect_cycle(name, schemas, &mut visited, &mut stack, &mut cyclic);
    }
    for name in cyclic {
        errors.push(ValueError::new(
            &format!("schemas.{name}"),
            format!("cyclic schema ref involving {name}"),
        ));
    }
    errors
}

fn collect_refs(schema: &TypeSchema, out: &mut Vec<SchemaName>) {
    match schema {
        TypeSchema::Ref(target) => out.push(target.clone()),
        TypeSchema::Array { item, .. } => collect_refs(item, out),
        TypeSchema::Struct { fields, .. } => {
            for f in fields.values() {
                collect_refs(&f.schema, out);
            }
        }
        TypeSchema::Union { variants, .. } => {
            for v in variants.values() {
                collect_refs(v, out);
            }
        }
        TypeSchema::String { .. }
        | TypeSchema::Number { .. }
        | TypeSchema::Boolean { .. }
        | TypeSchema::Literal(_)
        | TypeSchema::Enum { .. } => {}
    }
}

fn detect_cycle(
    node: &SchemaName,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    visited: &mut BTreeSet<SchemaName>,
    stack: &mut BTreeSet<SchemaName>,
    cyclic: &mut BTreeSet<SchemaName>,
) {
    if !stack.insert(node.clone()) {
        cyclic.insert(node.clone());
        return;
    }
    if !visited.insert(node.clone()) {
        stack.remove(node);
        return;
    }
    if let Some(schema) = schemas.get(node) {
        let mut refs = Vec::new();
        collect_refs(schema, &mut refs);
        for target in refs {
            if stack.contains(&target) {
                cyclic.insert(node.clone());
                cyclic.insert(target);
            } else {
                detect_cycle(&target, schemas, visited, stack, cyclic);
            }
        }
    }
    stack.remove(node);
}

#[must_use]
pub fn validate_data_map(
    schema_name: &SchemaName,
    data: &DataMap,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    validators: &ValidatorRegistry,
) -> Vec<ValueError> {
    validate_value(
        &TypeSchema::Ref(schema_name.clone()),
        &ExactJson::Object(data.clone()),
        schemas,
        validators,
    )
}

#[must_use]
pub fn validate_value(
    schema: &TypeSchema,
    value: &ExactJson,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    validators: &ValidatorRegistry,
) -> Vec<ValueError> {
    let mut errors = Vec::new();
    let ctx = ValCtx {
        schemas,
        validators,
    };
    check_val(ctx, schema, value, "", &mut errors);
    errors
}

#[derive(Clone, Copy)]
struct ValCtx<'a> {
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    validators: &'a ValidatorRegistry,
}

fn check_val(
    ctx: ValCtx<'_>,
    schema: &TypeSchema,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    match schema {
        TypeSchema::String { non_empty, .. } => match value.as_str() {
            Some(s) if *non_empty && s.is_empty() => {
                errors.push(ValueError::new(path, "expected non-empty string"));
            }
            Some(_) => {}
            None => errors.push(ValueError::new(path, "expected string")),
        },
        TypeSchema::Number { .. } => check_num_val(schema, value, path, errors),
        TypeSchema::Boolean { .. } => {
            if value.as_bool().is_none() {
                errors.push(ValueError::new(path, "expected boolean"));
            }
        }
        TypeSchema::Literal(lit) => check_lit_val(lit, value, path, errors),
        TypeSchema::Enum { values } => {
            if !value
                .as_str()
                .is_some_and(|s| values.iter().any(|v| v == s))
            {
                errors.push(ValueError::new(path, "value not in enum"));
            }
        }
        TypeSchema::Array { .. } => check_arr_val(ctx, schema, value, path, errors),
        TypeSchema::Struct { .. } => check_struct_val(ctx, schema, value, path, (None, errors)),
        TypeSchema::Union { .. } => check_union_val(ctx, schema, value, path, errors),
        TypeSchema::Ref(target) => {
            if let Some(resolved) = ctx.schemas.get(target) {
                check_val(ctx, resolved, value, path, errors);
            } else {
                errors.push(ValueError::new(path, format!("unknown schema {target}")));
            }
        }
    }
}

fn check_num_val(schema: &TypeSchema, value: &ExactJson, path: &str, errors: &mut Vec<ValueError>) {
    let TypeSchema::Number {
        integer,
        min,
        max,
        exclusive_min,
        exclusive_max,
        ..
    } = schema
    else {
        return;
    };
    let Some(num) = value.as_number() else {
        errors.push(ValueError::new(path, "expected number"));
        return;
    };
    if *integer && JsonInteger::from_number(num).is_none() {
        errors.push(ValueError::new(path, "expected integer"));
    }
    if min
        .as_ref()
        .is_some_and(|lo| cmp_exact_number(num, lo) == Ordering::Less)
    {
        errors.push(ValueError::new(path, "number below minimum"));
    }
    if max
        .as_ref()
        .is_some_and(|hi| cmp_exact_number(num, hi) == Ordering::Greater)
    {
        errors.push(ValueError::new(path, "number above maximum"));
    }
    if exclusive_min
        .as_ref()
        .is_some_and(|lo| cmp_exact_number(num, lo) != Ordering::Greater)
    {
        errors.push(ValueError::new(path, "number must exceed exclusiveMin"));
    }
    if exclusive_max
        .as_ref()
        .is_some_and(|hi| cmp_exact_number(num, hi) != Ordering::Less)
    {
        errors.push(ValueError::new(path, "number must be below exclusiveMax"));
    }
}

fn check_lit_val(lit: &LiteralValue, value: &ExactJson, path: &str, errors: &mut Vec<ValueError>) {
    let ok = match lit {
        LiteralValue::String(s) => value.as_str() == Some(s.as_str()),
        LiteralValue::Bool(b) => value.as_bool() == Some(*b),
        LiteralValue::Number(n) => value
            .as_number()
            .is_some_and(|v| cmp_exact_number(v, n) == Ordering::Equal),
    };
    if !ok {
        errors.push(ValueError::new(path, "literal mismatch"));
    }
}

fn check_arr_val(
    ctx: ValCtx<'_>,
    schema: &TypeSchema,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    let TypeSchema::Array { item, non_empty } = schema else {
        return;
    };
    let Some(arr) = value.as_array() else {
        errors.push(ValueError::new(path, "expected array"));
        return;
    };
    if *non_empty && arr.is_empty() {
        errors.push(ValueError::new(path, "expected non-empty array"));
    }
    for (idx, elem) in arr.iter().enumerate() {
        let epath = format!("{path}[{idx}]");
        check_val(ctx, item, elem, &epath, errors);
    }
}

fn check_struct_val(
    ctx: ValCtx<'_>,
    schema: &TypeSchema,
    value: &ExactJson,
    path: &str,
    (union_tag, errors): (Option<&str>, &mut Vec<ValueError>),
) {
    let TypeSchema::Struct { fields, validator } = schema else {
        return;
    };
    let Some(obj) = value.as_object() else {
        errors.push(ValueError::new(path, "expected object"));
        return;
    };
    for key in obj.keys() {
        if !fields.contains_key(key) && union_tag != Some(key.as_str()) {
            errors.push(ValueError::new(
                &join(path, key),
                format!("unknown field {key:?}"),
            ));
        }
    }
    for (name, field) in fields {
        let fpath = join(path, name);
        match obj.get(name) {
            Some(val) => check_val(ctx, &field.schema, val, &fpath, errors),
            None if !field.optional => {
                errors.push(ValueError::new(&fpath, format!("missing field {name:?}")));
            }
            None => {}
        }
    }
    if let Some(vid) = validator.as_deref() {
        match ctx.validators.get(vid) {
            Some(v) => {
                if let Err(msg) = v.validate(value) {
                    errors.push(ValueError::new(path, msg));
                }
            }
            None => errors.push(ValueError::new(
                path,
                format!("unregistered validator {vid}"),
            )),
        }
    }
}

fn check_union_val(
    ctx: ValCtx<'_>,
    schema: &TypeSchema,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    let TypeSchema::Union { tag, variants } = schema else {
        return;
    };
    let Some(obj) = value.as_object() else {
        errors.push(ValueError::new(path, "expected union object"));
        return;
    };
    let Some(tag_val) = obj.get(tag).and_then(ExactJson::as_str) else {
        errors.push(ValueError::new(&join(path, tag), "missing union tag"));
        return;
    };
    let Some(variant) = variants.get(tag_val) else {
        errors.push(ValueError::new(
            &join(path, tag),
            format!("unknown union variant {tag_val:?}"),
        ));
        return;
    };
    let resolved = if let TypeSchema::Ref(target) = variant {
        ctx.schemas.get(target).unwrap_or(variant)
    } else {
        variant
    };
    if matches!(resolved, TypeSchema::Struct { .. }) {
        check_struct_val(ctx, resolved, value, path, (Some(tag.as_str()), errors));
    } else {
        check_val(ctx, variant, value, path, errors);
    }
}
