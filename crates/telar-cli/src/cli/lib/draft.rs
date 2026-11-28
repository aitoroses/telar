use super::plugins::{PluginArgParser, PluginSpec, mint_process_power};
use super::{Streams, default_validators, grant_for_path, req_flag_val};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use telar_core::case::{
    Engine, OpenDebt, answer_instructions, answer_instructions_for_variant, check_answer,
};
use telar_core::protocol::{
    CaseId, DataMap, ExactJson, FieldProblems, Instructions, RoleName, SchemaName, TypeSchemaKind,
    parse_exact_json, validate_json_schema,
};
use telar_core::seat::SeatId;
use telar_core::trail::TrailStore;
use telar_core::world::{
    CaseSummary, ManualClock, SeatSummary, SendGate, SendInput, SendSubject, SendVerdict,
    TimestampMs,
};
use telar_powers::process::ExitCode;
use telar_scenario::plugin::{PluginSet, StdioSendGate};
use telar_store::sqlite::SqliteTrailStore;

const DRAFT_SCHEMA_JSON: &str =
    include_str!("../../../../../docs/design/telar.draft.v1.schema.json");

#[derive(Clone, Copy)]
enum TrailMode {
    ReadOnly,
    ReadWrite,
}

pub(super) struct DraftArgs {
    pub trail: String,
    pub seat: String,
    pub case: String,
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
        variant,
        out: out.ok_or_else(|| String::from("draft requires --out <file>"))?,
        plugins,
    })
}

pub(super) fn parse_draft_file_args(rest: &[String], cmd: &str) -> Result<DraftFileArgs, String> {
    let (mut trail, mut file) = (None, None);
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
            other if other.starts_with('-') => return Err(format!("unknown flag {other}")),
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

struct OpenedTrail {
    engine: Engine<SqliteTrailStore, ManualClock>,
    send_gate: Option<StdioSendGate>,
}

fn open_trail_and_gate(
    trail_path: &str,
    mode: TrailMode,
    plugin_specs: &[PluginSpec],
) -> Result<OpenedTrail, String> {
    let (files, rel) = grant_for_path(trail_path)?;
    let db = match mode {
        TrailMode::ReadOnly => files.open_existing_sqlite(&rel),
        TrailMode::ReadWrite => files.open_existing_sqlite_rw(&rel),
    }
    .map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    let store =
        SqliteTrailStore::open_existing_granted(db).map_err(|err| format!("TRAIL_ERROR: {err}"))?;
    let next_ts = store
        .read_all()
        .map_err(|err| format!("TRAIL_ERROR: {err}"))?
        .last()
        .map_or(1, |e| e.at_ms.saturating_add(1));
    let engine = Engine::open_existing(
        store,
        ManualClock::new(TimestampMs::new(next_ts)),
        default_validators(),
    )
    .map_err(|err| format!("REPLAY_ERROR: {err}"))?;
    let send_gate = build_send_gate(&engine, plugin_specs)?;
    Ok(OpenedTrail { engine, send_gate })
}

fn build_send_gate(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    plugin_specs: &[PluginSpec],
) -> Result<Option<StdioSendGate>, String> {
    let Some(send_hook) = engine.cases_spec().hooks().send.clone() else {
        return Ok(None);
    };
    if plugin_specs.is_empty() {
        return Err(format!(
            "PLUGIN_REQUIRED: hooks.send ({send_hook}) requires --plugin {}",
            send_hook.namespace()
        ));
    }
    let (power, cmds) = mint_process_power(plugin_specs)?;
    let set = PluginSet::new(&power, cmds);
    let gate = StdioSendGate::from_plugin_set(send_hook.clone(), &set).map_err(|_err| {
        format!(
            "PLUGIN_REQUIRED: hooks.send ({send_hook}) requires --plugin {}",
            send_hook.namespace()
        )
    })?;
    Ok(Some(gate))
}

fn find_open_debt(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    case_id: &CaseId,
    seat_id: &SeatId,
) -> Result<OpenDebt, String> {
    engine
        .seat_debts(seat_id)
        .into_iter()
        .find(|d| &d.case_id() == case_id)
        .ok_or_else(|| format!("DEBT_NOT_OPEN: seat {seat_id} has no open debt on case {case_id}"))
}

fn build_case_summary(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    case_id: &CaseId,
) -> Result<CaseSummary, String> {
    let snap = engine
        .snapshot(case_id)
        .ok_or_else(|| format!("DEBT_NOT_OPEN: unknown case {case_id}"))?;
    let project = snap
        .data()
        .get("project")
        .and_then(ExactJson::as_str)
        .map(ToOwned::to_owned);
    Ok(CaseSummary {
        id: case_id.clone(),
        protocol: snap.protocol().clone(),
        project,
        scope: snap.scope().map(ToOwned::to_owned),
    })
}

fn run_draft_gate(
    gate: Option<&mut StdioSendGate>,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    (case_id, seat_id, role): (&CaseId, &SeatId, &RoleName),
    (shape, variant, rendered): (SchemaName, Option<String>, String),
) -> Result<(), String> {
    let Some(send_gate) = gate else {
        return Ok(());
    };
    let input = SendInput {
        subject: SendSubject::Draft { shape, variant },
        case: build_case_summary(engine, case_id)?,
        to_role: role.clone(),
        seat: SeatSummary {
            id: seat_id.clone(),
            role: role.clone(),
            labels: BTreeMap::new(),
        },
        rendered,
    };
    match send_gate.decide(&input) {
        Ok(SendVerdict::Allow) => Ok(()),
        Ok(SendVerdict::Deny { reason }) => Err(format!("SEND_DENIED: {reason}")),
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("unregistered_point") {
                Err(format!("PLUGIN_REQUIRED: {msg}"))
            } else {
                Err(format!("SEND_GATE_ERROR: {msg}"))
            }
        }
    }
}

