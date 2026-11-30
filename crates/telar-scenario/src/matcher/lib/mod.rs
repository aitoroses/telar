use serde_json::{Map, Value};
use std::collections::BTreeMap;
use telar_core::protocol::ExactJson;
use telar_core::trail::{Entry, Fact, Seq};

#[must_use]
pub fn substitute_exact_aliases(
    value: &ExactJson,
    aliases: &BTreeMap<String, String>,
) -> ExactJson {
    let sub = |s: &str| {
        s.strip_prefix('$')
            .and_then(|n| aliases.get(n))
            .map_or_else(|| s.to_owned(), Clone::clone)
    };
    match value {
        ExactJson::String(s) => ExactJson::String(sub(s)),
        ExactJson::Array(xs) => ExactJson::Array(
            xs.iter()
                .map(|x| substitute_exact_aliases(x, aliases))
                .collect(),
        ),
        ExactJson::Object(map) => ExactJson::Object(
            map.iter()
                .map(|(k, v)| (sub(k), substitute_exact_aliases(v, aliases)))
                .collect(),
        ),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) => value.clone(),
    }
}

#[must_use]
pub fn substitute_aliases(value: &Value, aliases: &BTreeMap<String, String>) -> Value {
    match value {
        Value::String(text) => resolve_string_alias(text, aliases),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| substitute_aliases(item, aliases))
                .collect(),
        ),
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                let new_key = k
                    .strip_prefix('$')
                    .and_then(|name| aliases.get(name))
                    .cloned()
                    .unwrap_or_else(|| k.clone());
                out.insert(new_key, substitute_aliases(v, aliases));
            }
            Value::Object(out)
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => value.clone(),
    }
}

fn resolve_string_alias(text: &str, aliases: &BTreeMap<String, String>) -> Value {
    text.strip_prefix('$')
        .and_then(|name| aliases.get(name))
        .map_or_else(
            || Value::String(text.to_owned()),
            |resolved| Value::String(resolved.clone()),
        )
}

#[must_use]
pub fn matches_subset(actual: &Value, pattern: &Value) -> bool {
    if let Some(sub) = extract_contains_matcher(pattern) {
        return actual.as_str().is_some_and(|text| text.contains(sub));
    }
    match (actual, pattern) {
        (Value::Object(act), Value::Object(pat)) => match_object_subset(act, pat),
        (Value::Array(act), Value::Array(pat)) => {
            act.len() == pat.len()
                && act
                    .iter()
                    .zip(pat.iter())
                    .all(|(a, p)| matches_subset(a, p))
        }
        (Value::Number(a), Value::Number(b)) => match (a.as_f64(), b.as_f64()) {
            (Some(x), Some(y)) => (x - y).abs() == 0.0,
            _ => a == b,
        },
        _ => actual == pattern,
    }
}

fn match_object_subset(actual: &Map<String, Value>, pattern: &Map<String, Value>) -> bool {
    for (key, pat_val) in pattern {
        if is_absent_matcher(pat_val) {
            if actual.contains_key(key) {
                return false;
            }
            continue;
        }
        let Some(act_val) = actual.get(key) else {
            return false;
        };
        if !matches_subset(act_val, pat_val) {
            return false;
        }
    }
    true
}

fn is_absent_matcher(value: &Value) -> bool {
    value
        .as_object()
        .is_some_and(|obj| obj.len() == 1 && obj.get("$absent") == Some(&Value::Bool(true)))
}

fn extract_contains_matcher(value: &Value) -> Option<&str> {
    let obj = value.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    obj.get("$contains").and_then(Value::as_str)
}

#[must_use]
pub fn entry_to_match_value(entry: &Entry) -> Value {
    let mut map = match entry.fact().to_payload_value() {
        Value::Object(obj) => obj,
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
            Map::new()
        }
    };
    map.insert(
        String::from("kind"),
        Value::String(entry.fact().kind_str().to_owned()),
    );
    if let Some(case_id) = entry.fact().case_id() {
        map.insert(
            String::from("case"),
            Value::String(case_id.as_str().to_owned()),
        );
    }
    map.insert(
        String::from("id"),
        Value::String(entry.id().as_str().to_owned()),
    );
    map.insert(
        String::from("batchId"),
        Value::String(entry.batch_id().as_str().to_owned()),
    );
    map.insert(
        String::from("specVersion"),
        Value::String(entry.spec_version().as_str().to_owned()),
    );
    map.insert(
        String::from("atMs"),
        Value::Number(entry.at().as_i64().into()),
    );
    if let Some(seq) = entry.seq() {
        map.insert(String::from("seq"), Value::Number(Seq::as_u64(seq).into()));
    }
    insert_lineage(entry.fact(), &mut map);
    Value::Object(map)
}

fn insert_lineage(fact: &Fact, map: &mut Map<String, Value>) {
    if let Fact::ChildEnded {
        parent_case_id,
        child_case_id,
        ..
    } = fact
    {
        map.insert(String::from("parent"), Value::from(parent_case_id.as_str()));
        map.insert(String::from("child"), Value::from(child_case_id.as_str()));
    }
}
