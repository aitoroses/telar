use super::jcs::{ExactJson, canonicalize_json};
use super::schema::{DataMap, FieldSchema};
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

impl ParsedTemplate {
    pub(super) const fn uninitialized() -> Self {
        Self {
            raw: String::new(),
            parts: Vec::new(),
        }
    }

    pub fn parse(raw: &str, fields: &BTreeMap<String, FieldSchema>) -> Result<Self, String> {
        if raw.is_empty() {
            return Err(String::from("template must not be empty"));
        }
        let (mut parts, mut rest) = (Vec::new(), raw);
        while !rest.is_empty() {
            let Some(open) = rest.find("{{") else {
                push_lit(rest, &mut parts)?;
                break;
            };
            push_lit(rest.get(..open).unwrap_or(""), &mut parts)?;
            let after = rest.get(open.saturating_add(2)..).unwrap_or("");
            let Some(close) = after.find("}}") else {
                return Err(String::from("unclosed `{{` in template"));
            };
            let key = after.get(..close).unwrap_or("");
            if key.is_empty()
                || key.contains(['{', '}'])
                || key.starts_with(['#', '/', '^', '!', '>', '&'])
                || key.chars().any(char::is_whitespace)
            {
                return Err(format!("invalid placeholder {key:?}"));
            }
            if !fields.contains_key(key) {
                return Err(format!("unknown payload field {key:?}"));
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
                TemplatePart::Placeholder(f) => match payload.get(f) {
                    None => return Err(format!("missing field {f:?}")),
                    Some(ExactJson::String(s)) => out.push_str(s),
                    Some(ExactJson::Bool(b)) => out.push_str(if *b { "true" } else { "false" }),
                    Some(v) => {
                        out.push_str(&canonicalize_json(&v.to_value()).map_err(|e| e.to_string())?);
                    }
                },
            }
        }
        Ok(out)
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
