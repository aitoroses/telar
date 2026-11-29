use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, fail_err, live_clock, lock_for_write,
    open_trail, plugin_host,
};
use super::plugins::{PluginArgParser, PluginSpec};
use super::{Streams, default_evaluators, default_validators, grant_for_path, req_flag_val};
use std::io::{self, Read, Write};
use std::rc::Rc;
use telar_core::case::Engine;
use telar_core::protocol::{ExactJson, InstallationSpec, StoredInstallationSpec, parse_exact_json};
use telar_core::trail::TrailStore;
use telar_core::world::SendGate;
use telar_powers::process::ExitCode;
use telar_scenario::loader::LiveInput;
use telar_scenario::matcher::entry_to_match_value;
use telar_scenario::plugin::StdioSendGate;
use telar_scenario::runner::{LiveOutcome, RunEvaluators, apply_live_input};
use telar_store::sqlite::SqliteTrailStore;

pub(super) struct ApplyArgs {
    trail: String,
    spec: Option<String>,
    inputs: String,
    installation: Option<String>,
    plugins: Vec<PluginSpec>,
}

pub(super) fn parse_apply_args(rest: &[String]) -> Result<ApplyArgs, String> {
    let (mut trail, mut spec, mut inputs, mut installation) = (None, None, None, None);
    let mut parser = PluginArgParser::default();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--plugin" => parser.start_plugin(req_flag_val(&mut iter, "--plugin")?)?,
            "--exec" => parser.set_exec(req_flag_val(&mut iter, "--exec")?)?,
            "--arg" => parser.push_arg(req_flag_val(&mut iter, "--arg")?)?,
            "--installation" => {
                parser.finish_active()?;
                installation = Some(req_flag_val(&mut iter, "--installation")?.to_owned());
            }
            "--trail" => {
                parser.finish_active()?;
                trail = Some(req_flag_val(&mut iter, "--trail")?.to_owned());
            }
            "--spec" => {
                parser.finish_active()?;
                spec = Some(req_flag_val(&mut iter, "--spec")?.to_owned());
            }
            other if other != "-" && other.starts_with('-') => {
                return Err(format!("unknown flag {other}"));
            }
            other => {
                parser.finish_active()?;
                if inputs.replace(other.to_owned()).is_some() {
                    return Err(String::from("apply accepts one inputs path"));
                }
            }
        }
    }
    let plugins = parser.finish()?;
    Ok(ApplyArgs {
        trail: trail.ok_or_else(|| String::from("apply requires --trail <db>"))?,
        spec,
        inputs: inputs.ok_or_else(|| String::from("apply requires <inputs.json | ->"))?,
        installation,
        plugins,
    })
}

