use core::fmt::Write as _;
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use thiserror::Error;

const MAX_JSON_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StrictJsonError {
    #[error("invalid JSON: {message}")]
    Invalid { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CanonicalError {
    #[error("canonicalization failed: {message}")]
    Serialize { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonNumber {
    raw: String,
}

impl JsonNumber {
    pub fn parse(raw: &str) -> Result<Self, StrictJsonError> {
        let mut cursor = Cursor::new(raw);
        let num = cursor.parse_number()?;
        if cursor.pos != cursor.bytes.len() {
            return Err(cursor.err("trailing characters after JSON number"));
        }
        Ok(num)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    #[must_use]
    pub fn as_f64(&self) -> f64 {
        self.raw
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .unwrap_or(0.0)
    }

    #[must_use]
    pub fn to_serde_number(&self) -> Number {
        if let Ok(u) = self.raw.parse::<u64>() {
            return Number::from(u);
        }
        if let Ok(i) = self.raw.parse::<i64>() {
            return Number::from(i);
        }
        Number::from_f64(self.as_f64()).unwrap_or_else(|| Number::from(0))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExactJson {
    Null,
    Bool(bool),
    Number(JsonNumber),
    String(String),
    Array(Vec<Self>),
    Object(BTreeMap<String, Self>),
}

impl ExactJson {
    #[must_use]
    pub const fn as_bool(&self) -> Option<bool> {
        let Self::Bool(b) = self else { return None };
        Some(*b)
    }

    #[must_use]
    pub const fn as_number(&self) -> Option<&JsonNumber> {
        let Self::Number(n) = self else { return None };
        Some(n)
    }

    #[must_use]
    pub const fn as_str(&self) -> Option<&str> {
        let Self::String(s) = self else { return None };
        Some(s.as_str())
    }

    #[must_use]
    pub const fn as_array(&self) -> Option<&[Self]> {
        let Self::Array(items) = self else {
            return None;
        };
        Some(items.as_slice())
    }

    #[must_use]
    pub const fn as_object(&self) -> Option<&BTreeMap<String, Self>> {
        let Self::Object(map) = self else { return None };
        Some(map)
    }

    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Self> {
        self.as_object().and_then(|map| map.get(key))
    }

    #[must_use]
    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out);
        out
    }

    fn write_json(&self, out: &mut String) {
        match self {
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Number(n) => out.push_str(n.as_str()),
            Self::String(s) => write_json_str(s, out),
            Self::Array(items) => write_json_array(items, out),
            Self::Object(map) => write_json_object(map, out),
        }
    }

    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Null => Value::Null,
            Self::Bool(b) => Value::Bool(*b),
            Self::Number(n) => Value::Number(n.to_serde_number()),
            Self::String(s) => Value::String(s.clone()),
            Self::Array(items) => Value::Array(items.iter().map(Self::to_value).collect()),
            Self::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), v.to_value()))
                    .collect::<Map<_, _>>(),
            ),
        }
    }

    #[must_use]
    pub(crate) fn from_value(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => Self::Number(JsonNumber { raw: n.to_string() }),
            Value::String(s) => Self::String(s.clone()),
            Value::Array(items) => Self::Array(items.iter().map(Self::from_value).collect()),
            Value::Object(map) => Self::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), Self::from_value(v)))
                    .collect(),
            ),
        }
    }
}

fn write_json_str(s: &str, out: &mut String) {
    if let Ok(encoded) = serde_json::to_string(s) {
        out.push_str(&encoded);
    }
}

fn write_json_array(items: &[ExactJson], out: &mut String) {
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        item.write_json(out);
    }
    out.push(']');
}

fn write_json_object(map: &BTreeMap<String, ExactJson>, out: &mut String) {
    out.push('{');
    for (idx, (key, val)) in map.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        write_json_str(key, out);
        out.push(':');
        val.write_json(out);
    }
    out.push('}');
}

