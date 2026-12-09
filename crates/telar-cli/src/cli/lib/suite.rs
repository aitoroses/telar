use super::args::Format;
use super::configuration::{
    ScenarioPlugins, admit_configuration, config_name, installation_call_with,
};
use super::installation::{evaluate_locked_config_in, verified_installation_in};
use super::js_transport::JsTransport;
use super::query::{RowMaps, admit_views_with_installation, decode_row_maps};
use super::read_model::{Now, select_with_read_model};
use super::refusal::cli_refusal;
use super::{Streams, default_evaluators, default_validators, report_outcome, write_issues};
use core::mem;
use core::num::NonZero;
use core::sync::atomic::{AtomicUsize, Ordering};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::thread;
use telar_core::case::Refusal;
use telar_core::seat::Principal;
use telar_core::trail::TrailStore;
use telar_core::world::TimestampMs;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::loader::load_scenario_from_str;
use telar_scenario::runner::{RunOptions, run_loaded_scenario_then};
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{self, InstanceViewRows, ViewFilter, ViewInputs};
use telar_view::doc::ViewMeta;
use telar_view::layout::{Layout, Toggle};
use telar_view::render::{self, verify_view_both_ways};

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
    #[serde(alias = "query")]
    view: String,
    sql: String,
    params: Map<String, Value>,
    #[serde(default)]
    args: BTreeMap<String, String>,
    rows: Vec<Value>,
}