pub(super) fn cmd_apply<O: Write, E: Write>(
    args: &ApplyArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let inputs = match read_inputs(&args.inputs) {
        Ok(inputs) => inputs,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let inst = args.installation.as_deref();
    let opened = args.spec.as_ref().map_or_else(
        || open_trail(&args.trail, TrailMode::ReadWrite, &args.plugins, inst),
        |spec| install_trail(&args.trail, spec, &args.plugins, inst),
    );
    let mut opened = match opened {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let applied = apply_all(&inputs, &mut opened);
    close_plugins(&opened.plugins, streams.err)?;
    if let Err(msg) = opened.commit() {
        return fail_err(streams.err, &msg);
    }
    for line in applied.lines {
        writeln!(streams.out, "{line}")?;
    }
    for notice in applied.notices {
        writeln!(streams.err, "notice: {notice}")?;
    }
    match applied.refusal {
        Some(msg) => fail_err(streams.err, &msg),
        None => Ok(ExitCode::SUCCESS),
    }
}

#[derive(Default)]
struct AppliedAll {
    lines: Vec<String>,
    notices: Vec<String>,
    refusal: Option<String>,
}

fn apply_all(inputs: &[LiveInput], opened: &mut OpenedTrail) -> AppliedAll {
    let mut all = AppliedAll::default();
    for (idx, input) in inputs.iter().enumerate() {
        let applied = apply_live_input(&mut opened.engine, input, &opened.plugins);
        all.lines.extend(
            applied
                .entries
                .iter()
                .map(|e| entry_to_match_value(e).to_string()),
        );
        match applied.outcome {
            LiveOutcome::Accepted => {}
            LiveOutcome::BoundReached { reason } => {
                all.notices
                    .push(format!("BOUND_REACHED: inputs[{idx}]: {reason}"));
            }
            LiveOutcome::Refused(refused) => {
                all.refusal = Some(format!(
                    "{}: inputs[{idx}]: {}",
                    refused.code, refused.reason
                ));
                return all;
            }
        }
    }
    all
}

fn read_text(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .map_err(|e| format!("READ_ERROR: {e}"))?;
        return Ok(text);
    }
    let (files, rel) = grant_for_path(path)?;
    files
        .read_to_string(&rel)
        .map_err(|e| format!("READ_ERROR: {e}"))
}

fn read_inputs(path: &str) -> Result<Vec<LiveInput>, String> {
    let exact = parse_exact_json(&read_text(path)?).map_err(|e| format!("INVALID_INPUT: {e}"))?;
    let items = exact
        .as_array()
        .ok_or_else(|| String::from("INVALID_INPUT: expected a JSON array of inputs"))?;
    let mut problems = Vec::new();
    let mut inputs = Vec::with_capacity(items.len());
    for (idx, raw) in items.iter().enumerate() {
        match LiveInput::parse(raw, &format!("inputs[{idx}]")) {
            Ok(input) => inputs.push(input),
            Err(issues) => problems.extend(
                issues
                    .into_iter()
                    .map(|i| format!("{}: {}", i.path, i.message)),
            ),
        }
    }
    if problems.is_empty() {
        Ok(inputs)
    } else {
        Err(format!("INVALID_INPUT: {}", problems.join("; ")))
    }
}

fn read_spec(path: &str) -> Result<InstallationSpec, String> {
    let exact: ExactJson =
        parse_exact_json(&read_text(path)?).map_err(|e| format!("INVALID_SPEC: {e}"))?;
    StoredInstallationSpec::from_exact(exact)
        .admit()
        .map_err(|problems| {
            let joined = problems
                .into_iter()
                .map(|p| format!("{}: {}", p.path, p.message))
                .collect::<Vec<_>>()
                .join("; ");
            format!("INVALID_SPEC: {joined}")
        })
}

fn install_trail(
    trail_path: &str,
    spec_path: &str,
    plugin_specs: &[PluginSpec],
    installation_path: Option<&str>,
) -> Result<OpenedTrail, String> {
    let spec = read_spec(spec_path)?;
    let (files, rel) = grant_for_path(trail_path)?;
    let db = files
        .open_sqlite(&rel)
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    lock_for_write(&db)?;
    let store = SqliteTrailStore::open_granted(db).map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    let installed = store
        .read_spec_artifacts()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    if !installed.is_empty() {
        return Err(format!(
            "TRAIL_EXISTS: {trail_path} already holds a spec; drop --spec to apply to it"
        ));
    }
    let plugins = plugin_host(plugin_specs, installation_path)?;
    let gate = match spec.cases().hooks().send.clone() {
        None => None,
        Some(hook) => {
            let gate = StdioSendGate::from_host(hook, Rc::clone(&plugins))
                .map_err(|err| format!("PLUGIN_REQUIRED: {err}"))?;
            let gate: Box<dyn SendGate> = Box::new(gate);
            Some(gate)
        }
    };
    let evaluators = RunEvaluators::new(default_evaluators(), Rc::clone(&plugins));
    let engine = Engine::new(
        spec,
        store,
        live_clock(None)?,
        default_validators(),
        (Box::new(evaluators), gate),
    )
    .map_err(|err| engine_err(&err))?;
    Ok(OpenedTrail { engine, plugins })
}
