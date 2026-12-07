use super::context::Context;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, fail_err, open_home_trail, open_seat_trail,
    open_trail_from,
};
use super::home::{
    CHECK_ERRORS, CliEnv, ErrorRecord, InstallationHome, PauseState, RegisteredInstance,
    SEAT_KEY_ERRORS, UnobservableMap, awaited_check_key, seat_key_error_key,
};
use super::plugins::InstallationSource;
use super::refusal::{cli_refusal, render_refusal};
use super::seat_identity::{
    resolve_manual_seat_for_read, resolve_manual_seat_for_show, resolve_seat_context,
};
use super::status_all::cmd_status_all;
use super::status_text::render_instance;
use super::table::OutputFormat;
use super::{Streams, req_flag_val};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use telar_core::case::{
    AwaitedCheck, BriefCaseGuide, BriefCaseSummary, BriefCondition, BriefDebt, BriefFileRef,
    BriefGuideSet, BriefParentOrder, BriefStep, BriefYou, CaseDoc, CasePhase, CaseSnapshot,
    DebtReason, DebtSubject, Engine, OpenDebt, ReadScope, ReceiptKind, Refusal, SeatBrief,
    SeatDelivery, SeatDoc, SeatMessage,
};
use telar_core::protocol::{BriefPiece, CaseId, FactId, LabelValue, data_map_to_value};
use telar_core::seat::{Principal, SeatId, SeatKey, SeatPhase};
use telar_core::world::{ManualClock, TimestampMs};
use telar_powers::process::ExitCode;
use telar_scenario::explore::stranded_cases;
use telar_store::sqlite::SqliteTrailStore;

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;

pub(super) enum ShowArgs {
    Show {
        seat: Option<String>,
    },
    Read {
        message: FactId,
        seat: Option<String>,
    },
    Status(OutputFormat),
    StatusAll(OutputFormat),
}

#[derive(Clone, Copy)]
pub(super) enum Verb {
    Show,
    Read,
    Status,
}

pub(super) fn parse_show_args(rest: &[String], verb: Verb) -> Result<ShowArgs, String> {
    match verb {
        Verb::Status => parse_status_args(rest),
        Verb::Show => parse_seat_only_args(rest, "usage: telar show [--seat <seat>]")
            .map(|seat| ShowArgs::Show { seat }),
        Verb::Read => parse_read_args(rest),
    }
}

fn parse_status_args(rest: &[String]) -> Result<ShowArgs, String> {
    const USAGE: &str = "usage: telar status [--all] [--json]";
    let (mut all, mut format) = (false, OutputFormat::Auto);
    for arg in rest {
        match arg.as_str() {
            "--all" if !all => all = true,
            "--json" if format == OutputFormat::Auto => format = OutputFormat::Json,
            _ => return Err(USAGE.to_owned()),
        }
    }
    if all {
        Ok(ShowArgs::StatusAll(format))
    } else {
        Ok(ShowArgs::Status(format))
    }
}

fn parse_seat_only_args(rest: &[String], usage: &str) -> Result<Option<String>, String> {
    match rest {
        [] => Ok(None),
        [flag, seat] if flag == "--seat" => Ok(Some(seat.clone())),
        _ => Err(usage.to_owned()),
    }
}

fn parse_read_args(rest: &[String]) -> Result<ShowArgs, String> {
    const USAGE: &str = "usage: telar read <message> [--seat <seat>]";
    let (mut raw_message, mut seat) = (None, None);
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--seat" => seat = Some(req_flag_val(&mut iter, "--seat")?.to_owned()),
            other if other.starts_with('-') => return Err(USAGE.to_owned()),
            other if raw_message.is_none() => raw_message = Some(other.to_owned()),
            _ => return Err(USAGE.to_owned()),
        }
    }
    let Some(raw) = raw_message else {
        return Err(USAGE.to_owned());
    };
    let message = FactId::new(&raw).map_err(|e| format!("INVALID_MESSAGE: {e}"))?;
    Ok(ShowArgs::Read { message, seat })
}

