use super::Streams;
use super::args::{Format, Verb};
use super::case_view::{
    Loaded, emit, layout, load_all_with_skipped, load_context, now, running_turn_starts,
};
use super::context::{Context, unresolved_names};
use super::draft::{TrailMode, close_plugins, open_trail_from};
use super::home::{CliEnv, InstallationHome};
use super::plugins::InstallationSource;
use super::refusal::cli_refusal;
use super::show::{append_missing_note, stuck_cases, waiting_check_note};
use super::watch::{
    StateWatch, WatchFlow, WatchFrame, WatchMode, cases_key, open_context_watcher, run_loop,
};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use telar_core::case::{CasePhase, Refusal};
use telar_core::protocol::CaseId;
use telar_core::world::TimestampMs;
use telar_powers::process::ExitCode;
use telar_view::build::{
    CasesFilter, CasesInputs, InstanceCases, ListLayout, PhaseFilter, cases, parse_since,
};
use telar_view::doc::{CasesDoc, CasesScope, SkippedInstance};
use telar_view::layout::Toggle;
use telar_view::render::{self, FieldError};

pub(super) struct CasesCmd {
    pub(super) filter: CasesFilter,
    pub(super) since_raw: Option<String>,
    pub(super) fields: Vec<String>,
    pub(super) wide: Toggle,
    pub(super) watch: WatchMode,
    pub(super) format: Format,
}

pub(super) fn from_verb(verb: Verb) -> Option<CasesCmd> {
    let Verb::Cases {
        closed,
        all,
        since,
        protocol,
        state,
        waiting_on,
        under,
        stuck,
        limit,
        flat,
        match_words,
        fields,
        wide,
        watch,
        json,
    } = verb
    else {
        return None;
    };
    let toggle = |b| if b { Toggle::On } else { Toggle::Off };
    let filter = CasesFilter {
        phase: match (closed, all) {
            (true, _) => PhaseFilter::Closed,
            (false, true) => PhaseFilter::All,
            (false, false) => PhaseFilter::Open,
        },
        since: None,
        protocol,
        state,
        waiting_on,
        under,
        stuck: toggle(stuck),
        limit,
        layout: if flat {
            ListLayout::Flat
        } else {
            ListLayout::Tree
        },
        match_words,
        fields: fields.clone(),
    };
    Some(finish_cases_cmd(
        filter,
        since,
        fields,
        toggle(wide),
        (watch, json),
    ))
}

const fn finish_cases_cmd(
    filter: CasesFilter,
    since_raw: Option<String>,
    fields: Vec<String>,
    wide: Toggle,
    (watch, json): (bool, bool),
) -> CasesCmd {
    CasesCmd {
        filter,
        since_raw,
        fields,
        wide,
        watch: if watch {
            WatchMode::Watch
        } else {
            WatchMode::Once
        },
        format: if json { Format::Json } else { Format::Text },
    }
}

