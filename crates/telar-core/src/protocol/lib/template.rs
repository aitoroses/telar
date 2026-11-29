use super::ids::{SchemaName, ValidatorId};
use super::jcs::{ExactJson, canonicalize_json};
use super::schema::{DataMap, FieldSchema, TypeSchema, TypeSchemaKind, ValidatorRegistry};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
enum TemplatePart {
    Literal(String),
    Placeholder(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTemplate {
    raw: String,
    parts: Vec<TemplatePart>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TemplateErrorKind {
    Syntax,
    UnknownField,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuideTemplate {
    raw: String,
    parsed: ParsedTemplate,
}

impl GuideTemplate {
    #[must_use]
    pub(super) const fn unparsed(raw: String) -> Self {
        Self {
            raw,
            parsed: ParsedTemplate::uninitialized(),
        }
    }

    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    #[must_use]
    pub const fn parsed(&self) -> &ParsedTemplate {
        &self.parsed
    }

    pub(super) fn set_parsed(&mut self, parsed: ParsedTemplate) {
        self.parsed = parsed;
    }

    pub fn render(&self, data: &DataMap) -> Result<String, String> {
        self.parsed.render(data)
    }

    #[must_use]
    pub fn render_lenient(&self, data: &DataMap) -> String {
        self.parsed.render_lenient(data)
    }

    pub fn render_with_validators(
        &self,
        data: &DataMap,
        schema: &SchemaName,
        schemas: &BTreeMap<SchemaName, TypeSchema>,
        validators: &ValidatorRegistry,
    ) -> Result<String, String> {
        self.parsed
            .render_with_validators(data, schema, schemas, validators)
    }
}

impl ParsedTemplate {
    pub(super) const fn uninitialized() -> Self {
        Self {
            raw: String::new(),
            parts: Vec::new(),
        }
    }

    pub fn parse(raw: &str, fields: &BTreeMap<String, FieldSchema>) -> Result<Self, String> {
        Self::parse_checked(raw, fields).map_err(|(_, msg)| msg)
    }

    pub(super) fn parse_guide(
        raw: &str,
        fields: &BTreeMap<String, FieldSchema>,
    ) -> Result<Self, (TemplateErrorKind, String)> {
        Self::parse_checked(raw, fields)
    }

    fn parse_checked(
        raw: &str,
        fields: &BTreeMap<String, FieldSchema>,
    ) -> Result<Self, (TemplateErrorKind, String)> {
        if raw.is_empty() {
            return Err((
                TemplateErrorKind::Syntax,
                String::from("template must not be empty"),
            ));
        }
        let (mut parts, mut rest) = (Vec::new(), raw);
        while !rest.is_empty() {
            let Some(open) = rest.find("{{") else {
                push_lit(rest, &mut parts).map_err(|e| (TemplateErrorKind::Syntax, e))?;
                break;
            };
            push_lit(rest.get(..open).unwrap_or(""), &mut parts)
                .map_err(|e| (TemplateErrorKind::Syntax, e))?;
            let after = rest.get(open.saturating_add(2)..).unwrap_or("");
            let Some(close) = after.find("}}") else {
                return Err((
                    TemplateErrorKind::Syntax,
                    String::from("unclosed `{{` in template"),
                ));
            };
            let key = after.get(..close).unwrap_or("");
            if key.is_empty()
                || key.contains(['{', '}'])
                || key.starts_with(['#', '/', '^', '!', '>', '&'])
                || key.chars().any(char::is_whitespace)
            {
                return Err((
                    TemplateErrorKind::Syntax,
                    format!("invalid placeholder {key:?}"),
                ));
            }
            if !fields.contains_key(key) {
                return Err((
                    TemplateErrorKind::UnknownField,
                    format!("unknown payload field {key:?}"),
                ));
            }
            parts.push(TemplatePart::Placeholder(key.to_owned()));
            rest = after.get(close.saturating_add(2)..).unwrap_or("");
        }
        Ok(Self {
            raw: raw.to_owned(),
            parts,
        })
    }

    #[must_use]
    pub fn raw(&self) -> &str {
        &self.raw
    }

    pub fn render(&self, payload: &DataMap) -> Result<String, String> {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                TemplatePart::Literal(lit) => out.push_str(lit),
                TemplatePart::Placeholder(f) => {
                    let val = payload
                        .get(f)
                        .ok_or_else(|| format!("missing field {f:?}"))?;
                    push_default_value(&mut out, val)?;
                }
            }
        }
        Ok(out)
    }

    #[must_use]
    pub fn render_lenient(&self, payload: &DataMap) -> String {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                TemplatePart::Literal(lit) => out.push_str(lit),
                TemplatePart::Placeholder(f) => push_lenient_placeholder(&mut out, payload, f),
            }
        }
        out
    }

