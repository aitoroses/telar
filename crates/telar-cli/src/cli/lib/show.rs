use super::config::load_installation_name_from_cwd;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, fail_err, open_seat_trail, open_trail,
};
use super::home::{CliEnv, InstallationHome};
use super::plugins::{PluginArgParser, PluginSpec};
use super::refusal::{cli_refusal, render_refusal};
use super::{Streams, req_flag_val};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::{self, Write};
use telar_core::case::{
    BriefCaseGuide, BriefCaseSummary, BriefCondition, BriefDebt, BriefFileRef, BriefGuideSet,
    BriefParentOrder, BriefStep, BriefYou, CasePhase, CaseSnapshot, DebtReason, DebtSubject,
    Engine, OpenDebt, ReceiptKind, SeatBrief, SeatDelivery, SeatMessage,
};
use telar_core::protocol::{BriefPiece, CaseId, FactId, LabelValue, data_map_to_value};
use telar_core::seat::{SeatBinding, SeatId, SeatPhase, SeatRecord};
use telar_core::world::{ManualClock, TimestampMs};
use telar_powers::process::ExitCode;
use telar_store::sqlite::SqliteTrailStore;

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;

pub(super) struct ShowArgs {
    trail: Option<String>,
    request: Request,
    plugins: Vec<PluginSpec>,
}

enum Request {
    Show(Option<SeatId>),
    Read(Option<SeatId>, FactId),
}

#[derive(Clone, Copy)]
pub(super) enum Verb {
    Show,
    Read,
}

const SHOW_USAGE: &str = "usage: telar show [--trail <db> [--seat <id>] --json [--plugin ...]]";
const READ_USAGE: &str =
    "usage: telar read [<message> | --trail <db> --seat <id> --message <id> [--plugin ...]]";

pub(super) fn parse_show_args(rest: &[String], verb: Verb) -> Result<ShowArgs, String> {
    let (mut trail, mut seat, mut message, mut json) = (None, None, None, false);
    let mut parser = PluginArgParser::default();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match (verb, arg.as_str()) {
            (_, "--plugin") => parser.start_plugin(req_flag_val(&mut iter, "--plugin")?)?,
            (_, "--exec") => parser.set_exec(req_flag_val(&mut iter, "--exec")?)?,
            (_, "--arg") => parser.push_arg(req_flag_val(&mut iter, "--arg")?)?,
            (_, "--trail") => trail = Some(req_flag_val(&mut iter, "--trail")?.to_owned()),
            (_, "--seat") => {
                let raw = req_flag_val(&mut iter, "--seat")?;
                seat = Some(SeatId::new(raw).map_err(|e| format!("INVALID_SEAT: {e}"))?);
            }
            (Verb::Read, "--message") => {
                let raw = req_flag_val(&mut iter, "--message")?;
                message = Some(FactId::new(raw).map_err(|e| format!("INVALID_MESSAGE: {e}"))?);
            }
            (Verb::Show, "--json") => json = true,
            (Verb::Read, other) if !other.starts_with('-') && message.is_none() => {
                message = Some(FactId::new(other).map_err(|e| format!("INVALID_MESSAGE: {e}"))?);
            }
            (_, other) => return Err(format!("unknown argument {other}")),
        }
        if !matches!(arg.as_str(), "--plugin" | "--exec" | "--arg") {
            parser.finish_active()?;
        }
    }
    let plugins = parser.finish()?;
    let request = match (verb, &trail, seat, message) {
        (Verb::Show, Some(_), seat, None) if json => Some(Request::Show(seat)),
        (Verb::Show, None, None, None) => Some(Request::Show(None)),
        (Verb::Read, Some(_), Some(seat), Some(message)) => {
            Some(Request::Read(Some(seat), message))
        }
        (Verb::Read, None, None, Some(message)) => Some(Request::Read(None, message)),
        _ => None,
    };
    let usage = match verb {
        Verb::Show => SHOW_USAGE,
        Verb::Read => READ_USAGE,
    };
    let Some(request) = request else {
        return Err(usage.to_owned());
    };
    Ok(ShowArgs {
        trail,
        request,
        plugins,
    })
}

