use super::args::Format;
use super::case_view::{PagerMode, emit_paged, layout, now};
use super::context::Context;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, open_home_trail, open_seat_trail,
    open_trail_from,
};
use super::home::{
    CHECK_ERRORS, CliEnv, ErrorRecord, InstallationHome, PauseState, RegisteredInstance,
    SEAT_KEY_ERRORS, UnobservableMap, awaited_check_key, seat_key_error_key,
};
use super::host_runner::verified_stuck_notice_replies;
use super::plugins::InstallationSource;
use super::query::{SectionTarget, cache_for, evaluate_sections, open_readonly_store};
use super::refusal::{cli_refusal, render_refusal};
use super::seat_identity::{
    resolve_manual_seat_for_read, resolve_manual_seat_for_show_world, resolve_seat_context,
};
use super::status_all::cmd_status_all;
use super::status_text::render_instance;
use super::{Streams, default_evaluators, default_validators};
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use telar_core::case::{
    AwaitedCheck, CasePhase, CaseSnapshot, Engine, OpenDebt, ReceiptKind, Refusal, ReplayedWorld,
    SeatDoc, replay_from_store_with,
};
use telar_core::protocol::{CaseId, DisplaySectionSpec, FactId, data_map_to_value};
use telar_core::seat::{Principal, SeatId, SeatKey, SeatPhase, SeatRecord};
use telar_core::world::{ManualClock, TimestampMs};
use telar_powers::process::ExitCode;
use telar_scenario::explore::stranded_cases;
use telar_scenario::runner::debt_value;
use telar_std::host::{StuckReason, TurnRecord, holder_rotations};
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{self, ShowInputs, ShowMode};
use telar_view::doc::ShowDoc;
use telar_view::render::{self, FieldError};

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;

pub(super) enum ShowArgs {
    Show {
        seat: Option<String>,
        fields: Vec<String>,
        mode: ShowMode,
        pager: PagerMode,
        format: Format,
    },
    Read {
        message: FactId,
        seat: Option<String>,
    },
    Status {
        format: Format,
    },
    StatusAll {
        format: Format,
    },
}