fn union_tag_name(engine: &Engine<SqliteTrailStore, ManualClock>, debt: &OpenDebt) -> String {
    let Some(schema_name) = debt.shape().as_schema() else {
        return String::from("_tag");
    };
    let Some(schema) = engine.cases_spec().schemas().get(schema_name) else {
        return String::from("_tag");
    };
    match &schema.kind {
        TypeSchemaKind::Union { tag, .. } => tag.clone(),
        TypeSchemaKind::String { .. }
        | TypeSchemaKind::Number { .. }
        | TypeSchemaKind::Boolean { .. }
        | TypeSchemaKind::Literal(_)
        | TypeSchemaKind::Enum { .. }
        | TypeSchemaKind::Array { .. }
        | TypeSchemaKind::Struct { .. }
        | TypeSchemaKind::Ref(_) => String::from("_tag"),
    }
}

fn build_answer_skeleton(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    debt: &OpenDebt,
    inst: &Instructions,
) -> Value {
    let mut map = Map::new();
    let tag_key = union_tag_name(engine, debt);
    if inst.variants.len() == 1
        && let Some(only) = inst.variants.first()
    {
        map.insert(tag_key, Value::String(only.clone()));
    }
    for field in &inst.fields {
        if !field.required {
            continue;
        }
        let raw = field.path.as_str();
        let Some(name) = raw.strip_prefix('/') else {
            continue;
        };
        if !name.is_empty() && !name.contains('/') && !map.contains_key(name) {
            map.insert(name.to_owned(), Value::Null);
        }
    }
    Value::Object(map)
}

