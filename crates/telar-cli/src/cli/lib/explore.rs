use super::installation::{build_plugin_set, load_installation};
use super::plugins::{PluginArgParser, PluginSpec};
use super::{
    Streams, default_evaluators, default_validators, grant_for_path, req_flag_val, write_issues,
};
use std::io::{self, Write};
use telar_powers::process::ExitCode;
use telar_scenario::explore::{ExploreOptions, explore};
use telar_scenario::loader::load_scenario;
use telar_scenario::runner::{RunOptions, seed_trail};

const USAGE: &str = "usage: telar scenario explore <scenario> --depth <n> [--max-states <m>] [--installation <file>] [--plugin <ns> --exec <bin> [--arg <v>...]]";
const DEFAULT_MAX_STATES: usize = 10_000;

pub(super) struct ExploreArgs {
    path: String,
    depth: usize,
    max_states: usize,
    installation: Option<String>,
    plugins: Vec<PluginSpec>,
}

fn count(raw: &str, flag: &str) -> Result<usize, String> {
    raw.parse()
        .map_err(|err| format!("{flag} takes a whole number, not {raw:?}: {err}"))
}

pub(super) fn parse_explore_args(rest: &[String]) -> Result<ExploreArgs, String> {
    let (mut path, mut depth, mut max_states) = (None, None, DEFAULT_MAX_STATES);
    let mut installation = None;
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
            "--depth" => {
                parser.finish_active()?;
                depth = Some(count(req_flag_val(&mut iter, "--depth")?, "--depth")?);
            }
            "--max-states" => {
                parser.finish_active()?;
                max_states = count(req_flag_val(&mut iter, "--max-states")?, "--max-states")?;
            }
            other if other.starts_with('-') => return Err(format!("unknown flag {other}")),
            _ if path.is_some() => return Err(String::from("explore takes one scenario path")),
            _ => {
                parser.finish_active()?;
                path = Some(arg.clone());
            }
        }
    }
    let plugins = parser.finish()?;
    match (path, depth) {
        (Some(path), Some(depth)) => Ok(ExploreArgs {
            path,
            depth,
            max_states,
            installation,
            plugins,
        }),
        _ => Err(String::from(USAGE)),
    }
}

pub(super) fn cmd_explore<O: Write, E: Write>(
    args: &ExploreArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let usage = |streams: &mut Streams<'_, O, E>, msg: String| {
        writeln!(streams.err, "error: {msg}").map(|()| ExitCode::from(2))
    };
    let (files, rel) = match grant_for_path(&args.path) {
        Ok(pair) => pair,
        Err(msg) => return usage(streams, msg),
    };
    let loaded = match load_scenario(&files, &rel) {
        Ok(loaded) => loaded,
        Err(issues) => {
            write_issues(&args.path, &issues, streams.err)?;
            return Ok(ExitCode::from(2));
        }
    };
    let installation = match load_installation(args.installation.as_deref()) {
        Ok(inst) => inst,
        Err(msg) => return usage(streams, msg),
    };
    let plugins = match build_plugin_set(&args.plugins, installation.as_ref()) {
        Ok(set) => set,
        Err(msg) => return usage(streams, msg),
    };
    let default_config = installation.as_ref().and_then(|inst| inst.config.as_ref());
    let options = RunOptions::in_memory(default_validators())
        .with_evaluators(default_evaluators())
        .with_plugins(plugins.as_ref())
        .with_default_config(default_config);
    let seed = match seed_trail(&loaded, options) {
        Ok(seed) => seed,
        Err(outcome) => {
            let msg = format!("seed scenario {} does not pass: {outcome:?}", args.path);
            return usage(streams, msg);
        }
    };
    let options = ExploreOptions {
        depth: args.depth,
        max_states: args.max_states,
        validators: default_validators,
        evaluators: default_evaluators,
        plugins: plugins.as_ref(),
    };
    match explore(&loaded, &seed, &options) {
        Ok(report) => {
            writeln!(streams.out, "{:#}", report.to_json())?;
            Ok(ExitCode::from(u8::from(report.has_violations())))
        }
        Err(msg) => usage(streams, msg),
    }
}