    pub fn render_with_validators(
        &self,
        payload: &DataMap,
        payload_schema: &SchemaName,
        schemas: &BTreeMap<SchemaName, TypeSchema>,
        validators: &ValidatorRegistry,
    ) -> Result<String, String> {
        let env = RenderEnv {
            payload,
            fields: resolve_struct_fields(payload_schema, schemas),
            schemas,
            validators,
        };
        let mut out = String::new();
        for part in &self.parts {
            match part {
                TemplatePart::Literal(lit) => out.push_str(lit),
                TemplatePart::Placeholder(f) => push_placeholder(&mut out, f, env)?,
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Copy)]
struct RenderEnv<'a> {
    payload: &'a DataMap,
    fields: Option<&'a BTreeMap<String, FieldSchema>>,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
    validators: &'a ValidatorRegistry,
}

fn push_placeholder(out: &mut String, field_name: &str, env: RenderEnv<'_>) -> Result<(), String> {
    let val = env
        .payload
        .get(field_name)
        .ok_or_else(|| format!("missing field {field_name:?}"))?;
    let field_schema = env.fields.and_then(|map| map.get(field_name));
    if let Some(rendered) = render_via_validator(field_schema, val, env.schemas, env.validators) {
        out.push_str(&rendered);
        return Ok(());
    }
    push_default_value(out, val)
}

fn resolve_struct_fields<'a>(
    name: &SchemaName,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
) -> Option<&'a BTreeMap<String, FieldSchema>> {
    let mut schema = schemas.get(name)?;
    let max_hops = schemas.len().saturating_add(1);
    for _ in 0..max_hops {
        match &schema.kind {
            TypeSchemaKind::Ref(target) => {
                schema = schemas.get(target)?;
            }
            TypeSchemaKind::Struct { fields, .. } => return Some(fields),
            TypeSchemaKind::String { .. }
            | TypeSchemaKind::Number { .. }
            | TypeSchemaKind::Boolean { .. }
            | TypeSchemaKind::Literal(_)
            | TypeSchemaKind::Enum { .. }
            | TypeSchemaKind::Array { .. }
            | TypeSchemaKind::Union { .. } => return None,
        }
    }
    None
}

fn render_via_validator(
    field: Option<&FieldSchema>,
    val: &ExactJson,
    schemas: &BTreeMap<SchemaName, TypeSchema>,
    validators: &ValidatorRegistry,
) -> Option<String> {
    let field_schema = field?;
    let vid = resolve_validator(&field_schema.schema, schemas)?;
    validators.get(vid.as_str())?.render_text(val)
}

fn resolve_validator<'a>(
    mut schema: &'a TypeSchema,
    schemas: &'a BTreeMap<SchemaName, TypeSchema>,
) -> Option<&'a ValidatorId> {
    let max_hops = schemas.len().saturating_add(1);
    for _ in 0..max_hops {
        match &schema.kind {
            TypeSchemaKind::Ref(target) => {
                schema = schemas.get(target)?;
            }
            TypeSchemaKind::Struct { validator, .. } | TypeSchemaKind::String { validator, .. } => {
                return validator.as_ref();
            }
            TypeSchemaKind::Number { .. }
            | TypeSchemaKind::Boolean { .. }
            | TypeSchemaKind::Literal(_)
            | TypeSchemaKind::Enum { .. }
            | TypeSchemaKind::Array { .. }
            | TypeSchemaKind::Union { .. } => return None,
        }
    }
    None
}

fn push_default_value(out: &mut String, val: &ExactJson) -> Result<(), String> {
    match val {
        ExactJson::String(s) => out.push_str(s),
        ExactJson::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        ExactJson::Null | ExactJson::Number(_) | ExactJson::Array(_) | ExactJson::Object(_) => {
            out.push_str(&canonicalize_json(&val.to_value()).map_err(|e| e.to_string())?);
        }
    }
    Ok(())
}

fn push_lenient_placeholder(out: &mut String, payload: &DataMap, key: &str) {
    let ok = payload
        .get(key)
        .is_some_and(|val| push_default_value(out, val).is_ok());
    if !ok {
        out.push_str("{{");
        out.push_str(key);
        out.push_str("}}");
    }
}

fn push_lit(s: &str, parts: &mut Vec<TemplatePart>) -> Result<(), String> {
    if s.contains("}}") {
        return Err(String::from("unexpected `}}` in template"));
    }
    if !s.is_empty() {
        parts.push(TemplatePart::Literal(s.to_owned()));
    }
    Ok(())
}

#[must_use]
pub fn render_guide_str(raw: &str, data: &DataMap) -> String {
    let (mut out, mut rest) = (String::new(), raw);
    while let Some(open) = rest.find("{{") {
        out.push_str(rest.get(..open).unwrap_or(""));
        let after = rest.get(open.saturating_add(2)..).unwrap_or("");
        let Some(close) = after.find("}}") else {
            out.push_str(rest.get(open..).unwrap_or(""));
            return out;
        };
        let key = after.get(..close).unwrap_or("");
        let rendered = data.get(key).and_then(|v| {
            let mut buf = String::new();
            push_default_value(&mut buf, v).ok().map(|()| buf)
        });
        if let Some(text) = rendered {
            out.push_str(&text);
        } else {
            out.push_str("{{");
            out.push_str(key);
            out.push_str("}}");
        }
        rest = after.get(close.saturating_add(2)..).unwrap_or("");
    }
    out.push_str(rest);
    out
}
