use super::home::{CliEnv, InstallationHome};
use super::plugins::{InstallationSource, PluginArgParser, PluginSpec, load_plugins_from};
use super::refusal::{cli_refusal, render_refusal};
use super::{Streams, default_evaluators, default_validators, grant_for_path, req_flag_val};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::rc::Rc;
use telar_core::case::{
    AdmittedAnswer, DebtSubject, Engine, EngineError, OpenDebt, answer_instructions,
    answer_instructions_for_variant,
};
use telar_core::protocol::{
    CaseId, DataMap, ExactJson, FactId, FieldProblems, InstallationSpec, Instructions, JsonPointer,
    NamespacedName, RoleName, SchemaName, parse_exact_json, validate_json_schema,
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

const DRAFT_SCHEMA_JSON: &str =
    include_str!("../../../../../docs/design/telar.draft.v1.schema.json");

#[derive(Clone, Copy)]
pub(super) enum TrailMode {
    ReadOnly,
    ReadWrite,
}

pub(super) struct DraftArgs {
    pub trail: String,
    pub seat: String,
    pub case: String,
    pub message: Option<FactId>,
    pub variant: Option<String>,
    pub out: String,
    pub plugins: Vec<PluginSpec>,
}

pub(super) struct DraftFileArgs {
    pub trail: String,
    pub file: String,
    pub plugins: Vec<PluginSpec>,
}

pub(super) fn parse_draft_args(rest: &[String]) -> Result<DraftArgs, String> {
    let (mut trail, mut seat, mut case, mut variant, mut out) = (None, None, None, None, None);
    let mut message = None;
    let mut parser = PluginArgParser::default();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--plugin" => parser.start_plugin(req_flag_val(&mut iter, "--plugin")?)?,
            "--exec" => parser.set_exec(req_flag_val(&mut iter, "--exec")?)?,
            "--arg" => parser.push_arg(req_flag_val(&mut iter, "--arg")?)?,
            "--trail" => {
                parser.finish_active()?;
                trail = Some(req_flag_val(&mut iter, "--trail")?.to_owned());
            }
            "--seat" => {
                parser.finish_active()?;
                seat = Some(req_flag_val(&mut iter, "--seat")?.to_owned());
            }
            "--case" => {
                parser.finish_active()?;
                case = Some(req_flag_val(&mut iter, "--case")?.to_owned());
            }
            "--message" => {
                parser.finish_active()?;
                let raw = req_flag_val(&mut iter, "--message")?;
                message = Some(FactId::new(raw).map_err(|e| format!("INVALID_MESSAGE: {e}"))?);
            }
            "--variant" => {
                parser.finish_active()?;
                variant = Some(req_flag_val(&mut iter, "--variant")?.to_owned());
            }
            "--out" => {
                parser.finish_active()?;
                out = Some(req_flag_val(&mut iter, "--out")?.to_owned());
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    let plugins = parser.finish()?;
    Ok(DraftArgs {
        trail: trail.ok_or_else(|| String::from("draft requires --trail <db>"))?,
        seat: seat.ok_or_else(|| String::from("draft requires --seat <id>"))?,
        case: case.ok_or_else(|| String::from("draft requires --case <id>"))?,
        message,
        variant,
        out: out.ok_or_else(|| String::from("draft requires --out <file>"))?,
        plugins,
    })
}

pub(super) fn parse_draft_file_args(rest: &[String], cmd: &str) -> Result<DraftFileArgs, String> {
    let (mut trail, mut file) = (None, None);
    let mut parser = PluginArgParser::default();
    let mut positional_only = false;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--" if !positional_only => {
                parser.finish_active()?;
                positional_only = true;
            }
            "--plugin" if !positional_only => {
                parser.start_plugin(req_flag_val(&mut iter, "--plugin")?)?;
            }
            "--exec" if !positional_only => parser.set_exec(req_flag_val(&mut iter, "--exec")?)?,
            "--arg" if !positional_only => parser.push_arg(req_flag_val(&mut iter, "--arg")?)?,
            "--trail" if !positional_only => {
                parser.finish_active()?;
                trail = Some(req_flag_val(&mut iter, "--trail")?.to_owned());
            }
            other if !positional_only && other.starts_with('-') => {
                return Err(format!("unknown flag {other}"));
            }
            other => {
                parser.finish_active()?;
                if file.is_some() {
                    return Err(format!("{cmd} accepts one draft file path"));
                }
                file = Some(other.to_owned());
            }
        }
    }
    let plugins = parser.finish()?;
    Ok(DraftFileArgs {
        trail: trail.ok_or_else(|| format!("{cmd} requires --trail <db>"))?,
        file: file.ok_or_else(|| format!("{cmd} requires <file>"))?,
        plugins,
    })
}

