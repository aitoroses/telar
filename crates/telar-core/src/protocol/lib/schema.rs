use super::ids::{NonEmptyString, SchemaName, ValidatorId};
use super::jcs::{ExactJson, JsonInteger, JsonNumber};
use super::json_schema::cmp_exact_number;
use super::problems::{FieldProblem, JsonPointer, ProblemCode};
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
    pub guide: Option<NonEmptyString>,
}

impl TypeAnnotations {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.description.is_none()
            && self.examples.is_empty()
            && self.audience.is_none()
            && self.guide.is_none()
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
                guide: None,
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

fn described(kind: TypeSchemaKind, text: &'static str) -> TypeSchema {
    TypeSchema::with_annotations(
        kind,
        TypeAnnotations {
            description: Some(NonEmptyString::fallback_non_empty(text, text)),
            ..TypeAnnotations::default()
        },
    )
}

#[must_use]
pub fn builtin_ack_schema() -> TypeSchema {
    let empty = |text| {
        described(
            TypeSchemaKind::Struct {
                fields: BTreeMap::new(),
                validator: None,
            },
            text,
        )
    };
    let reason = FieldSchema {
        schema: described(
            TypeSchemaKind::String {
                brand: None,
                non_empty: true,
                max_length: None,
                validator: None,
            },
            "Why the message cannot be acted on.",
        ),
        optional: false,
    };
    let cannot = described(
        TypeSchemaKind::Struct {
            fields: BTreeMap::from([(String::from("reason"), reason)]),
            validator: None,
        },
        "The message was read and cannot be acted on.",
    );
    TypeSchema::new(TypeSchemaKind::Union {
        tag: String::from("_tag"),
        variants: BTreeMap::from([
            (
                String::from("Understood"),
                empty("The message was read and understood."),
            ),
            (
                String::from("WillDo"),
                empty("The message was read and will be acted on."),
            ),
            (String::from("Cannot"), cannot),
        ]),
    })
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
    fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem>;

    fn render_text(&self, _value: &ExactJson) -> Option<String> {
        None
    }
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
    let guide = obj
        .get("guide")
        .map(|v| {
            let s = v
                .as_str()
                .ok_or_else(|| String::from("guide must be a string"))?;
            NonEmptyString::new(s).map_err(|e| e.to_string())
        })
        .transpose()?;
    Ok(TypeAnnotations {
        description,
        examples,
        audience,
        guide,
    })
}

fn strip_annotations(obj: &BTreeMap<String, ExactJson>) -> ExactJson {
    ExactJson::Object(
        obj.iter()
            .filter(|(k, _)| {
                !matches!(
                    k.as_str(),
                    "description" | "examples" | "audience" | "guide"
                )
            })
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
    check_value_problems(schema, value, schemas, validators, None)
        .into_iter()
        .map(|p| ValueError::new(pointer_to_legacy_path(&p.path), p.message.as_str()))
        .collect()
}

fn pointer_to_legacy_path(ptr: &JsonPointer) -> &str {
    ptr.as_str().strip_prefix('/').unwrap_or(ptr.as_str())
}

#[must_use]
pub fn check_value_problems(
    schema: &TypeSchema,
    value: &ExactJson,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    validators: &ValidatorRegistry,
    allowed_variants: Option<&[String]>,
) -> Vec<FieldProblem> {
    let mut out = Vec::new();
    let ctx = ValCtx {
        schemas,
        validators,
        allowed_variants,
    };
    check_val(ctx, schema, value, &JsonPointer::root(), &mut out);
    out
}

#[derive(Clone, Copy)]
struct ValCtx<'a> {
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    validators: &'a ValidatorRegistry,
    allowed_variants: Option<&'a [String]>,
}

impl ValCtx<'_> {
    const fn without_variants(self) -> Self {
        Self {
            schemas: self.schemas,
            validators: self.validators,
            allowed_variants: None,
        }
    }
}

fn push_prob(
    out: &mut Vec<FieldProblem>,
    path: &JsonPointer,
    code: ProblemCode,
    msg: impl Into<String>,
    fix: impl Into<String>,
) {
    let m = msg.into();
    let f = fix.into();
    let message = NonEmptyString::fallback_non_empty(&m, "invalid value");
    let fix_text = NonEmptyString::fallback_non_empty(&f, "provide a valid value");
    out.push(FieldProblem::new(path.clone(), code, message, fix_text));
}

