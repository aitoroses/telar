use std::collections::BTreeSet;
use telar_core::protocol::{
    ExactJson, FieldProblem, JsonPointer, NonEmptyString, ProblemCode, ValidatorId,
    ValidatorRegistry, ValueValidator,
};

pub const PROSE_VALIDATOR_ID: &str = "telar.std/prose/1";

#[must_use]
pub fn find_bare_ids(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut seen = BTreeSet::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if let Some((token, next_idx)) = scan_at(text, bytes, idx) {
            if seen.insert(token.clone()) {
                found.push(token);
            }
            idx = next_idx;
        } else {
            idx = advance_index(bytes, idx);
        }
    }
    found
}

fn scan_at(text: &str, bytes: &[u8], idx: usize) -> Option<(String, usize)> {
    let boundary = idx == 0
        || !bytes
            .get(idx.saturating_sub(1))
            .is_some_and(u8::is_ascii_alphanumeric);
    if !boundary {
        return None;
    }
    if let Some(end) = match_url(bytes, idx) {
        return text.get(idx..end).map(|s| (s.to_owned(), end));
    }
    if let Some(end) = match_hash_digits(bytes, idx) {
        return text.get(idx..end).map(|s| (s.to_owned(), end));
    }
    if let Some(end) = match_telar_id(bytes, idx) {
        return text.get(idx..end).map(|s| (s.to_owned(), end));
    }
    if let Some(end) = match_hex_run(bytes, idx) {
        return text.get(idx..end).map(|s| (s.to_owned(), end));
    }
    None
}

fn advance_index(bytes: &[u8], idx: usize) -> usize {
    if bytes.get(idx).is_some_and(u8::is_ascii_alphanumeric) {
        let mut end = idx.saturating_add(1);
        while bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
            end = end.saturating_add(1);
        }
        return end;
    }
    idx.saturating_add(1)
}

const OPAQUE_SCHEMES: [&[u8]; 10] = [
    b"mailto", b"tel", b"sms", b"urn", b"data", b"magnet", b"news", b"xmpp", b"sip", b"geo",
];

fn match_url(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes.get(start).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut idx = start.saturating_add(1);
    while bytes
        .get(idx)
        .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        idx = idx.saturating_add(1);
    }
    let body_start = if bytes.get(idx..idx.saturating_add(3)) == Some(b"://") {
        idx.saturating_add(3)
    } else if bytes.get(idx) == Some(&b':')
        && bytes.get(start..idx).is_some_and(|scheme| {
            OPAQUE_SCHEMES
                .iter()
                .any(|o| scheme.eq_ignore_ascii_case(o))
        })
    {
        idx.saturating_add(1)
    } else {
        return None;
    };
    let mut end = body_start;
    while bytes
        .get(end)
        .is_some_and(|b| !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b'<' | b'>'))
    {
        end = end.saturating_add(1);
    }
    while end > body_start
        && bytes
            .get(end.saturating_sub(1))
            .is_some_and(|b| matches!(b, b'.' | b',' | b';' | b':' | b')' | b']' | b'!' | b'?'))
    {
        end = end.saturating_sub(1);
    }
    (end > body_start).then_some(end)
}

fn match_hash_digits(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start) != Some(&b'#') {
        return None;
    }
    let mut end = start.saturating_add(1);
    while bytes.get(end).is_some_and(u8::is_ascii_digit) {
        end = end.saturating_add(1);
    }
    if end == start.saturating_add(1) || bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    Some(end)
}

fn match_telar_id(bytes: &[u8], start: usize) -> Option<usize> {
    if !matches!(bytes.get(start), Some(b'c' | b's' | b'f'))
        || bytes.get(start.saturating_add(1)) != Some(&b'-')
    {
        return None;
    }
    let end = start.saturating_add(8);
    let digits = bytes.get(start.saturating_add(2)..end)?;
    if digits.len() != 6
        || !digits.iter().all(u8::is_ascii_digit)
        || bytes.get(end).is_some_and(u8::is_ascii_alphanumeric)
    {
        return None;
    }
    Some(end)
}

fn match_hex_run(bytes: &[u8], start: usize) -> Option<usize> {
    if !bytes.get(start).is_some_and(u8::is_ascii_alphanumeric) {
        return None;
    }
    let mut end = start;
    while bytes.get(end).is_some_and(u8::is_ascii_alphanumeric) {
        end = end.saturating_add(1);
    }
    let slice = bytes.get(start..end)?;
    if !slice.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let len = slice.len();
    let is_spec_hash = len == 64;
    let is_mixed_hex = (7..=64).contains(&len)
        && slice.iter().any(u8::is_ascii_digit)
        && slice.iter().any(u8::is_ascii_alphabetic);
    (is_spec_hash || is_mixed_hex).then_some(end)
}

#[must_use]
pub fn check_prose_str(text: &str, at: &JsonPointer) -> Vec<FieldProblem> {
    let Ok(vid) = ValidatorId::new(PROSE_VALIDATOR_ID) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for token in find_bare_ids(text) {
        let Ok(message) = NonEmptyString::new(format!("bare id {token:?} in prose")) else {
            continue;
        };
        let Ok(fix) = NonEmptyString::new(format!(
            "put \"{token}\" in evidence as a typed ref {{ kind, id, title }} and name it by its title"
        )) else {
            continue;
        };
        out.push(FieldProblem::new(
            at.clone(),
            ProblemCode::Validator(vid.clone()),
            message,
            fix,
        ));
    }
    out
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ProseValidator;

impl ValueValidator for ProseValidator {
    fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
        let Some(text) = value.as_str() else {
            let Ok(message) = NonEmptyString::new("expected string for prose") else {
                return Vec::new();
            };
            let Ok(fix) = NonEmptyString::new("provide a string") else {
                return Vec::new();
            };
            return vec![FieldProblem::new(
                at.clone(),
                ProblemCode::WrongType,
                message,
                fix,
            )];
        };
        check_prose_str(text, at)
    }
}

pub fn register_validators(registry: &mut ValidatorRegistry) {
    registry.register(PROSE_VALIDATOR_ID, Box::new(ProseValidator));
}
