use super::plugins::{PluginArgParser, PluginSpec, load_plugins};
use super::refusal::render_refusal;
use super::suite::load_tests;
use super::{
    Streams, default_evaluators, default_validators, grant_for_path, outcome_lines, req_flag_val,
    write_issues,
};
use serde_json::Value;
use std::io::{self, Write};
use telar_powers::process::ExitCode;
use telar_scenario::explore::{ExploreOptions, explore};
use telar_scenario::loader::{load_scenario, load_scenario_from_str};
use telar_scenario::runner::{RunOptions, seed_trail};

const USAGE: &str = "usage: telar scenario explore <scenario> --depth <n> [--max-states <m>] [--plugin <ns> --exec <bin> [--arg <v>...]]";
const DEFAULT_MAX_STATES: usize = 10_000;

pub(super) struct ExploreArgs {
    path: String,
    depth: usize,
    max_states: usize,
    plugins: Vec<PluginSpec>,
}

fn count(raw: &str, flag: &str) -> Result<usize, String> {
    raw.parse()
        .map_err(|err| format!("{flag} takes a whole number, not {raw:?}: {err}"))
}

pub(super) fn parse_explore_args(rest: &[String]) -> Result<ExploreArgs, String> {
    let (mut path, mut depth, mut max_states) = (None, None, DEFAULT_MAX_STATES);
    let mut parser = PluginArgParser::default();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--plugin" => parser.start_plugin(req_flag_val(&mut iter, "--plugin")?)?,
            "--exec" => parser.set_exec(req_flag_val(&mut iter, "--exec")?)?,
            "--arg" => parser.push_arg(req_flag_val(&mut iter, "--arg")?)?,
            "--depth" => depth = Some(count(req_flag_val(&mut iter, "--depth")?, "--depth")?),
            "--max-states" => {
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
    let plugins = match load_plugins(&args.plugins) {
        Ok(plugins) => plugins,
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            return Ok(ExitCode::from(2));
        }
    };
    let options = RunOptions::in_memory(default_validators())
        .with_evaluators(default_evaluators())
        .with_plugins(plugins.as_ref());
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

const VERB_USAGE: &str = "usage: telar explore --depth <n> [--max-states <m>]";

pub(super) struct ExploreBounds {
    depth: usize,
    max_states: usize,
}

pub(super) fn parse_explore_bounds(rest: &[String]) -> Result<ExploreBounds, String> {
    let (mut depth, mut max_states) = (None, DEFAULT_MAX_STATES);
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--depth" => depth = Some(count(req_flag_val(&mut iter, "--depth")?, "--depth")?),
            "--max-states" => {
                max_states = count(req_flag_val(&mut iter, "--max-states")?, "--max-states")?;
            }
            _ => return Err(String::from(VERB_USAGE)),
        }
    }
    let depth = depth.ok_or_else(|| String::from(VERB_USAGE))?;
    Ok(ExploreBounds { depth, max_states })
}

pub(super) fn cmd_explore_installation<O: Write, E: Write>(
    bounds: &ExploreBounds,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let loaded = match load_tests() {
        Ok(loaded) => loaded,
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            return Ok(ExitCode::from(2));
        }
    };
    let options = ExploreOptions {
        depth: bounds.depth,
        max_states: bounds.max_states,
        validators: default_validators,
        evaluators: default_evaluators,
        plugins: Some(&loaded.plugins),
    };
    let mut code = 0u8;
    for (index, test) in loaded.tests.iter().enumerate() {
        let display = format!("test {index}");
        let found = explore_test(&display, &test.scenario, &options, streams)?;
        code = code.max(found);
    }
    Ok(ExitCode::from(code))
}

fn explore_test<O: Write, E: Write>(
    display: &str,
    scenario: &Value,
    options: &ExploreOptions<'_>,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<u8> {
    let scenario = match load_scenario_from_str(&scenario.to_string(), None, "") {
        Ok(scenario) => scenario,
        Err(issues) => {
            write_issues(display, &issues, streams.err)?;
            return Ok(2);
        }
    };
    let run = RunOptions::in_memory(default_validators())
        .with_evaluators(default_evaluators())
        .with_plugins(options.plugins);
    let seed = match seed_trail(&scenario, run) {
        Ok(seed) => seed,
        Err(outcome) => {
            let (label, lines) = outcome_lines(&outcome);
            writeln!(streams.err, "{label} {display} ({}):", scenario.id)?;
            for line in lines {
                writeln!(streams.err, "  {line}")?;
            }
            return Ok(2);
        }
    };
    match explore(&scenario, &seed, options) {
        Ok(report) => {
            writeln!(streams.out, "{}", report.to_json())?;
            Ok(u8::from(report.has_violations()))
        }
        Err(msg) => {
            writeln!(streams.err, "error: {display} ({}): {msg}", scenario.id)?;
            Ok(2)
        }
    }
}
