use super::args::Format;
use super::case_view::{PagerMode, emit, emit_paged, layout, now};
use super::context::Context;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, open_home_trail, open_seat_trail,
    open_trail_from,
};
use super::home::{
    CliEnv, ErrorRecord, GateFaultMap, InstallationHome, UnobservableMap, WaitingCheckMap,
    awaited_check_key, safe_fault_code,
};
use super::host_runner::verified_stuck_notice_replies;
use super::plugins::InstallationSource;
use super::query::{SectionTarget, cache_for, evaluate_sections, open_readonly_store};
use super::refusal::{cli_refusal, render_refusal};
use super::reply::read_reply;
use super::seat_identity::{
    is_manual_seat, resolve_manual_seat_for_read, resolve_manual_seat_for_show_world,
    resolve_seat_context,
};
use super::watch::{
    StateWatch, WatchEnv, WatchFlow, WatchFrame, WatchMode, WatchSource, WatchTarget, open_watcher,
    run_loop, run_loop_with,
};
use super::{Streams, default_evaluators, default_validators};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::num::NonZeroUsize;
use std::thread;
use telar_core::case::{
    AwaitedCheck, CasePhase, CaseSnapshot, Engine, OpenDebt, Refusal, ReplayedWorld, SeatDoc,
    SeatMessage, SeatProjection, replay_from_store_with,
};
use telar_core::protocol::{
    CaseId, CasesSpec, DisplaySectionSpec, FactId, RoleName, ValidatorRegistry, ViewKind,
    data_map_to_value,
};
use telar_core::seat::{Principal, SeatId, SeatKey, SeatPhase, SeatRecord};
use telar_core::trail::StoredSpecArtifact;
use telar_core::world::{CheckEvaluator, ManualClock, TimestampMs};
use telar_powers::process::ExitCode;
use telar_scenario::explore::{ProjectedStranded, StrandedSource, stranded_case, stranded_cases};
use telar_scenario::runner::debt_value;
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
        watch: WatchMode,
        format: Format,
    },
    Read {
        message: FactId,
        seat: Option<String>,
    },
}

pub(super) fn cmd_show<O: Write, E: Write>(
    args: &ShowArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match args {
        ShowArgs::Show {
            seat,
            fields,
            mode,
            pager,
            watch,
            format,
        } => cmd_show_seat(
            seat.as_deref(),
            fields,
            (*mode, *pager, *watch, *format),
            cli_env,
            streams,
        ),
        ShowArgs::Read { message, seat } => {
            match resolve_seat_context(seat.as_deref(), cli_env)
                .and_then(|context| read_command(message, &context, cli_env, streams.err))
            {
                Ok(line) => {
                    writeln!(streams.out, "{line}")?;
                    Ok(ExitCode::SUCCESS)
                }
                Err(msg) => streams.failed(&msg),
            }
        }
    }
}

fn cmd_show_seat<O: Write, E: Write>(
    explicit_seat: Option<&str>,
    fields: &[String],
    (mode, pager, watch, format): (ShowMode, PagerMode, WatchMode, Format),
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let context = match resolve_seat_context(explicit_seat, cli_env) {
        Ok(ctx) => ctx,
        Err(msg) => return streams.failed(&msg),
    };
    if watch == WatchMode::Watch {
        return watch_show_seat(&context, fields, (mode, format), cli_env, streams);
    }
    let (doc, now) = match build_show_doc(&context, mode, cli_env, streams.err) {
        Ok(built) => built,
        Err(refusal) => return streams.refused(&refusal),
    };
    emit_show_doc(&doc, fields, (mode, pager, format, now), cli_env, streams)
}

