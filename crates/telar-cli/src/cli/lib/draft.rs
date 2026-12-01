use super::home::{CliEnv, InstallationHome};
use super::plugins::{InstallationSource, load_plugins_from};
use super::refusal::{cli_refusal, render_refusal};
use super::seat_identity::{resolve_manual_seat_for_answer, resolve_seat_context};
use super::{Streams, default_evaluators, default_validators, grant_for_path, req_flag_val};
use core::slice;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::rc::Rc;
use telar_core::case::{DebtSubject, Engine, EngineError, OpenDebt, answer_instructions};
use telar_core::protocol::{
    CaseId, CasesSpec, DataMap, ExactJson, FactId, FieldProblems, InstallationSpec, Instructions,
    JsonPointer, NamespacedName, RoleName, SchemaName, parse_exact_json,
};
use telar_core::seat::SeatId;
use telar_core::trail::TrailStore;
use telar_core::world::{
    Clock, GateError, GrantIssuer, ManualClock, PowerKind, SendGate, SendVerdict, TimestampMs,
};
use telar_powers::clock::ClockPower;
use telar_powers::files::GrantedSqlite;
use telar_powers::process::ExitCode;
use telar_scenario::plugin::{PluginHost, StdioSendGate};
use telar_scenario::runner::RunEvaluators;
use telar_store::sqlite::SqliteTrailStore;

#[derive(Clone, Copy)]
pub(super) enum TrailMode {
    ReadOnly,
    ReadWrite,
}

pub(super) struct OpenedTrail {
    pub engine: Engine<SqliteTrailStore, ManualClock>,
    pub plugins: Rc<RefCell<PluginHost>>,
}

impl OpenedTrail {
    pub(super) fn begin_write(&self) -> Result<(), String> {
        lock_for_write(self.engine.store().handle())
    }

