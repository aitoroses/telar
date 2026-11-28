use super::ids::{NonEmptyString, SchemaName, ValidatorId};
use super::jcs::{ExactJson, JsonInteger, JsonNumber};
use super::json_schema::{cmp_exact_number, join_path as join};
use core::cmp::Ordering;
use core::fmt;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Audience {
    Person,
    Agent,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeAnnotations {
    pub description: Option<NonEmptyString>,
    pub examples: Vec<ExactJson>,
    pub audience: Option<Audience>,
}

impl TypeAnnotations {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.description.is_none() && self.examples.is_empty() && self.audience.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MaxLength(JsonInteger);

impl MaxLength {
    #[must_use]
    pub fn new(value: u64) -> Option<Self> {
        JsonInteger::from_u64(value).and_then(Self::from_json_integer)
    }

    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Option<Self> {
        value.is_positive().then_some(Self(value))
    }

    #[must_use]
    pub const fn as_json_integer(self) -> JsonInteger {
        self.0
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.as_i64().unsigned_abs()
    }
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
pub struct TypeSchema {
    pub kind: TypeSchemaKind,
    pub annotations: TypeAnnotations,
}

impl TypeSchema {
    #[must_use]
    pub const fn new(kind: TypeSchemaKind) -> Self {
        Self {
            kind,
            annotations: TypeAnnotations {
                description: None,
                examples: Vec::new(),
                audience: None,
            },
        }
    }

    #[must_use]
    pub const fn with_annotations(kind: TypeSchemaKind, annotations: TypeAnnotations) -> Self {
        Self { kind, annotations }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeSchemaKind {
    String {
        brand: Option<String>,
        non_empty: bool,
        max_length: Option<MaxLength>,
        validator: Option<ValidatorId>,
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
        item: Box<TypeSchema>,
        non_empty: bool,
    },
    Struct {
        fields: BTreeMap<String, FieldSchema>,
        validator: Option<ValidatorId>,
    },
    Union {
        tag: String,
        variants: BTreeMap<String, TypeSchema>,
    },
    Ref(SchemaName),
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
        #[serde(rename = "maxLength")]
        _max_length: Option<IgnoredAny>,
        validator: Option<ValidatorId>,
    },
    Number {
        brand: Option<String>,
        #[serde(default)]
        integer: bool,
        #[serde(rename = "min")]
        _min: Option<IgnoredAny>,
        #[serde(rename = "max")]
        _max: Option<IgnoredAny>,
        #[serde(rename = "exclusiveMin")]
        _exclusive_min: Option<IgnoredAny>,
        #[serde(rename = "exclusiveMax")]
        _exclusive_max: Option<IgnoredAny>,
    },
    Boolean {
        brand: Option<String>,
    },
    Literal {
        #[serde(rename = "value")]
        _value: IgnoredAny,
    },
    Enum {
        values: Vec<String>,
    },
    Array {
        #[serde(rename = "item")]
        _item: IgnoredAny,
        #[serde(default, rename = "nonEmpty")]
        non_empty: bool,
    },
    Struct {
        fields: BTreeMap<String, RawFieldSchema>,
        validator: Option<ValidatorId>,
    },
    Union {
        tag: String,
        #[serde(rename = "variants")]
        _variants: IgnoredAny,
    },
    Ref {
        schema: SchemaName,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFieldSchema {
    #[serde(rename = "schema")]
    _schema: IgnoredAny,
    #[serde(default)]
    optional: bool,
}

pub(super) fn decode_type_schema(value: &ExactJson) -> Result<TypeSchema, String> {
    let Some(obj) = value.as_object() else {
        return Err(String::from("expected typeSchema object"));
    };
    let annotations = extract_annotations(obj)?;
    let stripped = strip_annotations(obj);
    let raw: RawTypeSchema =
        serde_json::from_value(stripped.to_value()).map_err(|err| err.to_string())?;
    let kind = convert_raw_kind(raw, obj)?;
    Ok(TypeSchema { kind, annotations })
}

fn extract_annotations(obj: &BTreeMap<String, ExactJson>) -> Result<TypeAnnotations, String> {
    let description = obj
        .get("description")
        .map(|v| {
            let s = v
                .as_str()
                .ok_or_else(|| String::from("description must be a string"))?;
            NonEmptyString::new(s).map_err(|e| e.to_string())
        })
        .transpose()?;
    let examples = obj
        .get("examples")
        .map(|v| {
            v.as_array()
                .map(<[ExactJson]>::to_vec)
                .ok_or_else(|| String::from("examples must be an array"))
        })
        .transpose()?
        .unwrap_or_default();
    let audience = obj
        .get("audience")
        .map(|v| match v.as_str() {
            Some("person") => Ok(Audience::Person),
            Some("agent") => Ok(Audience::Agent),
            _ => Err(String::from("audience must be \"person\" or \"agent\"")),
        })
        .transpose()?;
    Ok(TypeAnnotations {
        description,
        examples,
        audience,
    })
}

fn strip_annotations(obj: &BTreeMap<String, ExactJson>) -> ExactJson {
    ExactJson::Object(
        obj.iter()
            .filter(|(k, _)| !matches!(k.as_str(), "description" | "examples" | "audience"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

fn parse_max_length(value: &ExactJson) -> Result<MaxLength, String> {
    let int = JsonInteger::from_exact(value)
        .ok_or_else(|| String::from("maxLength must be a positive safe integer"))?;
    MaxLength::from_json_integer(int).ok_or_else(|| String::from("maxLength must be >= 1"))
}

fn convert_raw_kind(
    raw: RawTypeSchema,
    obj: &BTreeMap<String, ExactJson>,
) -> Result<TypeSchemaKind, String> {
    match raw {
        RawTypeSchema::String {
            brand,
            non_empty,
            validator,
            ..
        } => Ok(TypeSchemaKind::String {
            brand,
            non_empty,
            max_length: obj.get("maxLength").map(parse_max_length).transpose()?,
            validator,
        }),
        RawTypeSchema::Number { brand, integer, .. } => Ok(TypeSchemaKind::Number {
            brand,
            integer,
            min: obj.get("min").and_then(ExactJson::as_number).cloned(),
            max: obj.get("max").and_then(ExactJson::as_number).cloned(),
            exclusive_min: obj
                .get("exclusiveMin")
                .and_then(ExactJson::as_number)
                .cloned(),
            exclusive_max: obj
                .get("exclusiveMax")
                .and_then(ExactJson::as_number)
                .cloned(),
        }),
        RawTypeSchema::Boolean { brand } => Ok(TypeSchemaKind::Boolean { brand }),
        RawTypeSchema::Literal { .. } => convert_literal(obj.get("value")),
        RawTypeSchema::Enum { values } => Ok(TypeSchemaKind::Enum { values }),
        RawTypeSchema::Array { non_empty, .. } => {
            let item = obj
                .get("item")
                .ok_or_else(|| String::from("missing array item schema"))?;
            Ok(TypeSchemaKind::Array {
                item: Box::new(decode_type_schema(item)?),
                non_empty,
            })
        }
        RawTypeSchema::Struct { fields, validator } => {
            convert_raw_struct(fields, validator, obj.get("fields"))
        }
        RawTypeSchema::Union { tag, .. } => convert_raw_union(tag, obj.get("variants")),
        RawTypeSchema::Ref { schema } => Ok(TypeSchemaKind::Ref(schema)),
    }
}

fn convert_raw_union(
    tag: String,
    exact_vars: Option<&ExactJson>,
) -> Result<TypeSchemaKind, String> {
    let vars = exact_vars
        .and_then(ExactJson::as_object)
        .ok_or_else(|| String::from("union variants must be an object"))?;
    let mut out = BTreeMap::new();
    for (name, v_exact) in vars {
        out.insert(name.clone(), decode_type_schema(v_exact)?);
    }
    Ok(TypeSchemaKind::Union { tag, variants: out })
}

fn convert_raw_struct(
    fields: BTreeMap<String, RawFieldSchema>,
    validator: Option<ValidatorId>,
    exact_fields: Option<&ExactJson>,
) -> Result<TypeSchemaKind, String> {
    let mut out = BTreeMap::new();
    for (name, field) in fields {
        let f_exact = exact_fields
            .and_then(|m| m.get(&name))
            .and_then(|f| f.get("schema"))
            .ok_or_else(|| format!("missing schema for field {name:?}"))?;
        out.insert(
            name,
            FieldSchema {
                schema: decode_type_schema(f_exact)?,
                optional: field.optional,
            },
        );
    }
    Ok(TypeSchemaKind::Struct {
        fields: out,
        validator,
    })
}

fn convert_literal(value: Option<&ExactJson>) -> Result<TypeSchemaKind, String> {
    match value {
        Some(ExactJson::String(s)) => Ok(TypeSchemaKind::Literal(LiteralValue::String(s.clone()))),
        Some(ExactJson::Bool(b)) => Ok(TypeSchemaKind::Literal(LiteralValue::Bool(*b))),
        Some(ExactJson::Number(n)) => Ok(TypeSchemaKind::Literal(LiteralValue::Number(n.clone()))),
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
    match &schema.kind {
        TypeSchemaKind::Ref(target) => out.push(target.clone()),
        TypeSchemaKind::Array { item, .. } => collect_refs(item, out),
        TypeSchemaKind::Struct { fields, .. } => {
            for f in fields.values() {
                collect_refs(&f.schema, out);
            }
        }
        TypeSchemaKind::Union { variants, .. } => {
            for v in variants.values() {
                collect_refs(v, out);
            }
        }
        TypeSchemaKind::String { .. }
        | TypeSchemaKind::Number { .. }
        | TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Enum { .. } => {}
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
        &TypeSchema::new(TypeSchemaKind::Ref(schema_name.clone())),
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
    match &schema.kind {
        TypeSchemaKind::String { .. } => check_str_val(ctx, &schema.kind, value, path, errors),
        TypeSchemaKind::Number { .. } => check_num_val(&schema.kind, value, path, errors),
        TypeSchemaKind::Boolean { .. } => {
            if value.as_bool().is_none() {
                errors.push(ValueError::new(path, "expected boolean"));
            }
        }
        TypeSchemaKind::Literal(lit) => check_lit_val(lit, value, path, errors),
        TypeSchemaKind::Enum { values } => {
            if !value
                .as_str()
                .is_some_and(|s| values.iter().any(|v| v == s))
            {
                errors.push(ValueError::new(path, "value not in enum"));
            }
        }
        TypeSchemaKind::Array { .. } => check_arr_val(ctx, &schema.kind, value, path, errors),
        TypeSchemaKind::Struct { .. } => {
            check_struct_val(ctx, &schema.kind, value, path, (None, errors));
        }
        TypeSchemaKind::Union { .. } => check_union_val(ctx, &schema.kind, value, path, errors),
        TypeSchemaKind::Ref(target) => {
            if let Some(resolved) = ctx.schemas.get(target) {
                check_val(ctx, resolved, value, path, errors);
            } else {
                errors.push(ValueError::new(path, format!("unknown schema {target}")));
            }
        }
    }
}

fn check_str_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    let TypeSchemaKind::String {
        non_empty,
        max_length,
        validator,
        ..
    } = kind
    else {
        return;
    };
    let Some(s) = value.as_str() else {
        errors.push(ValueError::new(path, "expected string"));
        return;
    };
    if *non_empty && s.is_empty() {
        errors.push(ValueError::new(path, "expected non-empty string"));
    }
    if let Some(max_len) = max_length
        && u64::try_from(s.chars().count()).map_or(true, |len| len > max_len.get())
    {
        errors.push(ValueError::new(
            path,
            format!("string exceeds maxLength {}", max_len.get()),
        ));
    }
    if let Some(vid) = validator {
        run_validator(ctx, vid, value, path, errors);
    }
}

fn run_validator(
    ctx: ValCtx<'_>,
    vid: &ValidatorId,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    match ctx.validators.get(vid.as_str()) {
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

fn check_num_val(
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    let TypeSchemaKind::Number {
        integer,
        min,
        max,
        exclusive_min,
        exclusive_max,
        ..
    } = kind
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
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    let TypeSchemaKind::Array { item, non_empty } = kind else {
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
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &str,
    (union_tag, errors): (Option<&str>, &mut Vec<ValueError>),
) {
    let TypeSchemaKind::Struct { fields, validator } = kind else {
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
    if let Some(vid) = validator {
        run_validator(ctx, vid, value, path, errors);
    }
}

fn check_union_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &str,
    errors: &mut Vec<ValueError>,
) {
    let TypeSchemaKind::Union { tag, variants } = kind else {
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
    let resolved = if let TypeSchemaKind::Ref(target) = &variant.kind {
        ctx.schemas.get(target).unwrap_or(variant)
    } else {
        variant
    };
    if matches!(resolved.kind, TypeSchemaKind::Struct { .. }) {
        check_struct_val(
            ctx,
            &resolved.kind,
            value,
            path,
            (Some(tag.as_str()), errors),
        );
    } else {
        check_val(ctx, variant, value, path, errors);
    }
}
