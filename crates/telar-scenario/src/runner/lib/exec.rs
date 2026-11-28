use super::preflight::{UnsupportedFeature, preflight};
use super::t5a::{
    check_t5a_expects, drain_world_seats, resolve_step_binds, run_t5a_input, verify_t5a_replay,
};
use crate::loader::{
    AwaitedCheckExpect, LoadedScenario, ResultExpect, ScenarioInput, ScenarioStep, StepExpect,
    TrailExpect, TrailScope, ValidationIssue, WorldExpect,
};
use crate::matcher::{entry_to_match_value, matches_subset, substitute_aliases};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use telar_core::case::{AwaitedCheck, CaseSnapshot, Engine, EngineError, replay_from_store};
use telar_core::protocol::{CaseId, DataMap, RoleName, ValidatorRegistry, canonicalize_json};
use telar_core::trail::{Entry, TrailStore};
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
    pub(super) fn new(
        step_index: usize,
        check: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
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

pub(super) struct StepResult {
    ok: bool,
    code: Option<String>,
    reason: Option<String>,
    entries: Vec<Entry>,
}

impl StepResult {
    pub(super) const fn ok(entries: Vec<Entry>) -> Self {
        Self {
            ok: true,
            code: None,
            reason: None,
            entries,
        }
    }

    pub(super) fn err(err: &EngineError) -> Self {
        let entries = if let EngineError::BoundReached { entries, .. } = err {
            entries.clone()
        } else {
            Vec::new()
        };
        Self {
            ok: false,
            code: Some(err.code().to_owned()),
            reason: Some(err.to_string()),
            entries,
        }
    }

    pub(super) fn from_res(res: Result<Vec<Entry>, EngineError>) -> Self {
        match res {
            Ok(entries) => Self::ok(entries),
            Err(err) => Self::err(&err),
        }
    }

    pub(super) fn custom_err(code: &str, reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            code: Some(code.to_owned()),
            reason: Some(reason.into()),
            entries: Vec::new(),
        }
    }
}

#[must_use]
pub fn run_loaded_scenario_in_memory(
    scenario: &LoadedScenario,
    validators: ValidatorRegistry,
) -> ScenarioOutcome {
    let unsupported = preflight(scenario, &validators);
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
    let (live_snapshots, steps_run, engine) = match execute_steps(scenario, store, validators) {
        Ok(res) => res,
        Err(outcome) => return outcome,
    };
    verify_replay(engine.store(), &engine, &live_snapshots, steps_run)
}

#[must_use]
pub fn run_loaded_scenario_with_trail(
    scenario: &LoadedScenario,
    files: &FilesPower,
    trail_relative_path: &str,
    validators: ValidatorRegistry,
) -> ScenarioOutcome {
    let unsupported = preflight(scenario, &validators);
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
    let (live_snapshots, steps_run, engine) = match execute_steps(scenario, store, validators) {
        Ok(res) => res,
        Err(outcome) => return outcome,
    };
    let reopened = match open_existing_granted_store(files, trail_relative_path) {
        Ok(s) => s,
        Err(detail) => {
            return ScenarioOutcome::ReplayMismatch {
                diffs: vec![ReplayDiff { detail }],
            };
        }
    };
    verify_replay(&reopened, &engine, &live_snapshots, steps_run)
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

type ExecOutput = (
    BTreeMap<CaseId, CaseSnapshot>,
    usize,
    Engine<SqliteTrailStore, ManualClock>,
);

fn execute_steps(
    scenario: &LoadedScenario,
    store: SqliteTrailStore,
    validators: ValidatorRegistry,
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
    let mut state = StepState {
        aliases: BTreeMap::new(),
        consumed: BTreeMap::new(),
    };
    let mut all_entries: Vec<Entry> = Vec::new();
    for (idx, step) in scenario.steps.iter().enumerate() {
        let mut result = run_single_input(&mut engine, &step.input, &mut state.aliases);
        finish_step_effects((idx, step, scenario), &mut engine, &mut result, &mut state)?;
        all_entries.extend(result.entries.iter().cloned());
        let view = RunView {
            engine: &engine,
            aliases: &state.aliases,
            all_entries: &all_entries,
        };
        let failures = check_step_expect(idx, step, &result, &view);
        if !failures.is_empty() {
            return Err(ScenarioOutcome::Failed { failures });
        }
    }
    let snapshots = engine.snapshots();
    Ok((snapshots, scenario.steps.len(), engine))
}

struct StepState {
    aliases: BTreeMap<String, String>,
    consumed: BTreeMap<RoleName, Vec<bool>>,
}

fn finish_step_effects(
    (idx, step, scenario): (usize, &ScenarioStep, &LoadedScenario),
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    result: &mut StepResult,
    state: &mut StepState,
) -> Result<(), ScenarioOutcome> {
    if !result.ok {
        return Ok(());
    }
    if !step.binds.is_empty() {
        drop(resolve_step_binds(
            &step.binds,
            &result.entries,
            &mut state.aliases,
        ));
    }
    let expects_err = step
        .expect
        .as_ref()
        .and_then(|e| e.result.as_ref())
        .and_then(|r| r.ok)
        == Some(false);
    if !expects_err {
        let drained = drain_world_seats(idx, scenario, engine, &state.aliases, &mut state.consumed)
            .map_err(|f| ScenarioOutcome::Failed { failures: vec![f] })?;
        result.entries.extend(drained);
    }
    if !step.binds.is_empty() {
        let unresolved = resolve_step_binds(&step.binds, &result.entries, &mut state.aliases);
        if !unresolved.is_empty() {
            let failures = unresolved
                .into_iter()
                .map(|(n, msg)| ScenarioFailure::new(idx, format!("bind.{n}"), msg))
                .collect();
            return Err(ScenarioOutcome::Failed { failures });
        }
    }
    Ok(())
}

struct RunView<'a> {
    engine: &'a Engine<SqliteTrailStore, ManualClock>,
    aliases: &'a BTreeMap<String, String>,
    all_entries: &'a [Entry],
}

