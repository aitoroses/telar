use super::actions::{ActionCalls, drain_world_actions};
use super::evaluators::RunEvaluators;
use super::moves::prepare_moves;
use super::observers::{ObservedFailed, drain_world_observers};
use super::preflight::{UnsupportedFeature, admit_check_literals, preflight};
use super::t5a::{
    check_t5a_expects, drain_world_seats, resolve_step_binds, run_t5a_input, verify_t5a_replay,
};
use crate::loader::{
    AwaitedCheckExpect, FieldProblemExpect, LiveInput, LoadedScenario, ResultExpect, ScenarioInput,
    ScenarioStep, StepBind, StepExpect, TrailExpect, TrailScope, ValidationIssue, WorldExpect,
};
use crate::matcher::{
    entry_to_match_value, matches_subset, substitute_aliases, substitute_exact_aliases,
};
use crate::plugin::{PluginError, PluginHost, PluginSet, StdioSendGate};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use telar_core::case::{
    AwaitedCheck, CaseSnapshot, CheckOutcome, Engine, EngineError, ReplayedWorld,
};
use telar_core::protocol::{
    CaseId, CheckId, DataMap, FieldProblem, InstallationSpec, Namespace, NamespacedName, RoleName,
    ValidatorRegistry, canonicalize_json, data_map_to_value,
};
use telar_core::trail::{
    Entry, Evidence, ExtensionObservation, ExtensionOutcome, ExtensionPoint, Fact,
    MemoryTrailStore, StepIndex, StoredEntry, TrailStore,
};
use telar_core::world::{Clock, EvaluatorRegistry, ManualClock, SendGate, TimestampMs};
use telar_powers::files::FilesPower;
use telar_std::host::{SourceInstance, poll_source};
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
    fields: Vec<FieldProblem>,
    entries: Vec<Entry>,
    extensions: BTreeMap<NamespacedName, Value>,
}

impl StepResult {
    pub(super) const fn ok(entries: Vec<Entry>) -> Self {
        Self {
            ok: true,
            code: None,
            reason: None,
            fields: Vec::new(),
            entries,
            extensions: BTreeMap::new(),
        }
    }

    pub(super) fn err(err: &EngineError) -> Self {
        let entries = if let EngineError::BoundReached { entries, .. } = err {
            entries.clone()
        } else {
            Vec::new()
        };
        let fields = if let EngineError::InvalidAnswerShape { problems, .. } = err {
            problems.iter().cloned().collect()
        } else {
            Vec::new()
        };
        Self {
            ok: false,
            code: Some(err.code().to_owned()),
            reason: Some(err.to_string()),
            fields,
            entries,
            extensions: BTreeMap::new(),
        }
    }

    pub(super) fn from_res(res: Result<Vec<Entry>, EngineError>) -> Self {
        match res {
            Ok(entries) => Self::ok(entries),
            Err(err) => Self::err(&err),
        }
    }

    pub(super) fn custom_err(code: &str, reason: impl Into<String>) -> Self {
        Self::fail(code, reason)
    }

    pub(super) fn custom_err_with_fields(
        code: &str,
        reason: impl Into<String>,
        fields: Vec<FieldProblem>,
    ) -> Self {
        Self {
            ok: false,
            code: Some(code.to_owned()),
            reason: Some(reason.into()),
            fields,
            entries: Vec::new(),
            extensions: BTreeMap::new(),
        }
    }

    fn fail(code: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            ok: false,
            code: Some(code.into()),
            reason: Some(reason.into()),
            fields: Vec::new(),
            entries: Vec::new(),
            extensions: BTreeMap::new(),
        }
    }
}

#[derive(Debug)]
pub struct RunOptions<'a> {
    pub validators: ValidatorRegistry,
    pub evaluators: EvaluatorRegistry,
    pub plugins: Option<&'a PluginSet>,
    pub trail: Option<(&'a FilesPower, &'a str)>,
}

