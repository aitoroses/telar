use super::home::{CliEnv, InstallationHome};
use super::plugins::{InstallationSource, load_plugins_from};
use super::refusal::{cli_refusal, render_refusal};
use super::seat_identity::{resolve_manual_seat_for_answer, resolve_seat_context};
use super::{Streams, default_evaluators, default_validators, grant_for_path};
use core::slice;
use serde_json::{Map, Value, json};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::thread;
use telar_core::case::{
    AdmittedAnswer, DebtSubject, Engine, EngineError, OpenDebt, ReadScope, answer_instructions,
};
use telar_core::protocol::{
    CaseId, CasesSpec, DataMap, ExactJson, FieldProblems, InstallationSpec, Instructions,
    JsonPointer, NamespacedName, RoleName, parse_exact_json,
};
use telar_core::seat::SeatId;
use telar_core::trail::{StoredSpecArtifact, TrailStore};
use telar_core::world::{
    Clock, GateError, GrantIssuer, ManualClock, PowerKind, SendGate, SendInput, SendVerdict,
    TimestampMs,
};
use telar_powers::clock::ClockPower;
use telar_powers::files::{GrantedSqlite, HeldLock};
use telar_powers::process::ExitCode;
use telar_scenario::plugin::{PluginHost, StdioSendGate};
use telar_scenario::runner::RunEvaluators;
use telar_std::host::{SeatAnswerError, admit_as_seat, gate_draft, resolve_seat_answer_target};
use telar_store::sqlite::SqliteTrailStore;

#[derive(Clone, Copy)]
pub(super) enum TrailMode {
    ReadOnly,
    ReadWrite,
    ReadWriteLazy,
    Inspect,
}

struct InspectGate;

impl SendGate for InspectGate {
    fn decide(
        &mut self,
        _input: &SendInput,
        _read: &ReadScope<'_>,
    ) -> Result<SendVerdict, GateError> {
        Err(GateError::Failed {
            message: String::from("an inspected trail sends nothing"),
        })
    }
}

fn mode_send_gate(
    mode: TrailMode,
    hook: Option<&NamespacedName>,
    plugins: &Rc<RefCell<PluginHost>>,
) -> Result<MaybeSendGate, GateError> {
    match mode {
        TrailMode::Inspect => Ok(hook.map(|_| -> Box<dyn SendGate> { Box::new(InspectGate) })),
        TrailMode::ReadOnly | TrailMode::ReadWrite | TrailMode::ReadWriteLazy => {
            build_send_gate(hook, plugins)
        }
    }
}

pub(super) struct OpenedTrail {
    pub engine: Engine<SqliteTrailStore, ManualClock>,
    pub plugins: Rc<RefCell<PluginHost>>,
    pub facts_replayed: u64,
    pub checkpoint_home: Option<InstallationHome>,
    pub persisted_checkpoint_seq: Cell<Option<u64>>,
    pub in_write: Cell<bool>,
    pub decoded_specs: DecodedSpecs,
}

#[derive(Default)]
pub(super) struct DecodedSpecs {
    rows: Vec<StoredSpecArtifact>,
    specs: Vec<Option<CasesSpec>>,
}

impl DecodedSpecs {
    fn lookup(&self) -> HashMap<&str, usize> {
        self.rows
            .iter()
            .zip(&self.specs)
            .enumerate()
            .filter(|(_, (_, spec))| spec.is_some())
            .map(|(index, (row, _))| (row.cases_hash.as_str(), index))
            .collect()
    }

    fn reusable(&self, index: usize, row: &StoredSpecArtifact) -> Option<CasesSpec> {
        let carried = self.rows.get(index)?;
        (carried.cases_hash == row.cases_hash && carried.canonical_json == row.canonical_json)
            .then(|| self.specs.get(index).cloned().flatten())
            .flatten()
    }
}

impl OpenedTrail {
    pub(super) fn begin_write(&self) -> Result<(), String> {
        lock_for_write(self.engine.store().handle())?;
        self.in_write.set(true);
        Ok(())
    }