pub(super) fn cmd_cases<O: Write, E: Write>(
    cmd: &CasesCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if cmd.watch == WatchMode::Watch {
        return watch_cases(cmd, cli_env, streams);
    }
    let now = now();
    let doc = match build_cases_doc(cmd, now, cli_env, streams.err, NoticeMode::Print)? {
        Ok(doc) => doc,
        Err(refusal) => return streams.refused(&refusal),
    };
    emit_cases(cmd, &doc, now, cli_env, streams)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NoticeMode {
    Print,
    Quiet,
}

fn watch_cases<O: Write, E: Write>(
    cmd: &CasesCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Some(raw) = cmd.since_raw.as_deref()
        && parse_since(raw, now()).is_none()
    {
        return streams.refused(&invalid_since(raw));
    }
    let state = if cmd.filter.stuck == Toggle::On || cmd.filter.phase != PhaseFilter::Closed {
        StateWatch::TrailAndState
    } else {
        StateWatch::TrailOnly
    };
    let watcher = match open_context_watcher(cli_env, state) {
        Ok(watcher) => watcher,
        Err(refusal) => return streams.refused(&refusal),
    };
    if Context::resolve(cli_env).is_err() {
        print_multi_notice(cli_env, streams.err)?;
    }
    run_loop(watcher, cmd.format, &cli_env.terminal, streams, |err| {
        render_cases_frame(cmd, cli_env, err)
    })
}

fn render_cases_frame<E: Write>(
    cmd: &CasesCmd,
    cli_env: &CliEnv,
    err: &mut E,
) -> io::Result<Result<WatchFrame, Refusal>> {
    let now = now();
    let doc = match build_cases_doc(cmd, now, cli_env, err, NoticeMode::Quiet)? {
        Ok(doc) => doc,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let key = cases_key(&doc)?;
    let mut output = Vec::new();
    match write_cases_bytes(cmd, &doc, now, cli_env, &mut output)? {
        Ok(()) => Ok(Ok(WatchFrame {
            key,
            output,
            flow: WatchFlow::Continue,
        })),
        Err(refusal) => Ok(Err(refusal)),
    }
}

fn invalid_since(raw: &str) -> Refusal {
    cli_refusal(
        "INVALID_SINCE",
        format!("invalid --since value {raw:?}"),
        "Use a duration like 1h or 7d, or an ISO-8601 date like 2026-01-01.",
    )
}

fn build_cases_doc<E: Write>(
    cmd: &CasesCmd,
    now: TimestampMs,
    cli_env: &CliEnv,
    err: &mut E,
    notice: NoticeMode,
) -> io::Result<Result<CasesDoc, Refusal>> {
    let mut filter = cmd.filter.clone();
    if let Some(raw) = cmd.since_raw.as_deref() {
        let Some(cutoff) = parse_since(raw, now) else {
            return Ok(Err(invalid_since(raw)));
        };
        filter.since = Some((cutoff, raw.to_owned()));
    }
    let (loaded, skipped, scope) = match load_targets(cli_env, err, notice)? {
        Ok(targets) => targets,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let gate_infos = load_gate_infos(&loaded, &filter, err);
    let turn_maps = load_running_turns(&loaded, &gate_infos, filter.phase);
    let instances: Vec<InstanceCases<'_>> = loaded
        .iter()
        .zip(gate_infos.iter())
        .zip(turn_maps.iter())
        .map(|((item, gate), turns)| InstanceCases {
            instance: item.instance.clone(),
            world: &item.world,
            visible: item.visible.as_ref(),
            viewer_seat: item.viewer_seat.as_ref(),
            stuck: (filter.stuck == Toggle::On)
                .then(|| gate.as_ref().map(|g| &g.stuck))
                .flatten(),
            gate_broken: gate.as_ref().map(|g| &g.gate_broken),
            running_turns: turns.as_ref(),
            vocab: item.vocab.clone(),
        })
        .collect();
    let inputs = CasesInputs {
        instances,
        scope,
        skipped,
        now,
    };
    let mut doc = match cases(&inputs, &filter) {
        Ok(doc) => doc,
        Err(e) => return Ok(Err(cli_refusal(e.code, e.message, e.fix))),
    };
    apply_waiting_notes(&loaded, &gate_infos, &mut doc);
    Ok(Ok(doc))
}

fn load_gate_infos<E: Write>(
    loaded: &[Loaded],
    filter: &CasesFilter,
    err: &mut E,
) -> Vec<Option<CaseGateInfo>> {
    loaded
        .iter()
        .map(|item| {
            if filter.stuck == Toggle::On {
                compute_gate_info(&item.home, err, StuckLoad::Always)
            } else if filter.phase != PhaseFilter::Closed {
                compute_gate_info(&item.home, err, StuckLoad::FaultsOnly)
            } else {
                None
            }
        })
        .collect()
}

type RunningTurnMap = BTreeMap<CaseId, TimestampMs>;

fn load_running_turns(
    loaded: &[Loaded],
    gate_infos: &[Option<CaseGateInfo>],
    phase: PhaseFilter,
) -> Vec<Option<RunningTurnMap>> {
    loaded
        .iter()
        .zip(gate_infos.iter())
        .map(|(item, gate)| {
            (phase != PhaseFilter::Closed).then(|| {
                running_turn_starts(
                    &item.home,
                    &item.world,
                    item.viewer_seat.as_ref(),
                    gate.as_ref().map(|g| &g.stuck),
                )
            })
        })
        .collect()
}

fn apply_waiting_notes(loaded: &[Loaded], gate_infos: &[Option<CaseGateInfo>], doc: &mut CasesDoc) {
    let by_instance: BTreeMap<&str, &BTreeMap<CaseId, String>> = loaded
        .iter()
        .zip(gate_infos.iter())
        .filter_map(|(item, gate)| {
            let notes = &gate.as_ref()?.waiting_notes;
            (!notes.is_empty()).then_some((item.instance.as_str(), notes))
        })
        .collect();
    if by_instance.is_empty() {
        return;
    }
    for row in &mut doc.rows {
        if !row.gate_broken
            && let Some(missing) = &mut row.missing
            && let Some(notes) = by_instance.get(row.instance.as_str())
            && let Ok(cid) = CaseId::new(&row.case)
        {
            append_missing_note(missing, notes.get(&cid).map(String::as_str));
        }
    }
}

fn print_multi_notice<E: Write>(cli_env: &CliEnv, err: &mut E) -> io::Result<()> {
    if let Some(names) = unresolved_names(cli_env) {
        writeln!(
            err,
            "no instance chosen; showing all {} ({}). Pick one with telar use <instance>.",
            names.len(),
            names.join(", ")
        )?;
    }
    Ok(())
}

type LoadedTargets = (Vec<Loaded>, Vec<SkippedInstance>, CasesScope);

fn load_targets<E: Write>(
    cli_env: &CliEnv,
    err: &mut E,
    notice: NoticeMode,
) -> io::Result<Result<LoadedTargets, Refusal>> {
    match Context::resolve(cli_env) {
        Ok(ctx) => Ok(
            load_context(&ctx, cli_env).map(|item| (vec![item], Vec::new(), CasesScope::Single))
        ),
        Err(r)
            if r.code() == "NO_INSTANCE"
                && cli_env.explicit_instance.is_none()
                && cli_env.telar_seat.is_none() =>
        {
            if notice == NoticeMode::Print {
                print_multi_notice(cli_env, err)?;
            }
            match load_all_with_skipped(cli_env) {
                Ok((loaded, skipped)) if !loaded.is_empty() || !skipped.is_empty() => {
                    Ok(Ok((loaded, skipped, CasesScope::Multi)))
                }
                Ok(_) => Ok(Err(r)),
                Err(e) => Ok(Err(e)),
            }
        }
        Err(r) => Ok(Err(r)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StuckLoad {
    Always,
    FaultsOnly,
}

struct CaseGateInfo {
    stuck: BTreeSet<CaseId>,
    gate_broken: BTreeSet<CaseId>,
    waiting_notes: BTreeMap<CaseId, String>,
}

fn compute_gate_info<E: Write>(
    home: &InstallationHome,
    err: &mut E,
    mode: StuckLoad,
) -> Option<CaseGateInfo> {
    let faults = home.read_gate_faults(err);
    let waiting = home.read_waiting_checks(err);
    if mode == StuckLoad::FaultsOnly && faults.is_empty() && waiting.is_empty() {
        return None;
    }
    let opened = open_trail_from(home, TrailMode::Inspect, InstallationSource::None).ok()?;
    let mut stuck = BTreeSet::new();
    let mut gate_broken = BTreeSet::new();
    if mode == StuckLoad::Always || !faults.is_empty() {
        for item in stuck_cases(&opened.engine, &faults) {
            if item.waits.iter().any(|w| w.starts_with("gate broken")) {
                gate_broken.insert(item.case.clone());
            }
            stuck.insert(item.case);
        }
    }
    let mut waiting_notes = BTreeMap::new();
    if !waiting.is_empty() {
        for (cid, snap) in opened.engine.snapshots() {
            if snap.phase() == CasePhase::Open
                && !stuck.contains(&cid)
                && let Some(note) = waiting_check_note(&opened.engine, &cid, &waiting)
            {
                waiting_notes.insert(cid, note);
            }
        }
    }
    drop(close_plugins(&opened.plugins, err));
    Some(CaseGateInfo {
        stuck,
        gate_broken,
        waiting_notes,
    })
}

fn emit_cases<O: Write, E: Write>(
    cmd: &CasesCmd,
    doc: &CasesDoc,
    now: TimestampMs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match write_cases_bytes(cmd, doc, now, cli_env, streams.out)? {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(refusal) => streams.refused(&refusal),
    }
}

fn write_cases_bytes<O: Write>(
    cmd: &CasesCmd,
    doc: &CasesDoc,
    now: TimestampMs,
    cli_env: &CliEnv,
    out: &mut O,
) -> io::Result<Result<(), Refusal>> {
    if cmd.format == Format::Json {
        let text = if cmd.fields.is_empty() {
            render::json(doc).map_err(io::Error::other)?
        } else {
            match render::cases_json_fields(doc, &cmd.fields) {
                Ok(text) => text,
                Err(err) => return Ok(Err(field_refusal(&err))),
            }
        };
        writeln!(out, "{text}")?;
        return Ok(Ok(()));
    }
    let lay = layout(&cli_env.terminal, now);
    match render::cases(doc, &cmd.fields, cmd.wide, &lay) {
        Ok(lines) => {
            emit(&lines, &cli_env.terminal, out)?;
            Ok(Ok(()))
        }
        Err(err) => Ok(Err(field_refusal(&err))),
    }
}

fn field_refusal(err: &FieldError) -> Refusal {
    let fix = err.suggestion.as_ref().map_or_else(
        || String::from("telar cases --help"),
        |s| format!("telar cases --fields {s}"),
    );
    cli_refusal(
        "UNKNOWN_FIELD",
        format!("unknown field {:?}", err.field),
        fix,
    )
}
