use core::cmp::Ordering;
use core::fmt::{self, Write as _};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use serde_json::{Map, Number, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use thiserror::Error;

const MAX_JSON_DEPTH: usize = 128;
const MIN_DECIMAL_EXPONENT: i32 = -10_000;
const MAX_DECIMAL_EXPONENT: i32 = 10_000;

fn format_strict_json_error(path: &str, message: &str) -> String {
    if path.is_empty() {
        format!("invalid JSON: {message}")
    } else {
        format!("invalid JSON at {path}: {message}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StrictJsonError {
    #[error("{}", format_strict_json_error(path, message))]
    Invalid { path: String, message: String },
    #[error(
        "{}",
        format_strict_json_error(path, &format!("number {raw} is not exact in canonical JSON"))
    )]
    NonCanonicalNumber { path: String, raw: String },
}

impl StrictJsonError {
    #[must_use]
    pub fn path(&self) -> &str {
        match self {
            Self::Invalid { path, .. } | Self::NonCanonicalNumber { path, .. } => path,
        }
    }

    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Self::Invalid { message, .. } => format!("invalid JSON: {message}"),
            Self::NonCanonicalNumber { raw, .. } => {
                format!("number {raw} is not exact in canonical JSON")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CanonicalError {
    #[error("canonicalization failed: {message}")]
    Serialize { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum NormalizedDecimal {
    Zero,
    NonZero { neg: bool, exp: i32, sig: String },
}

impl NormalizedDecimal {
    pub(super) fn cmp_decimal(&self, other: &Self) -> Ordering {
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
                    exp: e1,
                    sig: s1,
                },
                Self::NonZero {
                    neg: n2,
                    exp: e2,
                    sig: s2,
                },
            ) => {
                if n1 != n2 {
                    return n2.cmp(n1);
                }
                let abs_ord = e1.cmp(e2).then_with(|| s1.cmp(s2));
                if *n1 { abs_ord.reverse() } else { abs_ord }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonNumber {
    raw: String,
    normalized: NormalizedDecimal,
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

    pub fn from_u64(value: u64) -> Result<Self, StrictJsonError> {
        Self::parse(&value.to_string())
    }

    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Self {
        let n = value.as_i64();
        let raw = n.to_string();
        let normalized = if n == 0 {
            NormalizedDecimal::Zero
        } else {
            let neg = n < 0;
            let abs = raw.strip_prefix('-').unwrap_or(&raw);
            let trimmed = abs.trim_end_matches('0');
            let exp = i32::try_from(abs.len().saturating_sub(1)).unwrap_or(0);
            NormalizedDecimal::NonZero {
                neg,
                exp,
                sig: trimmed.to_owned(),
            }
        };
        Self { raw, normalized }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    pub(super) const fn normalized(&self) -> &NormalizedDecimal {
        &self.normalized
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
    pub fn to_exact_json(&self) -> ExactJson {
        ExactJson::Number(self.clone())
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

impl From<JsonInteger> for JsonNumber {
    fn from(value: JsonInteger) -> Self {
        Self::from_json_integer(value)
    }
}

const MAX_SAFE_INT_U64: u64 = 9_007_199_254_740_991;
const MAX_SAFE_INT_I64: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct JsonInteger(i64);

impl<'de> Deserialize<'de> for JsonInteger {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_i64(i64::deserialize(deserializer)?)
            .ok_or_else(|| D::Error::custom("integer outside safe JSON range"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParsedInt {
    Safe(i64),
    OutOfRange,
    NotInteger,
}

impl JsonInteger {
    pub const MIN: i64 = -MAX_SAFE_INT_I64;
    pub const MAX: u64 = MAX_SAFE_INT_U64;
    pub const ONE: Self = Self(1);

    #[must_use]
    pub fn from_number(num: &JsonNumber) -> Option<Self> {
        match parse_exact_int(num) {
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

fn sig_to_safe_u64(sig: &str, trailing_zeros: usize) -> Option<u64> {
    let mut acc: u64 = 0;
    for byte in sig.bytes() {
        let digit = byte.checked_sub(b'0')?;
        acc = acc.checked_mul(10)?.checked_add(u64::from(digit))?;
    }
    for _ in 0..trailing_zeros {
        acc = acc.checked_mul(10)?;
    }
    (acc <= MAX_SAFE_INT_U64).then_some(acc)
}

pub(super) fn parse_exact_int(num: &JsonNumber) -> ParsedInt {
    let NormalizedDecimal::NonZero { neg, exp, sig } = num.normalized() else {
        return ParsedInt::Safe(0);
    };
    let Ok(exp_u) = usize::try_from(*exp) else {
        return ParsedInt::NotInteger;
    };
    let Some(trailing_zeros) = exp_u.checked_sub(sig.len().saturating_sub(1)) else {
        return ParsedInt::NotInteger;
    };
    if exp_u > 15 {
        return ParsedInt::OutOfRange;
    }
    let Some(mag) = sig_to_safe_u64(sig, trailing_zeros).and_then(|u| i64::try_from(u).ok()) else {
        return ParsedInt::OutOfRange;
    };
    ParsedInt::Safe(if *neg { mag.saturating_neg() } else { mag })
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

    pub fn from_value(value: &Value) -> Result<Self, StrictJsonError> {
        from_value_depth(value, 0)
    }

    #[must_use]
    pub fn content_hash(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        self.hash_into(&mut hasher);
        hasher.finalize().into()
    }

    fn hash_into(&self, hasher: &mut Sha256) {
        match self {
            Self::Null => hasher.update([0u8]),
            Self::Bool(false) => hasher.update([1u8, 0u8]),
            Self::Bool(true) => hasher.update([1u8, 1u8]),
            Self::Number(n) => {
                hasher.update([2u8]);
                hash_str(n.as_str(), hasher);
            }
            Self::String(s) => {
                hasher.update([3u8]);
                hash_str(s, hasher);
            }
            Self::Array(items) => {
                hasher.update([4u8]);
                hasher.update(u64::try_from(items.len()).unwrap_or(u64::MAX).to_le_bytes());
                for item in items {
                    item.hash_into(hasher);
                }
            }
            Self::Object(map) => {
                hasher.update([5u8]);
                hasher.update(u64::try_from(map.len()).unwrap_or(u64::MAX).to_le_bytes());
                for (key, val) in map {
                    hash_str(key, hasher);
                    val.hash_into(hasher);
                }
            }
        }
    }
}

fn hash_str(s: &str, hasher: &mut Sha256) {
    hasher.update(u64::try_from(s.len()).unwrap_or(u64::MAX).to_le_bytes());
    hasher.update(s.as_bytes());
}

#[must_use]
pub fn value_content_hash(value: &Value) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hash_value_into(value, &mut hasher);
    hasher.finalize().into()
}

fn hash_value_into(value: &Value, hasher: &mut Sha256) {
    match value {
        Value::Null => hasher.update([0u8]),
        Value::Bool(false) => hasher.update([1u8, 0u8]),
        Value::Bool(true) => hasher.update([1u8, 1u8]),
        Value::Number(n) => {
            hasher.update([2u8]);
            hash_str(&n.to_string(), hasher);
        }
        Value::String(s) => {
            hasher.update([3u8]);
            hash_str(s, hasher);
        }
        Value::Array(items) => {
            hasher.update([4u8]);
            hasher.update(u64::try_from(items.len()).unwrap_or(u64::MAX).to_le_bytes());
            for item in items {
                hash_value_into(item, hasher);
            }
        }
        Value::Object(map) => {
            hasher.update([5u8]);
            hasher.update(u64::try_from(map.len()).unwrap_or(u64::MAX).to_le_bytes());
            for (key, val) in map {
                hash_str(key, hasher);
                hash_value_into(val, hasher);
            }
        }
    }
}

fn from_value_depth(value: &Value, depth: usize) -> Result<ExactJson, StrictJsonError> {
    if depth > MAX_JSON_DEPTH {
        return Err(StrictJsonError::Invalid {
            path: String::new(),
            message: format!("nesting depth exceeds {MAX_JSON_DEPTH}"),
        });
    }
    let next = depth.saturating_add(1);
    match value {
        Value::Null => Ok(ExactJson::Null),
        Value::Bool(b) => Ok(ExactJson::Bool(*b)),
        Value::Number(n) => parse_exact_json(&n.to_string()),
        Value::String(s) => Ok(ExactJson::String(s.clone())),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(from_value_depth(item, next)?);
            }
            Ok(ExactJson::Array(out))
        }
        Value::Object(map) => {
            let mut out = BTreeMap::new();
            for (k, v) in map {
                out.insert(k.clone(), from_value_depth(v, next)?);
            }
            Ok(ExactJson::Object(out))
        }
    }
}

fn write_json_str(s: &str, out: &mut String) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut start = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        let esc = match b {
            b'"' => Some("\\\""),
            b'\\' => Some("\\\\"),
            0x08 => Some("\\b"),
            0x0c => Some("\\f"),
            b'\n' => Some("\\n"),
            b'\r' => Some("\\r"),
            b'\t' => Some("\\t"),
            0x00..=0x1f => None,
            _ => continue,
        };
        if let Some(chunk) = s.get(start..idx) {
            out.push_str(chunk);
        }
        if let Some(lit) = esc {
            out.push_str(lit);
        } else if write!(out, "\\u{b:04x}").is_err() {
            return;
        }
        start = idx.saturating_add(1);
    }
    if let Some(tail) = s.get(start..) {
        out.push_str(tail);
    }
    out.push('"');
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum StringEscape {
    Plain,
    Escaped,
}

enum PathSeg {
    Key(String),
    Index(usize),
}

struct Cursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    path: Vec<PathSeg>,
}

impl<'a> Cursor<'a> {
    const fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            path: Vec::new(),
        }
    }

    fn format_path(&self) -> String {
        let mut out = String::new();
        for seg in &self.path {
            match seg {
                PathSeg::Key(k) if out.is_empty() => out.push_str(k),
                PathSeg::Key(k) => {
                    out.push('.');
                    out.push_str(k);
                }
                PathSeg::Index(idx) => {
                    out.push('[');
                    out.push_str(&idx.to_string());
                    out.push(']');
                }
            }
        }
        out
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
            path: self.format_path(),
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
            self.path.push(PathSeg::Key(key.clone()));
            let val = self.parse_value(depth)?;
            drop(self.path.pop());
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
            self.path.push(PathSeg::Index(items.len()));
            let item = self.parse_value(depth)?;
            drop(self.path.pop());
            items.push(item);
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
        let mut mode = StringEscape::Plain;
        while let Some(b) = self.bump() {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
                mode = StringEscape::Escaped;
            } else if b == b'"' {
                return self.decode_string_slice(start, mode);
            } else if b < 0x20 {
                return Err(self.err("control character in string"));
            }
        }
        Err(self.err("unterminated string"))
    }

    fn decode_string_slice(
        &self,
        start: usize,
        mode: StringEscape,
    ) -> Result<String, StrictJsonError> {
        if mode == StringEscape::Plain {
            let inner_start = start.saturating_add(1);
            let inner_end = self.pos.saturating_sub(1);
            return self.slice(inner_start, inner_end).map(str::to_owned);
        }
        serde_json::from_str(self.slice(start, self.pos)?).map_err(|err| self.err(&err.to_string()))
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
        self.build_json_number(raw)
    }

    fn build_json_number(&self, raw: &str) -> Result<JsonNumber, StrictJsonError> {
        if raw != "-0"
            && !raw.contains(['.', 'e', 'E'])
            && let Ok(i) = raw.parse::<i64>()
            && let Some(safe) = JsonInteger::from_i64(i)
        {
            return Ok(JsonNumber::from_json_integer(safe));
        }
        let Some(normalized) = normalize_decimal(raw) else {
            return Err(self.err("number exponent outside +/-10000"));
        };
        if raw.parse::<f64>().ok().is_none_or(|f| !f.is_finite()) {
            return Err(self.err("non-finite JSON number"));
        }
        let num = JsonNumber {
            raw: raw.to_owned(),
            normalized,
        };
        if !round_trips_canonical(&num) {
            return Err(StrictJsonError::NonCanonicalNumber {
                path: self.format_path(),
                raw: num.raw,
            });
        }
        Ok(num)
    }
}

fn round_trips_canonical(num: &JsonNumber) -> bool {
    canonicalize_json(&Value::Number(num.to_serde_number()))
        .ok()
        .and_then(|canon| normalize_decimal(&canon))
        .is_some_and(|stored| num.normalized.cmp_decimal(&stored) == Ordering::Equal)
}

fn scan_digits(int_part: &str, frac_part: &str) -> Option<(usize, usize)> {
    let mut first_nz: Option<usize> = None;
    let mut last_nz: usize = 0;
    for (idx, byte) in int_part.bytes().chain(frac_part.bytes()).enumerate() {
        if byte != b'0' {
            if first_nz.is_none() {
                first_nz = Some(idx);
            }
            last_nz = idx;
        }
    }
    Some((first_nz?, last_nz))
}

fn parse_raw_exp(raw: Option<&str>) -> Option<i128> {
    let Some(text) = raw else {
        return Some(0);
    };
    let (neg, rest) = text.strip_prefix('-').map_or_else(
        || (false, text.strip_prefix('+').unwrap_or(text)),
        |r| (true, r),
    );
    let trimmed = rest.trim_start_matches('0');
    if trimmed.is_empty() {
        return Some(0);
    }
    let mag = trimmed.parse::<i128>().ok()?;
    if neg {
        0_i128.checked_sub(mag)
    } else {
        Some(mag)
    }
}

fn normalize_decimal(raw: &str) -> Option<NormalizedDecimal> {
    let (neg, body) = raw.strip_prefix('-').map_or((false, raw), |r| (true, r));
    let (mantissa, exp_raw) = body
        .split_once(['e', 'E'])
        .map_or((body, None), |(m, e)| (m, Some(e)));
    let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let Some((first, last)) = scan_digits(int_part, frac_part) else {
        return Some(NormalizedDecimal::Zero);
    };
    let raw_exp = parse_raw_exp(exp_raw)?;
    let int_len = i128::try_from(int_part.len()).ok()?;
    let first_i = i128::try_from(first).ok()?;
    let norm_exp = raw_exp
        .checked_add(int_len)?
        .checked_sub(1)?
        .checked_sub(first_i)?;
    let exp = i32::try_from(norm_exp).ok()?;
    if !(MIN_DECIMAL_EXPONENT..=MAX_DECIMAL_EXPONENT).contains(&exp) {
        return None;
    }
    let sig_len = last.saturating_sub(first).saturating_add(1);
    let sig: String = int_part
        .bytes()
        .chain(frac_part.bytes())
        .skip(first)
        .take(sig_len)
        .map(char::from)
        .collect();
    Some(NormalizedDecimal::NonZero { neg, exp, sig })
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

pub fn canonicalize_exact(value: &ExactJson) -> Result<String, CanonicalError> {
    if is_jcs_fast_exact(value) {
        return Ok(value.to_json_string());
    }
    canonicalize_json(&value.to_value())
}

pub(super) fn canonicalize_exact_object_excluding(
    map: &BTreeMap<String, ExactJson>,
    excluded: &[&str],
) -> Result<String, CanonicalError> {
    let fast = map
        .iter()
        .filter(|(k, _)| !excluded.contains(&k.as_str()))
        .all(|(k, v)| k.is_ascii() && is_jcs_fast_exact(v));
    if fast {
        let mut out = String::new();
        out.push('{');
        let mut first = true;
        for (key, val) in map {
            if excluded.contains(&key.as_str()) {
                continue;
            }
            if !first {
                out.push(',');
            }
            first = false;
            write_json_str(key, &mut out);
            out.push(':');
            val.write_json(&mut out);
        }
        out.push('}');
        return Ok(out);
    }
    let filtered: Map<String, Value> = map
        .iter()
        .filter(|(k, _)| !excluded.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.to_value()))
        .collect();
    canonicalize_json(&Value::Object(filtered))
}

fn is_jcs_fast_exact(value: &ExactJson) -> bool {
    match value {
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::String(_) => true,
        ExactJson::Number(n) => {
            let raw = n.as_str();
            raw != "-0"
                && !raw.contains(['.', 'e', 'E'])
                && raw
                    .parse::<i64>()
                    .ok()
                    .and_then(JsonInteger::from_i64)
                    .is_some()
        }
        ExactJson::Array(items) => items.iter().all(is_jcs_fast_exact),
        ExactJson::Object(map) => map
            .iter()
            .all(|(k, v)| k.is_ascii() && is_jcs_fast_exact(v)),
    }
}

#[must_use]
pub fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        if write!(out, "{byte:02x}").is_err() {
            return out;
        }
    }
    out
}

#[must_use]
pub fn sha256_hex(input: &str) -> String {
    sha256_bytes_hex(input.as_bytes())
}
