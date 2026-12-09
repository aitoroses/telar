use super::args::Format;
use super::case_view::{PagerMode, emit, emit_paged, layout, now};
use super::context::Context;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, open_home_trail, open_seat_trail,
};
use super::home::{CliEnv, InstallationHome, UnobservableMap, awaited_check_key};
use super::host_runner::verified_stuck_notice_replies;
use super::query::{SectionTarget, cache_for, evaluate_sections, open_readonly_store};
use super::refusal::{cli_refusal, render_refusal};
use super::seat_identity::{
    resolve_manual_seat_for_read, resolve_manual_seat_for_show_world, resolve_seat_context,
};
use super::watch::{
    StateWatch, WatchFlow, WatchFrame, WatchMode, WatchTarget, open_watcher, run_loop,
};
use super::{Streams, default_evaluators, default_validators};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use telar_core::case::{
    AwaitedCheck, CHECKPOINT_VERSION, CasePhase, CaseSnapshot, CheckpointCoverage,
    CheckpointDeltaInputs, Engine, OpenDebt, Refusal, ReplayedWorld, SeatDoc, SeatTarget,
    SeatViewScope, StoredCheckpointMeta, WorldCheckpoint, project_seat_from_active_subset_with,
    replay_seat_from_checkpoint_with, replay_seat_from_store_with,
};
use telar_core::protocol::{CaseId, DisplaySectionSpec, FactId, RulesSpec, data_map_to_value};
use telar_core::seat::{Principal, SeatId, SeatKey, SeatPhase, SeatRecord};
use telar_core::trail::{Seq, TrailStore};
use telar_core::world::{ManualClock, TimestampMs};
use telar_powers::process::ExitCode;
use telar_scenario::explore::stranded_cases;
use telar_scenario::runner::debt_value;
use telar_store::sqlite::{SqliteTrailStore, TrailHead};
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
            match render::json_fields(doc, fields) {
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
        match render::filter_lines(&value, raw, fields) {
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
    let (world, store) = replay_show_world(&home, context.seat().map(|a| a.seat.as_str()), mode)?;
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
    let unobs_map = home.read_unobservable(&mut io::sink());
    let stranded = stranded_map_from_world(&world, &unobs_map, StuckDetail::Scoped);
    let inputs = ShowInputs {
        instance: home.name.clone(),
        world: &world,
        seat_id: &seat_id,
        sections,
        stranded,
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

fn parse_optional_seat(seat: Option<&str>) -> Result<Option<SeatId>, Refusal> {
    seat.map(|raw| {
        SeatId::new(raw).map_err(|e| {
            cli_refusal(
                "INVALID_SEAT",
                e.to_string(),
                "Use the TELAR_SEAT the host gave this seat.",
            )
        })
    })
    .transpose()
}

const ACTIVE_PROJECTION_THRESHOLD: u64 = 2_000;

fn try_load_world_from_active_projection(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    target: SeatTarget<'_>,
    scope: SeatViewScope,
) -> Option<ReplayedWorld> {
    if scope != SeatViewScope::Compact {
        return None;
    }
    let head = store.trail_head().ok()?;
    if head.last_seq <= ACTIVE_PROJECTION_THRESHOLD {
        return None;
    }
    let seat_id = match target {
        SeatTarget::Single(sid) => Some(sid.as_str()),
        SeatTarget::ActiveSeats => None,
    };
    let inputs = store.read_active_projection(seat_id).ok()?;
    let output = project_seat_from_active_subset_with(
        inputs,
        (target, scope),
        (&default_validators(), &mut default_evaluators()),
    )
    .ok()?;
    if let Ok(mut cache) = home.open_replay_cache_rw() {
        drop(cache.replace_all(&output.checkpoint.to_stored()));
    }
    Some(output.world)
}

fn replay_show_world(
    home: &InstallationHome,
    seat: Option<&str>,
    mode: ShowMode,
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
    let parsed_seat = parse_optional_seat(seat)?;
    let store = open_readonly_store(home).map_err(|(code, msg)| {
        cli_refusal(code, msg, "Run telar host once to create the trail.")
    })?;
    let scope = match mode {
        ShowMode::Compact => SeatViewScope::Compact,
        ShowMode::Full => SeatViewScope::Full,
    };
    let target = parsed_seat
        .as_ref()
        .map_or(SeatTarget::ActiveSeats, SeatTarget::Single);
    if let Some(world) = try_load_world_from_checkpoint(home, &store, target, scope)
        .or_else(|| try_load_world_from_active_projection(home, &store, target, scope))
    {
        return Ok((world, store));
    }
    let output = replay_seat_from_store_with(
        &store,
        target,
        scope,
        (&default_validators(), &mut default_evaluators()),
    )
    .map_err(|err| {
        cli_refusal(
            "REPLAY_ERROR",
            err.to_string(),
            "Run telar replay to see where the trail breaks.",
        )
    })?;
    if let Ok(mut cache) = home.open_replay_cache_rw() {
        drop(cache.replace_all(&output.checkpoint.to_stored()));
    }
    Ok((output.world, store))
}

fn checkpoint_matches_head(
    store: &SqliteTrailStore,
    meta: &StoredCheckpointMeta,
    head: &TrailHead,
    scope: SeatViewScope,
) -> bool {
    let coverage_ok = scope == SeatViewScope::Compact || meta.coverage == CheckpointCoverage::Full;
    coverage_ok
        && meta.cache_version == CHECKPOINT_VERSION
        && meta.first_fact_id == head.first_fact_id
        && meta.last_seq <= head.last_seq
        && (meta.last_seq == 0
            || store.fact_id_at(meta.last_seq).ok() == Some(meta.last_fact_id.clone()))
}

fn try_load_world_from_checkpoint(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    target: SeatTarget<'_>,
    scope: SeatViewScope,
) -> Option<ReplayedWorld> {
    let head = store.trail_head().ok()?;
    let cache = home.open_replay_cache_readonly().ok()??;
    let meta = cache.read_meta().ok()??;
    if !checkpoint_matches_head(store, &meta, &head, scope) {
        return None;
    }
    let delta_entries = if meta.last_seq < head.last_seq {
        store.read_since(Seq::new(meta.last_seq)?).ok()?
    } else {
        Vec::new()
    };
    let seat_id = match target {
        SeatTarget::Single(sid) => Some(sid.as_str()),
        SeatTarget::ActiveSeats => None,
    };
    let stored = if delta_entries.is_empty() && scope == SeatViewScope::Compact {
        cache.read_compact_subset(seat_id).ok()??
    } else {
        cache.read_all().ok()??
    };
    let checkpoint = WorldCheckpoint::check(&stored).ok()?;
    let spec_hashes = checkpoint.required_spec_hashes(&delta_entries, scope, target);
    let spec_artifacts = store.read_spec_artifacts_by_hashes(&spec_hashes).ok()?;
    let needs_rules = checkpoint.current_rules_hash() != RulesSpec::default().hash()
        || delta_entries.iter().any(|e| e.kind == "rules-adopted");
    let rules_artifacts = if needs_rules {
        store.read_rules_artifacts().ok()?
    } else {
        Vec::new()
    };
    let base_seq = checkpoint.last_seq();
    let inputs = CheckpointDeltaInputs {
        delta_entries,
        spec_artifacts,
        rules_artifacts,
    };
    let output = replay_seat_from_checkpoint_with(
        checkpoint,
        inputs,
        |bid| store.has_batch_up_to(bid, base_seq),
        (target, scope),
        (&default_validators(), &mut default_evaluators()),
    )
    .ok()?;
    if output.delta.has_changes()
        && let Ok(mut rw) = home.open_replay_cache_rw()
    {
        drop(rw.apply_delta(&output.checkpoint.to_delta_write(&output.delta)));
    }
    Some(output.world)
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

pub(super) fn stuck_cases(engine: &TrailEngine, unobservable: &UnobservableMap) -> Vec<StuckCase> {
    stuck_cases_with_detail(engine, unobservable, StuckDetail::Host)
}

pub(super) fn stuck_cases_with_detail(
    engine: &TrailEngine,
    unobservable: &UnobservableMap,
    detail: StuckDetail,
) -> Vec<StuckCase> {
    let why = |c: &AwaitedCheck| unobservable.get(&awaited_check_key(c));
    let stuck = stranded_cases(engine, |c| why(c).is_some()).into_iter();
    stuck
        .map(|(case, spent)| {
            let checks = engine.case_awaited_checks(case.id());
            let mut waits: Vec<String> = (checks.iter())
                .filter_map(|c| {
                    let check = c.check().as_str();
                    why(c).map(|u| match detail {
                        StuckDetail::Host => {
                            let args = data_map_to_value(c.args());
                            format!("waits on {check} {args}: {}", u.why)
                        }
                        StuckDetail::Scoped => format!("waits on {check} (unobservable)"),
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

pub(super) fn stranded_map_with_detail(
    engine: &TrailEngine,
    unobservable: &UnobservableMap,
    detail: StuckDetail,
) -> BTreeMap<CaseId, String> {
    stuck_cases_with_detail(engine, unobservable, detail)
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

pub(super) fn stranded_map_from_world(
    world: &ReplayedWorld,
    unobservable: &UnobservableMap,
    detail: StuckDetail,
) -> BTreeMap<CaseId, String> {
    let why = |c: &AwaitedCheck| unobservable.get(&awaited_check_key(c));
    world
        .stranded_cases(|c| why(c).is_some())
        .into_iter()
        .map(|stuck| {
            let mut waits: Vec<String> = stuck
                .awaited_checks
                .iter()
                .filter_map(|c| {
                    let check = c.check().as_str();
                    why(c).map(|u| match detail {
                        StuckDetail::Host => {
                            let args = data_map_to_value(c.args());
                            format!("waits on {check} {args}: {}", u.why)
                        }
                        StuckDetail::Scoped => format!("waits on {check} (unobservable)"),
                    })
                })
                .collect();
            let state = world
                .cases()
                .get(&stuck.case_id)
                .map_or("", |snap| snap.state().as_str());
            waits.extend(stuck.spent_steps.iter().map(|(step, role)| {
                format!("step {step} by {role} already ran from {state} and left the case there")
            }));
            let reason = if waits.is_empty() {
                String::from("deadlock")
            } else {
                waits.join("; ")
            };
            (stuck.case_id, reason)
        })
        .collect()
}