pub(super) fn cmd_show<O: Write, E: Write>(
    args: &ShowArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let res = match args {
        ShowArgs::StatusAll(format) => cmd_status_all(*format, cli_env, streams.err)
            .map_err(|refusal| render_refusal(&refusal)),
        ShowArgs::Status(format) => Context::resolve(cli_env)
            .map_err(|refusal| render_refusal(&refusal))
            .and_then(|context| match context.seat() {
                None => host_status(&context, *format, cli_env, streams.err),
                Some(_) => Err(render_refusal(&cli_refusal(
                    "STATUS_NEEDS_HOST",
                    "the host view shows every case, and a seat sees only its own view",
                    "Run telar show for this seat's view, or telar status without TELAR_SEAT.",
                ))),
            }),
        ShowArgs::Show { seat } => resolve_seat_context(seat.as_deref(), cli_env)
            .and_then(|context| seat_command(args, &context, cli_env, streams.err)),
        ShowArgs::Read { seat, .. } => resolve_seat_context(seat.as_deref(), cli_env)
            .and_then(|context| seat_command(args, &context, cli_env, streams.err)),
    };
    match res {
        Ok(line) => {
            writeln!(streams.out, "{line}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(msg) => fail_err(streams.err, &msg),
    }
}

fn host_status(
    context: &Context,
    format: OutputFormat,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<String, String> {
    let rendered = |refusal: Refusal| render_refusal(&refusal);
    let home = context.home(cli_env).map_err(rendered)?;
    let dir = context.require_config_dir(cli_env).map_err(rendered)?;
    if format == OutputFormat::Auto {
        let paused = home
            .read_host_meta()?
            .map_or(PauseState::Active, |m| m.paused);
        let reg = RegisteredInstance {
            home,
            config_dir: dir,
            paused,
        };
        return Ok(render_instance(&reg, err));
    }
    let opened = open_trail_from(
        &home.trail_path_str()?,
        TrailMode::ReadOnly,
        InstallationSource::Dir(&dir),
    )?;
    let unobservable = home.read_unobservable(err);
    let view =
        host_view_with_home(&opened.engine, (Some(&home), &unobservable)).map(|v| v.to_string());
    close_plugins(&opened.plugins, err).map_err(|e| e.to_string())?;
    view
}

fn seat_command(
    args: &ShowArgs,
    context: &Context,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<String, String> {
    let home = context.home(cli_env).map_err(|r| render_refusal(&r))?;
    let mode = match args {
        ShowArgs::Read { .. } => TrailMode::ReadWrite,
        ShowArgs::Show { .. } | ShowArgs::Status(_) | ShowArgs::StatusAll(_) => TrailMode::ReadOnly,
    };
    let mut opened = match context.seat() {
        Some(address) => open_seat_trail(&home, &address.seat, mode)?,
        None => open_home_trail(&home, mode)?,
    };
    let seat_id = match (context.seat(), args) {
        (Some(address), _) => SeatId::new(&address.seat).map_err(|e| format!("INVALID_SEAT: {e}")),
        (None, ShowArgs::Read { message, .. }) => {
            resolve_manual_seat_for_read(&opened.engine, &home.name, message)
        }
        (None, ShowArgs::Show { .. } | ShowArgs::Status(_) | ShowArgs::StatusAll(_)) => {
            resolve_manual_seat_for_show(&opened.engine, &home.name)
        }
    };
    let res = seat_id.and_then(|sid| match args {
        ShowArgs::Read { message, .. } => record_read(&mut opened, &sid, message),
        ShowArgs::Show { .. } | ShowArgs::Status(_) | ShowArgs::StatusAll(_) => {
            seat_view(&opened.engine, &sid).map(|v| v.to_string())
        }
    });
    close_plugins(&opened.plugins, err).map_err(|e| e.to_string())?;
    res
}

fn record_read(
    opened: &mut OpenedTrail,
    seat_id: &SeatId,
    message: &FactId,
) -> Result<String, String> {
    let messages = opened.engine.seat_messages(seat_id).into_iter();
    let case_id = (messages.map(|m| (m.case_id, m.message)))
        .find_map(|(case_id, id)| (&id == message).then_some(case_id))
        .ok_or_else(|| format!("UNKNOWN_MESSAGE: {message} was never sent to seat {seat_id}"))?;
    let entries =
        (opened.engine.record_read(&case_id, seat_id, message)).map_err(|e| engine_err(&e))?;
    opened.commit()?;
    Ok(format!(
        "READ_RECORDED {case_id} {seat_id} {message} ({} entries)",
        entries.len()
    ))
}

pub(super) fn debt_value(debt: &OpenDebt) -> Value {
    let mut value = json!({
        "case": debt.case_id().as_str(),
        "role": debt.role().as_str(),
        "shape": debt.shape().as_str(),
        "variants": debt.variants(),
        "waiting": debt.is_waiting(),
    });
    let message = match debt.subject() {
        DebtSubject::Message(id) => Some(("message", json!(id.as_str()))),
        DebtSubject::State => None,
    };
    let bound = (debt.reason())
        .map(|DebtReason::BoundReached { step, .. }| ("boundReached", json!(step.as_str())));
    let label = debt.seat_label().map(|label| {
        let values: Vec<&str> = label.values().iter().map(LabelValue::as_str).collect();
        (
            "seatLabel",
            json!({"key": label.key().as_str(), "values": values}),
        )
    });
    if let Some(map) = value.as_object_mut() {
        map.extend(
            message
                .into_iter()
                .chain(bound)
                .chain(label)
                .map(|(k, v)| (k.to_owned(), v)),
        );
    }
    value
}

fn binding_value(binding: &SeatKey) -> Value {
    match binding {
        SeatKey::Case { case_id } => json!({"kind": "case", "case": case_id.as_str()}),
        SeatKey::All => json!({"kind": "all"}),
        SeatKey::Field { field, value } => {
            json!({"kind": "field", "field": field.as_str(), "value": value.as_str()})
        }
        SeatKey::Ancestor { protocol, case_id } => {
            json!({"kind": "ancestor", "protocol": protocol.as_str(), "case": case_id.as_str()})
        }
    }
}

pub(super) fn seat_doc_value(seat: &SeatDoc) -> Value {
    let labels: Map<String, Value> = seat
        .labels
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), json!(v.as_str())))
        .collect();
    let phase = match seat.phase {
        SeatPhase::Active => "active",
        SeatPhase::Closed => "closed",
    };
    json!({
        "id": seat.id.as_str(),
        "role": seat.role.as_str(),
        "binding": binding_value(&seat.binding),
        "labels": labels,
        "phase": phase,
    })
}

pub(super) fn case_doc_value(case: &CaseDoc) -> Value {
    json!({
        "id": case.id.as_str(),
        "protocol": case.protocol.as_str(),
        "parent": case.parent.as_ref().map(CaseId::as_str),
        "scope": case.scope,
        "state": case.state.as_str(),
        "phase": case.phase.as_str(),
        "data": data_map_to_value(&case.data),
    })
}

fn awaiting_case_value(scope: &ReadScope<'_>, case: &CaseDoc) -> Value {
    let mut value = case_doc_value(case);
    let awaits: Vec<Value> = (scope.awaits(&case.id).iter())
        .map(|awaited| json!({"case": awaited.case, "phase": awaited.phase.map(CasePhase::as_str)}))
        .collect();
    if let Some(map) = value.as_object_mut().filter(|_| !awaits.is_empty()) {
        map.insert(String::from("awaits"), Value::Array(awaits));
    }
    value
}

fn brief_you_value(you: &BriefYou) -> Value {
    let labels: Map<String, Value> = you
        .labels
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), json!(v.as_str())))
        .collect();
    json!({
        "id": you.seat_id.as_str(),
        "role": you.role.as_str(),
        "binding": binding_value(&you.binding),
        "labels": labels,
        "guide": you.guide,
    })
}