fn check_val(
    ctx: ValCtx<'_>,
    schema: &TypeSchema,
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
) {
    match &schema.kind {
        TypeSchemaKind::String { .. } => check_str_val(ctx, &schema.kind, value, path, out),
        TypeSchemaKind::Number { .. } => check_num_val(&schema.kind, value, path, out),
        TypeSchemaKind::Boolean { .. } => {
            if value.as_bool().is_none() {
                push_prob(
                    out,
                    path,
                    ProblemCode::WrongType,
                    "expected boolean",
                    "provide true or false",
                );
            }
        }
        TypeSchemaKind::Literal(lit) => check_lit_val(lit, value, path, out),
        TypeSchemaKind::Enum { values } => check_enum_val(values, value, path, out),
        TypeSchemaKind::Array { .. } => check_arr_val(ctx, &schema.kind, value, path, out),
        TypeSchemaKind::Struct { .. } => {
            check_struct_val(ctx, &schema.kind, value, path, (None, out));
        }
        TypeSchemaKind::Union { .. } => check_union_val(ctx, &schema.kind, value, path, out),
        TypeSchemaKind::Ref(target) => {
            if let Some(resolved) = ctx.schemas.get(target) {
                check_val(ctx, resolved, value, path, out);
            } else {
                push_prob(
                    out,
                    path,
                    ProblemCode::WrongType,
                    format!("unknown schema {target}"),
                    format!("declare schema {target}"),
                );
            }
        }
    }
}

fn check_str_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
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
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected string",
            "provide a string",
        );
        return;
    };
    if *non_empty && s.is_empty() {
        push_prob(
            out,
            path,
            ProblemCode::TooShort,
            "expected non-empty string",
            "provide a non-empty string",
        );
    }
    if let Some(max_len) = max_length {
        let actual = s.chars().count();
        if u64::try_from(actual).map_or(true, |len| len > max_len.get()) {
            push_prob(
                out,
                path,
                ProblemCode::TooLong,
                format!("string length {actual} exceeds maxLength {}", max_len.get()),
                format!("shorten to at most {} characters", max_len.get()),
            );
        }
    }
    if let Some(vid) = validator {
        run_validator(ctx, vid, value, path, out);
    }
}

fn run_validator(
    ctx: ValCtx<'_>,
    vid: &ValidatorId,
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
) {
    match ctx.validators.get(vid.as_str()) {
        Some(v) => out.extend(v.check(value, path)),
        None => push_prob(
            out,
            path,
            ProblemCode::Validator(vid.clone()),
            format!("unregistered validator {vid}"),
            format!("register validator {vid}"),
        ),
    }
}

fn check_num_val(
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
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
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected number",
            "provide a number",
        );
        return;
    };
    if *integer && JsonInteger::from_number(num).is_none() {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected integer",
            "provide an integer",
        );
    }
    check_num_bounds(
        num,
        (min.as_ref(), max.as_ref()),
        (exclusive_min.as_ref(), exclusive_max.as_ref()),
        path,
        out,
    );
}

fn check_num_bounds(
    num: &JsonNumber,
    (min, max): (Option<&JsonNumber>, Option<&JsonNumber>),
    (emin, emax): (Option<&JsonNumber>, Option<&JsonNumber>),
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
) {
    if let Some(lo) = min
        && cmp_exact_number(num, lo) == Ordering::Less
    {
        push_prob(
            out,
            path,
            ProblemCode::OutOfRange,
            format!("number below minimum {}", lo.as_str()),
            format!("use a number >= {}", lo.as_str()),
        );
    }
    if let Some(hi) = max
        && cmp_exact_number(num, hi) == Ordering::Greater
    {
        push_prob(
            out,
            path,
            ProblemCode::OutOfRange,
            format!("number above maximum {}", hi.as_str()),
            format!("use a number <= {}", hi.as_str()),
        );
    }
    if let Some(lo) = emin
        && cmp_exact_number(num, lo) != Ordering::Greater
    {
        push_prob(
            out,
            path,
            ProblemCode::OutOfRange,
            format!("number must exceed {}", lo.as_str()),
            format!("use a number > {}", lo.as_str()),
        );
    }
    if let Some(hi) = emax
        && cmp_exact_number(num, hi) != Ordering::Less
    {
        push_prob(
            out,
            path,
            ProblemCode::OutOfRange,
            format!("number must be below {}", hi.as_str()),
            format!("use a number < {}", hi.as_str()),
        );
    }
}

fn check_lit_val(
    lit: &LiteralValue,
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
) {
    let (ok, expected) = match lit {
        LiteralValue::String(s) => (value.as_str() == Some(s.as_str()), format!("{s:?}")),
        LiteralValue::Bool(b) => (value.as_bool() == Some(*b), b.to_string()),
        LiteralValue::Number(n) => (
            value
                .as_number()
                .is_some_and(|v| cmp_exact_number(v, n) == Ordering::Equal),
            n.as_str().to_owned(),
        ),
    };
    if !ok {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            format!("expected literal {expected}"),
            format!("set value to {expected}"),
        );
    }
}