pub(super) struct OpenedTrail {
    pub engine: Engine<SqliteTrailStore, ManualClock>,
    pub plugins: Rc<RefCell<PluginHost>>,
}

impl OpenedTrail {
    pub(super) fn commit(&self) -> Result<(), String> {
        self.engine
            .store()
            .handle()
            .commit_write()
            .map_err(|err| format!("TRAIL_ERROR: {err}"))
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

pub(super) fn open_trail(
    trail_path: &str,
    mode: TrailMode,
    plugin_specs: &[PluginSpec],
) -> Result<OpenedTrail, String> {
    open_trail_from(trail_path, mode, plugin_specs, InstallationSource::Cwd)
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
    open_trail_from(&trail, mode, &[], source)
}

pub(super) fn open_trail_from(
    trail_path: &str,
    mode: TrailMode,
    plugin_specs: &[PluginSpec],
    source: InstallationSource<'_>,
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
    let last_at_ms = store
        .read_all()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?
        .last()
        .map(|e| e.at_ms);
    let clock = live_clock(last_at_ms)?;
    let plugins = plugin_host_from(plugin_specs, source)?;
    let evaluators = RunEvaluators::new(default_evaluators(), Rc::clone(&plugins));
    let engine = Engine::open_existing(
        store,
        clock,
        default_validators(),
        (Box::new(evaluators), |hook: Option<&NamespacedName>| {
            build_send_gate(hook, &plugins)
        }),
    )
    .map_err(|err| {
        if let EngineError::Gate(GateError::PluginRequired { message }) = &err {
            format!("PLUGIN_REQUIRED: {message}")
        } else if let EngineError::Gate(_) = &err {
            engine_err(&err)
        } else {
            format!("REPLAY_ERROR: {err}")
        }
    })?;
    Ok(OpenedTrail { engine, plugins })
}

pub(super) fn plugin_host(plugin_specs: &[PluginSpec]) -> Result<Rc<RefCell<PluginHost>>, String> {
    plugin_host_from(plugin_specs, InstallationSource::Cwd)
}

pub(super) fn plugin_host_from(
    plugin_specs: &[PluginSpec],
    source: InstallationSource<'_>,
) -> Result<Rc<RefCell<PluginHost>>, String> {
    let set = load_plugins_from(plugin_specs, source).map_err(|err| render_refusal(&err))?;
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

pub(super) fn cmd_draft<O: Write, E: Write>(
    args: &DraftArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut opened = match open_trail(&args.trail, TrailMode::ReadOnly, &args.plugins) {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let res = execute_draft(args, &mut opened);
    close_plugins(&opened.plugins, streams.err)?;
    match res {
        Ok(out_path) => {
            writeln!(streams.out, "DRAFT_WRITTEN {out_path}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(msg) => fail_err(streams.err, &msg),
    }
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

fn execute_draft(args: &DraftArgs, opened: &mut OpenedTrail) -> Result<String, String> {
    let case_id = CaseId::new(&args.case).map_err(|e| format!("INVALID_CASE: {e}"))?;
    let seat_id = SeatId::new(&args.seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
    let subject = args.message.clone().map(DebtSubject::Message);
    let debt = find_open_debt(
        &opened.engine,
        (&case_id, &seat_id),
        subject.as_ref(),
        args.variant.as_deref(),
    )?;
    let seat_role = opened
        .engine
        .seats()
        .get(&seat_id)
        .ok_or_else(|| format!("DEBT_NOT_OPEN: unknown seat {seat_id}"))?
        .role()
        .clone();
    let spec = opened
        .engine
        .spec_for_case(&case_id)
        .unwrap_or_else(|| opened.engine.cases_spec());
    let inst = match &args.variant {
        Some(tag) => answer_instructions_for_variant(spec, &debt, tag)
            .ok_or_else(|| format!("INVALID_VARIANT: variant {tag:?} is not allowed"))?,
        None => answer_instructions(spec, &debt),
    };
    let selected = match inst.variants.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    };
    let draft_val = json!({
        "format": "telar.draft/1",
        "debt": debt_json((&case_id, &seat_id, &seat_role), &inst, debt.subject()),
        "instructions": inst.to_json_value(),
        "answer": answer_skeleton(&inst, selected.as_deref()),
    });
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&draft_val).map_err(|e| e.to_string())?
    );
    gate_draft(
        &mut opened.engine,
        (&case_id, &seat_id),
        (inst.shape, selected),
        text.clone(),
    )?;
    let (files, rel) = grant_for_path(&args.out)?;
    files
        .write_string(&rel, &text)
        .map_err(|e| format!("WRITE_ERROR: {e}"))?;
    Ok(args.out.clone())
}

struct RawDraft {
    case_id: CaseId,
    seat_id: SeatId,
    role: RoleName,
    shape: String,
    message: Option<FactId>,
    answer: DataMap,
    raw_text: String,
}

fn load_raw_draft(path: &str) -> Result<RawDraft, String> {
    let (files, rel) = grant_for_path(path)?;
    let raw_text = files
        .read_to_string(&rel)
        .map_err(|e| format!("READ_ERROR: {e}"))?;
    let exact = parse_exact_json(&raw_text).map_err(|e| format!("INVALID_DRAFT: {e}"))?;
    let schema = parse_exact_json(DRAFT_SCHEMA_JSON).map_err(|e| format!("INTERNAL: {e}"))?;
    let errs = validate_json_schema(&schema, &[], &exact);
    if !errs.is_empty() {
        let joined = errs
            .into_iter()
            .map(|e| format!("{}: {}", e.path, e.message))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(format!("INVALID_DRAFT: {joined}"));
    }
    decode_raw_draft(&exact, raw_text)
}

fn decode_raw_draft(exact: &ExactJson, raw_text: String) -> Result<RawDraft, String> {
    let debt = exact
        .get("debt")
        .and_then(ExactJson::as_object)
        .ok_or_else(|| String::from("INVALID_DRAFT: missing debt object"))?;
    let req = |k: &str| {
        debt.get(k)
            .and_then(ExactJson::as_str)
            .ok_or_else(|| format!("INVALID_DRAFT: missing debt.{k}"))
    };
    let case_id = CaseId::new(req("case")?).map_err(|e| format!("INVALID_DRAFT: {e}"))?;
    let seat_id = SeatId::new(req("seat")?).map_err(|e| format!("INVALID_DRAFT: {e}"))?;
    let role = RoleName::new(req("role")?).map_err(|e| format!("INVALID_DRAFT: {e}"))?;
    let shape = req("shape")?.to_owned();
    let message = debt
        .get("message")
        .and_then(ExactJson::as_str)
        .map(FactId::new)
        .transpose()
        .map_err(|e| format!("INVALID_DRAFT: {e}"))?;
    let answer = exact
        .get("answer")
        .and_then(ExactJson::as_object)
        .cloned()
        .ok_or_else(|| String::from("INVALID_DRAFT: missing answer object"))?;
    Ok(RawDraft {
        case_id,
        seat_id,
        role,
        shape,
        message,
        answer,
        raw_text,
    })
}

fn verify_draft_debt(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    raw: &RawDraft,
) -> Result<OpenDebt, String> {
    let subject = raw
        .message
        .clone()
        .map_or(DebtSubject::State, DebtSubject::Message);
    let open = find_open_debt(engine, (&raw.case_id, &raw.seat_id), Some(&subject), None)?;
    let seat_role = engine
        .seats()
        .get(&raw.seat_id)
        .ok_or_else(|| format!("DEBT_NOT_OPEN: unknown seat {}", raw.seat_id))?
        .role();
    if seat_role != &raw.role || open.shape().as_str() != raw.shape {
        return Err(format!(
            "DEBT_NOT_OPEN: draft debt ({}, {}) does not match open debt",
            raw.role, raw.shape
        ));
    }
    Ok(open)
}

type ShapeRefusal = (FieldProblems, Option<String>);
type Admission = (RawDraft, Result<AdmittedAnswer, ShapeRefusal>);

fn admit_draft(file: &str, opened: &mut OpenedTrail) -> Result<Admission, String> {
    let raw = load_raw_draft(file)?;
    let debt = verify_draft_debt(&opened.engine, &raw)?;
    let spec = opened
        .engine
        .spec_for_case(&raw.case_id)
        .unwrap_or_else(|| opened.engine.cases_spec());
    let inst = answer_instructions(spec, &debt);
    let variant = inst
        .tag
        .as_ref()
        .and_then(|tag| raw.answer.get(tag))
        .and_then(ExactJson::as_str)
        .map(ToOwned::to_owned);
    gate_draft(
        &mut opened.engine,
        (&raw.case_id, &raw.seat_id),
        (inst.shape, variant),
        raw.raw_text.clone(),
    )?;
    let subject = debt.subject().clone();
    match opened
        .engine
        .admit_answer(&raw.case_id, &raw.seat_id, subject, &raw.answer)
    {
        Ok(admitted) => Ok((raw, Ok(admitted))),
        Err(EngineError::InvalidAnswerShape { problems, guide }) => {
            Ok((raw, Err((*problems, guide))))
        }
        Err(err) => Err(engine_err(&err)),
    }
}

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

pub(super) fn cmd_check_draft<O: Write, E: Write>(
    args: &DraftFileArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    run_draft_file(args, streams, TrailMode::ReadOnly)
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
    pub mode: SeatAnswerMode,
}

pub(super) enum AnswerCommand {
    DraftFile(DraftFileArgs),
    Seat(SeatAnswerArgs),
}

pub(super) fn parse_answer_args(rest: &[String]) -> Result<AnswerCommand, String> {
    if rest.iter().any(|arg| arg == "--trail") {
        return parse_draft_file_args(rest, "answer").map(AnswerCommand::DraftFile);
    }
    parse_seat_answer_args(rest).map(AnswerCommand::Seat)
}

fn parse_seat_answer_args(rest: &[String]) -> Result<SeatAnswerArgs, String> {
    const USAGE: &str = "usage: telar answer <case-or-message> [file] [--dry-run]";
    let (mut target, mut payload_file, mut dry_run) = (None, None, false);
    for arg in rest {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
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
        mode,
    })
}

pub(super) fn cmd_answer<O: Write, E: Write>(
    cmd: &AnswerCommand,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match cmd {
        AnswerCommand::DraftFile(args) => run_draft_file(args, streams, TrailMode::ReadWrite),
        AnswerCommand::Seat(args) => run_seat_answer(args, cli_env, streams),
    }
}

fn run_seat_answer<O: Write, E: Write>(
    args: &SeatAnswerArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let addr = match cli_env.seat_address() {
        Ok(Some(a)) => a,
        Ok(None) => return fail_err(streams.err, "INVALID_SEAT: TELAR_SEAT is not set"),
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let home = match InstallationHome::resolve(&addr.installation, cli_env) {
        Ok(h) => h,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let mode = match args.mode {
        SeatAnswerMode::Submit => TrailMode::ReadWrite,
        SeatAnswerMode::PrintDraft | SeatAnswerMode::DryRun => TrailMode::ReadOnly,
    };
    let mut opened = match open_seat_trail(&home, &addr.seat, mode) {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let result = execute_seat_answer(args, &addr.seat, &mut opened);
    close_plugins(&opened.plugins, streams.err)?;
    if matches!(args.mode, SeatAnswerMode::Submit)
        && let Err(msg) = opened.commit()
    {
        return fail_err(streams.err, &msg);
    }
    match result {
        Ok(Ok(out)) => {
            writeln!(streams.out, "{out}")?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Err((problems, guide))) => {
            writeln!(
                streams.out,
                "{}",
                format_field_problems_json(&problems, guide.as_deref())
            )?;
            Ok(ExitCode::from(1))
        }
        Err(msg) => fail_err(streams.err, &msg),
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
    raw_seat: &str,
    opened: &mut OpenedTrail,
) -> Result<Result<String, ShapeRefusal>, String> {
    let seat_id = SeatId::new(raw_seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
    let (case_id, debt) = resolve_seat_answer_target(&opened.engine, &seat_id, &args.target)?;
    if args.mode == SeatAnswerMode::PrintDraft {
        return render_seat_draft(&opened.engine, &case_id, &seat_id, &debt).map(Ok);
    }
    let path = args
        .payload_file
        .as_deref()
        .ok_or_else(|| String::from("INVALID_DRAFT: missing answer file"))?;
    let payload = read_answer_payload(path)?;
    let admitted =
        match opened
            .engine
            .admit_answer(&case_id, &seat_id, debt.subject().clone(), &payload)
        {
            Ok(a) => a,
            Err(EngineError::InvalidAnswerShape { problems, guide }) => {
                return Ok(Err((*problems, guide)));
            }
            Err(err) => return Err(engine_err(&err)),
        };
    let staged = match args.mode {
        SeatAnswerMode::DryRun => opened.engine.rehearse_answer(&seat_id, admitted),
        SeatAnswerMode::Submit => opened.engine.submit_answer(&seat_id, admitted),
        SeatAnswerMode::PrintDraft => return Ok(Ok(String::new())),
    };
    match (staged, args.mode) {
        (Ok(_), SeatAnswerMode::DryRun) => Ok(Ok(String::from("{\"ok\":true,\"fields\":[]}"))),
        (Ok(entries), SeatAnswerMode::Submit) => Ok(Ok(format!(
            "ANSWER_RECORDED {case_id} {seat_id} ({} entries)",
            entries.len()
        ))),
        (Ok(_), SeatAnswerMode::PrintDraft) => Ok(Ok(String::new())),
        (Err(EngineError::InvalidAnswerShape { problems, guide }), _) => {
            Ok(Err((*problems, guide)))
        }
        (Err(err), _) => Err(engine_err(&err)),
    }
}

fn render_seat_draft(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    case_id: &CaseId,
    seat_id: &SeatId,
    debt: &OpenDebt,
) -> Result<String, String> {
    let seat_role = engine
        .seats()
        .get(seat_id)
        .ok_or_else(|| format!("DEBT_NOT_OPEN: unknown seat {seat_id}"))?
        .role()
        .clone();
    let spec = engine
        .spec_for_case(case_id)
        .unwrap_or_else(|| engine.cases_spec());
    let inst = answer_instructions(spec, debt);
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
    serde_json::to_string_pretty(&draft_val).map_err(|e| e.to_string())
}

fn read_answer_payload(path: &str) -> Result<DataMap, String> {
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
    if let Some(obj) = exact.get("answer").and_then(ExactJson::as_object) {
        return Ok(obj.clone());
    }
    exact
        .as_object()
        .cloned()
        .ok_or_else(|| String::from("INVALID_DRAFT: expected a JSON object"))
}

fn run_draft_file<O: Write, E: Write>(
    args: &DraftFileArgs,
    streams: &mut Streams<'_, O, E>,
    mode: TrailMode,
) -> io::Result<ExitCode> {
    let mut opened = match open_trail(&args.trail, mode, &args.plugins) {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let outcome = stage_draft(&args.file, &mut opened, mode);
    close_plugins(&opened.plugins, streams.err)?;
    if let Err(msg) = opened.commit() {
        return fail_err(streams.err, &msg);
    }
    match outcome {
        Ok(Ok(summary)) => {
            writeln!(streams.out, "{summary}")?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Err((problems, guide))) => {
            writeln!(
                streams.out,
                "{}",
                format_field_problems_json(&problems, guide.as_deref())
            )?;
            Ok(ExitCode::from(1))
        }
        Err(msg) => fail_err(streams.err, &msg),
    }
}

fn stage_draft(
    file: &str,
    opened: &mut OpenedTrail,
    mode: TrailMode,
) -> Result<Result<String, ShapeRefusal>, String> {
    let (raw, admitted) = admit_draft(file, opened)?;
    let admitted = match admitted {
        Ok(admitted) => admitted,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let staged = match mode {
        TrailMode::ReadOnly => opened.engine.rehearse_answer(&raw.seat_id, admitted),
        TrailMode::ReadWrite => opened.engine.submit_answer(&raw.seat_id, admitted),
    };
    match (staged, mode) {
        (Ok(_), TrailMode::ReadOnly) => Ok(Ok(String::from("{\"ok\":true,\"fields\":[]}"))),
        (Ok(entries), TrailMode::ReadWrite) => Ok(Ok(format!(
            "ANSWER_RECORDED {} {} ({} entries)",
            raw.case_id,
            raw.seat_id,
            entries.len()
        ))),
        (Err(EngineError::InvalidAnswerShape { problems, guide }), _) => {
            Ok(Err((*problems, guide)))
        }
        (Err(err), _) => Err(engine_err(&err)),
    }
}

pub(super) fn fail_err(err: &mut impl Write, msg: &str) -> io::Result<ExitCode> {
    writeln!(err, "{msg}")?;
    Ok(ExitCode::from(1))
}