impl<'a> RunOptions<'a> {
    #[must_use]
    pub const fn in_memory(validators: ValidatorRegistry) -> Self {
        Self {
            validators,
            evaluators: EvaluatorRegistry::new(),
            plugins: None,
            trail: None,
        }
    }

    #[must_use]
    pub fn with_evaluators(mut self, evaluators: EvaluatorRegistry) -> Self {
        self.evaluators = evaluators;
        self
    }

    #[must_use]
    pub const fn with_plugins(mut self, plugins: Option<&'a PluginSet>) -> Self {
        self.plugins = plugins;
        self
    }

    #[must_use]
    pub const fn with_trail(mut self, files: &'a FilesPower, relative_path: &'a str) -> Self {
        self.trail = Some((files, relative_path));
        self
    }
}

fn refuse_before_play(
    scenario: &LoadedScenario,
    (validators, evaluators): (&ValidatorRegistry, &EvaluatorRegistry),
    namespaces: &BTreeSet<Namespace>,
) -> Option<ScenarioOutcome> {
    let errors = admit_check_literals(scenario.spec.cases(), evaluators);
    if !errors.is_empty() {
        return Some(ScenarioOutcome::Invalid { errors });
    }
    let reasons = preflight(scenario, (validators, evaluators), namespaces);
    (!reasons.is_empty()).then_some(ScenarioOutcome::Unsupported { reasons })
}

fn play(scenario: &LoadedScenario, options: RunOptions<'_>) -> Result<ExecOutput, ScenarioOutcome> {
    let RunOptions {
        validators,
        evaluators,
        plugins,
        trail,
    } = options;
    let namespaces = plugins.map_or_else(BTreeSet::new, PluginSet::namespaces);
    if let Some(refused) = refuse_before_play(scenario, (&validators, &evaluators), &namespaces) {
        return Err(refused);
    }
    let store = match trail {
        Some((files, rel)) => open_granted_store(files, rel),
        None => SqliteTrailStore::open_in_memory().map_err(|err| err.to_string()),
    };
    let store = store.map_err(|detail| ScenarioOutcome::Failed {
        failures: vec![ScenarioFailure::new(0, "store", detail)],
    })?;
    execute_steps(scenario, store, (validators, evaluators), plugins)
}

#[must_use]
pub fn run_loaded_scenario(scenario: &LoadedScenario, options: RunOptions<'_>) -> ScenarioOutcome {
    run_loaded_scenario_then(scenario, options, |_| ()).0
}

pub fn run_loaded_scenario_then<T>(
    scenario: &LoadedScenario,
    options: RunOptions<'_>,
    after: impl FnOnce(&SqliteTrailStore) -> T,
) -> (ScenarioOutcome, Option<T>) {
    let trail = options.trail;
    let live = match play(scenario, options) {
        Ok(res) => res,
        Err(outcome) => return (outcome, None),
    };
    let reopened = match trail.map(|(files, rel)| open_existing_granted_store(files, rel)) {
        Some(Ok(store)) => Some(store),
        Some(Err(detail)) => {
            let diffs = vec![ReplayDiff { detail }];
            return (ScenarioOutcome::ReplayMismatch { diffs }, None);
        }
        None => None,
    };
    let store = reopened.as_ref().unwrap_or_else(|| live.engine.store());
    let outcome = verify_replay(store, &live.engine, &live.baseline, live.steps_run);
    let inspected = matches!(outcome, ScenarioOutcome::Passed { .. }).then(|| after(store));
    (outcome, inspected)
}

#[derive(Debug, Clone)]
pub struct SeedTrail {
    pub trail: MemoryTrailStore,
    pub entries: Vec<Entry>,
    pub now: TimestampMs,
}

