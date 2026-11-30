use super::config::HostConfig;
use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::js_transport::JsTransport;
use super::refusal::cli_refusal;
use super::runner_impl::InstallationWorld;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::iter;
use telar_core::case::{OpenCaseRequest, Refusal};
use telar_core::protocol::{
    DataMap, ExactJson, InstallationSpec, NonEmptyString, ProtocolName, data_map_to_value,
    parse_exact_json,
};
use telar_core::trail::{Fact, OpenOrigin, SourceEvent, TrailStore};
use telar_core::world::Clock;
use telar_powers::process::CallDeadline;
use telar_scenario::plugin::{PluginTransport, StdioFrame};
use telar_std::host::format_utc_iso;

const RESERVED_OPENS: [&str; 2] = ["parent", "predecessor"];

type DeclaredSources = BTreeMap<String, Vec<String>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SourceInstance {
    pub name: String,
    pub source: String,
    pub options: DataMap,
    pub protocol: String,
    pub data: DataMap,
}

pub(super) fn parse_sources(raw: Option<&ExactJson>) -> Result<Vec<SourceInstance>, String> {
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

fn parse_instance(name: &str, item: &ExactJson) -> Result<SourceInstance, String> {
    let path = format!("sources.{name}");
    let map = object(item, &path, &["source", "options", "opens"])?;
    let source = map
        .get("source")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| format!("{path}.source must be a source id"))?;
    let options = match map.get("options") {
        Some(o) => o
            .as_object()
            .ok_or_else(|| format!("{path}.options must be an object"))?
            .clone(),
        None => DataMap::new(),
    };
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
    let data = match opens.get("data") {
        Some(d) => d
            .as_object()
            .ok_or_else(|| format!("{opens_path}.data must be an object"))?
            .clone(),
        None => DataMap::new(),
    };
    Ok(SourceInstance {
        name: name.to_owned(),
        source: source.to_owned(),
        options,
        protocol: protocol.to_owned(),
        data,
    })
}

fn invalid_source(message: impl Into<String>, fix: impl Into<String>) -> Refusal {
    cli_refusal("INVALID_SOURCE", message, fix)
}

pub(super) fn ask(transport: &mut JsTransport, point: &str, args: Value) -> Result<Value, String> {
    let call = StdioFrame::Call {
        id: point.to_owned(),
        point: point.to_owned(),
        args: Some(args),
        wrap: None,
    };
    match transport.exchange(&call, CallDeadline::default_call()) {
        Ok(StdioFrame::Answer { value, .. }) => Ok(value),
        Ok(StdioFrame::Error { code, message, .. }) => Err(format!("{code}: {message}")),
        Ok(_) => Err(format!("{point}: unexpected reply frame")),
        Err(e) => Err(format!("{point}: {e}")),
    }
}

fn declared_sources(transport: &mut JsTransport) -> Result<DeclaredSources, String> {
    let value = ask(transport, "install:sources", json!({}))?;
    let items = value.as_array().cloned().unwrap_or_default();
    Ok(items
        .iter()
        .filter_map(|item| {
            let id = item.get("id")?.as_str()?.to_owned();
            let fields = item
                .get("eventFields")?
                .as_array()?
                .iter()
                .filter_map(|f| f.as_str().map(ToOwned::to_owned))
                .collect();
            Some((id, fields))
        })
        .collect())
}

pub(super) fn validate_sources_with_installation(
    transport: &mut JsTransport,
    config: &Value,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    let exact = parse_exact_json(&config.to_string())
        .map_err(|e| invalid_source(e.to_string(), "Fix sources in telar.config.ts."))?;
    let instances = parse_sources(exact.get("sources"))
        .map_err(|m| invalid_source(m, "Fix sources in telar.config.ts."))?;
    if instances.is_empty() {
        return Ok(());
    }
    let declared = declared_sources(transport).map_err(|m| {
        invalid_source(
            m,
            "Build the installation with a telar SDK that has defineSource.",
        )
    })?;
    for inst in &instances {
        admit_instance(transport, inst, &declared, spec)?;
    }
    Ok(())
}

fn admit_instance(
    transport: &mut JsTransport,
    inst: &SourceInstance,
    declared: &DeclaredSources,
    spec: &InstallationSpec,
) -> Result<(), Refusal> {
    let path = format!("sources.{}", inst.name);
    let Some(fields) = declared.get(&inst.source) else {
        let ids: Vec<&str> = declared.keys().map(String::as_str).collect();
        return Err(cli_refusal(
            "UNKNOWN_SOURCE",
            format!("{path}.source: no declared source {}", inst.source),
            format!(
                "Use one of [{}], or add the source to defineInstallation({{ sources }}).",
                ids.join(", ")
            ),
        ));
    };
    admit_options(transport, inst, &path)?;
    let known = ProtocolName::new(inst.protocol.as_str())
        .is_ok_and(|p| spec.cases().protocols().contains_key(&p));
    if !known {
        let names: Vec<&str> = spec
            .cases()
            .protocols()
            .keys()
            .map(ProtocolName::as_str)
            .collect();
        return Err(cli_refusal(
            "UNKNOWN_PROTOCOL",
            format!("{path}.opens.protocol: no protocol {}", inst.protocol),
            format!("Use one of [{}].", names.join(", ")),
        ));
    }
    if let Some(key) = inst.data.keys().find(|k| fields.contains(k)) {
        return Err(invalid_source(
            format!(
                "{path}.opens.data.{key}: {} writes {key} from each event",
                inst.source
            ),
            format!("Remove {path}.opens.data.{key}; the event sets it."),
        ));
    }
    Ok(())
}