fn run_single_input(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    input: &ScenarioInput,
    aliases: &mut BTreeMap<String, String>,
) -> StepResult {
    if let Some(res) = run_t5a_input(engine, input, aliases) {
        return res;
    }
    match input {
        ScenarioInput::CheckEvent {
            check,
            args,
            outcome,
            hint,
        } => {
            let resolved = substitute_data_map(args, aliases);
            match engine.observe_check(check, &resolved, *outcome, hint.as_deref()) {
                Ok(entries) => StepResult::ok(entries),
                Err(err) => StepResult::err(&err),
            }
        }
        ScenarioInput::ClockAt(ts) => {
            engine.clock_mut().set(*ts);
            StepResult::ok(Vec::new())
        }
        ScenarioInput::ClockAdvanceMs(ms) => match engine.clock_mut().advance_ms(*ms) {
            Ok(_) => StepResult::ok(Vec::new()),
            Err(err) => StepResult::custom_err("CLOCK_ERROR", err.to_string()),
        },
        ScenarioInput::Cancel { case_alias, reason } => {
            run_cancel_input(engine, case_alias, reason, aliases)
        }
        ScenarioInput::Unsupported { kind } => {
            StepResult::custom_err("UNSUPPORTED", format!("unsupported input {kind}"))
        }
        ScenarioInput::Open { .. }
        | ScenarioInput::BindSeat { .. }
        | ScenarioInput::CloseSeat { .. }
        | ScenarioInput::RoleAvailability { .. }
        | ScenarioInput::Answer { .. }
        | ScenarioInput::Message { .. } => {
            StepResult::custom_err("UNSUPPORTED", "handled by run_t5a_input")
        }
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
    check_t5a_expects(idx, expect, view.engine, view.aliases, &mut failures);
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
    failures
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

fn verify_replay(
    store: &dyn TrailStore,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    live: &BTreeMap<CaseId, CaseSnapshot>,
    steps_run: usize,
) -> ScenarioOutcome {
    let replayed = match replay_from_store(store, engine.validators()) {
        Ok(world) => world,
        Err(err) => {
            return ScenarioOutcome::ReplayMismatch {
                diffs: vec![ReplayDiff {
                    detail: format!("replay failed: {err}"),
                }],
            };
        }
    };
    let mut diffs = Vec::new();
    for (id, live_snap) in live {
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
        if !live.contains_key(id) {
            diffs.push(ReplayDiff {
                detail: format!("unexpected extra case {id} after replay"),
            });
        }
    }
    verify_t5a_replay(engine, &replayed, &mut diffs);
    if diffs.is_empty() {
        ScenarioOutcome::Passed { steps_run }
    } else {
        ScenarioOutcome::ReplayMismatch { diffs }
    }
}

pub(super) fn resolve_case_alias(
    alias_ref: &str,
    aliases: &BTreeMap<String, String>,
) -> Option<CaseId> {
    let name = alias_ref.strip_prefix('$')?;
    let raw_id = aliases.get(name)?;
    CaseId::new(raw_id).ok()
}

pub(super) fn substitute_data_map(data: &DataMap, aliases: &BTreeMap<String, String>) -> DataMap {
    data.iter()
        .map(|(k, v)| (k.clone(), substitute_aliases(v, aliases)))
        .collect()
}

pub(super) fn data_map_value(data: &DataMap) -> Value {
    let mut map = Map::new();
    for (k, v) in data {
        map.insert(k.clone(), v.clone());
    }
    Value::Object(map)
}
