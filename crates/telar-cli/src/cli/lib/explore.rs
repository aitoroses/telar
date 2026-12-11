use super::configuration::ScenarioPlugins;
use super::suite::{InstallationTest, TestReport, default_jobs, load_tests, run_in_order};
use super::{Streams, default_evaluators, default_validators, outcome_lines, write_issues};
use serde_json::Value;
use std::io::{self, Write};
use std::path::Path;
use telar_powers::process::ExitCode;
use telar_scenario::explore::{ExploreOptions, explore};
use telar_scenario::loader::{SpecAdmissionCache, load_scenario_from_value_cached};
use telar_scenario::runner::{RunOptions, seed_trail};

#[derive(clap::Args)]
pub(super) struct ExploreArgs {
    #[arg(
        long,
        value_name = "N",
        help = "Steps to explore from each scenario's start"
    )]
    depth: usize,
    #[arg(
        long,
        value_name = "M",
        default_value_t = 10_000,
        help = "Worlds to visit before stopping"
    )]
    max_states: usize,
}

pub(super) fn cmd_explore<O: Write, E: Write>(
    dir: &Path,
    bounds: &ExploreArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let loaded = match load_tests(dir) {
        Ok(loaded) => loaded,
        Err(refusal) => return streams.refused(&refusal),
    };
    let spec_cache = SpecAdmissionCache::new();
    let run = |index, test: &InstallationTest| {
        explore_test(index, test, bounds, &loaded.plugins, &spec_cache)
    };
    let mut code = 0u8;
    for report in run_in_order(&loaded.tests, default_jobs(), run) {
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
    spec_cache: &SpecAdmissionCache,
) -> TestReport {
    let mut report = TestReport::default();
    let display = format!("test {index}");
    let streams = (&mut report.out, &mut report.err);
    let explored = if test.fails_with.is_some() {
        writeln!(streams.0, "SKIPPED {display} ({}): must fail", test.id()).map(|()| 0)
    } else {
        explore_scenario(
            &display,
            &test.scenario,
            bounds,
            (plugins, spec_cache),
            streams,
        )
    };
    report.code = explored.unwrap_or(2);
    report
}

fn explore_scenario(
    display: &str,
    scenario: &Value,
    bounds: &ExploreArgs,
    (plugins, spec_cache): (&ScenarioPlugins, &SpecAdmissionCache),
    (out, err): (&mut Vec<u8>, &mut Vec<u8>),
) -> io::Result<u8> {
    let scenario = match load_scenario_from_value_cached(scenario, spec_cache) {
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