pub fn seed_trail(
    scenario: &LoadedScenario,
    options: RunOptions<'_>,
) -> Result<SeedTrail, ScenarioOutcome> {
    let mut live = play(
        scenario,
        RunOptions {
            trail: None,
            ..options
        },
    )?;
    let store = live.engine.store();
    let outcome = verify_replay(store, &live.engine, &live.baseline, live.steps_run);
    if !matches!(outcome, ScenarioOutcome::Passed { .. }) {
        return Err(outcome);
    }
    let failed = |detail: String| ScenarioOutcome::Failed {
        failures: vec![ScenarioFailure::new(0, "store", detail)],
    };
    let artifacts = store
        .read_spec_artifacts()
        .map_err(|err| failed(err.to_string()))?;
    let rules = store
        .read_rules_artifacts()
        .map_err(|err| failed(err.to_string()))?;
    let stored = store.read_all().map_err(|err| failed(err.to_string()))?;
    let checked = stored.iter().cloned().map(StoredEntry::check);
    let entries = checked.collect::<Result<_, _>>();
    Ok(SeedTrail {
        trail: MemoryTrailStore::from_parts(artifacts, stored).with_rules_artifacts(rules),
        entries: entries.map_err(|err| failed(err.to_string()))?,
        now: live.engine.clock_mut().now_utc_ms(),
    })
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveWorld {
    pub cases: BTreeMap<CaseId, CaseSnapshot>,
    pub extensions: BTreeMap<StepIndex, ExtensionObservation>,
}

struct ExecOutput {
    baseline: LiveWorld,
    steps_run: usize,
    engine: Engine<SqliteTrailStore, ManualClock>,
}

struct StepCtx<'a> {
    engine: &'a mut Engine<SqliteTrailStore, ManualClock>,
    aliases: &'a mut BTreeMap<String, String>,
    plugins: &'a Rc<RefCell<PluginHost>>,
    scenario_config: Option<&'a Value>,
}

fn start_engine(
    scenario: &LoadedScenario,
    store: SqliteTrailStore,
    (validators, evaluators): (ValidatorRegistry, EvaluatorRegistry),
    plugin_host: &Rc<RefCell<PluginHost>>,
) -> Result<Engine<SqliteTrailStore, ManualClock>, ScenarioOutcome> {
    let fail = |at: &str, message: String| ScenarioOutcome::Failed {
        failures: vec![ScenarioFailure::new(0, at, message)],
    };
    let send_gate = match scenario.spec.cases().hooks().send.clone() {
        None => None,
        Some(hook) => {
            let gate = StdioSendGate::from_host(hook, Rc::clone(plugin_host))
                .map_err(|err| fail("send_hook", err.to_string()))?;
            let boxed: Box<dyn SendGate> = Box::new(gate);
            Some(boxed)
        }
    };
    let run_evaluators = RunEvaluators::new(evaluators, Rc::clone(plugin_host));
    Engine::new(
        scenario.spec.clone(),
        store,
        ManualClock::new(scenario.world.clock_start),
        validators,
        (Box::new(run_evaluators), send_gate),
    )
    .map_err(|err| fail("engine.init", err.to_string()))
}

