use super::draft::OpenedTrail;
use super::home::InstallationHome;
use super::host::LoadedHost;
use super::js_transport::JsTransport;
use super::refusal::cli_refusal;
use super::runner_impl::InstallationWorld;
use core::slice;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::iter;
use telar_core::case::Refusal;
use telar_core::protocol::{
    InstallationSpec, NonEmptyString, ProtocolName, data_map_to_value, parse_exact_json,
};
use telar_core::world::Clock;
use telar_powers::process::CallDeadline;
use telar_scenario::plugin::{PluginTransport, StdioFrame};
use telar_std::host::{SourceInstance, format_utc_iso, parse_sources, poll_source};

type DeclaredSources = BTreeMap<String, Vec<String>>;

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

fn source_poll_args(opened: &mut OpenedTrail, inst: &SourceInstance) -> Value {
    let mut args = json!({
        "source": inst.source,
        "now": format_utc_iso(opened.engine.clock_mut().now_utc_ms().as_i64()),
        "options": data_map_to_value(&inst.options),
    });
    let last = NonEmptyString::new(inst.name.as_str())
        .ok()
        .and_then(|name| opened.engine.source_last(&name));
    if let (Some(last), Some(obj)) = (last, args.as_object_mut()) {
        obj.insert(
            String::from("last"),
            json!({ "key": last.key.as_str(), "at": last.at.as_str() }),
        );
    }
    args
}

fn reply_has_events(reply: &Result<Value, String>) -> bool {
    reply
        .as_ref()
        .ok()
        .and_then(|value| value.get("events"))
        .and_then(Value::as_array)
        .is_some_and(|events| !events.is_empty())
}

pub(super) fn poll_sources(
    opened: &mut OpenedTrail,
    loaded: &LoadedHost,
    home: &InstallationHome,
    reports: &mut SourceReports,
    err: &mut impl Write,
) -> Result<bool, String> {
    let config = &loaded.config;
    if config.sources.is_empty() {
        return Ok(true);
    }
    opened.commit_if_writing()?;
    let mut world = match InstallationWorld::open(config, home) {
        Ok(world) => world,
        Err(message) => {
            reports.report(err, "*", "", message)?;
            return Ok(true);
        }
    };
    let known = slice::from_ref(config.spec.cases());
    for inst in &config.sources {
        let args = source_poll_args(opened, inst);
        let reply = world.exchange("source:poll", args);
        let has_events = reply_has_events(&reply);
        if has_events {
            opened.ensure_write(known)?;
            if !loaded.fingerprint_matches() {
                opened.commit_if_writing()?;
                return Ok(false);
            }
        } else if !loaded.fingerprint_matches() {
            return Ok(false);
        }
        let poll = poll_source(&mut opened.engine, inst, |_, _| reply);
        if has_events {
            opened.commit_if_writing()?;
        }
        for problem in poll.problems {
            reports.report(err, &inst.name, &problem.key, problem.message)?;
        }
    }
    Ok(true)
}
