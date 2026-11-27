use super::preflight::{UnsupportedFeature, preflight_with_plugins};
use crate::loader::{
    AwaitedCheckExpect, LoadedScenario, ResultExpect, ScenarioInput, ScenarioStep, StepExpect,
    TrailExpect, TrailScope, ValidationIssue, WorldExpect,
};
use crate::matcher::{entry_to_match_value, matches_subset, substitute_aliases};
use crate::plugin::{PluginError, PluginHost, PluginSet};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{
    AwaitedCheck, CaseSnapshot, Engine, EngineError, ReplayedWorld, replay_from_store,
};
use telar_core::protocol::{
    CaseId, DataMap, NamespacedName, ProtocolName, ValidatorRegistry, canonicalize_json,
};
use telar_core::trail::{Entry, ExtensionObservation, ExtensionPoint, StepIndex, TrailStore};
use telar_core::world::ManualClock;
use telar_powers::files::FilesPower;
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioFailure {
    pub step_index: usize,
    pub check: String,
    pub message: String,
}

impl ScenarioFailure {
    fn new(step_index: usize, check: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            step_index,
            check: check.into(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplayDiff {
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScenarioOutcome {
    Passed { steps_run: usize },
    Failed { failures: Vec<ScenarioFailure> },
    ReplayMismatch { diffs: Vec<ReplayDiff> },
    Unsupported { reasons: Vec<UnsupportedFeature> },
    Invalid { errors: Vec<ValidationIssue> },
}

struct StepResult {
    ok: bool,
    code: Option<String>,
    reason: Option<String>,
    entries: Vec<Entry>,
    extensions: BTreeMap<NamespacedName, Value>,
}

impl StepResult {
    const fn ok(entries: Vec<Entry>) -> Self {
        Self {
            ok: true,
            code: None,
            reason: None,
            entries,
            extensions: BTreeMap::new(),
        }
    }

    fn err(err: &EngineError) -> Self {
        Self::fail(err.code(), err.to_string())
    }

    fn fail(code: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            code: Some(code.into()),
            reason: Some(reason.into()),
            entries: Vec::new(),
            extensions: BTreeMap::new(),
        }
    }
}

#[must_use]
pub fn run_loaded_scenario_in_memory(
    scenario: &LoadedScenario,
    validators: ValidatorRegistry,
) -> ScenarioOutcome {
    run_loaded_scenario_in_memory_with_plugins(scenario, validators, None)
}

#[must_use]
pub fn run_loaded_scenario_in_memory_with_plugins(
    scenario: &LoadedScenario,
    validators: ValidatorRegistry,
    plugins: Option<&PluginSet<'_>>,
) -> ScenarioOutcome {
    let namespaces = plugins.map_or_else(BTreeSet::new, PluginSet::namespaces);
    let unsupported = preflight_with_plugins(scenario, &validators, &namespaces);
    if !unsupported.is_empty() {
        return ScenarioOutcome::Unsupported {
            reasons: unsupported,
        };
    }
    let store = match SqliteTrailStore::open_in_memory() {
        Ok(s) => s,
        Err(err) => {
            return ScenarioOutcome::Failed {
                failures: vec![ScenarioFailure::new(0, "store", err.to_string())],
            };
        }
    };
    let live = match execute_steps(scenario, store, validators, plugins) {
        Ok(res) => res,
        Err(outcome) => return outcome,
    };
    verify_replay(
        live.engine.store(),
        live.engine.validators(),
        &live.baseline,
        live.steps_run,
    )
}

#[must_use]
pub fn run_loaded_scenario_with_trail(
    scenario: &LoadedScenario,
    files: &FilesPower,
    trail_relative_path: &str,
    validators: ValidatorRegistry,
) -> ScenarioOutcome {
    run_loaded_scenario_with_trail_with_plugins(
        scenario,
        files,
        trail_relative_path,
        validators,
        None,
    )
}

#[must_use]
pub fn run_loaded_scenario_with_trail_with_plugins(
    scenario: &LoadedScenario,
    files: &FilesPower,
    trail_relative_path: &str,
    validators: ValidatorRegistry,
    plugins: Option<&PluginSet<'_>>,
) -> ScenarioOutcome {
    let namespaces = plugins.map_or_else(BTreeSet::new, PluginSet::namespaces);
    let unsupported = preflight_with_plugins(scenario, &validators, &namespaces);
    if !unsupported.is_empty() {
        return ScenarioOutcome::Unsupported {
            reasons: unsupported,
        };
    }
    let store = match open_granted_store(files, trail_relative_path) {
        Ok(s) => s,
        Err(detail) => {
            return ScenarioOutcome::Failed {
                failures: vec![ScenarioFailure::new(0, "store", detail)],
            };
        }
    };
    let live = match execute_steps(scenario, store, validators, plugins) {
        Ok(res) => res,
        Err(outcome) => return outcome,
    };
    let validators = live.engine.into_validators();
    let reopened = match open_existing_granted_store(files, trail_relative_path) {
        Ok(s) => s,
        Err(detail) => {
            return ScenarioOutcome::ReplayMismatch {
                diffs: vec![ReplayDiff { detail }],
            };
        }
    };
    verify_replay(&reopened, &validators, &live.baseline, live.steps_run)
}

fn open_granted_store(
    files: &FilesPower,
    trail_relative_path: &str,
) -> Result<SqliteTrailStore, String> {
    let granted = files
        .open_sqlite(trail_relative_path)
        .map_err(|err| err.to_string())?;
    SqliteTrailStore::open_granted(granted).map_err(|err| err.to_string())
}

fn open_existing_granted_store(
    files: &FilesPower,
    trail_relative_path: &str,
) -> Result<SqliteTrailStore, String> {
    let granted = files
        .open_existing_sqlite(trail_relative_path)
        .map_err(|err| err.to_string())?;
    SqliteTrailStore::open_existing_granted(granted).map_err(|err| err.to_string())
}

struct LiveBaseline {
    cases: BTreeMap<CaseId, CaseSnapshot>,
    extensions: BTreeMap<StepIndex, ExtensionObservation>,
}

struct ExecOutput {
    baseline: LiveBaseline,
    steps_run: usize,
    engine: Engine<SqliteTrailStore, ManualClock>,
}

struct StepCtx<'a, 'b> {
    engine: &'a mut Engine<SqliteTrailStore, ManualClock>,
    aliases: &'a mut BTreeMap<String, String>,
    plugins: &'a mut PluginHost<'b>,
    scenario_config: Option<&'a Value>,
}

fn execute_steps(
    scenario: &LoadedScenario,
    store: SqliteTrailStore,
    validators: ValidatorRegistry,
    plugins: Option<&PluginSet<'_>>,
) -> Result<ExecOutput, ScenarioOutcome> {
    let mut engine = Engine::new(
        scenario.spec.clone(),
        store,
        ManualClock::new(scenario.world.clock_start),
        validators,
    )
    .map_err(|err| ScenarioOutcome::Failed {
        failures: vec![ScenarioFailure::new(0, "engine.init", err.to_string())],
    })?;
    let mut aliases: BTreeMap<String, String> = BTreeMap::new();
    let mut all_entries: Vec<Entry> = Vec::new();
    let mut plugin_host = PluginHost::new(plugins);
    for (idx, step) in scenario.steps.iter().enumerate() {
        let mut ctx = StepCtx {
            engine: &mut engine,
            aliases: &mut aliases,
            plugins: &mut plugin_host,
            scenario_config: scenario.config.as_ref(),
        };
        let result = run_single_input(idx, &step.input, &mut ctx)?;
        all_entries.extend(result.entries.iter().cloned());
        let view = RunView {
            engine: &engine,
            aliases: &aliases,
            all_entries: &all_entries,
        };
        let failures = check_step_expect(idx, step, &result, &view);
        if !failures.is_empty() {
            return Err(ScenarioOutcome::Failed { failures });
        }
    }
    if let Err(err) = plugin_host.shutdown() {
        return Err(ScenarioOutcome::Failed {
            failures: vec![ScenarioFailure::new(
                scenario.steps.len(),
                "plugin.shutdown",
                err.to_string(),
            )],
        });
    }
    let baseline = LiveBaseline {
        cases: engine.snapshots(),
        extensions: engine.extension_observations().clone(),
    };
    Ok(ExecOutput {
        baseline,
        steps_run: scenario.steps.len(),
        engine,
    })
}

struct RunView<'a> {
    engine: &'a Engine<SqliteTrailStore, ManualClock>,
    aliases: &'a BTreeMap<String, String>,
    all_entries: &'a [Entry],
}

fn run_single_input(
    idx: usize,
    input: &ScenarioInput,
    ctx: &mut StepCtx<'_, '_>,
) -> Result<StepResult, ScenarioOutcome> {
    match input {
        ScenarioInput::Open {
            protocol,
            data,
            alias,
            ..
        } => Ok(run_open_input(
            ctx.engine,
            protocol,
            data,
            alias.as_deref(),
            ctx.aliases,
        )),
        ScenarioInput::CheckEvent {
            check,
            args,
            outcome,
            hint,
        } => {
            let resolved = substitute_data_map(args, ctx.aliases);
            Ok(
                match ctx
                    .engine
                    .observe_check(check, &resolved, *outcome, hint.as_deref())
                {
                    Ok(entries) => StepResult::ok(entries),
                    Err(err) => StepResult::err(&err),
                },
            )
        }
        ScenarioInput::ClockAt(ts) => {
            ctx.engine.clock_mut().set(*ts);
            Ok(StepResult::ok(Vec::new()))
        }
        ScenarioInput::ClockAdvanceMs(ms) => Ok(match ctx.engine.clock_mut().advance_ms(*ms) {
            Ok(_) => StepResult::ok(Vec::new()),
            Err(err) => StepResult::fail("CLOCK_ERROR", err.to_string()),
        }),
        ScenarioInput::Cancel { case_alias, reason } => Ok(run_cancel_input(
            ctx.engine,
            case_alias,
            reason,
            ctx.aliases,
        )),
        ScenarioInput::Extension { kind, payload } => run_extension_input(idx, kind, payload, ctx),
        ScenarioInput::Unsupported { kind } => Ok(StepResult::fail(
            "UNSUPPORTED",
            format!("unsupported input {kind}"),
        )),
    }
}

fn run_extension_input(
    idx: usize,
    kind: &NamespacedName,
    payload: &Value,
    ctx: &mut StepCtx<'_, '_>,
) -> Result<StepResult, ScenarioOutcome> {
    let resolved_input = substitute_aliases(payload, ctx.aliases);
    let step_idx = StepIndex::new(u64::try_from(idx).unwrap_or(u64::MAX));
    let point = ExtensionPoint::Input(kind.clone());
    match ctx
        .plugins
        .invoke(step_idx, point, &resolved_input, ctx.scenario_config)
    {
        Ok((plugin_name, obs)) => {
            let extensions = obs.extensions().entries().clone();
            match ctx
                .engine
                .record_extension_observation(obs, Some(plugin_name))
            {
                Ok(entry) => Ok(StepResult {
                    ok: true,
                    code: None,
                    reason: None,
                    entries: vec![entry],
                    extensions,
                }),
                Err(err) => Ok(StepResult::err(&err)),
            }
        }
        Err(PluginError::PluginReturnedError { code, message }) => Ok(StepResult {
            ok: false,
            code: Some(code),
            reason: Some(message),
            entries: Vec::new(),
            extensions: BTreeMap::new(),
        }),
        Err(err) => Err(ScenarioOutcome::Failed {
            failures: vec![ScenarioFailure::new(idx, "plugin", err.to_string())],
        }),
    }
}

fn run_open_input(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    protocol: &ProtocolName,
    data: &DataMap,
    alias: Option<&str>,
    aliases: &mut BTreeMap<String, String>,
) -> StepResult {
    let resolved = substitute_data_map(data, aliases);
    match engine.open_case(protocol, resolved) {
        Ok(opened) => {
            if let Some(name) = alias {
                aliases.insert(name.to_owned(), opened.case_id.as_str().to_owned());
            }
            StepResult::ok(opened.entries)
        }
        Err(err) => StepResult::err(&err),
    }
}

fn run_cancel_input(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    case_alias: &str,
    reason: &str,
    aliases: &BTreeMap<String, String>,
) -> StepResult {
    let Some(case_id) = resolve_case_alias(case_alias, aliases) else {
        return StepResult {
            ok: false,
            code: Some(String::from("UNKNOWN_CASE")),
            reason: Some(format!("unbound case alias {case_alias}")),
            entries: Vec::new(),
            extensions: BTreeMap::new(),
        };
    };
    match engine.cancel_case(&case_id, reason.to_owned()) {
        Ok(entries) => StepResult::ok(entries),
        Err(err) => StepResult::err(&err),
    }
}

fn check_step_expect(
    idx: usize,
    step: &ScenarioStep,
    result: &StepResult,
    view: &RunView<'_>,
) -> Vec<ScenarioFailure> {
    let mut failures = Vec::new();
    let Some(expect) = &step.expect else {
        if !result.ok {
            failures.push(ScenarioFailure::new(
                idx,
                "result.ok",
                format!(
                    "expected step to succeed, got {:?}: {:?}",
                    result.code, result.reason
                ),
            ));
        }
        return failures;
    };
    check_result_expect(idx, expect.result.as_ref(), result, &mut failures);
    check_case_expectations(idx, expect, view.engine, view.aliases, &mut failures);
    if let Some(world_exp) = &expect.world {
        check_world_expect(
            idx,
            world_exp,
            &view.engine.awaited_checks(),
            view.aliases,
            &mut failures,
        );
    }
    if let Some(trail_exp) = &expect.trail {
        let scope_entries = match trail_exp.scope {
            TrailScope::Step => result.entries.as_slice(),
            TrailScope::All => view.all_entries,
        };
        check_trail_expect(idx, trail_exp, scope_entries, view.aliases, &mut failures);
    }
    check_extensions_expect(
        idx,
        &expect.extensions,
        &result.extensions,
        view.aliases,
        &mut failures,
    );
    failures
}

fn check_extensions_expect(
    idx: usize,
    expected: &BTreeMap<NamespacedName, Value>,
    actual: &BTreeMap<NamespacedName, Value>,
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    for (key, pat) in expected {
        let resolved = substitute_aliases(pat, aliases);
        match actual.get(key) {
            Some(act) if matches_subset(act, &resolved) => {}
            Some(act) => failures.push(ScenarioFailure::new(
                idx,
                format!("extensions.{key}"),
                format!("extension {key} value {act} did not match {resolved}"),
            )),
            None => failures.push(ScenarioFailure::new(
                idx,
                format!("extensions.{key}"),
                format!("extension {key} missing from plugin output"),
            )),
        }
    }
}

fn check_result_expect(
    idx: usize,
    expected: Option<&ResultExpect>,
    actual: &StepResult,
    failures: &mut Vec<ScenarioFailure>,
) {
    let want_ok = expected.and_then(|e| e.ok).unwrap_or(true);
    if actual.ok != want_ok {
        failures.push(ScenarioFailure::new(
            idx,
            "result.ok",
            format!(
                "expected ok={want_ok}, got ok={} (code={:?}, reason={:?})",
                actual.ok, actual.code, actual.reason
            ),
        ));
    }
    let Some(exp) = expected else {
        return;
    };
    if let Some(want_code) = &exp.code
        && actual.code.as_deref() != Some(want_code.as_str())
    {
        failures.push(ScenarioFailure::new(
            idx,
            "result.code",
            format!("expected code {want_code:?}, got {:?}", actual.code),
        ));
    }
    if let Some(sub) = &exp.reason_contains
        && !actual.reason.as_deref().is_some_and(|r| r.contains(sub))
    {
        failures.push(ScenarioFailure::new(
            idx,
            "result.reasonContains",
            format!(
                "expected reason containing {sub:?}, got {:?}",
                actual.reason
            ),
        ));
    }
}

fn check_case_expectations(
    idx: usize,
    expect: &StepExpect,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    for (alias, want_state) in &expect.states {
        match resolve_case_alias(alias, aliases).and_then(|id| engine.snapshot(&id)) {
            Some(snap) if snap.state() == want_state => {}
            Some(snap) => failures.push(ScenarioFailure::new(
                idx,
                format!("states.{alias}"),
                format!("expected state {want_state}, got {}", snap.state()),
            )),
            None => failures.push(ScenarioFailure::new(
                idx,
                format!("states.{alias}"),
                format!("case alias {alias} not found"),
            )),
        }
    }
    for (alias, want_phase) in &expect.phases {
        match resolve_case_alias(alias, aliases).and_then(|id| engine.snapshot(&id)) {
            Some(snap) if snap.phase() == *want_phase => {}
            Some(snap) => failures.push(ScenarioFailure::new(
                idx,
                format!("phases.{alias}"),
                format!(
                    "expected phase {}, got {}",
                    want_phase.as_str(),
                    snap.phase().as_str()
                ),
            )),
            None => failures.push(ScenarioFailure::new(
                idx,
                format!("phases.{alias}"),
                format!("case alias {alias} not found"),
            )),
        }
    }
    check_data_expectations(idx, &expect.data, engine, aliases, failures);
}

fn check_data_expectations(
    idx: usize,
    data_expects: &BTreeMap<String, Value>,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    for (alias, pat) in data_expects {
        let resolved_pat = substitute_aliases(pat, aliases);
        match resolve_case_alias(alias, aliases).and_then(|id| engine.snapshot(&id)) {
            Some(snap) => {
                let actual_val = data_map_value(snap.data());
                if !matches_subset(&actual_val, &resolved_pat) {
                    failures.push(ScenarioFailure::new(
                        idx,
                        format!("data.{alias}"),
                        format!("data {actual_val} did not match {resolved_pat}"),
                    ));
                }
            }
            None => failures.push(ScenarioFailure::new(
                idx,
                format!("data.{alias}"),
                format!("case alias {alias} not found"),
            )),
        }
    }
}

fn check_world_expect(
    idx: usize,
    expect: &WorldExpect,
    actual: &[AwaitedCheck],
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    let Some(expected) = &expect.awaited_checks else {
        return;
    };
    let mut act_keys: Vec<(String, String)> = actual
        .iter()
        .map(|a| {
            (
                a.check().as_str().to_owned(),
                canonicalize_json(&data_map_value(a.args())).unwrap_or_default(),
            )
        })
        .collect();
    act_keys.sort();
    let mut exp_keys: Vec<(String, String)> = expected
        .iter()
        .map(|e: &AwaitedCheckExpect| {
            let args = substitute_aliases(&e.args, aliases);
            (
                e.check.clone(),
                canonicalize_json(&args).unwrap_or_default(),
            )
        })
        .collect();
    exp_keys.sort();
    if act_keys != exp_keys {
        failures.push(ScenarioFailure::new(
            idx,
            "world.awaitedChecks",
            format!("expected awaitedChecks {exp_keys:?}, got {act_keys:?}"),
        ));
    }
}

fn check_trail_expect(
    idx: usize,
    expect: &TrailExpect,
    entries: &[Entry],
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    let projected: Vec<Value> = entries.iter().map(entry_to_match_value).collect();
    for (pidx, pat) in expect.contains.iter().enumerate() {
        let resolved = substitute_aliases(pat, aliases);
        if !projected.iter().any(|ev| matches_subset(ev, &resolved)) {
            failures.push(ScenarioFailure::new(
                idx,
                format!("trail.contains[{pidx}]"),
                format!("no trail entry matched {resolved}"),
            ));
        }
    }
    check_trail_sequence(idx, &expect.sequence, &projected, aliases, failures);
    for (cidx, count_exp) in expect.counts.iter().enumerate() {
        let resolved = substitute_aliases(&count_exp.matcher, aliases);
        let found = projected
            .iter()
            .filter(|ev| matches_subset(ev, &resolved))
            .count();
        if found != count_exp.equals {
            failures.push(ScenarioFailure::new(
                idx,
                format!("trail.counts[{cidx}]"),
                format!(
                    "expected {} entries matching {resolved}, got {found}",
                    count_exp.equals
                ),
            ));
        }
    }
    for (aidx, pat) in expect.absent.iter().enumerate() {
        let resolved = substitute_aliases(pat, aliases);
        if projected.iter().any(|ev| matches_subset(ev, &resolved)) {
            failures.push(ScenarioFailure::new(
                idx,
                format!("trail.absent[{aidx}]"),
                format!("unexpected trail entry matched {resolved}"),
            ));
        }
    }
}

fn check_trail_sequence(
    idx: usize,
    sequence: &[Value],
    projected: &[Value],
    aliases: &BTreeMap<String, String>,
    failures: &mut Vec<ScenarioFailure>,
) {
    if sequence.is_empty() {
        return;
    }
    let mut cursor = 0_usize;
    for (sidx, pat) in sequence.iter().enumerate() {
        let resolved = substitute_aliases(pat, aliases);
        let slice = projected.get(cursor..).unwrap_or_default();
        if let Some(offset) = slice.iter().position(|ev| matches_subset(ev, &resolved)) {
            cursor = cursor.saturating_add(offset).saturating_add(1);
        } else {
            failures.push(ScenarioFailure::new(
                idx,
                format!("trail.sequence[{sidx}]"),
                format!("trail sequence did not match {resolved} from position {cursor}"),
            ));
            return;
        }
    }
}

#[must_use]
pub fn compare_replayed_world(
    live_cases: &BTreeMap<CaseId, CaseSnapshot>,
    live_extensions: &BTreeMap<StepIndex, ExtensionObservation>,
    replayed: &ReplayedWorld,
) -> Vec<ReplayDiff> {
    let mut diffs = Vec::new();
    for (id, live_snap) in live_cases {
        match replayed.cases().get(id) {
            Some(rep_snap) if rep_snap == live_snap => {}
            Some(rep_snap) => diffs.push(ReplayDiff {
                detail: format!("case {id} mismatch: live={live_snap:?} replayed={rep_snap:?}"),
            }),
            None => diffs.push(ReplayDiff {
                detail: format!("case {id} missing after replay"),
            }),
        }
    }
    for id in replayed.cases().keys() {
        if !live_cases.contains_key(id) {
            diffs.push(ReplayDiff {
                detail: format!("unexpected extra case {id} after replay"),
            });
        }
    }
    compare_extension_maps(
        live_extensions,
        replayed.extension_observations(),
        &mut diffs,
    );
    diffs
}

fn compare_extension_maps(
    live: &BTreeMap<StepIndex, ExtensionObservation>,
    replayed: &BTreeMap<StepIndex, ExtensionObservation>,
    diffs: &mut Vec<ReplayDiff>,
) {
    for (step, live_obs) in live {
        match replayed.get(step) {
            Some(rep_obs) if rep_obs == live_obs => {}
            Some(rep_obs) => diffs.push(ReplayDiff {
                detail: format!(
                    "extension observation at step {step} mismatch: live={live_obs:?} replayed={rep_obs:?}"
                ),
            }),
            None => diffs.push(ReplayDiff {
                detail: format!("extension observation at step {step} missing after replay"),
            }),
        }
    }
    for step in replayed.keys() {
        if !live.contains_key(step) {
            diffs.push(ReplayDiff {
                detail: format!(
                    "unexpected extra extension observation at step {step} after replay"
                ),
            });
        }
    }
}

fn verify_replay(
    store: &dyn TrailStore,
    validators: &ValidatorRegistry,
    live: &LiveBaseline,
    steps_run: usize,
) -> ScenarioOutcome {
    let replayed = match replay_from_store(store, validators) {
        Ok(world) => world,
        Err(err) => {
            return ScenarioOutcome::ReplayMismatch {
                diffs: vec![ReplayDiff {
                    detail: format!("replay failed: {err}"),
                }],
            };
        }
    };
    let diffs = compare_replayed_world(&live.cases, &live.extensions, &replayed);
    if diffs.is_empty() {
        ScenarioOutcome::Passed { steps_run }
    } else {
        ScenarioOutcome::ReplayMismatch { diffs }
    }
}

fn resolve_case_alias(alias_ref: &str, aliases: &BTreeMap<String, String>) -> Option<CaseId> {
    let name = alias_ref.strip_prefix('$')?;
    let raw_id = aliases.get(name)?;
    CaseId::new(raw_id).ok()
}

fn substitute_data_map(data: &DataMap, aliases: &BTreeMap<String, String>) -> DataMap {
    data.iter()
        .map(|(k, v)| (k.clone(), substitute_aliases(v, aliases)))
        .collect()
}

fn data_map_value(data: &DataMap) -> Value {
    let mut map = Map::new();
    for (k, v) in data {
        map.insert(k.clone(), v.clone());
    }
    Value::Object(map)
}