fn execute_steps(
    scenario: &LoadedScenario,
    store: SqliteTrailStore,
    (validators, evaluators): (ValidatorRegistry, EvaluatorRegistry),
    plugins: Option<&PluginSet>,
) -> Result<ExecOutput, ScenarioOutcome> {
    let plugin_host = Rc::new(RefCell::new(PluginHost::new(plugins)));
    let mut engine = start_engine(scenario, store, (validators, evaluators), &plugin_host)?;
    let mut state = StepState {
        aliases: BTreeMap::new(),
        consumed: BTreeMap::new(),
        action_calls: ActionCalls::new(),
        observed_failed: ObservedFailed::new(),
    };
    let mut all_entries: Vec<Entry> = Vec::new();
    for (idx, step) in scenario.steps.iter().enumerate() {
        let mut ctx = StepCtx {
            engine: &mut engine,
            aliases: &mut state.aliases,
            plugins: &plugin_host,
            scenario_config: scenario.config.as_ref(),
        };
        let mut result = run_single_input(idx, &step.input, &mut ctx)?;
        finish_step_effects(
            (idx, step, scenario),
            &mut engine,
            &plugin_host,
            &mut result,
            &mut state,
        )?;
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
    plugin_host.borrow_mut().shutdown().map_err(|err| {
        let f = ScenarioFailure::new(scenario.steps.len(), "plugin.shutdown", err.to_string());
        ScenarioOutcome::Failed { failures: vec![f] }
    })?;
    let baseline = LiveWorld {
        cases: engine.snapshots(),
        extensions: engine.extension_observations().clone(),
    };
    Ok(ExecOutput {
        baseline,
        steps_run: scenario.steps.len(),
        engine,
    })
}

struct StepState {
    aliases: BTreeMap<String, String>,
    consumed: BTreeMap<RoleName, Vec<bool>>,
    action_calls: ActionCalls,
    observed_failed: ObservedFailed,
}

fn finish_step_effects(
    (idx, step, scenario): (usize, &ScenarioStep, &LoadedScenario),
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    plugins: &Rc<RefCell<PluginHost>>,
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
        let failed = |f| ScenarioOutcome::Failed { failures: vec![f] };
        let drained = drain_world_seats(idx, scenario, engine, &state.aliases, &mut state.consumed)
            .map_err(failed)?;
        result.entries.extend(drained);
        loop {
            let observed =
                drain_world_observers(idx, scenario, engine, plugins, &mut state.observed_failed)
                    .map_err(failed)?;
            let paid = drain_world_actions(idx, scenario, engine, plugins, &mut state.action_calls)
                .map_err(failed)?;
            if observed.is_empty() && paid.is_empty() {
                break;
            }
            result.entries.extend(observed);
            result.entries.extend(paid);
            let replies =
                drain_world_seats(idx, scenario, engine, &state.aliases, &mut state.consumed)
                    .map_err(failed)?;
            result.entries.extend(replies);
        }
    }
    if !step.binds.is_empty() {
        apply_step_binds(idx, &step.binds, &result.entries, &mut state.aliases)?;
    }
    Ok(())
}

struct RunView<'a> {
    engine: &'a Engine<SqliteTrailStore, ManualClock>,
    aliases: &'a BTreeMap<String, String>,
    all_entries: &'a [Entry],
}

fn apply_step_binds(
    idx: usize,
    binds: &BTreeMap<String, StepBind>,
    entries: &[Entry],
    aliases: &mut BTreeMap<String, String>,
) -> Result<(), ScenarioOutcome> {
    let unresolved = resolve_step_binds(binds, entries, aliases);
    if unresolved.is_empty() {
        return Ok(());
    }
    let failures = unresolved
        .into_iter()
        .map(|(n, msg)| ScenarioFailure::new(idx, format!("bind.{n}"), msg))
        .collect();
    Err(ScenarioOutcome::Failed { failures })
}

fn run_check_event(
    ctx: &mut StepCtx<'_>,
    (check, args, outcome): (&CheckId, &DataMap, CheckOutcome),
    hint: Option<&str>,
    evidence: Option<&Evidence>,
) -> StepResult {
    let args = substitute_data_map(args, ctx.aliases);
    let observed = match evidence {
        Some(ev) => ctx
            .engine
            .observe_check_with_evidence(check, &args, outcome, Some(ev)),
        None => ctx.engine.observe_check(check, &args, outcome, hint),
    };
    observed.map_or_else(|e| StepResult::err(&e), StepResult::ok)
}