pub(super) fn cmd_show<O: Write, E: Write>(
    args: &ShowArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let resolved = match resolve_show_context(args, cli_env) {
        Ok(r) => r,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let mode = match args.request {
        Request::Show(_) => TrailMode::ReadOnly,
        Request::Read(..) => TrailMode::ReadWrite,
    };
    let opened = match (
        args.trail.as_ref(),
        resolved.seat.as_ref(),
        resolved.home.as_ref(),
    ) {
        (None, Some(seat), Some(home)) => open_seat_trail(home, seat.as_str(), mode),
        _ => open_trail(&resolved.trail, mode, &args.plugins),
    };
    let mut opened = match opened {
        Ok(o) => o,
        Err(msg) => return fail_err(streams.err, &msg),
    };
    let res = match (&args.request, resolved.seat) {
        (Request::Show(_), Some(seat_id)) => {
            seat_view(&opened.engine, &seat_id).map(|v| v.to_string())
        }
        (Request::Show(_), None) => {
            host_view_with_home(&opened.engine, resolved.home.as_ref()).map(|v| v.to_string())
        }
        (Request::Read(_, message), Some(seat_id)) => record_read(&mut opened, &seat_id, message),
        (Request::Read(_, _), None) => Err(String::from("INVALID_SEAT: TELAR_SEAT is not set")),
    };
    close_plugins(&opened.plugins, streams.err)?;
    match res {
        Ok(line) => {
            writeln!(streams.out, "{line}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(msg) => fail_err(streams.err, &msg),
    }
}

struct ResolvedShow {
    trail: String,
    seat: Option<SeatId>,
    home: Option<InstallationHome>,
}

fn resolve_show_context(args: &ShowArgs, cli_env: &CliEnv) -> Result<ResolvedShow, String> {
    if let Some(trail) = &args.trail {
        let seat = match &args.request {
            Request::Show(seat) | Request::Read(seat, _) => seat.clone(),
        };
        return Ok(ResolvedShow {
            trail: trail.clone(),
            seat,
            home: None,
        });
    }
    if let Some(addr) = cli_env.seat_address()? {
        let home = InstallationHome::resolve(&addr.installation, cli_env)?;
        let seat = SeatId::new(&addr.seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
        return Ok(ResolvedShow {
            trail: home.trail_path_str()?,
            seat: Some(seat),
            home: Some(home),
        });
    }
    let name = load_installation_name_from_cwd()?;
    let home = InstallationHome::resolve(&name, cli_env)?;
    Ok(ResolvedShow {
        trail: home.trail_path_str()?,
        seat: None,
        home: Some(home),
    })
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

fn debt_value(debt: &OpenDebt) -> Value {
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

fn binding_value(binding: &SeatBinding) -> Value {
    match binding {
        SeatBinding::Case { case_id } => json!({"kind": "case", "case": case_id.as_str()}),
        SeatBinding::Scope { scope } => json!({"kind": "scope", "scope": scope.as_str()}),
        SeatBinding::All => json!({"kind": "all"}),
    }
}

fn seat_value(seat: &SeatRecord) -> Value {
    let labels: Map<String, Value> = seat
        .labels()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), json!(v.as_str())))
        .collect();
    let phase = match seat.phase() {
        SeatPhase::Active => "active",
        SeatPhase::Closed => "closed",
    };
    json!({
        "id": seat.id().as_str(),
        "role": seat.role().as_str(),
        "binding": binding_value(seat.binding()),
        "labels": labels,
        "phase": phase,
    })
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
    let view = engine.seat_view(seat_id).ok_or_else(unknown)?;
    let brief = engine.seat_brief(seat_id).ok_or_else(unknown)?;
    let cases: Vec<Value> = view
        .case_data()
        .iter()
        .filter_map(|(cid, data)| {
            let snap = engine.snapshot(cid)?;
            Some(json!({
                "id": cid.as_str(),
                "protocol": snap.protocol().as_str(),
                "parent": snap.parent().map(CaseId::as_str),
                "scope": snap.scope(),
                "state": snap.state().as_str(),
                "phase": snap.phase().as_str(),
                "data": data_map_to_value(data),
            }))
        })
        .collect();
    let debts: Vec<Value> = engine.seat_debts(seat_id).iter().map(debt_value).collect();
    let messages: Vec<Value> = (engine.seat_messages(seat_id).iter())
        .map(message_value)
        .collect();
    Ok(json!({
        "format": "telar.show/1",
        "view": "seat",
        "seat": seat_value(seat),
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
        .flat_map(|sid| engine.seat_debts(sid))
        .collect();
    let cases = engine.snapshots().into_keys();
    let debts = cases.flat_map(|cid| engine.debts(&cid));
    debts
        .filter(|debt| uncovered(debt, &seated).is_some())
        .collect()
}

fn unseated_debts(engine: &TrailEngine) -> Vec<Value> {
    let seated: Vec<OpenDebt> = active_seats(engine)
        .flat_map(|sid| engine.seat_debts(sid))
        .collect();
    let cases = engine.snapshots().into_keys();
    let debts = cases.flat_map(|cid| engine.debts(&cid));
    debts.filter_map(|debt| uncovered(&debt, &seated)).collect()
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
            let cases = engine.seat_cases(sid);
            !cases.is_empty() && cases.iter().all(ended)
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

pub(super) fn host_view_with_home(
    engine: &TrailEngine,
    home: Option<&InstallationHome>,
) -> Result<Value, String> {
    let checks: Vec<Value> = (engine.awaited_checks().iter())
        .map(|c| json!({"check": c.check().as_str(), "args": data_map_to_value(c.args())}))
        .collect();
    let receipts: Vec<Value> = (engine.open_receipts().iter())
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
        .collect();
    let active: BTreeSet<String> = active_seats(engine)
        .map(|sid| sid.as_str().to_owned())
        .collect();
    let stuck: Vec<Value> = match home {
        Some(h) => h
            .read_stuck_seats(&active)?
            .into_iter()
            .map(|r| json!({"seat": r.seat, "thread": r.thread, "digest": r.digest}))
            .collect(),
        None => Vec::new(),
    };
    Ok(json!({
        "format": "telar.show/1",
        "view": "host",
        "awaitedChecks": checks,
        "seats": seated(engine),
        "unseatedDebts": unseated_debts(engine),
        "unreadSeats": unread_seats(engine),
        "openReceipts": receipts,
        "nextDeadline": engine.next_deadline().map(TimestampMs::as_i64),
        "endedSeats": ended_seats(engine),
        "stuckSeats": stuck,
    }))
}
