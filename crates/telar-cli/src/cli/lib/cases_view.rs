use super::Streams;
use super::args::{Format, Verb};
use super::case_view::{Loaded, emit, layout, load_all_with_skipped, load_context, now};
use super::context::{Context, unresolved_names};
use super::draft::{TrailMode, close_plugins, open_trail_from};
use super::home::{CliEnv, InstallationHome};
use super::plugins::InstallationSource;
use super::refusal::cli_refusal;
use super::show::stuck_cases;
use std::collections::BTreeSet;
use std::io::{self, Write};
use telar_core::case::Refusal;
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
        json,
    } = verb
    else {
        return None;
    };
    let toggle = |b| if b { Toggle::On } else { Toggle::Off };
    let phase = match (closed, all) {
        (true, _) => PhaseFilter::Closed,
        (false, true) => PhaseFilter::All,
        (false, false) => PhaseFilter::Open,
    };
    let layout = if flat {
        ListLayout::Flat
    } else {
        ListLayout::Tree
    };
    Some(CasesCmd {
        filter: CasesFilter {
            phase,
            since: None,
            protocol,
            state,
            waiting_on,
            under,
            stuck: toggle(stuck),
            limit,
            layout,
            match_words,
            fields: fields.clone(),
        },
        since_raw: since,
        fields,
        wide: toggle(wide),
        format: if json { Format::Json } else { Format::Text },
    })
}

pub(super) fn cmd_cases<O: Write, E: Write>(
    cmd: &CasesCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let now = now();
    let mut filter = cmd.filter.clone();
    if let Some(raw) = cmd.since_raw.as_deref() {
        let Some(cutoff) = parse_since(raw, now) else {
            return streams.refused(&cli_refusal(
                "INVALID_SINCE",
                format!("invalid --since value {raw:?}"),
                "Use a duration like 1h or 7d, or an ISO-8601 date like 2026-01-01.",
            ));
        };
        filter.since = Some((cutoff, raw.to_owned()));
    }
    let (loaded, skipped, scope) = match load_targets(cli_env, streams.err)? {
        Ok(targets) => targets,
        Err(refusal) => return streams.refused(&refusal),
    };
    let stuck_sets: Vec<Option<BTreeSet<CaseId>>> = loaded
        .iter()
        .map(|item| {
            (filter.stuck == Toggle::On)
                .then(|| compute_stuck(&item.home, streams.err))
                .flatten()
        })
        .collect();
    let instances: Vec<InstanceCases<'_>> = loaded
        .iter()
        .zip(stuck_sets.iter())
        .map(|(item, stuck)| InstanceCases {
            instance: item.instance.clone(),
            world: &item.world,
            visible: item.visible.as_ref(),
            viewer_seat: item.viewer_seat.as_ref(),
            stuck: stuck.as_ref(),
            vocab: item.vocab.clone(),
        })
        .collect();
    let inputs = CasesInputs {
        instances,
        scope,
        skipped,
        now,
    };
    let doc = match cases(&inputs, &filter) {
        Ok(doc) => doc,
        Err(err) => return streams.refused(&cli_refusal(err.code, err.message, err.fix)),
    };
    emit_cases(cmd, &doc, now, cli_env, streams)
}

type LoadedTargets = (Vec<Loaded>, Vec<SkippedInstance>, CasesScope);

fn load_targets<E: Write>(
    cli_env: &CliEnv,
    err: &mut E,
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
            if let Some(names) = unresolved_names(cli_env) {
                writeln!(
                    err,
                    "no instance chosen; showing all {} ({}). Pick one with telar use <instance>.",
                    names.len(),
                    names.join(", ")
                )?;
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

fn compute_stuck<E: Write>(home: &InstallationHome, err: &mut E) -> Option<BTreeSet<CaseId>> {
    let path = home.trail_path_str().ok()?;
    let opened = open_trail_from(&path, TrailMode::Inspect, InstallationSource::None).ok()?;
    let unobs = home.read_unobservable(err);
    let ids = stuck_cases(&opened.engine, &unobs)
        .into_iter()
        .map(|s| s.case)
        .collect();
    drop(close_plugins(&opened.plugins, err));
    Some(ids)
}

fn emit_cases<O: Write, E: Write>(
    cmd: &CasesCmd,
    doc: &CasesDoc,
    now: TimestampMs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if cmd.format == Format::Json {
        let out = if cmd.fields.is_empty() {
            render::json(doc).map_err(io::Error::other)?
        } else {
            match render::cases_json_fields(doc, &cmd.fields) {
                Ok(text) => text,
                Err(err) => return streams.refused(&field_refusal(&err)),
            }
        };
        writeln!(streams.out, "{out}")?;
        return Ok(ExitCode::SUCCESS);
    }
    let lay = layout(&cli_env.terminal, now);
    match render::cases(doc, &cmd.fields, cmd.wide, &lay) {
        Ok(lines) => {
            emit(&lines, &cli_env.terminal, streams.out)?;
            Ok(ExitCode::SUCCESS)
        }
        Err(err) => streams.refused(&field_refusal(&err)),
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