fn check_enum_val(
    values: &[String],
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
) {
    let Some(s) = value.as_str() else {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected enum string",
            format!("choose one of: {}", values.join(", ")),
        );
        return;
    };
    if !values.iter().any(|v| v == s) {
        push_prob(
            out,
            path,
            ProblemCode::NotInEnum,
            format!("value {s:?} not in enum"),
            format!("choose one of: {}", values.join(", ")),
        );
    }
}

fn check_arr_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
) {
    let TypeSchemaKind::Array { item, non_empty } = kind else {
        return;
    };
    let Some(arr) = value.as_array() else {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected array",
            "provide an array",
        );
        return;
    };
    if *non_empty && arr.is_empty() {
        push_prob(
            out,
            path,
            ProblemCode::TooShort,
            "expected non-empty array",
            "provide at least one item",
        );
    }
    for (idx, elem) in arr.iter().enumerate() {
        check_val(ctx.without_variants(), item, elem, &path.index(idx), out);
    }
}

fn check_struct_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &JsonPointer,
    (union_tag, out): (Option<&str>, &mut Vec<FieldProblem>),
) {
    let TypeSchemaKind::Struct { fields, validator } = kind else {
        return;
    };
    let Some(obj) = value.as_object() else {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected object",
            "provide an object",
        );
        return;
    };
    for key in obj.keys() {
        if !fields.contains_key(key) && union_tag != Some(key.as_str()) {
            push_prob(
                out,
                &path.child(key),
                ProblemCode::UnknownField,
                format!("unknown field {key:?}"),
                format!("remove unknown field {key:?}"),
            );
        }
    }
    let inner_ctx = ctx.without_variants();
    for (name, field) in fields {
        let fpath = path.child(name);
        match obj.get(name) {
            Some(val) => check_val(inner_ctx, &field.schema, val, &fpath, out),
            None if !field.optional => push_prob(
                out,
                &fpath,
                ProblemCode::Missing,
                format!("missing field {name:?}"),
                format!("add required field {name:?}"),
            ),
            None => {}
        }
    }
    if let Some(vid) = validator {
        run_validator(ctx, vid, value, path, out);
    }
}

fn allowed_union_variants<'a>(
    variants: &'a BTreeMap<String, TypeSchema>,
    allowed_variants: Option<&'a [String]>,
) -> Vec<&'a str> {
    allowed_variants.map_or_else(
        || variants.keys().map(String::as_str).collect(),
        |list| {
            let mut v: Vec<&str> = list
                .iter()
                .map(String::as_str)
                .filter(|name| variants.contains_key(*name))
                .collect();
            v.sort_unstable();
            v.dedup();
            v
        },
    )
}

fn check_union_val(
    ctx: ValCtx<'_>,
    kind: &TypeSchemaKind,
    value: &ExactJson,
    path: &JsonPointer,
    out: &mut Vec<FieldProblem>,
) {
    let TypeSchemaKind::Union { tag, variants } = kind else {
        return;
    };
    let Some(obj) = value.as_object() else {
        push_prob(
            out,
            path,
            ProblemCode::WrongType,
            "expected union object",
            "provide an object",
        );
        return;
    };
    let allowed = allowed_union_variants(variants, ctx.allowed_variants);
    let allowed_str = allowed.join(", ");
    let tag_path = path.child(tag);
    let Some(tag_val) = obj.get(tag).and_then(ExactJson::as_str) else {
        push_prob(
            out,
            &tag_path,
            ProblemCode::WrongVariant,
            format!("missing or non-string union tag {tag:?}"),
            format!("set {tag:?} to one of: {allowed_str}"),
        );
        return;
    };
    if !allowed.contains(&tag_val) {
        push_prob(
            out,
            &tag_path,
            ProblemCode::WrongVariant,
            format!("variant {tag_val:?} is not allowed; allowed: {allowed_str}"),
            format!("set {tag:?} to one of: {allowed_str}"),
        );
        return;
    }
    let Some(variant) = variants.get(tag_val) else {
        return;
    };
    let resolved = if let TypeSchemaKind::Ref(target) = &variant.kind {
        ctx.schemas.get(target).unwrap_or(variant)
    } else {
        variant
    };
    if matches!(resolved.kind, TypeSchemaKind::Struct { .. }) {
        check_struct_val(ctx, &resolved.kind, value, path, (Some(tag.as_str()), out));
    } else {
        check_val(ctx.without_variants(), variant, value, path, out);
    }
}