    pub(super) fn ensure_write(&mut self, known_specs: &[CasesSpec]) -> Result<(), String> {
        if self.in_write.get() {
            return Ok(());
        }
        self.begin_write()?;
        self.sync_from_store(known_specs)
    }

    pub(super) fn commit_if_writing(&self) -> Result<(), String> {
        if !self.in_write.get() {
            return Ok(());
        }
        self.commit()
    }

    pub(super) fn commit(&self) -> Result<(), String> {
        self.engine
            .store()
            .handle()
            .commit_write()
            .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
        self.in_write.set(false);
        self.persist_checkpoint_if_needed();
        Ok(())
    }

    pub(super) fn rollback(&self) {
        drop(self.engine.store().handle().rollback_write());
        self.in_write.set(false);
    }

    pub(super) fn persist_checkpoint_if_needed(&self) {
        let Some(home) = &self.checkpoint_home else {
            return;
        };
        let head_seq = self.engine.last_seq();
        if head_seq == 0 || self.persisted_checkpoint_seq.get() == Some(head_seq) {
            return;
        }
        if let Ok(Some(checkpoint)) = self.engine.export_checkpoint()
            && home.write_engine_checkpoint(&checkpoint).is_ok()
        {
            self.persisted_checkpoint_seq.set(Some(head_seq));
        }
    }

    pub(super) fn watch_state(&self) -> Result<(i64, u64), String> {
        self.engine
            .store()
            .watch_state()
            .map_err(|err| format!("TRAIL_ERROR: {err}"))
    }

    pub(super) fn sync_from_store(&mut self, known_specs: &[CasesSpec]) -> Result<(), String> {
        let plugins = Rc::clone(&self.plugins);
        let latest = self
            .engine
            .sync_from_store(known_specs, |hook: Option<&NamespacedName>| {
                build_send_gate(hook, &plugins)
            })
            .map_err(|err| open_engine_err(&err))?;
        self.facts_replayed = self.engine.facts_replayed();
        if let Some(last_at) = latest {
            self.advance_to_wall(&live_clock(None)?, Some(last_at));
        }
        Ok(())
    }

    pub(super) fn advance_to_wall(&mut self, wall: &dyn Clock, floor: Option<TimestampMs>) {
        let current = self.engine.clock_mut().now_utc_ms().as_i64();
        let floor = floor.map_or(current, TimestampMs::as_i64).saturating_add(1);
        let next = wall.now_utc_ms().as_i64().max(floor).max(current);
        self.engine.clock_mut().set(TimestampMs::new(next));
    }
}

pub(super) fn live_clock(last_at_ms: Option<i64>) -> Result<ManualClock, String> {
    let grant = GrantIssuer::new(vec![PowerKind::Clock])
        .issue(PowerKind::Clock)
        .map_err(|err| err.to_string())?;
    let wall = ClockPower::from_grant(grant)
        .map_err(|err| err.to_string())?
        .now_utc_ms()
        .as_i64();
    let floor = last_at_ms.map_or(wall, |at| at.saturating_add(1));
    Ok(ManualClock::new(TimestampMs::new(wall.max(floor))))
}

pub(super) fn lock_for_write(db: &GrantedSqlite) -> Result<(), String> {
    db.begin_write()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))
}

pub(super) type MaybeSendGate = Option<Box<dyn SendGate>>;

pub(super) fn build_send_gate(
    hook: Option<&NamespacedName>,
    plugins: &Rc<RefCell<PluginHost>>,
) -> Result<MaybeSendGate, GateError> {
    let Some(hook) = hook else {
        return Ok(None);
    };
    let gate = StdioSendGate::from_host(hook.clone(), Rc::clone(plugins))?;
    let gate: Box<dyn SendGate> = Box::new(gate);
    Ok(Some(gate))
}

pub(super) fn send_gate_for_spec(
    spec: &InstallationSpec,
    plugins: &Rc<RefCell<PluginHost>>,
) -> Result<MaybeSendGate, String> {
    build_send_gate(spec.cases().hooks().send.as_ref(), plugins)
        .map_err(|err| format!("PLUGIN_REQUIRED: {err}"))
}