fn brief_cond_value(c: &BriefCondition) -> Value {
    json!({
        "kind": c.kind,
        "detail": c.detail,
        "met": c.met,
        "guide": c.guide,
    })
}

fn brief_step_value(s: &BriefStep) -> Value {
    let conds: Vec<Value> = s.conditions.iter().map(brief_cond_value).collect();
    json!({
        "name": s.name.as_str(),
        "to": s.to.as_str(),
        "guide": s.guide,
        "boundGuide": s.bound_guide,
        "conditions": conds,
    })
}

fn brief_debt_value(d: &BriefDebt) -> Value {
    let steps: Vec<Value> = d.steps.iter().map(brief_step_value).collect();
    let missing: Vec<Value> = d.missing.iter().map(brief_cond_value).collect();
    json!({
        "debt": debt_value(&d.debt),
        "protocol": d.protocol.as_str(),
        "state": d.state.as_str(),
        "specVersion": d.spec_version.as_str(),
        "contract": d.contract.to_json_value(),
        "contractGuide": d.contract_guide,
        "boundGuide": d.bound_guide,
        "steps": steps,
        "missing": missing,
    })
}

fn brief_case_guide_value(c: &BriefCaseGuide) -> Value {
    let steps: Vec<Value> = c
        .steps
        .iter()
        .map(|s| json!({"step": s.step.as_str(), "guide": s.guide}))
        .collect();
    let conditions: Vec<Value> = c
        .conditions
        .iter()
        .map(|cond| {
            json!({
                "step": cond.step.as_str(),
                "kind": cond.kind,
                "detail": cond.detail,
                "met": cond.met,
                "guide": cond.guide,
            })
        })
        .collect();
    let classes: Vec<Value> = c
        .classes
        .iter()
        .map(|cl| json!({"class": cl.class.as_str(), "guide": cl.guide}))
        .collect();
    let contracts: Vec<Value> = c
        .contracts
        .iter()
        .map(|ct| json!({"shape": ct.shape.as_str(), "guide": ct.guide}))
        .collect();
    json!({
        "case": c.case_id.as_str(),
        "protocol": c.protocol.as_str(),
        "state": c.state.as_str(),
        "specVersion": c.spec_version.as_str(),
        "role": c.role,
        "protocolGuide": c.protocol_guide,
        "steps": steps,
        "conditions": conditions,
        "classes": classes,
        "contracts": contracts,
    })
}