fn run_single_input(
    idx: usize,
    input: &ScenarioInput,
    ctx: &mut StepCtx<'_>,
) -> Result<StepResult, ScenarioOutcome> {
    if let Some(res) = run_t5a_input(ctx.engine, idx, input, ctx.aliases) {
        return Ok(res);
    }
    match input {
        ScenarioInput::CheckEvent {
            check,
            args,
            outcome,
            hint,
            evidence,
        } => Ok(run_check_event(
            ctx,
            (check, args, *outcome),
            hint.as_deref(),
            evidence.as_ref(),
        )),
        ScenarioInput::ClockAt(ts) => {
            ctx.engine.clock_mut().set(*ts);
            Ok(StepResult::from_res(ctx.engine.advance_clock()))
        }
        ScenarioInput::ClockAdvanceMs(ms) => Ok(match ctx.engine.clock_mut().advance_ms(*ms) {
            Ok(_) => StepResult::from_res(ctx.engine.advance_clock()),
            Err(e) => StepResult::fail("CLOCK_ERROR", e.to_string()),
        }),
        ScenarioInput::Cancel { case_alias, reason } => {
            Ok(run_cancel_input(ctx, case_alias, reason))
        }
        ScenarioInput::Adopt { spec } => Ok(run_adopt_input(ctx, spec)),
        ScenarioInput::SourcePoll { instance } => Ok(run_source_poll(ctx, instance)),
        ScenarioInput::Open { .. }
        | ScenarioInput::BindSeat { .. }
        | ScenarioInput::CloseSeat { .. }
        | ScenarioInput::RunnerReport { .. }
        | ScenarioInput::RoleAvailability { .. }
        | ScenarioInput::Answer { .. }
        | ScenarioInput::Read { .. }
        | ScenarioInput::Message { .. }
        | ScenarioInput::Wait { .. }
        | ScenarioInput::Withdraw { .. } => {
            Ok(StepResult::fail("UNSUPPORTED", "handled by run_t5a_input"))
        }
        ScenarioInput::Extension { kind, payload } => run_extension_input(idx, kind, payload, ctx),
        ScenarioInput::Unsupported { kind } => Ok(StepResult::fail(
            "UNSUPPORTED",
            format!("unsupported input {kind}"),
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRefusal {
    pub code: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveOutcome {
    Accepted,
    BoundReached { reason: String },
    Refused(LiveRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveApplied {
    pub entries: Vec<Entry>,
    pub outcome: LiveOutcome,
}

pub fn apply_live_input(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    input: &LiveInput,
    plugins: &Rc<RefCell<PluginHost>>,
) -> LiveApplied {
    let stored = match engine.store().read_all() {
        Ok(stored) => stored,
        Err(err) => {
            return LiveApplied {
                entries: Vec::new(),
                outcome: LiveOutcome::Refused(LiveRefusal {
                    code: String::from("TRAIL_ERROR"),
                    reason: err.to_string(),
                }),
            };
        }
    };
    let floor = stored
        .last()
        .map(|row| TimestampMs::new(row.at_ms.saturating_add(1)));
    let mut aliases = live_ids(engine, stored);
    let clamped;
    let scenario_input = match (input.input(), floor) {
        (ScenarioInput::ClockAt(at), Some(floor)) if *at < floor => {
            clamped = ScenarioInput::ClockAt(floor);
            &clamped
        }
        (other, _) => other,
    };
    let mut ctx = StepCtx {
        engine,
        aliases: &mut aliases,
        plugins,
        scenario_config: None,
    };
    let result = run_single_input(0, scenario_input, &mut ctx)
        .unwrap_or_else(|outcome| StepResult::fail("INTERNAL", format!("{outcome:?}")));
    let code = result.code.unwrap_or_default();
    let reason = result.reason.unwrap_or_default();
    let outcome = if result.ok {
        LiveOutcome::Accepted
    } else if code == "BOUND_REACHED" && !result.entries.is_empty() {
        LiveOutcome::BoundReached { reason }
    } else {
        LiveOutcome::Refused(LiveRefusal { code, reason })
    };
    LiveApplied {
        entries: result.entries,
        outcome,
    }
}

fn live_ids(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    stored: Vec<StoredEntry>,
) -> BTreeMap<String, String> {
    let message_ids = stored
        .into_iter()
        .filter_map(|row| row.check().ok())
        .filter(|entry| matches!(entry.fact(), Fact::MessageRecorded { .. }))
        .map(|entry| entry.id().as_str().to_owned());
    let case_ids = engine
        .snapshots()
        .into_keys()
        .map(|id| id.as_str().to_owned());
    let seat_ids = engine.seats().keys().map(|id| id.as_str().to_owned());
    case_ids
        .chain(seat_ids)
        .chain(message_ids)
        .map(|id| (id.clone(), id))
        .collect()
}

fn run_extension_input(
    idx: usize,
    kind: &NamespacedName,
    payload: &Value,
    ctx: &mut StepCtx<'_>,
) -> Result<StepResult, ScenarioOutcome> {
    let resolved_input = substitute_aliases(payload, ctx.aliases);
    let Some(step_idx) = StepIndex::from_usize(idx) else {
        return Err(ScenarioOutcome::Failed {
            failures: vec![ScenarioFailure::new(
                idx,
                "plugin",
                "step index exceeds safe JSON integer range",
            )],
        });
    };
    let point = ExtensionPoint::Input(kind.clone());
    let invoked =
        ctx.plugins
            .borrow_mut()
            .invoke(step_idx, point, &resolved_input, ctx.scenario_config);
    match invoked {
        Ok((plugin_name, obs)) => {
            let outcome = obs.outcome().clone();
            match ctx
                .engine
                .record_extension_observation(obs, Some(plugin_name))
            {
                Ok(entry) => Ok(match outcome {
                    ExtensionOutcome::Answer(ext) => StepResult {
                        ok: true,
                        code: None,
                        reason: None,
                        fields: Vec::new(),
                        entries: vec![entry],
                        extensions: ext.entries().clone(),
                    },
                    ExtensionOutcome::Error { code, message } => StepResult {
                        ok: false,
                        code: Some(code),
                        reason: Some(message),
                        fields: Vec::new(),
                        entries: vec![entry],
                        extensions: BTreeMap::new(),
                    },
                }),
                Err(err) => Ok(StepResult::err(&err)),
            }
        }
        Err(err) => Err(ScenarioOutcome::Failed {
            failures: vec![ScenarioFailure::new(idx, "plugin", err.to_string())],
        }),
    }
}

fn run_adopt_input(ctx: &mut StepCtx<'_>, spec: &InstallationSpec) -> StepResult {
    if let Err(err) = ctx.engine.plan_adoption(spec) {
        return StepResult::err(&err);
    }
    let mut gate: Option<Box<dyn SendGate>> = None;
    if let Some(hook) = &spec.cases().hooks().send
        && spec.cases().hooks().send != ctx.engine.cases_spec().hooks().send
    {
        match StdioSendGate::from_host(hook.clone(), Rc::clone(ctx.plugins)) {
            Ok(stdio) => gate = Some(Box::new(stdio)),
            Err(err) => return StepResult::custom_err("PLUGIN_REQUIRED", err.to_string()),
        }
    }
    let mut entries = match ctx.engine.adopt_spec(spec.clone(), gate) {
        Ok(entries) => entries,
        Err(err) => return StepResult::err(&err),
    };
    loop {
        let prepared = prepare_moves(ctx.engine, ctx.plugins, ctx.engine.cases_spec());
        if prepared.moves.is_empty() {
            break;
        }
        match ctx.engine.move_cases(&prepared.moves) {
            Ok(moved) if moved.is_empty() => break,
            Ok(moved) => entries.extend(moved),
            Err(err) => return StepResult::err(&err),
        }
    }
    match ctx.engine.advance_slot_waiters() {
        Ok(advanced) => entries.extend(advanced),
        Err(err) => return StepResult::err(&err),
    }
    StepResult::ok(entries)
}

fn run_source_poll(ctx: &mut StepCtx<'_>, instance: &SourceInstance) -> StepResult {
    let plugins = ctx.plugins;
    let poll = poll_source(ctx.engine, instance, |point, args| {
        plugins.borrow_mut().call_world(point, args).map_err(|e| {
            if let PluginError::Reported { code, message }
            | PluginError::Refused { code, message, .. } = &e
            {
                format!("SOURCE_ERROR: {code}: {message}")
            } else {
                format!("SOURCE_ERROR: {point}: {e}")
            }
        })
    });
    let Some(problem) = poll.problems.first() else {
        return StepResult::ok(poll.entries);
    };
    let (code, reason) = problem
        .message
        .split_once(": ")
        .unwrap_or(("SOURCE_ERROR", problem.message.as_str()));
    let at = if problem.key.is_empty() {
        format!("sources.{}", instance.name)
    } else {
        format!("sources.{}: key {}", instance.name, problem.key)
    };
    StepResult {
        ok: false,
        code: Some(code.to_owned()),
        reason: Some(format!("{at}: {reason}")),
        fields: Vec::new(),
        entries: poll.entries,
        extensions: BTreeMap::new(),
    }
}

fn run_cancel_input(ctx: &mut StepCtx<'_>, case_alias: &str, reason: &str) -> StepResult {
    let Some(case_id) = resolve_case_alias(case_alias, ctx.aliases) else {
        return StepResult {
            ok: false,
            code: Some(String::from("UNKNOWN_CASE")),
            reason: Some(format!("unbound case alias {case_alias}")),
            fields: Vec::new(),
            entries: Vec::new(),
            extensions: BTreeMap::new(),
        };
    };
    match ctx.engine.cancel_case(&case_id, reason.to_owned()) {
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
    if let Some(want_fields) = &exp.fields
        && !field_problems_match_exact(want_fields, &actual.fields)
    {
        failures.push(ScenarioFailure::new(
            idx,
            "result.fields",
            format!("expected fields {want_fields:?}, got {:?}", actual.fields),
        ));
    }
}

fn field_problems_match_exact(want: &[FieldProblemExpect], actual: &[FieldProblem]) -> bool {
    if want.len() != actual.len() {
        return false;
    }
    let mut used = vec![false; actual.len()];
    match_fields_rec(want, actual, &mut used)
}

fn match_fields_rec(
    want: &[FieldProblemExpect],
    actual: &[FieldProblem],
    used: &mut [bool],
) -> bool {
    let Some((head, tail)) = want.split_first() else {
        return true;
    };
    for (idx, act) in actual.iter().enumerate() {
        if used.get(idx).copied().unwrap_or(true) || !one_field_matches(head, act) {
            continue;
        }
        if let Some(slot) = used.get_mut(idx) {
            *slot = true;
        }
        if match_fields_rec(tail, actual, used) {
            return true;
        }
        if let Some(slot) = used.get_mut(idx) {
            *slot = false;
        }
    }
    false
}

fn one_field_matches(want: &FieldProblemExpect, actual: &FieldProblem) -> bool {
    want.path == actual.path.as_str()
        && want.code == actual.code.to_string()
        && want.fix.as_deref().is_none_or(|f| actual.fix.as_str() == f)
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
                let actual_val = data_map_to_value(snap.data());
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
                canonicalize_json(&data_map_to_value(a.args())).unwrap_or_default(),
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
pub fn compare_replayed_world(live: &LiveWorld, replayed: &ReplayedWorld) -> Vec<ReplayDiff> {
    let mut diffs = Vec::new();
    for (id, live_snap) in &live.cases {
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
        if !live.cases.contains_key(id) {
            diffs.push(ReplayDiff {
                detail: format!("unexpected extra case {id} after replay"),
            });
        }
    }
    compare_extension_maps(
        &live.extensions,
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
    engine: &Engine<SqliteTrailStore, ManualClock>,
    live: &LiveWorld,
    steps_run: usize,
) -> ScenarioOutcome {
    let replayed = match engine.replay_store(store) {
        Ok(world) => world,
        Err(err) => {
            return ScenarioOutcome::ReplayMismatch {
                diffs: vec![ReplayDiff {
                    detail: format!("replay failed: {err}"),
                }],
            };
        }
    };
    let mut diffs = compare_replayed_world(live, &replayed);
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
        .map(|(k, v)| (k.clone(), substitute_exact_aliases(v, aliases)))
        .collect()
}
pub(super) fn data_map_value(data: &DataMap) -> Value {
    data_map_to_value(data)
}