pub(super) fn open_home_trail(
    home: &InstallationHome,
    mode: TrailMode,
) -> Result<OpenedTrail, String> {
    if !home.has_trail() {
        return Err(render_refusal(&cli_refusal(
            "NO_SEAT",
            format!(
                "installation {} has no trail at {}",
                home.name,
                home.trail_path().display()
            ),
            "Run `telar host --once` in the configuration's directory, or set TELAR_SEAT=<instance>/<seat>.",
        )));
    }
    let config_dir = home.read_config_dir()?;
    let source = config_dir
        .as_deref()
        .map_or(InstallationSource::None, InstallationSource::Dir);
    open_trail_from(home, mode, source)
}

pub(super) fn open_seat_trail(
    home: &InstallationHome,
    seat: &str,
    mode: TrailMode,
) -> Result<OpenedTrail, String> {
    if !home.has_trail() {
        return Err(render_refusal(&cli_refusal(
            "UNKNOWN_SEAT",
            format!(
                "TELAR_SEAT names seat {seat} of installation {}, which has no trail at {}",
                home.name,
                home.trail_path().display()
            ),
            "Use the TELAR_SEAT the host gave this seat, or run `telar host` once in the configuration's directory to create the installation's home.",
        )));
    }
    let config_dir = home.read_config_dir()?;
    let source = config_dir
        .as_deref()
        .map_or(InstallationSource::None, InstallationSource::Dir);
    open_trail_from(home, mode, source)
}

pub(super) fn open_trail_from(
    home: &InstallationHome,
    mode: TrailMode,
    source: InstallationSource<'_>,
) -> Result<OpenedTrail, String> {
    let plugins = plugin_host_from(source)?;
    open_trail_with(home, mode, plugins, None)
}

pub(super) fn open_inspect_reusing(
    home: &InstallationHome,
    reuse: Option<&DecodedSpecs>,
) -> Result<OpenedTrail, String> {
    let plugins = plugin_host_from(InstallationSource::None)?;
    let none = DecodedSpecs::default();
    open_trail_decoded(
        home,
        TrailMode::Inspect,
        plugins,
        (None, reuse.unwrap_or(&none)),
    )
}

pub(super) fn open_trail_with(
    home: &InstallationHome,
    mode: TrailMode,
    plugins: Rc<RefCell<PluginHost>>,
    live: Option<&InstallationSpec>,
) -> Result<OpenedTrail, String> {
    open_trail_decoded(home, mode, plugins, (live, &DecodedSpecs::default()))
}

fn open_trail_decoded(
    home: &InstallationHome,
    mode: TrailMode,
    plugins: Rc<RefCell<PluginHost>>,
    (live, reuse): (Option<&InstallationSpec>, &DecodedSpecs),
) -> Result<OpenedTrail, String> {
    let checkpoint_home =
        matches!(mode, TrailMode::ReadWrite | TrailMode::ReadWriteLazy).then(|| home.clone());
    let (engine, persisted_checkpoint_seq, decoded_specs) =
        open_engine_with_checkpoint(home, mode, &plugins, (live, reuse))?;
    let engine =
        engine.with_role_bindings(live.map_or_default(|spec| spec.roster().bindings.clone()));
    let facts_replayed = engine.facts_replayed();
    #[cfg(test)]
    super::case_view_test::note_engine_replayed(facts_replayed);
    Ok(OpenedTrail {
        engine,
        plugins,
        facts_replayed,
        checkpoint_home,
        persisted_checkpoint_seq: Cell::new(persisted_checkpoint_seq),
        in_write: Cell::new(matches!(mode, TrailMode::ReadWrite)),
        decoded_specs,
    })
}

pub(super) fn decode_specs_parallel(artifacts: &[StoredSpecArtifact]) -> Vec<CasesSpec> {
    decode_rows(artifacts, &DecodedSpecs::default())
        .into_iter()
        .flatten()
        .collect()
}