fn brief_guide_value(g: &BriefGuideSet) -> Value {
    let cases: Vec<Value> = g.cases.iter().map(brief_case_guide_value).collect();
    json!({ "role": g.role, "cases": cases })
}

fn brief_parent_value(p: &BriefParentOrder) -> Value {
    json!({
        "case": p.case_id.as_str(),
        "parent": p.parent_id.as_str(),
        "protocol": p.protocol.as_str(),
        "state": p.state.as_str(),
        "data": data_map_to_value(&p.data),
    })
}

fn brief_file_value(f: &BriefFileRef) -> Value {
    json!({
        "case": f.case_id.as_str(),
        "field": f.field,
        "path": f.path,
    })
}

fn brief_summary_value(s: &BriefCaseSummary) -> Value {
    json!({
        "case": s.case_id.as_str(),
        "protocol": s.protocol.as_str(),
        "state": s.state.as_str(),
        "phase": s.phase.as_str(),
        "data": data_map_to_value(&s.data),
    })
}

fn brief_value(brief: &SeatBrief) -> Value {
    let pieces: Vec<&str> = brief
        .pieces
        .iter()
        .copied()
        .map(BriefPiece::as_str)
        .collect();
    let mut map = Map::new();
    map.insert(String::from("pieces"), json!(pieces));
    if let Some(you) = &brief.you {
        map.insert(String::from("you"), brief_you_value(you));
    }
    if let Some(owes) = &brief.owes {
        let items: Vec<Value> = owes.iter().map(brief_debt_value).collect();
        map.insert(String::from("owes"), Value::Array(items));
    }
    if let Some(guide) = &brief.guide {
        map.insert(String::from("guide"), brief_guide_value(guide));
    }
    if let Some(asked) = &brief.asked {
        let items: Vec<Value> = asked.iter().map(message_value).collect();
        map.insert(String::from("asked"), Value::Array(items));
    }
    if let Some(parents) = &brief.parent_order {
        let items: Vec<Value> = parents.iter().map(brief_parent_value).collect();
        map.insert(String::from("parentOrder"), Value::Array(items));
    }
    if let Some(files) = &brief.file {
        let items: Vec<Value> = files.iter().map(brief_file_value).collect();
        map.insert(String::from("file"), Value::Array(items));
    }
    if let Some(summaries) = &brief.summary {
        let items: Vec<Value> = summaries.iter().map(brief_summary_value).collect();
        map.insert(String::from("summary"), Value::Array(items));
    }
    Value::Object(map)
}

