use super::config::load_installation_name_from_cwd;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, fail_err, open_seat_trail, open_trail,
};
use super::home::{CliEnv, InstallationHome};
use super::plugins::{PluginArgParser, PluginSpec};
use super::{Streams, req_flag_val};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::{self, Write};
use telar_core::case::{
    CasePhase, CaseSnapshot, DebtReason, DebtSubject, Engine, OpenDebt, ReceiptKind, SeatDelivery,
    SeatMessage,
};
use telar_core::protocol::{CaseId, FactId, LabelValue, data_map_to_value};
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
        (None, Some(_), Some(home)) => open_seat_trail(home, mode),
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

fn seat_value(seat: &SeatRecord) -> Value {
    let binding = match seat.binding() {
        SeatBinding::Case { case_id } => json!({"kind": "case", "case": case_id.as_str()}),
        SeatBinding::Scope { scope } => json!({"kind": "scope", "scope": scope.as_str()}),
        SeatBinding::All => json!({"kind": "all"}),
    };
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
        "binding": binding,
        "labels": labels,
        "phase": phase,
    })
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
    let unknown = || format!("UNKNOWN_SEAT: {seat_id}");
    let seat = engine.seats().get(seat_id).ok_or_else(unknown)?;
    let view = engine.seat_view(seat_id).ok_or_else(unknown)?;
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
        "unseatedDebts": unseated_debts(engine),
        "unreadSeats": unread_seats(engine),
        "openReceipts": receipts,
        "nextDeadline": engine.next_deadline().map(TimestampMs::as_i64),
        "endedSeats": ended_seats(engine),
        "stuckSeats": stuck,
    }))
}