struct RunnableView {
    meta: ViewMeta,
    sql: String,
    params: Map<String, Value>,
    args: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct BoundViewReply {
    #[serde(default)]
    ok: bool,
    sql: Option<String>,
    #[serde(default)]
    params: Map<String, Value>,
    #[serde(default)]
    args: BTreeMap<String, String>,
    meta: Option<ViewMeta>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TestStreamReply {
    done: bool,
    #[serde(default)]
    test: Option<InstallationTest>,
}

pub(super) struct LoadedTests {
    pub(super) name: String,
    pub(super) tests: Vec<InstallationTest>,
    pub(super) plugins: ScenarioPlugins,
    views: Vec<RunnableView>,
    transport: JsTransport,
}

type Selected = Result<Vec<Value>, String>;

#[derive(Default)]
pub(super) struct TestReport {
    pub(super) out: Vec<u8>,
    pub(super) err: Vec<u8>,
    pub(super) code: u8,
    label: String,
    selected: Vec<Selected>,
    view_rows: Vec<Selected>,
    last_fact_ms: i64,
}

pub(super) fn cmd_test<O: Write, E: Write>(
    dir: &Path,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut loaded = match load_tests(dir) {
        Ok(loaded) => loaded,
        Err(refusal) => {
            return streams.refused(&refusal);
        }
    };
    let run =
        |index, test: &InstallationTest| run_test(index, test, &loaded.plugins, &loaded.views);
    let reports = run_in_order(&loaded.tests, default_jobs(), run);
    let mut code = 0;
    let mut proofs = 0usize;
    for (report, test) in reports.iter().zip(&loaded.tests) {
        streams.out.write_all(&report.out)?;
        streams.err.write_all(&report.err)?;
        let proved = prove_all(
            &mut loaded.transport,
            (&loaded.name, &loaded.views),
            (report, test),
            streams,
        )?;
        let verified = verify_views_all(
            &mut loaded.transport,
            (&loaded.name, &loaded.views),
            (report, test),
            streams,
        )?;
        proofs = proofs.saturating_add(test.proofs.len());
        let report_code = report.code.max(proved).max(verified);
        if report_code == 1 || code == 0 {
            code = code.max(report_code);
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

fn prove_all<O: Write, E: Write>(
    transport: &mut JsTransport,
    (inst_name, views): (&str, &[RunnableView]),
    (report, test): (&TestReport, &InstallationTest),
    streams: &mut Streams<'_, O, E>,
) -> io::Result<u8> {
    let mut code = 0;
    for (proof, selected) in test.proofs.iter().zip(&report.selected) {
        let label = &report.label;
        let name = &proof.view;
        match prove(
            transport,
            (inst_name, views),
            (proof, selected, report.last_fact_ms),
        ) {
            Ok(()) => writeln!(streams.out, "PROVED {label}: {name}")?,
            Err(detail) => {
                code = 1;
                writeln!(streams.err, "FAILED {label}: proof {name}: {detail}")?;
            }
        }
    }
    Ok(code)
}

fn verify_views_all<O: Write, E: Write>(
    transport: &mut JsTransport,
    (inst_name, views): (&str, &[RunnableView]),
    (report, test): (&TestReport, &InstallationTest),
    streams: &mut Streams<'_, O, E>,
) -> io::Result<u8> {
    if test.fails_with.is_some() || report.code != 0 {
        return Ok(0);
    }
    let mut code = 0;
    for (rv, selected) in views.iter().zip(&report.view_rows) {
        if let Err(detail) =
            verify_one_view(transport, inst_name, rv, selected, report.last_fact_ms)
        {
            code = 1;
            writeln!(
                streams.err,
                "FAILED {}: view {}: {detail}",
                report.label, rv.meta.name
            )?;
        }
    }
    Ok(code)
}

fn verify_one_view(
    transport: &mut JsTransport,
    inst_name: &str,
    rv: &RunnableView,
    selected: &Selected,
    last_fact_ms: i64,
) -> Result<(), String> {
    let raw_rows = selected.clone()?;
    let decoded = installation_call_with(
        transport,
        "install:query-rows",
        json!({ "name": rv.meta.name, "rows": raw_rows }),
    )?;
    let rows = decode_row_maps(decoded)?;
    verify_decoded_rows(
        inst_name,
        rv.meta.clone(),
        rv.args.clone(),
        rows,
        last_fact_ms,
    )
}

fn verify_decoded_rows(
    inst_name: &str,
    meta: ViewMeta,
    args: BTreeMap<String, String>,
    rows: RowMaps,
    last_fact_ms: i64,
) -> Result<(), String> {
    let now = TimestampMs::new(last_fact_ms);
    let inputs = ViewInputs {
        meta,
        args,
        instances: vec![InstanceViewRows {
            instance: inst_name.to_owned(),
            rows,
        }],
        multi_instance: false,
        skipped: Vec::new(),
        now,
    };
    let doc = build::view(&inputs, &ViewFilter::default()).map_err(|e| e.message)?;
    let lay = Layout {
        width: None,
        color: Toggle::Off,
        links: Toggle::Off,
        now,
    };
    let lines = render::view(&doc, &lay);
    verify_view_both_ways(&doc, &lines, &lay)
}

fn load_runnable_views(transport: &mut JsTransport) -> Result<Vec<RunnableView>, Refusal> {
    let declared = admit_views_with_installation(transport)?;
    let mut out = Vec::new();
    for meta in declared {
        let pos_args = default_view_args(&meta)?;
        let bound = bind_view_for_test(transport, &meta.name, &pos_args)?;
        out.push(bound);
    }
    Ok(out)
}

fn bind_view_for_test(
    transport: &mut JsTransport,
    name: &str,
    pos_args: &[String],
) -> Result<RunnableView, Refusal> {
    let raw = installation_call_with(
        transport,
        "install:query",
        json!({ "name": name, "args": pos_args }),
    )
    .map_err(test_refusal)?;
    let reply: BoundViewReply =
        serde_json::from_value(raw).map_err(|err| test_refusal(format!("install:query: {err}")))?;
    if !reply.ok {
        let detail = reply
            .message
            .unwrap_or_else(|| String::from("failed to bind"));
        return Err(cli_refusal(
            "INVALID_VIEW",
            format!("view {name} cannot bind in telar test: {detail}"),
            format!("Fix examples[0] or args on view {name}."),
        ));
    }
    let (Some(sql), Some(meta)) = (reply.sql, reply.meta) else {
        return Err(cli_refusal(
            "INVALID_VIEW",
            format!("view {name} returned incomplete binding from install:query"),
            format!("Fix view {name} and run telar test."),
        ));
    };
    Ok(RunnableView {
        meta,
        sql,
        params: reply.params,
        args: reply.args,
    })
}

fn default_view_args(meta: &ViewMeta) -> Result<Vec<String>, Refusal> {
    if meta.args.is_empty() {
        return Ok(Vec::new());
    }
    let Some(example) = meta.examples.first() else {
        return Err(cli_refusal(
            "INVALID_VIEW",
            format!(
                "view {} takes {} argument(s) and declares no example for telar test",
                meta.name,
                meta.args.len()
            ),
            format!("Add an example starting with `telar query {}`.", meta.name),
        ));
    };
    let Some(tokens) = tokenize_example(example) else {
        return Err(cli_refusal(
            "INVALID_VIEW",
            format!(
                "view {} example {example:?} has an unclosed quote",
                meta.name
            ),
            format!("Fix examples[0] on view {}.", meta.name),
        ));
    };
    let prefix_ok = tokens.len() >= 3
        && tokens.first().map(String::as_str) == Some("telar")
        && tokens.get(1).map(String::as_str) == Some("query")
        && tokens.get(2).map(String::as_str) == Some(meta.name.as_str());
    let args = if prefix_ok {
        extract_positional_args(tokens.get(3..).unwrap_or(&[]))
    } else {
        Vec::new()
    };
    if !prefix_ok || args.len() != meta.args.len() {
        return Err(cli_refusal(
            "INVALID_VIEW",
            format!(
                "view {} example {example:?} does not supply {} argument(s) for telar test",
                meta.name,
                meta.args.len()
            ),
            format!("Fix examples[0] on view {}.", meta.name),
        ));
    }
    Ok(args)
}

fn tokenize_example(line: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in line.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch.is_whitespace() {
            if !cur.is_empty() {
                out.push(mem::take(&mut cur));
            }
        } else {
            cur.push(ch);
        }
    }
    if quote.is_some() {
        return None;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Some(out)
}

fn extract_positional_args(tokens: &[String]) -> Vec<String> {
    let mut args = Vec::new();
    let mut skip_next = false;
    for tok in tokens {
        if skip_next {
            skip_next = false;
            continue;
        }
        if tok.starts_with("--") {
            let needs_val = matches!(
                tok.as_str(),
                "--fields" | "--match" | "--limit" | "--since" | "--color"
            );
            skip_next = needs_val && !tok.contains('=');
            continue;
        }
        args.push(tok.clone());
    }
    args
}

pub(super) fn load_tests(dir: &Path) -> Result<LoadedTests, Refusal> {
    let evaluated = evaluate_locked_config_in(dir)?;
    let config: Value = serde_json::from_str(&evaluated.value.to_json_string())
        .map_err(|err| test_refusal(err.to_string()))?;
    let name = config_name(&config).map_err(test_refusal)?.to_string();
    let Some((source, module)) = verified_installation_in(dir)? else {
        return Err(cli_refusal(
            "NO_INSTALLATION",
            "telar.config.ts imports no installation",
            "import an installation in telar.config.ts and run telar check",
        ));
    };
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|err| test_refusal(err.to_string()))?;
    admit_configuration(&mut transport, &config).map_err(test_refusal)?;
    let views = load_runnable_views(&mut transport)?;
    let tests = load_test_items(&mut transport, &config)?;
    if tests.is_empty() {
        return Err(cli_refusal(
            "NO_TESTS",
            format!("installation {name} returned no scenarios from install:test"),
            "return the installation's scenarios from defineInstallation's test",
        ));
    }
    let plugins = ScenarioPlugins::from_module(&source, module).map_err(test_refusal)?;
    Ok(LoadedTests {
        name,
        tests,
        plugins,
        views,
        transport,
    })
}

fn load_test_items(
    transport: &mut JsTransport,
    config: &Value,
) -> Result<Vec<InstallationTest>, Refusal> {
    let first = installation_call_with(
        transport,
        "install:test",
        json!({ "config": config, "stream": true }),
    )
    .map_err(test_refusal)?;
    match first {
        Value::Array(_) => serde_json::from_value(first)
            .map_err(|err| test_refusal(format!("install:test: {err}"))),
        Value::Object(_) => pull_test_stream(transport, first),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Err(test_refusal(
            String::from("install:test: expected an array or stream reply"),
        )),
    }
}

fn pull_test_stream(
    transport: &mut JsTransport,
    first: Value,
) -> Result<Vec<InstallationTest>, Refusal> {
    let mut tests = Vec::new();
    let mut reply = first;
    loop {
        let step: TestStreamReply = serde_json::from_value(reply)
            .map_err(|err| test_refusal(format!("install:test: {err}")))?;
        match (step.done, step.test) {
            (true, None) => {
                transport.run_gc();
                return Ok(tests);
            }
            (false, Some(test)) => {
                tests.push(test);
                transport.run_gc();
                reply = installation_call_with(transport, "install:test", json!({ "next": true }))
                    .map_err(test_refusal)?;
            }
            (true, Some(_)) => {
                return Err(test_refusal(String::from(
                    "install:test: stream reply cannot set both done and test",
                )));
            }
            (false, None) => {
                return Err(test_refusal(String::from(
                    "install:test: stream reply missing test",
                )));
            }
        }
    }
}

fn test_refusal(message: String) -> Refusal {
    cli_refusal(
        "TEST_FAILED",
        message,
        "Fix the installation or telar.config.ts and run telar test.",
    )
}

pub(super) fn default_jobs() -> usize {
    thread::available_parallelism().map_or(1, NonZero::get)
}

pub(super) fn run_in_order(
    tests: &[InstallationTest],
    jobs: usize,
    run: impl Fn(usize, &InstallationTest) -> TestReport + Sync,
) -> Vec<TestReport> {
    let workers = jobs.clamp(1, tests.len().max(1));
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(test) = tests.get(index) else {
                return done;
            };
            done.push((index, run(index, test)));
        }
    };
    let mut reports: Vec<Option<TestReport>> = tests.iter().map(|_| None).collect();
    let done: Vec<(usize, TestReport)> = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(work));
        }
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

fn run_test(
    index: usize,
    test: &InstallationTest,
    plugins: &ScenarioPlugins,
    views: &[RunnableView],
) -> TestReport {
    let mut report = TestReport::default();
    let display = format!("test {index}");
    if let Err(error) = play_test(&display, test, plugins, views, &mut report) {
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
    plugins: &ScenarioPlugins,
    views: &[RunnableView],
    report: &mut TestReport,
) -> io::Result<()> {
    let mut streams = Streams {
        out: &mut report.out,
        err: &mut report.err,
        format: Format::Text,
    };
    let loaded = match load_scenario_from_str(&test.scenario.to_string(), None, "") {
        Ok(loaded) => loaded,
        Err(issues) => {
            write_issues(display, &issues, streams.err)?;
            report.code = 1;
            return Ok(());
        }
    };
    let scoped = plugins.for_scenario(&loaded);
    let active = scoped.as_ref().unwrap_or(&plugins.default);
    let options = RunOptions::in_memory(default_validators())
        .with_evaluators(default_evaluators())
        .with_plugins(Some(active));
    let (outcome, selected) = run_loaded_scenario_then(&loaded, options, |store| {
        let proof_rows = test
            .proofs
            .iter()
            .map(|proof| select_sql(store, &proof.sql, &proof.params))
            .collect::<Vec<_>>();
        let view_rows = if test.fails_with.is_none() {
            views
                .iter()
                .map(|rv| select_sql(store, &rv.sql, &rv.params))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let last_ms = store
            .read_all()
            .ok()
            .and_then(|all| all.last().map(|e| e.at_ms))
            .unwrap_or(0);
        (proof_rows, view_rows, last_ms)
    });
    report.code = report_outcome(display, &loaded.id, outcome, &mut streams)?;
    report.label = format!("{display} ({})", loaded.id);
    if let Some((proof_rows, view_rows, last_ms)) = selected {
        report.selected = proof_rows;
        report.view_rows = view_rows;
        report.last_fact_ms = last_ms;
    }
    Ok(())
}

fn select_sql(store: &SqliteTrailStore, sql: &str, params: &Map<String, Value>) -> Selected {
    select_with_read_model(store, sql, params, Now::LastFact, &Principal::Installation)
        .map(|rows| rows.into_iter().map(Value::Object).collect())
        .map_err(|err| err.to_string())
}

fn prove(
    transport: &mut JsTransport,
    (inst_name, views): (&str, &[RunnableView]),
    (proof, selected, last_fact_ms): (&TrailProof, &Selected, i64),
) -> Result<(), String> {
    let rows = selected.clone()?;
    let actual = installation_call_with(
        transport,
        "install:query-rows",
        json!({ "name": proof.view, "rows": rows }),
    )?;
    let expected = Value::from(proof.rows.clone());
    if !same_value(&expected, &actual) {
        return Err(format!(
            "rows differ\n  expected: {expected}\n  actual:   {actual}"
        ));
    }
    let Some(rv) = views.iter().find(|v| v.meta.name == proof.view) else {
        return Ok(());
    };
    let row_maps = decode_row_maps(actual)?;
    let (meta, args) = if rv.meta.args.is_empty() {
        (rv.meta.clone(), BTreeMap::new())
    } else {
        let pos: Vec<String> = rv
            .meta
            .args
            .iter()
            .map(|a| proof.args.get(&a.name).cloned().unwrap_or_default())
            .collect();
        let bound = bind_view_for_test(transport, &proof.view, &pos)
            .map_err(|refusal| refusal.message().to_owned())?;
        (bound.meta, bound.args)
    };
    verify_decoded_rows(inst_name, meta, args, row_maps, last_fact_ms)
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

#[cfg(test)]
mod tests {
    use super::{InstallationTest, TestReport, run_in_order};
    use serde_json::json;
    use std::sync::{Condvar, Mutex};

    fn synthetic(count: usize) -> Vec<InstallationTest> {
        (0..count)
            .map(|index| InstallationTest {
                scenario: json!(index),
                proofs: Vec::new(),
                fails_with: None,
            })
            .collect()
    }

    fn outputs(tests: &[InstallationTest], jobs: usize) -> Vec<String> {
        let lowest_done = (Mutex::new(tests.len()), Condvar::new());
        let run = |index: usize, test: &InstallationTest| {
            let (lock, turn) = &lowest_done;
            let mut lowest = lock.lock().unwrap();
            while jobs >= tests.len() && *lowest != index.saturating_add(1) {
                lowest = turn.wait(lowest).unwrap();
            }
            *lowest = (*lowest).min(index);
            drop(lowest);
            turn.notify_all();
            TestReport {
                out: format!("test {index} ran {}\n", test.scenario).into_bytes(),
                code: u8::try_from(index % 2).unwrap(),
                ..TestReport::default()
            }
        };
        run_in_order(tests, jobs, run)
            .into_iter()
            .map(|report| {
                format!(
                    "{} code {}",
                    String::from_utf8(report.out).unwrap(),
                    report.code
                )
            })
            .collect()
    }

    #[test]
    fn reports_come_back_in_test_order_when_tests_finish_in_reverse() {
        let tests = synthetic(16);
        let expected: Vec<String> = (0..16)
            .map(|index| format!("test {index} ran {index}\n code {}", index % 2))
            .collect();
        assert_eq!(outputs(&tests, 1), expected);
        assert_eq!(outputs(&tests, 100), expected);
    }
}