struct Cursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    const fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(b)
    }

    fn skip_ws(&mut self) {
        while self
            .peek()
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn slice(&self, start: usize, end: usize) -> Result<&'a str, StrictJsonError> {
        self.src
            .get(start..end)
            .ok_or_else(|| self.err("invalid UTF-8 boundary"))
    }

    fn err(&self, msg: &str) -> StrictJsonError {
        StrictJsonError::Invalid {
            message: format!("{msg} at byte {}", self.pos),
        }
    }

    fn expect_bytes(&mut self, lit: &[u8]) -> Result<(), StrictJsonError> {
        if lit.iter().all(|&b| self.bump() == Some(b)) {
            Ok(())
        } else {
            Err(self.err("unexpected token"))
        }
    }

    fn eat_digits(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<ExactJson, StrictJsonError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.err("JSON nesting depth exceeded"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth.saturating_add(1)),
            Some(b'[') => self.parse_array(depth.saturating_add(1)),
            Some(b'"') => self.parse_string().map(ExactJson::String),
            Some(b't') => self.expect_bytes(b"true").map(|()| ExactJson::Bool(true)),
            Some(b'f') => self.expect_bytes(b"false").map(|()| ExactJson::Bool(false)),
            Some(b'n') => self.expect_bytes(b"null").map(|()| ExactJson::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(ExactJson::Number),
            Some(_) => Err(self.err("unexpected character")),
            None => Err(self.err("unexpected end of input")),
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<ExactJson, StrictJsonError> {
        let _ = self.bump();
        self.skip_ws();
        let mut out = BTreeMap::new();
        if self.peek() == Some(b'}') {
            let _ = self.bump();
            return Ok(ExactJson::Object(out));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(self.err("expected ':'"));
            }
            let val = self.parse_value(depth)?;
            if out.insert(key.clone(), val).is_some() {
                return Err(self.err(&format!("duplicate object key `{key}`")));
            }
            self.skip_ws();
            match self.bump() {
                Some(b',') => {}
                Some(b'}') => return Ok(ExactJson::Object(out)),
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<ExactJson, StrictJsonError> {
        let _ = self.bump();
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            let _ = self.bump();
            return Ok(ExactJson::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bump() {
                Some(b',') => {}
                Some(b']') => return Ok(ExactJson::Array(items)),
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, StrictJsonError> {
        let start = self.pos;
        if self.bump() != Some(b'"') {
            return Err(self.err("expected string"));
        }
        let mut escaped = false;
        while let Some(b) = self.bump() {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                return serde_json::from_str(self.slice(start, self.pos)?)
                    .map_err(|err| self.err(&err.to_string()));
            }
        }
        Err(self.err("unterminated string"))
    }

    fn parse_number(&mut self) -> Result<JsonNumber, StrictJsonError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            let _ = self.bump();
        }
        match self.bump() {
            Some(b'0') => {}
            Some(b'1'..=b'9') => self.eat_digits(),
            _ => return Err(self.err("invalid JSON number")),
        }
        if self.peek() == Some(b'.') {
            let _ = self.bump();
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return Err(self.err("invalid JSON number fraction"));
            }
            self.eat_digits();
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let _ = self.bump();
            if matches!(self.peek(), Some(b'+' | b'-')) {
                let _ = self.bump();
            }
            if !self.peek().is_some_and(|b| b.is_ascii_digit()) {
                return Err(self.err("invalid JSON number exponent"));
            }
            self.eat_digits();
        }
        let raw = self.slice(start, self.pos)?;
        if raw.parse::<f64>().ok().is_none_or(|f| !f.is_finite()) {
            return Err(self.err("non-finite JSON number"));
        }
        Ok(JsonNumber {
            raw: raw.to_owned(),
        })
    }
}

pub fn parse_exact_json(raw: &str) -> Result<ExactJson, StrictJsonError> {
    let mut cursor = Cursor::new(raw);
    let value = cursor.parse_value(0)?;
    cursor.skip_ws();
    if cursor.pos != cursor.bytes.len() {
        return Err(cursor.err("trailing characters after JSON value"));
    }
    Ok(value)
}

pub fn parse_strict_json(raw: &str) -> Result<Value, StrictJsonError> {
    parse_exact_json(raw).map(|value| value.to_value())
}

pub fn canonicalize_json(value: &Value) -> Result<String, CanonicalError> {
    serde_json_canonicalizer::to_string(value).map_err(|err| CanonicalError::Serialize {
        message: err.to_string(),
    })
}

#[must_use]
pub fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        if write!(out, "{byte:02x}").is_err() {
            return out;
        }
    }
    out
}