pub(super) fn cmd_show<O: Write, E: Write>(
    args: &ShowArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let ShowArgs::Show {
        seat,
        fields,
        mode,
        pager,
        format,
    } = args
    {
        return cmd_show_seat(
            seat.as_deref(),
            fields,
            (*mode, *pager, *format),
            cli_env,
            streams,
        );
    }
    let res = match args {
        ShowArgs::StatusAll { format } => cmd_status_all(*format, cli_env, streams.err)
            .map_err(|refusal| render_refusal(&refusal)),
        ShowArgs::Status { format } => Context::resolve(cli_env)
            .map_err(|refusal| render_refusal(&refusal))
            .and_then(|context| match context.seat() {
                None => host_status(&context, *format, cli_env, streams.err),
                Some(_) => Err(render_refusal(&cli_refusal(
                    "STATUS_NEEDS_HOST",
                    "the host view shows every case, and a seat sees only its own view",
                    "Run telar show for this seat's view, or telar status without TELAR_SEAT.",
                ))),
            }),
        ShowArgs::Read { message, seat } => resolve_seat_context(seat.as_deref(), cli_env)
            .and_then(|context| read_command(message, &context, cli_env, streams.err)),
        ShowArgs::Show { .. } => Ok(String::new()),
    };
    match res {
        Ok(line) => {
            writeln!(streams.out, "{line}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(msg) => streams.failed(&msg),
    }
}

fn cmd_show_seat<O: Write, E: Write>(
    explicit_seat: Option<&str>,
    fields: &[String],
    (mode, pager, format): (ShowMode, PagerMode, Format),
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let context = match resolve_seat_context(explicit_seat, cli_env) {
        Ok(ctx) => ctx,
        Err(msg) => return streams.failed(&msg),
    };
    let (doc, now) = match build_show_doc(&context, mode, cli_env, streams.err) {
        Ok(built) => built,
        Err(refusal) => return streams.refused(&refusal),
    };
    emit_show_doc(&doc, fields, (mode, pager, format, now), cli_env, streams)
}

fn resolve_show_seat_id(
    context: &Context,
    world: &ReplayedWorld,
    instance: &str,
) -> Result<SeatId, Refusal> {
    context.seat().map_or_else(
        || resolve_manual_seat_for_show_world(world, instance),
        |address| {
            SeatId::new(&address.seat).map_err(|e| {
                cli_refusal(
                    "INVALID_SEAT",
                    e.to_string(),
                    "Use the TELAR_SEAT the host gave this seat.",
                )
            })
        },
    )
}

fn attach_show_stuck_replies(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    doc: &mut ShowDoc,
    err: &mut impl Write,
) {
    let targets: Vec<(CaseId, String)> = doc
        .unread
        .iter()
        .filter(|m| m.kind == "stuck-notice" && m.text.is_some())
        .filter_map(|m| Some((CaseId::new(&m.case).ok()?, m.message.clone())))
        .collect();
    let mut notes = Vec::new();
    let matched = verified_stuck_notice_replies(home, store, &targets, &mut notes);
    for note in notes {
        drop(writeln!(err, "{note}"));
    }
    for msg in &mut doc.unread {
        if msg.kind == "stuck-notice"
            && let Some(reply) = matched.get(&msg.message)
            && let Some(text) = &mut msg.text
        {
            text.push_str("\nLast reply: ");
            text.push_str(reply);
        }
    }
}

fn build_show_doc(
    context: &Context,
    mode: ShowMode,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<(ShowDoc, TimestampMs), Refusal> {
    let home = context.home(cli_env)?;
    let (world, store) = replay_show_world(&home, context.seat().map(|a| a.seat.as_str()))?;
    let seat_id = resolve_show_seat_id(context, &world, &home.name)?;
    let Some(seat) = world.seats().get(&seat_id) else {
        return Err(cli_refusal(
            "UNKNOWN_SEAT",
            format!("the trail has no seat {seat_id}"),
            "Use the TELAR_SEAT the host gave this seat.",
        ));
    };
    let now = now();
    let targets = collect_seat_section_targets(&world, seat, &seat_id);
    let sections = evaluate_sections(
        &home,
        &Principal::Seat(seat_id.clone()),
        cache_for(cli_env),
        now,
        &targets,
    )?;
    let inputs = ShowInputs {
        instance: home.name.clone(),
        world: &world,
        seat_id: &seat_id,
        sections,
        now,
        mode,
    };
    let mut doc = build::show(&inputs).ok_or_else(|| {
        cli_refusal(
            "UNKNOWN_SEAT",
            format!("the trail has no seat {seat_id}"),
            "Use the TELAR_SEAT the host gave this seat.",
        )
    })?;
    attach_show_stuck_replies(&home, &store, &mut doc, err);
    Ok((doc, now))
}

fn replay_show_world(
    home: &InstallationHome,
    seat: Option<&str>,
) -> Result<(ReplayedWorld, SqliteTrailStore), Refusal> {
    if let Some(seat_id) = seat
        && !home.has_trail()
    {
        return Err(cli_refusal(
            "UNKNOWN_SEAT",
            format!(
                "TELAR_SEAT names seat {seat_id} of installation {}, which has no trail at {}",
                home.name,
                home.trail_path().display()
            ),
            "Use the TELAR_SEAT the host gave this seat, or run `telar host` once in the configuration's directory to create the installation's home.",
        ));
    }
    let store = open_readonly_store(home).map_err(|(code, msg)| {
        cli_refusal(code, msg, "Run telar host once to create the trail.")
    })?;
    let world = replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
        .map_err(|err| {
            cli_refusal(
                "REPLAY_ERROR",
                err.to_string(),
                "Run telar replay to see where the trail breaks.",
            )
        })?;
    Ok((world, store))
}

fn collect_seat_section_targets<'a>(
    world: &'a ReplayedWorld,
    seat: &SeatRecord,
    seat_id: &SeatId,
) -> Vec<SectionTarget<'a>> {
    let mut seen = BTreeSet::new();
    let mut targets = Vec::new();
    for debt in world.seat_debts(seat_id) {
        if !seen.insert(debt.case_id()) {
            continue;
        }
        let Some(snap) = world.cases().get(debt.case_id()) else {
            continue;
        };
        let secs: &[DisplaySectionSpec] = world
            .spec(snap.spec_version())
            .and_then(|s| {
                s.role_protocol_brief(seat.role(), snap.protocol())
                    .map(|b| b.sections.as_slice())
                    .or_else(|| {
                        s.protocols()
                            .get(snap.protocol())
                            .and_then(|p| p.display.as_ref())
                            .map(|d| d.sections.as_slice())
                    })
            })
            .unwrap_or(&[]);
        if !secs.is_empty() {
            targets.push(SectionTarget {
                case: snap,
                sections: secs,
            });
        }
    }
    targets
}

fn emit_show_doc<O: Write, E: Write>(
    doc: &ShowDoc,
    fields: &[String],
    (mode, pager, format, now): (ShowMode, PagerMode, Format, TimestampMs),
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if format == Format::Json {
        let out = if fields.is_empty() {
            render::json(doc).map_err(io::Error::other)?
        } else {
            match render::json_fields(doc, fields) {
                Ok(text) => text,
                Err(err) => return streams.refused(&show_field_refusal(&err)),
            }
        };
        writeln!(streams.out, "{out}")?;
        return Ok(ExitCode::SUCCESS);
    }
    let lay = layout(&cli_env.terminal, now);
    let raw = render::show(doc, &lay, mode);
    let lines = if fields.is_empty() {
        raw
    } else {
        let value = serde_json::to_value(doc).map_err(io::Error::other)?;
        match render::filter_lines(&value, raw, fields) {
            Ok(filtered) => filtered,
            Err(err) => return streams.refused(&show_field_refusal(&err)),
        }
    };
    let effective_pager = if mode == ShowMode::Full {
        pager
    } else {
        PagerMode::Never
    };
    emit_paged(&lines, effective_pager, &cli_env.terminal, streams.out)
}

fn show_field_refusal(err: &FieldError) -> Refusal {
    let fix = err.suggestion.as_ref().map_or_else(
        || String::from("telar show --help"),
        |s| format!("telar show --fields {s}"),
    );
    cli_refusal(
        "UNKNOWN_FIELD",
        format!("unknown field {:?}", err.field),
        fix,
    )
}

fn host_status(
    context: &Context,
    format: Format,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<String, String> {
    let rendered = |refusal: Refusal| render_refusal(&refusal);
    let home = context.home(cli_env).map_err(rendered)?;
    let dir = context.require_config_dir(cli_env).map_err(rendered)?;
    if format == Format::Text {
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

fn read_command(
    message: &FactId,
    context: &Context,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<String, String> {
    let home = context.home(cli_env).map_err(|r| render_refusal(&r))?;
    let mut opened = match context.seat() {
        Some(address) => open_seat_trail(&home, &address.seat, TrailMode::ReadWrite)?,
        None => open_home_trail(&home, TrailMode::ReadWrite)?,
    };
    let seat_id = match context.seat() {
        Some(address) => SeatId::new(&address.seat).map_err(|e| format!("INVALID_SEAT: {e}")),
        None => resolve_manual_seat_for_read(&opened.engine, &home.name, message),
    };
    let res = seat_id.and_then(|sid| record_read(&mut opened, &home, &sid, message, err));
    close_plugins(&opened.plugins, err).map_err(|e| e.to_string())?;
    res
}

fn any_seat_unread(engine: &TrailEngine, message: &FactId) -> bool {
    active_seats(engine).any(|sid| {
        engine
            .seat_messages(sid)
            .iter()
            .any(|msg| &msg.message == message && msg.is_unread())
    })
}

fn record_read(
    opened: &mut OpenedTrail,
    home: &InstallationHome,
    seat_id: &SeatId,
    message: &FactId,
    err: &mut impl Write,
) -> Result<String, String> {
    let messages = opened.engine.seat_messages(seat_id).into_iter();
    let case_id = (messages.map(|m| (m.case_id, m.message)))
        .find_map(|(case_id, id)| (&id == message).then_some(case_id))
        .ok_or_else(|| format!("UNKNOWN_MESSAGE: {message} was never sent to seat {seat_id}"))?;
    let entries =
        (opened.engine.record_read(&case_id, seat_id, message)).map_err(|e| engine_err(&e))?;
    opened.commit()?;
    if !any_seat_unread(&opened.engine, message) {
        home.remove_stuck_notice_reply_best_effort(message.as_str(), err);
    }
    Ok(format!(
        "READ_RECORDED {case_id} {seat_id} {message} ({} entries)",
        entries.len()
    ))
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
        .map(|(id, s)| {
            let mut seat = json!({"seat": id.as_str(), "role": s.role().as_str()});
            if let (Some(n), Some(map)) = (holder_rotations(s.holder()), seat.as_object_mut()) {
                map.insert(String::from("rotations"), json!(n));
            }
            seat
        })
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

pub(super) fn stuck_seat_json(rec: &TurnRecord) -> Value {
    let thread = if rec.thread.is_empty() {
        Value::Null
    } else {
        json!(rec.thread)
    };
    let mut map = Map::new();
    map.insert(String::from("seat"), json!(rec.seat));
    map.insert(String::from("thread"), thread);
    map.insert(String::from("digest"), json!(rec.digest));
    if let Some(StuckReason::WakeFailed(error)) = &rec.reason
        && !error.is_empty()
    {
        map.insert(String::from("error"), json!(error));
    }
    Value::Object(map)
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
            .iter()
            .map(stuck_seat_json)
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
