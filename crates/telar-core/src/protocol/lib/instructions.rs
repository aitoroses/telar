use super::ids::{NonEmptyString, SchemaName};
use super::jcs::ExactJson;
use super::problems::JsonPointer;
use super::schema::{
    Audience, FieldSchema, MaxLength, TypeAnnotations, TypeSchema, TypeSchemaKind,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub non_empty: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_length: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integer: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusive_min: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exclusive_max: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub enum_values: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validator: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldInstruction {
    pub path: JsonPointer,
    pub kind: &'static str,
    pub required: bool,
    pub description: Option<NonEmptyString>,
    pub examples: Vec<ExactJson>,
    pub limits: Limits,
    pub audience: Option<Audience>,
    pub variant: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instructions {
    pub shape: SchemaName,
    pub tag: Option<String>,
    pub variants: Vec<String>,
    pub fields: Vec<FieldInstruction>,
}

impl Instructions {
    #[must_use]
    pub fn to_json_value(&self) -> Value {
        let fields: Vec<Value> = self.fields.iter().map(field_instruction_to_value).collect();
        let mut map = Map::new();
        map.insert(
            String::from("shape"),
            Value::String(self.shape.as_str().to_owned()),
        );
        if let Some(tag) = &self.tag {
            map.insert(String::from("tag"), Value::String(tag.clone()));
        }
        map.insert(
            String::from("variants"),
            Value::Array(
                self.variants
                    .iter()
                    .map(|v| Value::String(v.clone()))
                    .collect(),
            ),
        );
        map.insert(String::from("fields"), Value::Array(fields));
        Value::Object(map)
    }
}

fn field_instruction_to_value(field: &FieldInstruction) -> Value {
    let mut map = Map::new();
    map.insert(
        String::from("path"),
        Value::String(field.path.as_str().to_owned()),
    );
    map.insert(String::from("kind"), Value::String(field.kind.to_owned()));
    map.insert(String::from("required"), Value::Bool(field.required));
    if let Some(variant) = &field.variant {
        map.insert(String::from("variant"), Value::String(variant.clone()));
    }
    if let Some(desc) = &field.description {
        map.insert(
            String::from("description"),
            Value::String(desc.as_str().to_owned()),
        );
    }
    map.insert(
        String::from("examples"),
        Value::Array(field.examples.iter().map(ExactJson::to_value).collect()),
    );
    let limits =
        serde_json::to_value(&field.limits).unwrap_or_else(|_err| Value::Object(Map::new()));
    map.insert(String::from("limits"), limits);
    if let Some(aud) = field.audience {
        let label = match aud {
            Audience::Person => "person",
            Audience::Agent => "agent",
        };
        map.insert(String::from("audience"), Value::String(label.to_owned()));
    }
    Value::Object(map)
}

#[derive(Clone, Copy)]
enum FieldReq {
    Required,
    Optional,
}

#[derive(Clone, Copy)]
enum VariantCardinality {
    Single,
    Multiple,
}

struct UnionInstInput<'a> {
    tag: &'a str,
    variants: &'a BTreeMap<String, TypeSchema>,
    ann: &'a TypeAnnotations,
}

#[must_use]
pub fn build_instructions(
    shape: SchemaName,
    root: &TypeSchema,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    allowed_variants: Option<&[String]>,
) -> Instructions {
    let (resolved, ann) = resolve_with_annotations(root, schemas);
    match &resolved.kind {
        TypeSchemaKind::Union { tag, variants } => build_union_instructions(
            shape,
            &UnionInstInput {
                tag,
                variants,
                ann: &ann,
            },
            schemas,
            allowed_variants,
        ),
        TypeSchemaKind::Struct { fields, .. } => {
            let mut out = Vec::new();
            collect_struct_fields(&JsonPointer::root(), fields, schemas, &mut out);
            Instructions {
                shape,
                tag: None,
                variants: Vec::new(),
                fields: out,
            }
        }
        TypeSchemaKind::String { .. }
        | TypeSchemaKind::Number { .. }
        | TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Enum { .. }
        | TypeSchemaKind::Array { .. }
        | TypeSchemaKind::Ref(_) => Instructions {
            shape,
            tag: None,
            variants: Vec::new(),
            fields: vec![make_instruction(
                JsonPointer::root(),
                resolved,
                ann,
                FieldReq::Required,
            )],
        },
    }
}

fn build_union_instructions(
    shape: SchemaName,
    input: &UnionInstInput<'_>,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    allowed_variants: Option<&[String]>,
) -> Instructions {
    let mut allowed: Vec<String> = allowed_variants.map_or_else(
        || input.variants.keys().cloned().collect(),
        |l| {
            l.iter()
                .filter(|v| input.variants.contains_key(*v))
                .cloned()
                .collect()
        },
    );
    allowed.sort();
    allowed.dedup();
    let mut fields = Vec::new();
    let card = if allowed.len() > 1 {
        let tag_path = JsonPointer::root().child(input.tag);
        fields.push(FieldInstruction {
            path: tag_path,
            kind: "enum",
            required: true,
            description: input.ann.description.clone(),
            examples: input.ann.examples.clone(),
            limits: Limits {
                enum_values: allowed.clone(),
                ..Limits::default()
            },
            audience: input.ann.audience,
            variant: None,
        });
        VariantCardinality::Multiple
    } else {
        VariantCardinality::Single
    };
    append_variant_fields(input, &allowed, schemas, card, &mut fields);
    Instructions {
        shape,
        tag: Some(input.tag.to_owned()),
        variants: allowed,
        fields,
    }
}

fn append_variant_fields(
    input: &UnionInstInput<'_>,
    allowed: &[String],
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    card: VariantCardinality,
    fields: &mut Vec<FieldInstruction>,
) {
    for vname in allowed {
        let Some(vschema) = input.variants.get(vname) else {
            continue;
        };
        let TypeSchemaKind::Struct { fields: vf, .. } =
            &resolve_with_annotations(vschema, schemas).0.kind
        else {
            continue;
        };
        let mut sub = Vec::new();
        collect_struct_fields(&JsonPointer::root(), vf, schemas, &mut sub);
        let tag_path = JsonPointer::root().child(input.tag);
        for mut item in sub {
            match card {
                VariantCardinality::Multiple if item.path == tag_path => continue,
                VariantCardinality::Multiple => item.variant = Some(vname.clone()),
                VariantCardinality::Single => {}
            }
            fields.push(item);
        }
    }
}

fn collect_struct_fields(
    base: &JsonPointer,
    fields: &BTreeMap<String, FieldSchema>,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    out: &mut Vec<FieldInstruction>,
) {
    for (name, fschema) in fields {
        let fpath = base.child(name);
        let (resolved, ann) = resolve_with_annotations(&fschema.schema, schemas);
        let req = if fschema.optional {
            FieldReq::Optional
        } else {
            FieldReq::Required
        };
        out.push(make_instruction(fpath.clone(), resolved, ann, req));
        match &resolved.kind {
            TypeSchemaKind::Struct { fields: nested, .. } => {
                collect_struct_fields(&fpath, nested, schemas, out);
            }
            TypeSchemaKind::Array { item, .. } => {
                if let TypeSchemaKind::Struct { fields: nested, .. } =
                    &resolve_with_annotations(item, schemas).0.kind
                {
                    collect_struct_fields(&fpath.child("*"), nested, schemas, out);
                }
            }
            TypeSchemaKind::String { .. }
            | TypeSchemaKind::Number { .. }
            | TypeSchemaKind::Boolean { .. }
            | TypeSchemaKind::Literal(_)
            | TypeSchemaKind::Enum { .. }
            | TypeSchemaKind::Union { .. }
            | TypeSchemaKind::Ref(_) => {}
        }
    }
}

fn resolve_with_annotations<'a>(
    mut cur: &'a TypeSchema,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
) -> (&'a TypeSchema, TypeAnnotations) {
    let mut merged = cur.annotations.clone();
    let mut seen = BTreeSet::new();
    while let TypeSchemaKind::Ref(name) = &cur.kind {
        let Some(next) = seen.insert(name).then(|| schemas.get(name)).flatten() else {
            break;
        };
        merged.description = merged
            .description
            .or_else(|| next.annotations.description.clone());
        if merged.examples.is_empty() {
            merged.examples.clone_from(&next.annotations.examples);
        }
        merged.audience = merged.audience.or(next.annotations.audience);
        cur = next;
    }
    (cur, merged)
}