fn watch_show_seat<O: Write, E: Write>(
    context: &Context,
    fields: &[String],
    (mode, format): (ShowMode, Format),
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let home = match context.home(cli_env) {
        Ok(home) => home,
        Err(refusal) => return streams.refused(&refusal),
    };
    let targets = [WatchTarget {
        home: &home,
        state: StateWatch::TrailOnly,
    }];
    let watcher = match open_watcher(&targets) {
        Ok(watcher) => watcher,
        Err(refusal) => return streams.refused(&refusal),
    };
    run_loop(watcher, format, &cli_env.terminal, streams, |err| {
        render_show_frame(context, fields, (mode, format), cli_env, err)
    })
}

pub fn watch_show_with_source<S: WatchSource, O: Write, E: Write>(
    env: WatchEnv,
    seat: Option<&str>,
    source: S,
    out: &mut O,
    err: &mut E,
) -> io::Result<ExitCode> {
    let cli_env = env.into_cli_env();
    let mut streams = Streams::new(out, err, Format::Json);
    let context = match resolve_seat_context(seat, &cli_env) {
        Ok(ctx) => ctx,
        Err(msg) => return streams.failed(&msg),
    };
    run_loop_with(
        Some(source),
        Format::Json,
        &cli_env.terminal,
        &mut streams,
        |err| {
            render_show_frame(
                &context,
                &[],
                (ShowMode::Compact, Format::Json),
                &cli_env,
                err,
            )
        },
    )
}