fn message_value(msg: &SeatMessage) -> Value {
    let (delivery, text, read) = match &msg.delivery {
        SeatDelivery::Delivered { rendered, read } => ("delivered", Some(rendered), *read),
        SeatDelivery::Withheld => ("withheld", None, false),
    };
    json!({
        "case": msg.case_id.as_str(),
        "message": msg.message.as_str(),
        "kind": msg.message_kind.as_str(),
        "ack": msg.ack.as_str(),
        "delivery": delivery,
        "text": text,
        "read": read,
    })
}

fn seat_view(engine: &TrailEngine, seat_id: &SeatId) -> Result<Value, String> {
    let unknown = || {
        render_refusal(&cli_refusal(
            "UNKNOWN_SEAT",
            format!("the trail has no seat {seat_id}"),
            "Use the TELAR_SEAT the host gave this seat.",
        ))
    };
    let seat = engine.seats().get(seat_id).ok_or_else(unknown)?;
    let brief = engine.seat_brief(seat_id).ok_or_else(unknown)?;
    let scope = engine.read_scope(&Principal::Seat(seat_id.clone()));
    let cases: Vec<Value> = (scope.visible().iter())
        .filter_map(|id| {
            scope
                .case(id)
                .map(|case| awaiting_case_value(&scope, &case))
        })
        .collect();
    let debts: Vec<Value> = engine.seat_debts(seat_id).iter().map(debt_value).collect();
    let messages: Vec<Value> = (engine.seat_messages(seat_id).iter())
        .map(message_value)
        .collect();
    Ok(json!({
        "format": "telar.show/1",
        "view": "seat",
        "seat": seat_doc_value(&SeatDoc::from(seat)),
        "debts": debts,
        "cases": cases,
        "messages": messages,
        "brief": brief_value(&brief),
    }))
}

fn active_seats(engine: &TrailEngine) -> impl Iterator<Item = &SeatId> {
    let seats = engine.seats().iter();
    seats
        .filter(|(_, s)| s.as_active().is_some())
        .map(|(id, _)| id)
}

fn same_debt(a: &OpenDebt, b: &OpenDebt) -> bool {
    (a.case_id(), a.role(), a.shape()) == (b.case_id(), b.role(), b.shape())
        && (a.subject(), a.reason(), a.seat_label()) == (b.subject(), b.reason(), b.seat_label())
}

fn uncovered(debt: &OpenDebt, seated: &[OpenDebt]) -> Option<Value> {
    let covering: Vec<&OpenDebt> = seated.iter().filter(|s| same_debt(s, debt)).collect();
    let covers = |v: &String| {
        covering
            .iter()
            .any(|s| s.variants().is_none_or(|sv| sv.contains(v)))
    };
    let variants = match debt.variants() {
        None => covering.is_empty().then_some(Value::Null)?,
        Some(all) => {
            let left: Vec<&String> = all.iter().filter(|v| !covers(v)).collect();
            (!left.is_empty()).then(|| json!(left))?
        }
    };
    let mut value = debt_value(debt);
    if let Some(map) = value.as_object_mut() {
        map.insert("variants".to_owned(), variants);
    }
    Some(value)
}

pub(super) fn uncovered_debts(engine: &TrailEngine) -> Vec<OpenDebt> {
    let seated: Vec<OpenDebt> = active_seats(engine)
        .filter(|sid| engine.seat_matches_binding(sid))
        .flat_map(|sid| engine.seat_answerable(sid))
        .collect();
    let cases = engine.snapshots().into_keys();
    let debts = cases.flat_map(|cid| engine.answerable(&cid));
    debts
        .filter(|debt| uncovered(debt, &seated).is_some())
        .collect()
}

fn seated_debts(engine: &TrailEngine) -> Vec<OpenDebt> {
    active_seats(engine)
        .flat_map(|sid| engine.seat_debts(sid))
        .collect()
}

