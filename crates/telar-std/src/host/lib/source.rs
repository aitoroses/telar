use super::runner::format_utc_iso;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use telar_core::case::{Engine, OpenCaseRequest};
use telar_core::protocol::{
    DataMap, ExactJson, NonEmptyString, ProtocolName, data_map_to_value, parse_exact_json,
};
use telar_core::trail::{Entry, SourceEvent, TrailStore};
use telar_core::world::Clock;

const RESERVED_OPENS: [&str; 2] = ["parent", "predecessor"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceInstance {
    pub name: String,
    pub source: String,
    pub options: DataMap,
    pub protocol: String,
    pub data: DataMap,
}

pub fn parse_sources(raw: Option<&ExactJson>) -> Result<Vec<SourceInstance>, String> {
    let Some(val) = raw else {
        return Ok(Vec::new());
    };
    let map = val
        .as_object()
        .ok_or_else(|| String::from("sources must be an object of named instances"))?;
    map.iter()
        .map(|(name, item)| parse_instance(name, item))
        .collect()
}

fn object<'a>(
    val: &'a ExactJson,
    path: &str,
    allowed: &[&str],
) -> Result<&'a BTreeMap<String, ExactJson>, String> {
    let map = val
        .as_object()
        .ok_or_else(|| format!("{path} must be an object"))?;
    if let Some(key) = map.keys().find(|k| !allowed.contains(&k.as_str())) {
        let why = if RESERVED_OPENS.contains(&key.as_str()) {
            "is reserved and not built yet"
        } else {
            "is not a known field"
        };
        return Err(format!("{path}.{key} {why}"));
    }
    Ok(map)
}

fn optional_object(
    map: &BTreeMap<String, ExactJson>,
    key: &str,
    path: &str,
) -> Result<DataMap, String> {
    map.get(key).map_or_else(
        || Ok(DataMap::new()),
        |o| {
            o.as_object()
                .cloned()
                .ok_or_else(|| format!("{path}.{key} must be an object"))
        },
    )
}

fn parse_instance(name: &str, item: &ExactJson) -> Result<SourceInstance, String> {
    let path = format!("sources.{name}");
    let map = object(item, &path, &["source", "options", "opens"])?;
    let source = map
        .get("source")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| format!("{path}.source must be a source id"))?;
    let options = optional_object(map, "options", &path)?;
    let opens_path = format!("{path}.opens");
    let opens = object(
        map.get("opens")
            .ok_or_else(|| format!("{opens_path} is required"))?,
        &opens_path,
        &["protocol", "data"],
    )?;
    let protocol = opens
        .get("protocol")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| format!("{opens_path}.protocol must be a protocol name"))?;
    Ok(SourceInstance {
        name: name.to_owned(),
        source: source.to_owned(),
        options,
        protocol: protocol.to_owned(),
        data: optional_object(opens, "data", &opens_path)?,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceProblem {
    pub key: String,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct SourcePoll {
    pub entries: Vec<Entry>,
    pub problems: Vec<SourceProblem>,
}

impl SourcePoll {
    fn problem(&mut self, key: &str, message: String) {
        self.problems.push(SourceProblem {
            key: key.to_owned(),
            message,
        });
    }
}

pub fn poll_source<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    inst: &SourceInstance,
    exchange: impl FnOnce(&str, Value) -> Result<Value, String>,
) -> SourcePoll {
    let mut args = json!({
        "source": inst.source,
        "now": format_utc_iso(engine.clock_mut().now_utc_ms().as_i64()),
        "options": data_map_to_value(&inst.options),
    });
    let last = NonEmptyString::new(inst.name.as_str())
        .ok()
        .and_then(|name| engine.source_last(&name));
    if let (Some(last), Some(obj)) = (last, args.as_object_mut()) {
        obj.insert(
            String::from("last"),
            json!({ "key": last.key.as_str(), "at": last.at.as_str() }),
        );
    }
    let mut poll = SourcePoll::default();
    match exchange("source:poll", args) {
        Ok(reply) => open_events(engine, inst, &reply, &mut poll),
        Err(message) => poll.problem("", message),
    }
    poll
}

fn open_events<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    inst: &SourceInstance,
    reply: &Value,
    poll: &mut SourcePoll,
) {
    let list = |field: &str| {
        reply
            .get(field)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    for issue in list("invalid") {
        let key = issue.get("key").and_then(Value::as_str).unwrap_or("");
        let msg = issue.get("message").and_then(Value::as_str).unwrap_or("");
        poll.problem(key, format!("SOURCE_EVENT_INVALID: {msg}"));
    }
    for event in list("events") {
        match open_event(engine, inst, &event) {
            Ok(entries) => poll.entries.extend(entries),
            Err(message) => {
                let key = event.get("key").and_then(Value::as_str).unwrap_or("");
                poll.problem(key, message);
            }
        }
    }
}

fn open_event<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    inst: &SourceInstance,
    event: &Value,
) -> Result<Vec<Entry>, String> {
    let text = |field: &str| {
        event
            .get(field)
            .and_then(Value::as_str)
            .and_then(|s| NonEmptyString::new(s).ok())
            .ok_or_else(|| format!("SOURCE_EVENT_INVALID: {field} must be a non-empty string"))
    };
    let (key, at) = (text("key")?, text("at")?);
    let event_data = event.get("data").cloned().unwrap_or_else(|| json!({}));
    let parsed = parse_exact_json(&event_data.to_string())
        .map_err(|e| format!("SOURCE_EVENT_INVALID: {e}"))?;
    let mut data = inst.data.clone();
    data.extend(parsed.as_object().cloned().unwrap_or_default());
    let protocol = ProtocolName::new(inst.protocol.as_str())
        .map_err(|e| format!("SOURCE_OPEN_REFUSED: {e}"))?;
    let named = |s: &str| NonEmptyString::new(s).map_err(|e| format!("SOURCE_OPEN_REFUSED: {e}"));
    let origin = SourceEvent {
        instance: named(&inst.name)?,
        source: named(&inst.source)?,
        key,
        at,
    };
    let request = OpenCaseRequest {
        protocol,
        parent: None,
        for_role: None,
        scope: None,
        data,
    };
    engine
        .open_case_from_source(request, origin)
        .map(|opened| opened.map_or_else(Vec::new, |o| o.entries))
        .map_err(|e| format!("SOURCE_OPEN_REFUSED: {}: {e}", e.code()))
}