fn render_show_frame<E: Write>(
    context: &Context,
    fields: &[String],
    (mode, format): (ShowMode, Format),
    cli_env: &CliEnv,
    err: &mut E,
) -> io::Result<Result<WatchFrame, Refusal>> {
    let (doc, now) = match build_show_doc(context, mode, cli_env, err) {
        Ok(built) => built,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let key = doc.digest.clone();
    let mut output = Vec::new();
    match write_show_bytes(&doc, fields, (mode, format, now), cli_env, &mut output)? {
        Ok(()) => Ok(Ok(WatchFrame {
            key,
            output,
            flow: WatchFlow::Continue,
        })),
        Err(refusal) => Ok(Err(refusal)),
    }
}

fn write_show_bytes<O: Write>(
    doc: &ShowDoc,
    fields: &[String],
    (mode, format, now): (ShowMode, Format, TimestampMs),
    cli_env: &CliEnv,
    out: &mut O,
) -> io::Result<Result<(), Refusal>> {
    if format == Format::Json {
        let text = if fields.is_empty() {
            render::json(doc).map_err(io::Error::other)?
        } else {
            match render::json_fields(doc, fields, ShowDoc::EMPTY_OMITTED) {
                Ok(text) => text,
                Err(err) => return Ok(Err(show_field_refusal(&err))),
            }
        };
        writeln!(out, "{text}")?;
        return Ok(Ok(()));
    }
    let lay = layout(&cli_env.terminal, now);
    let raw = render::show(doc, &lay, mode);
    let lines = if fields.is_empty() {
        raw
    } else {
        let value = serde_json::to_value(doc).map_err(io::Error::other)?;
        match render::filter_lines(&value, raw, (fields, ShowDoc::EMPTY_OMITTED)) {
            Ok(filtered) => filtered,
            Err(err) => return Ok(Err(show_field_refusal(&err))),
        }
    };
    emit(&lines, &cli_env.terminal, out)?;
    Ok(Ok(()))
}

fn resolve_show_seat_id(
    context: &Context,
    world: &ReplayedWorld,
    home: &InstallationHome,
) -> Result<SeatId, Refusal> {
    context.seat().map_or_else(
        || resolve_manual_seat_for_show_world(home, world),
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
    if mode == ShowMode::Compact {
        return build_compact_show_doc(&home, context, cli_env, err);
    }
    let (world, store) = replay_show_world(&home, context.seat().map(|a| a.seat.as_str()))?;
    let seat_id = resolve_show_seat_id(context, &world, &home)?;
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
        None,
        &Principal::Seat(seat_id.clone()),
        (cache_for(cli_env), now),
        &targets,
    )?;
    let gate = home_gate_state(&home, StuckDetail::Scoped);
    let inputs = ShowInputs {
        instance: home.name.clone(),
        world: &world,
        seat_id: &seat_id,
        sections,
        stranded: gate.stranded,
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
    apply_missing_notes_to_show(&mut doc, &gate.waiting);
    apply_missing_notes_to_show(&mut doc, &gate.transient);
    attach_show_stuck_replies(&home, &store, &mut doc, err);
    attach_show_unobservable_reasons(&home, seat.role(), &mut doc, err);
    Ok((doc, now))
}

pub(super) fn load_show_projection<'a>(
    store: &SqliteTrailStore,
    target_seat: Option<&str>,
    seams: (&'a ValidatorRegistry, &'a mut dyn CheckEvaluator),
) -> Result<SeatProjection, Refusal> {
    let err =
        |code, e: String| cli_refusal(code, e, "Run telar replay to see where the trail breaks.");
    let inputs = store
        .read_active_projection(target_seat)
        .map_err(|e| err("TRAIL_ERROR", e.to_string()))?;
    let known = decode_specs_parallel(&inputs.spec_artifacts);
    SeatProjection::from_active_inputs(inputs, &known, seams)
        .map_err(|e| err("REPLAY_ERROR", e.to_string()))
}

fn build_compact_show_doc(
    home: &InstallationHome,
    context: &Context,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<(ShowDoc, TimestampMs), Refusal> {
    let target_seat = context.seat().map(|a| a.seat.as_str());
    let store = open_show_store(home, target_seat)?;
    let (vals, mut evals) = (default_validators(), default_evaluators());
    let proj = load_show_projection(&store, target_seat, (&vals, &mut evals))?;
    let seats = compact_target_seats(home, context, &proj)?;
    let world = proj.build_world_for_seats(&seats, (&vals, &mut evals));
    let seat_id = resolve_show_seat_id(context, &world, home)?;
    let no_seat = || {
        let msg = format!("the trail has no seat {seat_id}");
        cli_refusal(
            "UNKNOWN_SEAT",
            msg,
            "Use the TELAR_SEAT the host gave this seat.",
        )
    };
    let seat = world.seats().get(&seat_id).ok_or_else(no_seat)?;
    let (now, targets) = (now(), collect_seat_section_targets(&world, seat, &seat_id));
    let sections = if targets.is_empty() {
        BTreeMap::new()
    } else {
        let p = Principal::Seat(seat_id.clone());
        let snap = proj.read_snapshot(&p, (&vals, &mut evals));
        let rm = (&store, &snap, proj.last_at().map(TimestampMs::as_i64));
        evaluate_sections(home, Some(rm), &p, (cache_for(cli_env), now), &targets)?
    };
    let faults = home.read_gate_faults(&mut io::sink());
    let src = ProjectedStranded::new(&proj, &vals, &mut evals);
    let stranded = stranded_map_with_detail(&src, &faults, StuckDetail::Scoped);
    let show_in = ShowInputs {
        instance: home.name.clone(),
        world: &world,
        seat_id: &seat_id,
        sections,
        stranded,
        now,
        mode: ShowMode::Compact,
    };
    let mut doc = build::show(&show_in).ok_or_else(no_seat)?;
    finish_compact_show(
        home,
        &store,
        (&src, proj.adopted_spec(), seat.role()),
        &mut doc,
        err,
    );
    Ok((doc, now))
}

fn finish_compact_show<T: StrandedSource>(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    (source, spec, role): (&T, Option<&CasesSpec>, &RoleName),
    doc: &mut ShowDoc,
    err: &mut impl Write,
) {
    let waiting = home.read_waiting_checks(&mut io::sink());
    apply_waiting_checks_to_show(source, &waiting, doc);
    let transient = home.read_transient_gate_errors(&mut io::sink());
    apply_transient_errors_to_show(source, &transient, doc);
    attach_show_stuck_replies(home, store, doc, err);
    attach_unobservable_from(home, (source, spec, role), doc, err);
}

fn compact_target_seats(
    home: &InstallationHome,
    context: &Context,
    proj: &SeatProjection,
) -> Result<Vec<SeatId>, Refusal> {
    if let Some(a) = context.seat() {
        let fix = "Use the TELAR_SEAT the host gave this seat.";
        return SeatId::new(&a.seat)
            .map(|sid| vec![sid])
            .map_err(|e| cli_refusal("INVALID_SEAT", e.to_string(), fix));
    }
    Ok(proj
        .seats()
        .iter()
        .filter(|(id, r)| r.as_active().is_some() && is_manual_seat(home, id.as_str(), r.holder()))
        .map(|(id, _)| id.clone())
        .collect())
}

fn decode_specs_parallel(artifacts: &[StoredSpecArtifact]) -> Vec<CasesSpec> {
    if artifacts.len() <= 2 {
        return Vec::new();
    }
    let decode = |raw: &StoredSpecArtifact| {
        let sp = CasesSpec::from_canonical_json(&raw.canonical_json).ok()?;
        (sp.cases_hash().as_str() == raw.cases_hash
            && sp.canonical_cases_json() == raw.canonical_json)
            .then_some(sp)
    };
    let workers = thread::available_parallelism()
        .map_or(4, NonZeroUsize::get)
        .clamp(1, 8)
        .min(artifacts.len());
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for chunk in artifacts.chunks(artifacts.len().div_ceil(workers)) {
            handles.push(scope.spawn(move || chunk.iter().filter_map(decode).collect::<Vec<_>>()));
        }
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    })
}

