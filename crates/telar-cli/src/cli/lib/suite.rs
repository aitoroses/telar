use super::configuration::{
    admit_configuration, config_name, configured_plugins, installation_call,
};
use super::installation::{evaluate_locked_config, verified_installation};
use super::js_transport::JsTransport;
use super::refusal::{cli_refusal, render_refusal};
use super::{Streams, default_evaluators, default_validators, report_outcome, write_issues};
use core::num::NonZero;
use core::sync::atomic::{AtomicUsize, Ordering};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::io::{self, Write};
use std::thread;
use telar_core::case::Refusal;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::loader::load_scenario_from_str;
use telar_scenario::plugin::PluginSet;
use telar_scenario::runner::{RunOptions, run_loaded_scenario_then};
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct InstallationTest {
    pub(super) scenario: Value,
    #[serde(default)]
    proofs: Vec<TrailProof>,
    #[serde(default, rename = "failsWith")]
    pub(super) fails_with: Option<String>,
}

impl InstallationTest {
    pub(super) fn id(&self) -> &str {
        self.scenario
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("?")
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrailProof {
    name: String,
    sql: String,
    rows: Vec<Map<String, Value>>,
}

pub(super) struct LoadedTests {
    pub(super) name: String,
    pub(super) tests: Vec<InstallationTest>,
    pub(super) plugins: PluginSet,
}

#[derive(Default)]
struct TestReport {
    out: Vec<u8>,
    err: Vec<u8>,
    code: u8,
    proofs: usize,
}

pub(super) fn cmd_test<O: Write, E: Write>(
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let loaded = match load_tests() {
        Ok(loaded) => loaded,
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            return Ok(ExitCode::from(1));
        }
    };
    let reports = run_all(&loaded.tests, &loaded.plugins);
    let mut code = 0;
    let mut proofs = 0usize;
    for report in &reports {
        streams.out.write_all(&report.out)?;
        streams.err.write_all(&report.err)?;
        proofs = proofs.saturating_add(report.proofs);
        if report.code == 1 || code == 0 {
            code = code.max(report.code);
        }
    }
    let verdict = if code == 0 { "TESTED" } else { "FAILED" };
    writeln!(
        streams.out,
        "{verdict} {} ({} scenarios, {proofs} trail proofs)",
        loaded.name,
        reports.len()
    )?;
    Ok(ExitCode::from(code))
}

pub(super) fn load_tests() -> Result<LoadedTests, Refusal> {
    let evaluated = evaluate_locked_config()?;
    let config: Value = serde_json::from_str(&evaluated.value.to_json_string())
        .map_err(|err| test_refusal(err.to_string()))?;
    let name = config_name(&config).map_err(test_refusal)?.to_string();
    let Some((source, module)) = verified_installation()? else {
        return Err(cli_refusal(
            "NO_INSTALLATION",
            "telar.config.ts imports no installation",
            "import an installation in telar.config.ts and run telar check",
        ));
    };
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|err| test_refusal(err.to_string()))?;
    admit_configuration(&mut transport, &config).map_err(test_refusal)?;
    let raw = installation_call(&mut transport, "install:test", &config).map_err(test_refusal)?;
    let tests: Vec<InstallationTest> =
        serde_json::from_value(raw).map_err(|err| test_refusal(format!("install:test: {err}")))?;
    if tests.is_empty() {
        return Err(cli_refusal(
            "NO_TESTS",
            format!("installation {name} returned no scenarios from install:test"),
            "return the installation's scenarios from defineInstallation's test",
        ));
    }
    let plugins = configured_plugins(&source, module).map_err(test_refusal)?;
    Ok(LoadedTests {
        name,
        tests,
        plugins,
    })
}

fn test_refusal(message: String) -> Refusal {
    cli_refusal(
        "TEST_FAILED",
        message,
        "Fix the installation or telar.config.ts and run telar test.",
    )
}

fn run_all(tests: &[InstallationTest], plugins: &PluginSet) -> Vec<TestReport> {
    let workers = thread::available_parallelism()
        .map_or(1, NonZero::get)
        .clamp(1, tests.len().max(1));
    let next = AtomicUsize::new(0);
    let mut reports: Vec<Option<TestReport>> = tests.iter().map(|_| None).collect();
    let done: Vec<(usize, TestReport)> = thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| scope.spawn(|| work(&next, tests, plugins)))
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    for (index, report) in done {
        if let Some(slot) = reports.get_mut(index) {
            *slot = Some(report);
        }
    }
    reports
        .into_iter()
        .enumerate()
        .map(|(index, report)| {
            report.unwrap_or_else(|| TestReport {
                err: format!("FAILED test {index}: its worker stopped\n").into_bytes(),
                code: 1,
                ..TestReport::default()
            })
        })
        .collect()
}

