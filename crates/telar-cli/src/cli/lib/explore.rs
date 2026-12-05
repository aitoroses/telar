use super::configuration::ScenarioPlugins;
use super::refusal::render_refusal;
use super::suite::{InstallationTest, TestReport, default_jobs, load_tests, run_in_order};
use super::{
    Streams, default_evaluators, default_validators, outcome_lines, req_flag_val, write_issues,
};
use serde_json::Value;
use std::io::{self, Write};
use std::path::Path;
use telar_powers::process::ExitCode;
use telar_scenario::explore::{ExploreOptions, explore};
use telar_scenario::loader::load_scenario_from_str;
use telar_scenario::runner::{RunOptions, seed_trail};

const DEFAULT_MAX_STATES: usize = 10_000;

fn count(raw: &str, flag: &str) -> Result<usize, String> {
    raw.parse()
        .map_err(|err| format!("{flag} takes a whole number, not {raw:?}: {err}"))
}

const USAGE: &str = "usage: telar explore --depth <n> [--max-states <m>] [--jobs <n>]";

pub(super) struct ExploreArgs {
    depth: usize,
    max_states: usize,
    jobs: usize,
}

pub(super) fn parse_explore_args(rest: &[String]) -> Result<ExploreArgs, String> {
    let (mut depth, mut max_states, mut jobs) = (None, DEFAULT_MAX_STATES, default_jobs());
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--depth" => depth = Some(count(req_flag_val(&mut iter, "--depth")?, "--depth")?),
            "--max-states" => {
                max_states = count(req_flag_val(&mut iter, "--max-states")?, "--max-states")?;
            }
            "--jobs" => jobs = count(req_flag_val(&mut iter, "--jobs")?, "--jobs")?,
            _ => return Err(String::from(USAGE)),
        }
    }
    if jobs == 0 {
        return Err(String::from("--jobs takes at least 1"));
    }
    let depth = depth.ok_or_else(|| String::from(USAGE))?;
    Ok(ExploreArgs {
        depth,
        max_states,
        jobs,
    })
}

pub(super) fn cmd_explore<O: Write, E: Write>(
    dir: &Path,
    bounds: &ExploreArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let loaded = match load_tests(dir) {
        Ok(loaded) => loaded,
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            return Ok(ExitCode::from(2));
        }
    };
    let run = |index, test: &InstallationTest| explore_test(index, test, bounds, &loaded.plugins);
    let mut code = 0u8;
    for report in run_in_order(&loaded.tests, bounds.jobs, run) {
        streams.out.write_all(&report.out)?;
        streams.err.write_all(&report.err)?;
        code = code.max(report.code);
    }
    Ok(ExitCode::from(code))
}

fn explore_test(
    index: usize,
    test: &InstallationTest,
    bounds: &ExploreArgs,
    plugins: &ScenarioPlugins,
) -> TestReport {
    let mut report = TestReport::default();
    let display = format!("test {index}");
    let streams = (&mut report.out, &mut report.err);
    let explored = if test.fails_with.is_some() {
        writeln!(streams.0, "SKIPPED {display} ({}): must fail", test.id()).map(|()| 0)
    } else {
        explore_scenario(&display, &test.scenario, bounds, plugins, streams)
    };
    report.code = explored.unwrap_or(2);
    report
}

fn explore_scenario(
    display: &str,
    scenario: &Value,
    bounds: &ExploreArgs,
    plugins: &ScenarioPlugins,
    (out, err): (&mut Vec<u8>, &mut Vec<u8>),
) -> io::Result<u8> {
    let scenario = match load_scenario_from_str(&scenario.to_string(), None, "") {
        Ok(scenario) => scenario,
        Err(issues) => {
            write_issues(display, &issues, err)?;
            return Ok(2);
        }
    };
    let scoped = plugins.for_scenario(&scenario);
    let active = scoped.as_ref().unwrap_or(&plugins.default);
    let options = ExploreOptions {
        depth: bounds.depth,
        max_states: bounds.max_states,
        validators: default_validators,
        evaluators: default_evaluators,
        plugins: Some(active),
    };
    let run = RunOptions::in_memory(default_validators())
        .with_evaluators(default_evaluators())
        .with_plugins(Some(active));
    let seed = match seed_trail(&scenario, run) {
        Ok(seed) => seed,
        Err(outcome) => {
            let (label, lines) = outcome_lines(&outcome);
            writeln!(err, "{label} {display} ({}):", scenario.id)?;
            for line in lines {
                writeln!(err, "  {line}")?;
            }
            return Ok(2);
        }
    };
    match explore(&scenario, &seed, &options) {
        Ok(report) => {
            writeln!(out, "{}", report.to_json())?;
            Ok(u8::from(report.has_violations()))
        }
        Err(msg) => {
            writeln!(err, "error: {display} ({}): {msg}", scenario.id)?;
            Ok(2)
        }
    }
}