pub(super) fn unseated(engine: &TrailEngine) -> Vec<OpenDebt> {
    let seated = seated_debts(engine);
    let cases = engine.snapshots().into_keys();
    let debts = cases.flat_map(|cid| engine.debts(&cid));
    debts
        .filter(|debt| uncovered(debt, &seated).is_some())
        .collect()
}

fn unseated_debts(engine: &TrailEngine, errors: &BTreeMap<String, ErrorRecord>) -> Vec<Value> {
    let seated = seated_debts(engine);
    let with_error = |debt: &OpenDebt, mut value: Value| {
        let key = seat_key_error_key(debt.role().as_str(), debt.case_id().as_str());
        if let Some(err) = errors.get(&key)
            && let Some(obj) = value.as_object_mut()
        {
            obj.insert(String::from("error"), error_value(err));
        }
        value
    };
    unseated(engine)
        .iter()
        .filter_map(|debt| uncovered(debt, &seated).map(|v| with_error(debt, v)))
        .collect()
}

fn error_value(err: &ErrorRecord) -> Value {
    json!({"code": err.code, "message": err.message, "fix": err.fix})
}

fn home_map<T: DeserializeOwned>(
    home: Option<&InstallationHome>,
    file: &str,
) -> Result<BTreeMap<String, T>, String> {
    home.map_or_else(|| Ok(BTreeMap::new()), |h| h.read_state_map(file))
}

fn seated(engine: &TrailEngine) -> Vec<Value> {
    let seats = engine.seats().iter();
    seats
        .filter(|(_, s)| s.as_active().is_some())
        .map(|(id, s)| json!({"seat": id.as_str(), "role": s.role().as_str()}))
        .collect()
}

fn unread_seats(engine: &TrailEngine) -> Vec<Value> {
    let unread = active_seats(engine).filter_map(|sid| {
        let messages: Vec<Value> = (engine.seat_messages(sid).iter())
            .filter(|m| m.is_unread())
            .map(|m| json!({"case": m.case_id.as_str(), "message": m.message.as_str()}))
            .collect();
        (!messages.is_empty()).then(|| json!({"seat": sid.as_str(), "messages": messages}))
    });
    unread.collect()
}

pub(super) fn ended_seat_ids(engine: &TrailEngine) -> Vec<SeatId> {
    let ended = |cid: &CaseId| {
        let phase = engine.snapshot(cid).map(CaseSnapshot::phase);
        matches!(phase, Some(CasePhase::Closed | CasePhase::Cancelled))
    };
    active_seats(engine)
        .filter(|sid| {
            let Some(anchor) = engine.seats().get(sid).and_then(|s| match s.binding() {
                SeatKey::Case { case_id } | SeatKey::Ancestor { case_id, .. } => Some(case_id),
                SeatKey::All | SeatKey::Field { .. } => None,
            }) else {
                return false;
            };
            let cases = engine.seat_cases(sid);
            ended(anchor) && !cases.is_empty() && cases.iter().all(ended)
        })
        .cloned()
        .collect()
}

fn ended_seats(engine: &TrailEngine) -> Vec<Value> {
    ended_seat_ids(engine)
        .iter()
        .map(|sid| json!(sid.as_str()))
        .collect()
}

fn awaited_checks_view(
    engine: &TrailEngine,
    (home, unobservable): (Option<&InstallationHome>, &UnobservableMap),
) -> Result<Vec<Value>, String> {
    let check_errors: BTreeMap<String, ErrorRecord> = home_map(home, CHECK_ERRORS)?;
    Ok(engine
        .awaited_checks()
        .iter()
        .map(|c| {
            let key = awaited_check_key(c);
            let mut item =
                json!({"check": c.check().as_str(), "args": data_map_to_value(c.args())});
            if let Some(obj) = item.as_object_mut() {
                if let Some(err) = check_errors.get(&key) {
                    obj.insert(String::from("error"), error_value(err));
                }
                if let Some(u) = unobservable.get(&key) {
                    obj.insert(
                        String::from("unobservable"),
                        json!({"why": u.why, "since": u.since}),
                    );
                }
            }
            item
        })
        .collect())
}

pub(super) struct StuckCase {
    pub case: CaseId,
    pub waits: Vec<String>,
}