pub(super) fn cmd_draft<O: Write, E: Write>(
    args: &DraftArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut opened = match open_trail_and_gate(&args.trail, TrailMode::ReadOnly, &args.plugins) {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let res = execute_draft(args, &mut opened);
    if let Some(gate) = opened.send_gate {
        drop(gate.shutdown());
    }
    match res {
        Ok(out_path) => {
            writeln!(streams.out, "DRAFT_WRITTEN {out_path}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(msg) => fail_err(streams.err, &msg),
    }
}

fn execute_draft(args: &DraftArgs, opened: &mut OpenedTrail) -> Result<String, String> {
    let case_id = CaseId::new(&args.case).map_err(|e| format!("INVALID_CASE: {e}"))?;
    let seat_id = SeatId::new(&args.seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
    let debt = find_open_debt(&opened.engine, &case_id, &seat_id)?;
    let seat_role = opened
        .engine
        .seats()
        .get(&seat_id)
        .ok_or_else(|| format!("DEBT_NOT_OPEN: unknown seat {seat_id}"))?
        .role()
        .clone();
    let inst = match &args.variant {
        Some(tag) => answer_instructions_for_variant(opened.engine.cases_spec(), &debt, tag)
            .ok_or_else(|| format!("INVALID_VARIANT: variant {tag:?} is not allowed"))?,
        None => answer_instructions(opened.engine.cases_spec(), &debt),
    };
    let skeleton = build_answer_skeleton(&opened.engine, &debt, &inst);
    let draft_val = json!({
        "format": "telar.draft/1",
        "debt": {
            "case": case_id.as_str(),
            "seat": seat_id.as_str(),
            "role": seat_role.as_str(),
            "shape": inst.shape.as_str(),
            "variants": inst.variants,
        },
        "instructions": inst.to_json_value(),
        "answer": skeleton,
    });
    let text = format!(
        "{}\n",
        serde_json::to_string_pretty(&draft_val).map_err(|e| e.to_string())?
    );
    let gate_variant = args.variant.clone().or_else(|| {
        (inst.variants.len() == 1)
            .then(|| inst.variants.first().cloned())
            .flatten()
    });
    run_draft_gate(
        opened.send_gate.as_mut(),
        &opened.engine,
        (&case_id, &seat_id, &seat_role),
        (inst.shape, gate_variant, text.clone()),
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
    variants: Vec<String>,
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
    let variants = debt
        .get("variants")
        .and_then(ExactJson::as_array)
        .ok_or_else(|| String::from("INVALID_DRAFT: missing debt.variants"))?
        .iter()
        .filter_map(ExactJson::as_str)
        .map(ToOwned::to_owned)
        .collect();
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
        variants,
        answer,
        raw_text,
    })
}

fn verify_draft_debt(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    raw: &RawDraft,
) -> Result<OpenDebt, String> {
    let open = find_open_debt(engine, &raw.case_id, &raw.seat_id)?;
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

type DraftSubject = (SchemaName, Option<String>);

fn draft_gate_subject(raw: &RawDraft) -> Result<DraftSubject, String> {
    let shape = SchemaName::new(&raw.shape).map_err(|e| format!("INVALID_DRAFT: {e}"))?;
    let variant = (raw.variants.len() == 1)
        .then(|| raw.variants.first().cloned())
        .flatten();
    Ok((shape, variant))
}

fn format_field_problems_json(problems: &FieldProblems) -> Value {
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
    json!({ "ok": false, "fields": items })
}

pub(super) fn cmd_check_draft<O: Write, E: Write>(
    args: &DraftFileArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut opened = match open_trail_and_gate(&args.trail, TrailMode::ReadOnly, &args.plugins) {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let outcome = execute_check_draft(&args.file, &mut opened);
    if let Some(gate) = opened.send_gate {
        drop(gate.shutdown());
    }
    match outcome {
        Ok(None) => {
            writeln!(streams.out, "{{\"ok\":true,\"fields\":[]}}")?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Some(problems)) => {
            writeln!(streams.out, "{}", format_field_problems_json(&problems))?;
            Ok(ExitCode::from(1))
        }
        Err(msg) => fail_err(streams.err, &msg),
    }
}

fn execute_check_draft(
    file: &str,
    opened: &mut OpenedTrail,
) -> Result<Option<FieldProblems>, String> {
    let raw = load_raw_draft(file)?;
    let debt = verify_draft_debt(&opened.engine, &raw)?;
    let (shape, variant) = draft_gate_subject(&raw)?;
    run_draft_gate(
        opened.send_gate.as_mut(),
        &opened.engine,
        (&raw.case_id, &raw.seat_id, &raw.role),
        (shape, variant, raw.raw_text),
    )?;
    match check_answer(
        opened.engine.cases_spec(),
        &debt,
        &raw.answer,
        opened.engine.validators(),
    ) {
        Ok(_) => Ok(None),
        Err(problems) => Ok(Some(problems)),
    }
}

pub(super) fn cmd_answer<O: Write, E: Write>(
    args: &DraftFileArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut opened = match open_trail_and_gate(&args.trail, TrailMode::ReadWrite, &args.plugins) {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let outcome = execute_answer(&args.file, &mut opened);
    if let Some(gate) = opened.send_gate
        && let Err(err) = gate.shutdown()
    {
        return fail_err(streams.err, &format!("SEND_GATE_ERROR: {err}"));
    }
    match outcome {
        Ok(Ok(summary)) => {
            writeln!(streams.out, "{summary}")?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Err(problems)) => {
            writeln!(streams.out, "{}", format_field_problems_json(&problems))?;
            Ok(ExitCode::from(1))
        }
        Err(msg) => fail_err(streams.err, &msg),
    }
}

fn execute_answer(
    file: &str,
    opened: &mut OpenedTrail,
) -> Result<Result<String, FieldProblems>, String> {
    let raw = load_raw_draft(file)?;
    let debt = verify_draft_debt(&opened.engine, &raw)?;
    let (shape, variant) = draft_gate_subject(&raw)?;
    run_draft_gate(
        opened.send_gate.as_mut(),
        &opened.engine,
        (&raw.case_id, &raw.seat_id, &raw.role),
        (shape, variant, raw.raw_text),
    )?;
    let admitted = match check_answer(
        opened.engine.cases_spec(),
        &debt,
        &raw.answer,
        opened.engine.validators(),
    ) {
        Ok(admitted) => admitted,
        Err(problems) => return Ok(Err(problems)),
    };
    if let Some(gate) = &opened.send_gate {
        opened.engine.set_send_gate(Box::new(gate.clone()));
    }
    let entries = opened
        .engine
        .submit_admitted_answer(&raw.seat_id, admitted)
        .map_err(|e| format!("{}: {e}", e.code()))?;
    Ok(Ok(format!(
        "ANSWER_RECORDED {} {} ({} entries)",
        raw.case_id,
        raw.seat_id,
        entries.len()
    )))
}

fn fail_err(err: &mut impl Write, msg: &str) -> io::Result<ExitCode> {
    writeln!(err, "{msg}")?;
    Ok(ExitCode::from(1))
}