    pub(super) fn commit(&self) -> Result<(), String> {
        self.engine
            .store()
            .handle()
            .commit_write()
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
        if let Some(last_at) = latest {
            let next = live_clock(Some(last_at.as_i64()))?.now_utc_ms();
            let current = self.engine.clock_mut().now_utc_ms();
            self.engine
                .clock_mut()
                .set(TimestampMs::new(next.as_i64().max(current.as_i64())));
        }
        Ok(())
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
    let trail = home.trail_path_str()?;
    let config_dir = home.read_config_dir()?;
    let source = config_dir
        .as_deref()
        .map_or(InstallationSource::None, InstallationSource::Dir);
    open_trail_from(&trail, mode, source)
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
    let trail = home.trail_path_str()?;
    let config_dir = home.read_config_dir()?;
    let source = config_dir
        .as_deref()
        .map_or(InstallationSource::None, InstallationSource::Dir);
    open_trail_from(&trail, mode, source)
}

pub(super) fn open_trail_from(
    trail_path: &str,
    mode: TrailMode,
    source: InstallationSource<'_>,
) -> Result<OpenedTrail, String> {
    let plugins = plugin_host_from(source)?;
    open_trail_with(trail_path, mode, plugins, None)
}

pub(super) fn open_trail_with(
    trail_path: &str,
    mode: TrailMode,
    plugins: Rc<RefCell<PluginHost>>,
    live: Option<&InstallationSpec>,
) -> Result<OpenedTrail, String> {
    let (files, rel) = grant_for_path(trail_path)?;
    let db = match mode {
        TrailMode::ReadOnly => files.open_existing_sqlite(&rel),
        TrailMode::ReadWrite => files.open_existing_sqlite_rw(&rel),
    }
    .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    if matches!(mode, TrailMode::ReadWrite) {
        lock_for_write(&db)?;
    }
    let store =
        SqliteTrailStore::open_existing_granted(db).map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    let stored_specs = store
        .read_spec_artifacts()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    let fallback = if stored_specs.is_empty() {
        live.map_or_default(|spec| slice::from_ref(spec.cases()))
    } else {
        &[]
    };
    let last_at_ms = store
        .read_all()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?
        .last()
        .map(|e| e.at_ms);
    let clock = live_clock(last_at_ms)?;
    let evaluators = RunEvaluators::new(default_evaluators(), Rc::clone(&plugins));
    let engine = Engine::open_existing_with_specs(
        store,
        clock,
        default_validators(),
        fallback,
        (Box::new(evaluators), |hook: Option<&NamespacedName>| {
            build_send_gate(hook, &plugins)
        }),
    )
    .map_err(|err| open_engine_err(&err))?
    .with_role_bindings(live.map_or_default(|spec| spec.roster().bindings.clone()));
    Ok(OpenedTrail { engine, plugins })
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

fn find_open_debt(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    (case_id, seat_id): (&CaseId, &SeatId),
    subject: Option<&DebtSubject>,
    variant: Option<&str>,
) -> Result<OpenDebt, String> {
    let matching: Vec<OpenDebt> = engine
        .seat_debts(seat_id)
        .into_iter()
        .filter(|d| d.case_id() == case_id && subject.is_none_or(|s| d.subject() == s))
        .collect();
    let covers = |d: &OpenDebt, v: &str| d.variants().is_none_or(|vs| vs.iter().any(|x| x == v));
    let by_variant = variant.and_then(|v| matching.iter().find(|d| covers(d, v)).cloned());
    by_variant
        .or_else(|| matching.into_iter().next())
        .ok_or_else(|| format!("DEBT_NOT_OPEN: seat {seat_id} has no open debt on case {case_id}"))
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

pub(super) fn parse_answer_args(rest: &[String]) -> Result<SeatAnswerArgs, String> {
    const USAGE: &str = "usage: telar answer <case-or-message> [file] [--dry-run] [--seat <seat>]";
    let (mut target, mut payload_file, mut seat, mut dry_run) = (None, None, None, false);
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--seat" => seat = Some(req_flag_val(&mut iter, "--seat")?.to_owned()),
            other if other != "-" && other.starts_with('-') => {
                return Err(format!("unknown flag {other}"));
            }
            other if target.is_none() => target = Some(other.to_owned()),
            other if payload_file.is_none() => payload_file = Some(other.to_owned()),
            _ => return Err(USAGE.to_owned()),
        }
    }
    let Some(target) = target else {
        return Err(USAGE.to_owned());
    };
    let mode = match (&payload_file, dry_run) {
        (None, _) => SeatAnswerMode::PrintDraft,
        (Some(_), true) => SeatAnswerMode::DryRun,
        (Some(_), false) => SeatAnswerMode::Submit,
    };
    Ok(SeatAnswerArgs {
        target,
        payload_file,
        seat,
        mode,
    })
}

pub(super) fn cmd_answer<O: Write, E: Write>(
    args: &SeatAnswerArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let context = match resolve_seat_context(args.seat.as_deref(), cli_env) {
        Ok(ctx) => ctx,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let home = match context.home(cli_env).map_err(|r| render_refusal(&r)) {
        Ok(home) => home,
        Err(msg) => return fail_err(streams.err, &msg),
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
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let seat_id = match context.seat() {
        Some(addr) => SeatId::new(&addr.seat).map_err(|e| format!("INVALID_SEAT: {e}")),
        None => resolve_manual_seat_for_answer(&opened.engine, &home.name, &args.target),
    };
    let result = seat_id.and_then(|seat| execute_seat_answer(args, &seat, &mut opened));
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
        return fail_err(streams.err, &msg);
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
        Ok(AnswerOutcome::Refused { message, .. }) | Err(message) => {
            fail_err(streams.err, &message)
        }
    }
}

fn resolve_seat_answer_target(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat_id: &SeatId,
    raw_target: &str,
) -> Result<(CaseId, OpenDebt), String> {
    if raw_target.starts_with("f-") {
        let msg_id = FactId::new(raw_target).map_err(|e| format!("INVALID_MESSAGE: {e}"))?;
        let subject = DebtSubject::Message(msg_id.clone());
        let debt = engine
            .seat_debts(seat_id)
            .into_iter()
            .find(|d| d.subject() == &subject)
            .ok_or_else(|| {
                format!("DEBT_NOT_OPEN: seat {seat_id} has no open debt on message {msg_id}")
            })?;
        return Ok((debt.case_id().clone(), debt));
    }
    let case_id = CaseId::new(raw_target).map_err(|e| format!("INVALID_CASE: {e}"))?;
    let debt = find_open_debt(engine, (&case_id, seat_id), Some(&DebtSubject::State), None)?;
    Ok((case_id, debt))
}

fn execute_seat_answer(
    args: &SeatAnswerArgs,
    seat_id: &SeatId,
    opened: &mut OpenedTrail,
) -> Result<AnswerOutcome, String> {
    let (case_id, debt) = resolve_seat_answer_target(&opened.engine, seat_id, &args.target)?;
    let inst = answer_instructions(
        opened
            .engine
            .spec_for_case(&case_id)
            .unwrap_or_else(|| opened.engine.cases_spec()),
        &debt,
    );
    let Some(path) = args.payload_file.as_deref() else {
        return print_seat_draft(&mut opened.engine, (&case_id, seat_id), &debt, inst)
            .map(AnswerOutcome::Recorded);
    };
    let (raw_text, payload) = read_answer_payload(path)?;
    let variant = (inst.tag.as_ref())
        .and_then(|tag| payload.get(tag))
        .and_then(ExactJson::as_str)
        .map(ToOwned::to_owned);
    gate_draft(
        &mut opened.engine,
        (&case_id, seat_id),
        (inst.shape, variant),
        raw_text,
    )?;
    stage_seat_answer(opened, (&case_id, seat_id), &debt, &payload, args.mode)
}

fn stage_seat_answer(
    opened: &mut OpenedTrail,
    (case_id, seat_id): (&CaseId, &SeatId),
    debt: &OpenDebt,
    payload: &DataMap,
    mode: SeatAnswerMode,
) -> Result<AnswerOutcome, String> {
    let admitted =
        match opened
            .engine
            .admit_answer(case_id, seat_id, debt.subject().clone(), payload)
        {
            Ok(a) => a,
            Err(EngineError::InvalidAnswerShape { problems, guide }) => {
                return Ok(AnswerOutcome::Shape((*problems, guide)));
            }
            Err(err) => return Err(engine_err(&err)),
        };
    let staged = match mode {
        SeatAnswerMode::DryRun => opened.engine.rehearse_answer(seat_id, admitted),
        SeatAnswerMode::Submit => opened.engine.submit_answer(seat_id, admitted),
        SeatAnswerMode::PrintDraft => return Ok(AnswerOutcome::Recorded(String::new())),
    };
    match (staged, mode) {
        (Ok(_), SeatAnswerMode::DryRun) => Ok(AnswerOutcome::Recorded(String::from(
            "{\"ok\":true,\"fields\":[]}",
        ))),
        (Ok(entries), SeatAnswerMode::Submit) => Ok(AnswerOutcome::Recorded(format!(
            "ANSWER_RECORDED {case_id} {seat_id} ({} entries)",
            entries.len()
        ))),
        (Ok(_), SeatAnswerMode::PrintDraft) => Ok(AnswerOutcome::Recorded(String::new())),
        (Err(EngineError::InvalidAnswerShape { problems, guide }), _) => {
            Ok(AnswerOutcome::Shape((*problems, guide)))
        }
        (Err(ref err @ EngineError::BoundReached { ref entries, .. }), mode) => {
            Ok(AnswerOutcome::Refused {
                message: engine_err(err),
                commit: matches!(mode, SeatAnswerMode::Submit) && !entries.is_empty(),
            })
        }
        (Err(err), _) => Ok(AnswerOutcome::Refused {
            message: engine_err(&err),
            commit: false,
        }),
    }
}

fn gate_draft(
    engine: &mut Engine<SqliteTrailStore, ManualClock>,
    (case_id, seat_id): (&CaseId, &SeatId),
    subject: (SchemaName, Option<String>),
    rendered: String,
) -> Result<(), String> {
    let input = engine
        .draft_send_input(case_id, seat_id, subject, rendered)
        .map_err(|e| engine_err(&e))?;
    match engine.decide_draft(&input).map_err(|e| engine_err(&e))? {
        SendVerdict::Allow => Ok(()),
        SendVerdict::Deny { reason } => Err(format!("SEND_DENIED: {reason}")),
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
    )?;
    Ok(text)
}

fn read_answer_payload(path: &str) -> Result<(String, DataMap), String> {
    let text = if path == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("READ_ERROR: {e}"))?;
        buf
    } else {
        let (files, rel) = grant_for_path(path)?;
        files
            .read_to_string(&rel)
            .map_err(|e| format!("READ_ERROR: {e}"))?
    };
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

pub(super) fn fail_err(err: &mut impl Write, msg: &str) -> io::Result<ExitCode> {
    writeln!(err, "{msg}")?;
    Ok(ExitCode::from(1))
}