fn admit_options(
    transport: &mut JsTransport,
    inst: &SourceInstance,
    path: &str,
) -> Result<(), Refusal> {
    let args = json!({ "source": inst.source, "options": data_map_to_value(&inst.options) });
    let fix = format!("Fix {path}.options in telar.config.ts.");
    let value = ask(transport, "install:source-admit", args)
        .map_err(|m| invalid_source(format!("{path}.options: {m}"), fix.clone()))?;
    admit_issue(&value, "options").map_or(Ok(()), |issue| {
        Err(invalid_source(format!("{path}.{issue}"), fix))
    })
}

pub(super) fn admit_issue(value: &Value, root: &str) -> Option<String> {
    if value.get("ok").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let first = value
        .get("issues")
        .and_then(Value::as_array)
        .and_then(|a| a.first());
    let segs: Vec<&str> = first
        .and_then(|i| i.get("path"))
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |a| a.iter().filter_map(Value::as_str).collect());
    let at = iter::once(root).chain(segs).collect::<Vec<_>>().join(".");
    let msg = first
        .and_then(|i| i.get("message"))
        .and_then(Value::as_str)
        .unwrap_or("invalid");
    Some(format!("{at}: {msg}"))
}

#[derive(Default)]
pub(super) struct SourceReports(BTreeSet<(String, String, String)>);

impl SourceReports {
    fn report(
        &mut self,
        err: &mut impl Write,
        instance: &str,
        key: &str,
        message: String,
    ) -> Result<(), String> {
        let shown = if key.is_empty() {
            format!("sources.{instance}: {message}")
        } else {
            format!("sources.{instance}: key {key}: {message}")
        };
        if self
            .0
            .insert((instance.to_owned(), key.to_owned(), message))
        {
            writeln!(err, "{shown}").map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Recorded {
    keys: BTreeSet<String>,
    last: Option<(String, String)>,
}

fn recorded_events(opened: &OpenedTrail) -> Result<BTreeMap<String, Recorded>, String> {
    let stored = opened
        .engine
        .store()
        .read_all()
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let mut out: BTreeMap<String, Recorded> = BTreeMap::new();
    for entry in stored.into_iter().filter_map(|row| row.check().ok()) {
        if let Fact::CaseOpened {
            origin: OpenOrigin::Source(event),
            ..
        } = entry.fact()
        {
            let rec = out.entry(event.instance.as_str().to_owned()).or_default();
            rec.keys.insert(event.key.as_str().to_owned());
            rec.last = Some((event.key.as_str().to_owned(), event.at.as_str().to_owned()));
        }
    }
    Ok(out)
}

pub(super) fn poll_sources(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    reports: &mut SourceReports,
    err: &mut impl Write,
) -> Result<(), String> {
    if config.sources.is_empty() {
        return Ok(());
    }
    let mut recorded = recorded_events(opened)?;
    let now = format_utc_iso(opened.engine.clock_mut().now_utc_ms().as_i64());
    let mut world = match InstallationWorld::open(config, home) {
        Ok(world) => world,
        Err(message) => return reports.report(err, "*", "", message),
    };
    for inst in &config.sources {
        let rec = recorded.entry(inst.name.clone()).or_default();
        let mut args = json!({
            "source": inst.source,
            "now": now,
            "options": data_map_to_value(&inst.options),
        });
        if let (Some((key, at)), Some(obj)) = (&rec.last, args.as_object_mut()) {
            obj.insert(String::from("last"), json!({ "key": key, "at": at }));
        }
        match world.exchange("source:poll", args) {
            Ok(reply) => open_events(opened, inst, &reply, rec, (reports, err))?,
            Err(message) => reports.report(err, &inst.name, "", message)?,
        }
    }
    Ok(())
}

fn open_events(
    opened: &mut OpenedTrail,
    inst: &SourceInstance,
    reply: &Value,
    rec: &mut Recorded,
    (reports, err): (&mut SourceReports, &mut impl Write),
) -> Result<(), String> {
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
        reports.report(err, &inst.name, key, format!("SOURCE_EVENT_INVALID: {msg}"))?;
    }
    for event in list("events") {
        let key = event.get("key").and_then(Value::as_str).unwrap_or("");
        if rec.keys.contains(key) {
            continue;
        }
        match open_event(opened, inst, &event) {
            Ok(at) => {
                rec.keys.insert(key.to_owned());
                rec.last = Some((key.to_owned(), at));
            }
            Err(message) => reports.report(err, &inst.name, key, message)?,
        }
    }
    Ok(())
}

fn open_event(
    opened: &mut OpenedTrail,
    inst: &SourceInstance,
    event: &Value,
) -> Result<String, String> {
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
        at: at.clone(),
    };
    let request = OpenCaseRequest {
        protocol,
        parent: None,
        for_role: None,
        scope: None,
        data,
    };
    opened
        .engine
        .open_case_from_source(request, origin)
        .map_err(|e| format!("SOURCE_OPEN_REFUSED: {}: {e}", e.code()))?;
    Ok(at.as_str().to_owned())
}