fn attach_unobservable_from<T: StrandedSource>(
    home: &InstallationHome,
    (source, spec, role): (&T, Option<&CasesSpec>, &RoleName),
    doc: &mut ShowDoc,
    err: &mut impl Write,
) {
    let is_all = spec
        .and_then(|s| s.roles().get(role))
        .is_some_and(|r| r.kind() == ViewKind::All);
    let has_unobs = doc.unread.iter().any(|m| {
        m.kind == "stuck-notice"
            && m.text
                .as_deref()
                .is_some_and(|t| t.contains("gate broken (") && t.contains("): unobservable"))
    });
    if !is_all || !has_unobs {
        return;
    }
    let unobs = home.read_unobservable(err);
    if unobs.is_empty() {
        return;
    }
    for msg in &mut doc.unread {
        if msg.kind == "stuck-notice"
            && let Ok(cid) = CaseId::new(&msg.case)
            && let Some(text) = &mut msg.text
        {
            enrich_unobservable_notice(source, &unobs, &cid, text);
        }
    }
}

fn attach_show_unobservable_reasons(
    home: &InstallationHome,
    role: &RoleName,
    doc: &mut ShowDoc,
    err: &mut impl Write,
) {
    let needs_lookup = doc.unread.iter().any(|m| {
        m.kind == "stuck-notice"
            && m.text
                .as_deref()
                .is_some_and(|t| t.contains("gate broken (") && t.contains("): unobservable"))
    });
    if !needs_lookup {
        return;
    }
    let unobs = home.read_unobservable(err);
    if unobs.is_empty() {
        return;
    }
    let Ok(opened) = open_trail_from(home, TrailMode::Inspect, InstallationSource::None) else {
        return;
    };
    let is_all = opened
        .engine
        .cases_spec()
        .roles()
        .get(role)
        .is_some_and(|r| r.kind() == ViewKind::All);
    if is_all {
        for msg in &mut doc.unread {
            if msg.kind == "stuck-notice"
                && let Ok(cid) = CaseId::new(&msg.case)
                && let Some(text) = &mut msg.text
            {
                enrich_unobservable_notice(&opened.engine, &unobs, &cid, text);
            }
        }
    }
    drop(close_plugins(&opened.plugins, err));
}