fn make_instruction(
    path: JsonPointer,
    schema: &TypeSchema,
    ann: TypeAnnotations,
    req: FieldReq,
) -> FieldInstruction {
    FieldInstruction {
        path,
        kind: schema_kind_name(&schema.kind),
        required: matches!(req, FieldReq::Required),
        description: ann.description,
        examples: ann.examples,
        limits: limits_for_kind(&schema.kind),
        audience: ann.audience,
        variant: None,
    }
}

const fn schema_kind_name(kind: &TypeSchemaKind) -> &'static str {
    match kind {
        TypeSchemaKind::String { .. } => "string",
        TypeSchemaKind::Number { .. } => "number",
        TypeSchemaKind::Boolean { .. } => "boolean",
        TypeSchemaKind::Literal(_) => "literal",
        TypeSchemaKind::Enum { .. } => "enum",
        TypeSchemaKind::Array { .. } => "array",
        TypeSchemaKind::Struct { .. } => "struct",
        TypeSchemaKind::Union { .. } => "union",
        TypeSchemaKind::Ref(_) => "ref",
    }
}

fn limits_for_kind(kind: &TypeSchemaKind) -> Limits {
    match kind {
        TypeSchemaKind::String {
            non_empty,
            max_length,
            validator,
            ..
        } => Limits {
            non_empty: non_empty.then_some(true),
            max_length: max_length.map(MaxLength::get),
            validator: validator.as_ref().map(|v| v.as_str().to_owned()),
            ..Limits::default()
        },
        TypeSchemaKind::Number {
            integer,
            min,
            max,
            exclusive_min,
            exclusive_max,
            ..
        } => Limits {
            integer: integer.then_some(true),
            min: min.as_ref().map(|n| n.as_str().to_owned()),
            max: max.as_ref().map(|n| n.as_str().to_owned()),
            exclusive_min: exclusive_min.as_ref().map(|n| n.as_str().to_owned()),
            exclusive_max: exclusive_max.as_ref().map(|n| n.as_str().to_owned()),
            ..Limits::default()
        },
        TypeSchemaKind::Enum { values } => Limits {
            enum_values: values.clone(),
            ..Limits::default()
        },
        TypeSchemaKind::Array { non_empty, .. } => Limits {
            non_empty: non_empty.then_some(true),
            ..Limits::default()
        },
        TypeSchemaKind::Struct { validator, .. } => Limits {
            validator: validator.as_ref().map(|v| v.as_str().to_owned()),
            ..Limits::default()
        },
        TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Union { .. }
        | TypeSchemaKind::Ref(_) => Limits::default(),
    }
}