fn work(
    next: &AtomicUsize,
    tests: &[InstallationTest],
    plugins: &PluginSet,
) -> Vec<(usize, TestReport)> {
    let mut done = Vec::new();
    loop {
        let index = next.fetch_add(1, Ordering::Relaxed);
        let Some(test) = tests.get(index) else {
            return done;
        };
        done.push((index, run_test(index, test, plugins)));
    }
}

fn run_test(index: usize, test: &InstallationTest, plugins: &PluginSet) -> TestReport {
    let mut report = TestReport::default();
    let display = format!("test {index}");
    if let Err(error) = play_test(&display, test, plugins, &mut report) {
        report.code = 1;
        report
            .err
            .extend_from_slice(format!("FAILED {display}: {error}\n").as_bytes());
    }
    match &test.fails_with {
        Some(expected) => must_fail(&display, test, expected, &report),
        None => report,
    }
}

fn must_fail(
    display: &str,
    test: &InstallationTest,
    expected: &str,
    played: &TestReport,
) -> TestReport {
    let id = test.id();
    let failed = |line: String| TestReport {
        err: format!("FAILED {display} ({id}): {line}\n").into_bytes(),
        code: 1,
        ..TestReport::default()
    };
    if expected.is_empty() {
        return failed(String::from(
            "failsWith must name the text the test fails with",
        ));
    }
    if !test.proofs.is_empty() {
        return failed(String::from("a test that must fail takes no proofs"));
    }
    if played.code == 0 {
        return failed(format!("must fail with \"{expected}\" and passed"));
    }
    let output = String::from_utf8_lossy(&played.err);
    if output.contains(expected) {
        return TestReport {
            out: format!("HELD {display} ({id}): fails with \"{expected}\"\n").into_bytes(),
            ..TestReport::default()
        };
    }
    let mut report = failed(format!(
        "must fail with \"{expected}\" and failed otherwise:"
    ));
    report.err.extend_from_slice(output.as_bytes());
    report
}

fn play_test(
    display: &str,
    test: &InstallationTest,
    plugins: &PluginSet,
    report: &mut TestReport,
) -> io::Result<()> {
    let mut streams = Streams {
        out: &mut report.out,
        err: &mut report.err,
    };
    let loaded = match load_scenario_from_str(&test.scenario.to_string(), None, "") {
        Ok(loaded) => loaded,
        Err(issues) => {
            write_issues(display, &issues, streams.err)?;
            report.code = 1;
            return Ok(());
        }
    };
    let options = RunOptions::in_memory(default_validators())
        .with_evaluators(default_evaluators())
        .with_plugins(Some(plugins));
    let (outcome, proved) = run_loaded_scenario_then(&loaded, options, |store| {
        test.proofs
            .iter()
            .map(|proof| (proof.name.as_str(), prove(store, proof)))
            .collect::<Vec<_>>()
    });
    let mut code = report_outcome(display, &loaded.id, outcome, &mut streams)?;
    for (name, result) in proved.unwrap_or_default() {
        match result {
            Ok(()) => writeln!(streams.out, "PROVED {display} ({}): {name}", loaded.id)?,
            Err(detail) => {
                code = 1;
                writeln!(
                    streams.err,
                    "FAILED {display} ({}): proof {name}: {detail}",
                    loaded.id
                )?;
            }
        }
    }
    report.proofs = test.proofs.len();
    report.code = code;
    Ok(())
}

fn prove(store: &SqliteTrailStore, proof: &TrailProof) -> Result<(), String> {
    let rows = store
        .select_rows(&proof.sql, &Map::new())
        .map_err(|err| err.to_string())?;
    let expected = Value::from(
        proof
            .rows
            .iter()
            .cloned()
            .map(Value::Object)
            .collect::<Vec<_>>(),
    );
    let actual = Value::from(rows.into_iter().map(Value::Object).collect::<Vec<_>>());
    if same_value(&expected, &actual) {
        return Ok(());
    }
    Err(format!(
        "rows differ\n  expected: {expected}\n  actual:   {actual}"
    ))
}

fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => {
            left == right
                || left
                    .as_f64()
                    .zip(right.as_f64())
                    .is_some_and(|(l, r)| l.total_cmp(&r).is_eq())
        }
        (Value::Array(left), Value::Array(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(l, r)| same_value(l, r))
        }
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .all(|(key, l)| right.get(key).is_some_and(|r| same_value(l, r)))
        }
        _ => left == right,
    }
}