fn enrich_unobservable_notice<T: StrandedSource>(
    engine: &T,
    unobs: &UnobservableMap,
    cid: &CaseId,
    text: &mut String,
) {
    let snaps = engine.snapshots();
    for snap in snaps.values().filter(|s| {
        s.phase() == CasePhase::Open
            && is_self_or_descendant(&snaps, s.id(), cid)
            && (s.id() == cid || text.contains(s.id().as_str()))
    }) {
        for item in engine
            .case_awaited_checks(snap.id())
            .into_iter()
            .filter(|c| !c.advisory())
        {
            let Some(rec) = unobs.get(&awaited_check_key(&item)) else {
                continue;
            };
            let needle = format!("gate broken ({}): unobservable", item.check().as_str());
            if text.contains(&needle) {
                let why = rec.why.replace(['\n', '\r'], " ");
                let replacement = format!("gate broken ({}): {why}", item.check().as_str());
                *text = text.replacen(&needle, &replacement, 1);
                return;
            }
        }
    }
}

fn is_self_or_descendant(
    snaps: &BTreeMap<CaseId, CaseSnapshot>,
    start: &CaseId,
    root: &CaseId,
) -> bool {
    let mut cur = Some(start);
    while let Some(id) = cur {
        if id == root {
            return true;
        }
        cur = snaps.get(id).and_then(CaseSnapshot::parent);
    }
    false
}

fn open_show_store(
    home: &InstallationHome,
    seat: Option<&str>,
) -> Result<SqliteTrailStore, Refusal> {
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
    open_readonly_store(home)
        .map_err(|(code, msg)| cli_refusal(code, msg, "Run telar host once to create the trail."))
}