fn decode_rows(artifacts: &[StoredSpecArtifact], reuse: &DecodedSpecs) -> Vec<Option<CasesSpec>> {
    if artifacts.len() <= 2 {
        return Vec::new();
    }
    let carried = reuse.lookup();
    let carried_spec = |raw: &StoredSpecArtifact| {
        carried
            .get(raw.cases_hash.as_str())
            .and_then(|&at| reuse.reusable(at, raw))
    };
    let decode = |raw: &StoredSpecArtifact| {
        if let Some(spec) = carried_spec(raw) {
            return Some(spec);
        }
        let checked = raw.clone().check().ok()?;
        CasesSpec::from_canonical_json(checked.canonical_json()).ok()
    };
    let workers = thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .clamp(1, 8)
        .min(artifacts.len());
    if workers == 1 {
        return Vec::new();
    }
    #[cfg(test)]
    super::case_view_test::note_spec_decodes(
        artifacts
            .iter()
            .filter(|raw| carried_spec(raw).is_none())
            .count(),
    );
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in artifacts.chunks(artifacts.len().div_ceil(workers)) {
            let decode = &decode;
            if let Ok(handle) = thread::Builder::new()
                .spawn_scoped(scope, move || chunk.iter().map(decode).collect::<Vec<_>>())
            {
                handles.push(handle);
            }
        }
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

type OpenedEngine = (
    Engine<SqliteTrailStore, ManualClock>,
    Option<u64>,
    DecodedSpecs,
);

fn open_engine_with_checkpoint(
    home: &InstallationHome,
    mode: TrailMode,
    plugins: &Rc<RefCell<PluginHost>>,
    (live, reuse): (Option<&InstallationSpec>, &DecodedSpecs),
) -> Result<OpenedEngine, String> {
    let trail_path = home.trail_path_str()?;
    let (mut store, clock, known) = open_trail_store(&trail_path, mode, live)?;
    let (prepared, decoded) = if matches!(mode, TrailMode::Inspect) && known.is_empty() {
        prepare_specs(&store, reuse)
    } else {
        (None, DecodedSpecs::default())
    };
    let known = prepared.as_deref().unwrap_or(known);
    let evaluators = || Box::new(RunEvaluators::new(default_evaluators(), Rc::clone(plugins)));
    let gate = |hook: Option<&NamespacedName>| mode_send_gate(mode, hook, plugins);
    if let Some(ckpt) = home.read_engine_checkpoint() {
        let opened = Engine::open_from_checkpoint(
            store,
            clock.clone(),
            default_validators(),
            (known, &ckpt),
            (evaluators(), gate),
        );
        match opened {
            Ok((engine, _)) => {
                #[cfg(test)]
                super::case_view_test::note_checkpoint_restore();
                return Ok((engine, Some(ckpt.last_seq()), decoded));
            }
            Err(b) => {
                if !matches!(
                    b.0,
                    EngineError::CheckpointInvalid { .. } | EngineError::Replay(_)
                ) {
                    return Err(open_engine_err(&b.0));
                }
                store = b.1;
            }
        }
    }
    let engine = Engine::open_existing_with_specs(
        store,
        clock,
        default_validators(),
        known,
        (evaluators(), gate),
    )
    .map_err(|err| open_engine_err(&err))?;
    Ok((engine, None, decoded))
}

fn prepare_specs(
    store: &SqliteTrailStore,
    reuse: &DecodedSpecs,
) -> (Option<Vec<CasesSpec>>, DecodedSpecs) {
    let Ok(rows) = store.read_spec_artifacts() else {
        return (None, DecodedSpecs::default());
    };
    let specs = decode_rows(&rows, reuse);
    let flat = specs.iter().flatten().cloned().collect();
    let decoded = if specs.len() == rows.len() {
        DecodedSpecs { rows, specs }
    } else {
        DecodedSpecs::default()
    };
    (Some(flat), decoded)
}

type TrailStoreParts<'a> = (SqliteTrailStore, ManualClock, &'a [CasesSpec]);