pub(super) fn stuck_cases(engine: &TrailEngine, unobservable: &UnobservableMap) -> Vec<StuckCase> {
    let why = |c: &AwaitedCheck| unobservable.get(&awaited_check_key(c));
    let stuck = stranded_cases(engine, |c| why(c).is_some()).into_iter();
    stuck
        .map(|(case, spent)| {
            let checks = engine.case_awaited_checks(case.id());
            let mut waits: Vec<String> = (checks.iter())
                .filter_map(|c| {
                    let (check, args) = (c.check().as_str(), data_map_to_value(c.args()));
                    why(c).map(|u| format!("waits on {check} {args}: {}", u.why))
                })
                .collect();
            let state = case.state();
            waits.extend(spent.iter().map(|(step, role)| {
                format!("step {step} by {role} already ran from {state} and left the case there")
            }));
            StuckCase {
                case: case.id().clone(),
                waits,
            }
        })
        .collect()
}

const STOPPED_HOST_HINT: &str = "No telar host is running. Start it with `telar host`, or run it under launchd, systemd, or cron (see docs/reference/host.md).";

fn open_receipts_view(engine: &TrailEngine) -> Vec<Value> {
    (engine.open_receipts().iter())
        .map(|r| {
            let kind = match r.kind() {
                ReceiptKind::Read => "read",
                ReceiptKind::Answer => "answer",
            };
            let delivered: Vec<&str> = r.delivered_seats().iter().map(SeatId::as_str).collect();
            json!({
                "case": r.case_id().as_str(),
                "message": r.message().as_str(),
                "toRole": r.to_role().as_str(),
                "kind": kind,
                "deliveredSeats": delivered,
                "deadlineAt": r.deadline_at().map(TimestampMs::as_i64),
            })
        })
        .collect()
}

fn stuck_seats_view(
    engine: &TrailEngine,
    home: Option<&InstallationHome>,
) -> Result<Vec<Value>, String> {
    let active: BTreeSet<String> = active_seats(engine)
        .map(|sid| sid.as_str().to_owned())
        .collect();
    match home {
        Some(h) => Ok(h
            .read_stuck_seats(&active)?
            .into_iter()
            .map(|r| json!({"seat": r.seat, "thread": r.thread, "digest": r.digest}))
            .collect()),
        None => Ok(Vec::new()),
    }
}

fn has_waiting_work(engine: &TrailEngine, queues: &[&[Value]]) -> bool {
    queues.iter().any(|q| !q.is_empty())
        || engine.next_deadline().is_some()
        || !engine.pending_actions().is_empty()
        || active_seats(engine).any(|sid| engine.seat_debts(sid).iter().any(OpenDebt::is_waiting))
}

fn host_view_with_home(
    engine: &TrailEngine,
    (home, unobservable): (Option<&InstallationHome>, &UnobservableMap),
) -> Result<Value, String> {
    let host_running = match home {
        Some(h) => h.is_host_running()?,
        None => false,
    };
    let last_pass_at = match home {
        Some(h) => h.read_last_pass()?,
        None => None,
    };
    let checks = awaited_checks_view(engine, (home, unobservable))?;
    let unseated = unseated_debts(engine, &home_map(home, SEAT_KEY_ERRORS)?);
    let unread = unread_seats(engine);
    let ended = ended_seats(engine);
    let waiting = has_waiting_work(engine, &[&checks, &unseated, &unread, &ended]);
    let mut doc = json!({
        "format": "telar.show/1",
        "view": "host",
        "hostRunning": host_running,
        "lastPassAt": last_pass_at.map(|record| record.last_pass_at),
        "awaitedChecks": checks,
        "seats": seated(engine),
        "unseatedDebts": unseated,
        "unreadSeats": unread,
        "openReceipts": open_receipts_view(engine),
        "nextDeadline": engine.next_deadline().map(TimestampMs::as_i64),
        "endedSeats": ended,
        "stuckSeats": stuck_seats_view(engine, home)?,
    });
    if !host_running
        && waiting
        && let Some(map) = doc.as_object_mut()
    {
        map.insert(String::from("hint"), json!(STOPPED_HOST_HINT));
    }
    Ok(doc)
}