fn replay_show_world(
    home: &InstallationHome,
    seat: Option<&str>,
) -> Result<(ReplayedWorld, SqliteTrailStore), Refusal> {
    let store = open_show_store(home, seat)?;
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
            match render::json_fields(doc, fields, ShowDoc::EMPTY_OMITTED) {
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
        match render::filter_lines(&value, raw, (fields, ShowDoc::EMPTY_OMITTED)) {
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
        None => resolve_manual_seat_for_read(&home, &opened.engine, message),
    };
    let res = seat_id.and_then(|sid| {
        read_reply(&mut opened, &sid, message)
            .unwrap_or_else(|| record_read(&mut opened, &home, &sid, message, err))
    });
    close_plugins(&opened.plugins, err).map_err(|e| e.to_string())?;
    res
}

fn any_seat_unread(engine: &TrailEngine, message: &FactId) -> bool {
    let unread = |msg: &SeatMessage| &msg.message == message && msg.is_unread();
    active_seats(engine).any(|sid| engine.seat_messages(sid).iter().any(unread))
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

pub(super) struct StuckCase {
    pub case: CaseId,
    pub waits: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StuckDetail {
    Host,
    Scoped,
}

pub(super) fn stuck_cases(engine: &TrailEngine, faults: &GateFaultMap) -> Vec<StuckCase> {
    stuck_cases_with_detail(engine, faults, StuckDetail::Host)
}

pub(super) fn stuck_cases_with_detail<T: StrandedSource>(
    engine: &T,
    faults: &GateFaultMap,
    detail: StuckDetail,
) -> Vec<StuckCase> {
    let fault = |c: &AwaitedCheck| {
        (!c.advisory())
            .then(|| faults.get(&awaited_check_key(c)))
            .flatten()
    };
    let stuck = stranded_cases(engine, |c| fault(c).is_some()).into_iter();
    stuck
        .map(|(case, spent)| {
            let checks = engine.case_awaited_checks(case.id());
            let mut waits: Vec<String> = (checks.iter())
                .filter_map(|c| {
                    let check = c.check().as_str();
                    fault(c).map(|f| match detail {
                        StuckDetail::Host => {
                            let args = data_map_to_value(c.args());
                            format!("gate broken ({check} {args}): {}", f.host_reason())
                        }
                        StuckDetail::Scoped => {
                            format!("gate broken ({check}): {}", f.scoped_reason())
                        }
                    })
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

pub(super) fn stranded_map_with_detail<T: StrandedSource>(
    engine: &T,
    faults: &GateFaultMap,
    detail: StuckDetail,
) -> BTreeMap<CaseId, String> {
    stuck_cases_with_detail(engine, faults, detail)
        .into_iter()
        .map(|s| {
            let why = if s.waits.is_empty() {
                String::from("deadlock")
            } else {
                s.waits.join("; ")
            };
            (s.case, why)
        })
        .collect()
}

pub(super) struct HomeGateState {
    pub stranded: BTreeMap<CaseId, String>,
    pub waiting: BTreeMap<CaseId, String>,
    pub transient: BTreeMap<CaseId, String>,
}

#[derive(Default)]
pub(super) struct CaseGateStatus {
    pub stranded: Option<String>,
    pub waiting: Option<String>,
    pub transient: Option<String>,
}

pub(super) fn waiting_check_note<T: StrandedSource>(
    engine: &T,
    cid: &CaseId,
    waiting: &WaitingCheckMap,
) -> Option<String> {
    if waiting.is_empty() {
        return None;
    }
    let mut reasons = Vec::new();
    for item in engine.case_awaited_checks(cid) {
        if item.advisory() {
            continue;
        }
        if let Some(rec) = waiting.get(&awaited_check_key(&item)) {
            let why = rec.why.trim();
            if !why.is_empty() && !reasons.iter().any(|r| r == why) {
                reasons.push(why.to_owned());
            }
        }
    }
    (!reasons.is_empty()).then(|| format!("({})", reasons.join("; ")))
}

pub(super) fn transient_retry_note<T: StrandedSource>(
    engine: &T,
    cid: &CaseId,
    transient: &BTreeMap<String, ErrorRecord>,
) -> Option<String> {
    if transient.is_empty() {
        return None;
    }
    let mut codes = Vec::new();
    for item in engine
        .case_awaited_checks(cid)
        .into_iter()
        .filter(|c| !c.advisory())
    {
        if let Some(rec) = transient.get(&awaited_check_key(&item)) {
            let code = safe_fault_code(&rec.code);
            if !codes.contains(&code) {
                codes.push(code);
            }
        }
    }
    (!codes.is_empty()).then(|| format!("(retrying after {})", codes.join(", ")))
}

pub(super) fn append_missing_note(missing: &mut String, note: Option<&str>) {
    if let Some(note) = note {
        missing.push(' ');
        missing.push_str(note);
    }
}

fn apply_missing_notes_to_show(doc: &mut ShowDoc, notes: &BTreeMap<CaseId, String>) {
    if notes.is_empty() {
        return;
    }
    for item in &mut doc.waiting {
        if !item.stuck
            && let Ok(cid) = CaseId::new(&item.case)
        {
            append_missing_note(&mut item.missing, notes.get(&cid).map(String::as_str));
        }
    }
}

fn apply_waiting_checks_to_show<T: StrandedSource>(
    source: &T,
    waiting: &WaitingCheckMap,
    doc: &mut ShowDoc,
) {
    if waiting.is_empty() {
        return;
    }
    for item in &mut doc.waiting {
        if !item.stuck
            && let Ok(cid) = CaseId::new(&item.case)
        {
            let note = waiting_check_note(source, &cid, waiting);
            append_missing_note(&mut item.missing, note.as_deref());
        }
    }
}

fn apply_transient_errors_to_show<T: StrandedSource>(
    source: &T,
    transient: &BTreeMap<String, ErrorRecord>,
    doc: &mut ShowDoc,
) {
    if transient.is_empty() {
        return;
    }
    for item in &mut doc.waiting {
        if !item.stuck
            && let Ok(cid) = CaseId::new(&item.case)
        {
            let note = transient_retry_note(source, &cid, transient);
            append_missing_note(&mut item.missing, note.as_deref());
        }
    }
}

pub(super) fn home_gate_state(home: &InstallationHome, detail: StuckDetail) -> HomeGateState {
    let empty = HomeGateState {
        stranded: BTreeMap::new(),
        waiting: BTreeMap::new(),
        transient: BTreeMap::new(),
    };
    let Ok(true) = home.probe_trail() else {
        return empty;
    };
    let Ok(opened) = open_trail_from(home, TrailMode::Inspect, InstallationSource::None) else {
        return empty;
    };
    let faults = home.read_gate_faults(&mut io::sink());
    let stranded = stranded_map_with_detail(&opened.engine, &faults, detail);
    let waiting_checks = home.read_waiting_checks(&mut io::sink());
    let waiting = collect_waiting_notes(&opened.engine, &stranded, &waiting_checks);
    let transient_errors = home.read_transient_gate_errors(&mut io::sink());
    let transient = collect_transient_notes(&opened.engine, &stranded, &transient_errors);
    drop(close_plugins(&opened.plugins, &mut io::sink()));
    HomeGateState {
        stranded,
        waiting,
        transient,
    }
}

fn collect_waiting_notes<T: StrandedSource>(
    engine: &T,
    stranded: &BTreeMap<CaseId, String>,
    waiting: &WaitingCheckMap,
) -> BTreeMap<CaseId, String> {
    if waiting.is_empty() {
        return BTreeMap::new();
    }
    let mut notes = BTreeMap::new();
    for (cid, snap) in engine.snapshots() {
        if snap.phase() == CasePhase::Open
            && !stranded.contains_key(&cid)
            && let Some(note) = waiting_check_note(engine, &cid, waiting)
        {
            notes.insert(cid, note);
        }
    }
    notes
}

fn collect_transient_notes<T: StrandedSource>(
    engine: &T,
    stranded: &BTreeMap<CaseId, String>,
    transient: &BTreeMap<String, ErrorRecord>,
) -> BTreeMap<CaseId, String> {
    if transient.is_empty() {
        return BTreeMap::new();
    }
    let mut notes = BTreeMap::new();
    for (cid, snap) in engine.snapshots() {
        if snap.phase() == CasePhase::Open
            && !stranded.contains_key(&cid)
            && let Some(note) = transient_retry_note(engine, &cid, transient)
        {
            notes.insert(cid, note);
        }
    }
    notes
}

pub(super) fn case_gate_status_on_engine(
    eng: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    cid: &CaseId,
    detail: StuckDetail,
) -> CaseGateStatus {
    let (mut out, mut sink) = (CaseGateStatus::default(), io::sink());
    let Some(snap) = eng.snapshot(cid) else {
        return out;
    };
    let faults = home.read_gate_faults(&mut sink);
    let get = |c: &AwaitedCheck| faults.get(&awaited_check_key(c)).filter(|_| !c.advisory());
    if let Some(spent) = stranded_case(eng, cid, |c| get(c).is_some()) {
        let mut ws = Vec::new();
        for c in eng.case_awaited_checks(cid) {
            if let Some(f) = get(&c) {
                let (k, a) = (c.check().as_str(), data_map_to_value(c.args()));
                ws.push(match detail {
                    StuckDetail::Host => format!("gate broken ({k} {a}): {}", f.host_reason()),
                    StuckDetail::Scoped => format!("gate broken ({k}): {}", f.scoped_reason()),
                });
            }
        }
        let st = snap.state();
        for (s, r) in spent {
            let m = format!("step {s} by {r} already ran from {st} and left the case there");
            ws.push(m);
        }
        if ws.is_empty() {
            ws.push("deadlock".into());
        }
        out.stranded = Some(ws.join("; "));
    } else if snap.phase() == CasePhase::Open {
        out.waiting = waiting_check_note(eng, cid, &home.read_waiting_checks(&mut sink));
        out.transient = transient_retry_note(eng, cid, &home.read_transient_gate_errors(&mut sink));
    }
    out
}