fn open_trail_store<'a>(
    trail_path: &str,
    mode: TrailMode,
    live: Option<&'a InstallationSpec>,
) -> Result<TrailStoreParts<'a>, String> {
    #[cfg(test)]
    super::case_view_test::note_trail_open();
    let (files, rel) = grant_for_path(trail_path)?;
    let db = match mode {
        TrailMode::Inspect => files.open_existing_sqlite_snapshot(&rel),
        TrailMode::ReadOnly => files.open_existing_sqlite(&rel),
        TrailMode::ReadWrite | TrailMode::ReadWriteLazy => files.open_existing_sqlite_rw(&rel),
    }
    .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    if matches!(mode, TrailMode::ReadWrite) {
        lock_for_write(&db)?;
    }
    let store =
        SqliteTrailStore::open_existing_granted(db).map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    let known = if store
        .has_spec_artifacts()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?
    {
        live.map_or_default(|spec| slice::from_ref(spec.cases()))
    } else {
        &[]
    };
    let last_at_ms = store
        .head_meta()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?
        .map(|meta| meta.last_at_ms.as_i64());
    let clock = live_clock(last_at_ms)?;
    Ok((store, clock, known))
}

fn open_engine_err(err: &EngineError) -> String {
    if let EngineError::Gate(GateError::PluginRequired { message }) = err {
        format!("PLUGIN_REQUIRED: {message}")
    } else if let EngineError::Gate(_) = err {
        engine_err(err)
    } else {
        format!("REPLAY_ERROR: {err}")
    }
}

pub(super) fn plugin_host_from(
    source: InstallationSource<'_>,
) -> Result<Rc<RefCell<PluginHost>>, String> {
    let set = load_plugins_from(source).map_err(|err| render_refusal(&err))?;
    Ok(Rc::new(RefCell::new(PluginHost::new(set.as_ref()))))
}

pub(super) fn close_plugins(plugins: &RefCell<PluginHost>, err: &mut impl Write) -> io::Result<()> {
    if let Err(shutdown) = plugins.borrow_mut().shutdown() {
        writeln!(err, "WARNING: plugin shutdown failed: {shutdown}")?;
    }
    Ok(())
}

pub(super) fn engine_err(err: &EngineError) -> String {
    let rendered = render_refusal(&err.to_refusal());
    format!("{}: {err}\n{rendered}", err.code())
}

fn top_level_key(path: &JsonPointer) -> Option<String> {
    let token = path.as_str().strip_prefix('/')?;
    (!token.is_empty() && !token.contains('/')).then(|| token.replace("~1", "/").replace("~0", "~"))
}

fn answer_skeleton(inst: &Instructions, selected: Option<&str>) -> Value {
    let mut map = Map::new();
    if let Some(tag) = &inst.tag {
        let value = selected.map_or(Value::Null, |v| Value::String(v.to_owned()));
        map.insert(tag.clone(), value);
    }
    let fields = inst
        .fields
        .iter()
        .filter(|f| f.required && f.variant.as_deref().is_none_or(|v| Some(v) == selected));
    for key in fields.filter_map(|f| top_level_key(&f.path)) {
        map.entry(key).or_insert(Value::Null);
    }
    Value::Object(map)
}

fn debt_json(
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    inst: &Instructions,
    subject: &DebtSubject,
) -> Value {
    let mut debt = json!({
        "case": case_id.as_str(),
        "seat": seat_id.as_str(),
        "role": role.as_str(),
        "shape": inst.shape.as_str(),
        "variants": inst.variants,
    });
    if let (Some(map), DebtSubject::Message(id)) = (debt.as_object_mut(), subject) {
        map.insert(String::from("message"), json!(id.as_str()));
    }
    debt
}

type ShapeRefusal = (FieldProblems, Option<String>);

fn format_field_problems_json(problems: &FieldProblems, guide: Option<&str>) -> Value {
    let items: Vec<Value> = problems
        .iter()
        .map(|p| {
            json!({
                "path": p.path.as_str(),
                "code": p.code.to_string(),
                "message": p.message.as_str(),
                "fix": p.fix.as_str(),
            })
        })
        .collect();
    let fix = problems
        .iter()
        .next()
        .map_or("provide a valid answer", |p| p.fix.as_str());
    let mut out = json!({
        "ok": false,
        "code": "INVALID_ANSWER_SHAPE",
        "message": format!("invalid answer shape: {problems}"),
        "fix": fix,
        "fields": items,
    });
    if let (Some(map), Some(g)) = (out.as_object_mut(), guide) {
        map.insert(String::from("guide"), json!(g));
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SeatAnswerMode {
    PrintDraft,
    DryRun,
    Submit,
}

pub(super) struct SeatAnswerArgs {
    pub target: String,
    pub payload_file: Option<String>,
    pub seat: Option<String>,
    pub mode: SeatAnswerMode,
}

pub(super) fn cmd_answer<O: Write, E: Write>(
    args: &SeatAnswerArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let context = match resolve_seat_context(args.seat.as_deref(), cli_env) {
        Ok(ctx) => ctx,
        Err(msg) => return streams.failed(&msg),
    };
    let home = match context.home(cli_env).map_err(|r| render_refusal(&r)) {
        Ok(home) => home,
        Err(msg) => return streams.failed(&msg),
    };
    let mode = match args.mode {
        SeatAnswerMode::Submit => TrailMode::ReadWrite,
        SeatAnswerMode::PrintDraft | SeatAnswerMode::DryRun => TrailMode::ReadOnly,
    };
    let opened = context.seat().map_or_else(
        || open_home_trail(&home, mode),
        |addr| open_seat_trail(&home, &addr.seat, mode),
    );
    let mut opened = match opened {
        Ok(o) => o,
        Err(msg) => return streams.failed(&msg),
    };
    let seat_id = match context.seat() {
        Some(addr) => SeatId::new(&addr.seat).map_err(|e| format!("INVALID_SEAT: {e}")),
        None => resolve_manual_seat_for_answer(&home, &opened.engine, &args.target),
    };
    let mut guard = None;
    let result =
        seat_id.and_then(|seat| execute_seat_answer(args, &seat, &mut opened, (&home, &mut guard)));
    close_plugins(&opened.plugins, streams.err)?;
    finish_seat_answer(args.mode, &opened, result, streams)
}

enum AnswerOutcome {
    Recorded(String),
    Shape(ShapeRefusal),
    Refused { message: String, commit: bool },
}

fn finish_seat_answer<O: Write, E: Write>(
    mode: SeatAnswerMode,
    opened: &OpenedTrail,
    result: Result<AnswerOutcome, String>,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let should_commit = matches!(mode, SeatAnswerMode::Submit)
        && matches!(
            result,
            Ok(AnswerOutcome::Recorded(_) | AnswerOutcome::Refused { commit: true, .. })
        );
    if should_commit && let Err(msg) = opened.commit() {
        return streams.failed(&msg);
    }
    match result {
        Ok(AnswerOutcome::Recorded(out)) => {
            writeln!(streams.out, "{out}")?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(AnswerOutcome::Shape((problems, guide))) => {
            writeln!(
                streams.out,
                "{}",
                format_field_problems_json(&problems, guide.as_deref())
            )?;
            Ok(ExitCode::from(1))
        }
        Ok(AnswerOutcome::Refused { message, .. }) | Err(message) => streams.failed(&message),
    }
}

fn execute_seat_answer(
    args: &SeatAnswerArgs,
    seat_id: &SeatId,
    opened: &mut OpenedTrail,
    (home, guard): (&InstallationHome, &mut Option<HeldLock>),
) -> Result<AnswerOutcome, String> {
    let Some(path) = args.payload_file.as_deref() else {
        let (case_id, debt) = resolve_seat_answer_target(&opened.engine, seat_id, &args.target)
            .map_err(|e| seat_answer_err(&e))?;
        let inst = answer_instructions(
            opened
                .engine
                .spec_for_case(&case_id)
                .unwrap_or_else(|| opened.engine.cases_spec()),
            &debt,
        );
        return print_seat_draft(&mut opened.engine, (&case_id, seat_id), &debt, inst)
            .map(AnswerOutcome::Recorded);
    };
    let (raw_text, payload) = read_answer_payload(path)?;
    match admit_as_seat(
        &mut opened.engine,
        seat_id,
        &args.target,
        raw_text,
        &payload,
    ) {
        Ok((case_id, admitted)) => {
            *guard = super::turn_review::guard(home, &opened.engine, &case_id, &payload)?;
            Ok(stage_seat_answer(
                opened,
                (&case_id, seat_id),
                admitted,
                args.mode,
            ))
        }
        Err(SeatAnswerError::Shape { problems, guide }) => {
            Ok(AnswerOutcome::Shape((*problems, guide)))
        }
        Err(err) => Err(seat_answer_err(&err)),
    }
}

fn seat_answer_err(err: &SeatAnswerError) -> String {
    match err {
        SeatAnswerError::Engine(engine) => engine_err(engine),
        SeatAnswerError::Shape { .. } | SeatAnswerError::Refused { .. } => {
            format!("{}: {}", err.code(), err.message())
        }
    }
}

fn stage_seat_answer(
    opened: &mut OpenedTrail,
    (case_id, seat_id): (&CaseId, &SeatId),
    admitted: AdmittedAnswer,
    mode: SeatAnswerMode,
) -> AnswerOutcome {
    let staged = match mode {
        SeatAnswerMode::DryRun => opened.engine.rehearse_answer(seat_id, admitted),
        SeatAnswerMode::Submit => opened.engine.submit_answer(seat_id, admitted),
        SeatAnswerMode::PrintDraft => return AnswerOutcome::Recorded(String::new()),
    };
    match (staged, mode) {
        (Ok(_), SeatAnswerMode::DryRun) => {
            AnswerOutcome::Recorded(String::from("{\"ok\":true,\"fields\":[]}"))
        }
        (Ok(entries), SeatAnswerMode::Submit) => AnswerOutcome::Recorded(format!(
            "ANSWER_RECORDED {case_id} {seat_id} ({} entries)",
            entries.len()
        )),
        (Ok(_), SeatAnswerMode::PrintDraft) => AnswerOutcome::Recorded(String::new()),
        (Err(EngineError::InvalidAnswerShape { problems, guide }), _) => {
            AnswerOutcome::Shape((*problems, guide))
        }
        (Err(ref err @ EngineError::BoundReached { ref entries, .. }), mode) => {
            AnswerOutcome::Refused {
                message: engine_err(err),
                commit: matches!(mode, SeatAnswerMode::Submit) && !entries.is_empty(),
            }
        }
        (Err(err), _) => AnswerOutcome::Refused {
            message: engine_err(&err),
            commit: false,
        },
    }
}

fn print_seat_draft(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    (case_id, seat_id): (&CaseId, &SeatId),
    debt: &OpenDebt,
    inst: Instructions,
) -> Result<String, String> {
    let seat_role = engine
        .seats()
        .get(seat_id)
        .ok_or_else(|| format!("DEBT_NOT_OPEN: unknown seat {seat_id}"))?
        .role()
        .clone();
    let selected = match inst.variants.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    };
    let draft_val = json!({
        "format": "telar.draft/1",
        "debt": debt_json((case_id, seat_id, &seat_role), &inst, debt.subject()),
        "instructions": inst.to_json_value(),
        "answer": answer_skeleton(&inst, selected.as_deref()),
    });
    let text = serde_json::to_string_pretty(&draft_val).map_err(|e| e.to_string())?;
    gate_draft(
        engine,
        (case_id, seat_id),
        (inst.shape, selected),
        text.clone(),
    )
    .map_err(|e| seat_answer_err(&e))?;
    Ok(text)
}

pub(super) fn read_input_text(path: &str) -> Result<String, String> {
    if path == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("READ_ERROR: {e}"))?;
        return Ok(buf);
    }
    let (files, rel) = grant_for_path(path)?;
    files
        .read_to_string(&rel)
        .map_err(|e| format!("READ_ERROR: {e}"))
}

fn read_answer_payload(path: &str) -> Result<(String, DataMap), String> {
    let text = read_input_text(path)?;
    let exact = parse_exact_json(&text).map_err(|e| format!("INVALID_DRAFT: {e}"))?;
    let payload = match exact.get("answer").and_then(ExactJson::as_object) {
        Some(obj) => obj.clone(),
        None => exact
            .as_object()
            .cloned()
            .ok_or_else(|| String::from("INVALID_DRAFT: expected a JSON object"))?,
    };
    Ok((text, payload))
}
