use super::Streams;
use super::args::{Cli, Format, Verb};
use super::case_view::{PagerMode, emit_paged, layout, now};
use super::completion::{self, QueryArgCompleter};
use super::configuration::installation_call_with;
use super::context::{Context, authorize_cross_instance};
use super::home::{
    CliEnv, InstallationHome, RegisteredEntry, RegisteredInstance, TRAIL_FILE, files_for_dir,
};
use super::installation::{
    CONFIG, verified_installation_in_with, verified_locked_installation_in_with,
};
use super::js_transport::JsTransport;
use super::query_cache::{prepare_cache_slot, read_cached_rows, write_cached_rows};
use super::read_model::{Now, Viewed, resolve_now, select_with_read_model_for_home};
use super::refusal::{cli_refusal, render_refusal};
use super::release::CachePolicy;
use clap::Parser;
use clap_complete::engine::{ArgValueCandidates, ArgValueCompleter};
use core::mem;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::thread;
use telar_core::case::{CaseSnapshot, ReadSnapshot, Refusal};
use telar_core::protocol::{CaseId, DisplaySectionSpec, ExactJson, SectionArg};
use telar_core::seat::{Principal, SeatId};
use telar_core::world::TimestampMs;
use telar_js::VerifiedModule;
use telar_powers::files::FilesError;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_scenario::plugin::{PluginTransport, StdioFrame};
use telar_scenario::runner::{READ_MODEL_TABLES, build_view_store, select_on_view_store};
use telar_store::sqlite::{SelectError, SqliteTrailStore};
use telar_view::build::{self, InstanceViewRows, ViewBuildError, ViewFilter, ViewInputs};
use telar_view::doc::{ColumnRole, ScalarColumnRole, SkippedInstance, ViewDoc, ViewMeta};
use telar_view::render::{self, render_table, suggest, view_help, view_json_fields};

const FIX: &str = "Run telar query to list the views the installation declares.";

pub(super) type QueryFailure = (&'static str, String);
pub(super) type RowMaps = Vec<Map<String, Value>>;

#[derive(clap::Args)]
pub(super) struct QueryArgs {
    #[arg(
        short = 'h',
        long = "help",
        action = clap::ArgAction::Count,
        help = "Print help, or help for one view"
    )]
    help: u8,
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "FIELDS",
        add = ArgValueCandidates::new(completion::query_fields),
        help = "Select columns to show"
    )]
    fields: Vec<String>,
    #[arg(
        long = "match",
        value_name = "TEXT",
        help = "Filter declared match columns"
    )]
    match_patterns: Vec<String>,
    #[arg(long, value_name = "N", help = "Max rows (0 unlimited)")]
    limit: Option<usize>,
    #[arg(long, value_name = "DURATION|DATE", help = "Filter the time column")]
    since: Option<String>,
    #[arg(long, help = "Print JSON")]
    json: bool,
    #[arg(long, action = clap::ArgAction::Count, help = "Do not run a pager")]
    no_pager: u8,
    #[arg(
        add = ArgValueCandidates::new(completion::views),
        help = "The view's name (omit to list declared views)"
    )]
    name: Option<String>,
    #[arg(
        add = ArgValueCompleter::new(QueryArgCompleter),
        help = "The view's arguments"
    )]
    args: Vec<String>,
}

impl QueryArgs {
    pub(super) const fn format(&self) -> Format {
        if self.json {
            Format::Json
        } else {
            Format::Text
        }
    }

    pub(super) const fn is_general_help(&self) -> bool {
        self.help > 0 && self.name.is_none()
    }

    const fn wants_help(&self) -> bool {
        self.help > 0
    }

    fn filter(&self) -> ViewFilter {
        ViewFilter {
            fields: self.fields.clone(),
            match_patterns: self.match_patterns.clone(),
            since: self.since.clone(),
            limit: self.limit,
        }
    }

    const fn pager_mode(&self) -> PagerMode {
        if self.no_pager > 0 {
            PagerMode::Never
        } else {
            PagerMode::Auto
        }
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct ViewProblem {
    pub(super) path: String,
    pub(super) message: String,
    pub(super) fix: String,
}

#[derive(Debug, Deserialize)]
pub(super) struct ViewsReply {
    pub(super) views: Vec<ViewMeta>,
    #[serde(default)]
    pub(super) problems: Vec<ViewProblem>,
    #[serde(default)]
    pub(super) sqls: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Resolved {
    Bound {
        sql: String,
        params: Map<String, Value>,
        #[serde(default)]
        args: BTreeMap<String, String>,
        meta: Box<ViewMeta>,
    },
    Refused {
        code: String,
        message: String,
        fix: String,
    },
}

struct QueryResult {
    meta: ViewMeta,
    args: BTreeMap<String, String>,
    rows: Vec<Map<String, Value>>,
}

pub(super) fn load_views(transport: &mut JsTransport) -> Result<Option<ViewsReply>, String> {
    let call = StdioFrame::Call {
        id: String::from("install:views"),
        point: String::from("install:views"),
        args: Some(json!({})),
        wrap: None,
    };
    match transport
        .exchange(&call, CallDeadline::default_call())
        .map_err(|err| format!("install:views: {err}"))?
    {
        StdioFrame::Answer { id, value } if id == "install:views" => serde_json::from_value(value)
            .map(Some)
            .map_err(|err| format!("install:views: {err}")),
        StdioFrame::Error { id, code, .. }
            if id == "install:views" && (code == "UNKNOWN_POINT" || code == "UNKNOWN") =>
        {
            Ok(None)
        }
        StdioFrame::Error { id, code, message } if id == "install:views" => {
            Err(format!("install:views: {code}: {message}"))
        }
        StdioFrame::Answer { .. }
        | StdioFrame::Error { .. }
        | StdioFrame::Call { .. }
        | StdioFrame::Declare { .. } => Err(String::from(
            "install:views: expected an answer with the call id",
        )),
    }
}

pub(super) fn admit_views_with_installation(
    transport: &mut JsTransport,
) -> Result<Vec<ViewMeta>, Refusal> {
    Ok(admit_views_reply(transport)?.map_or_else(Vec::new, |reply| reply.views))
}

pub(super) fn admit_views_for_check(transport: &mut JsTransport) -> Result<Vec<ViewMeta>, Refusal> {
    let Some(reply) = admit_views_reply(transport)? else {
        return Ok(Vec::new());
    };
    if !reply.sqls.is_empty() {
        check_view_sql_columns(&reply.views, &reply.sqls)?;
    }
    check_view_examples_bind(transport, &reply.views)?;
    Ok(reply.views)
}

fn admit_views_reply(transport: &mut JsTransport) -> Result<Option<ViewsReply>, Refusal> {
    let reply = load_views(transport).map_err(|msg| {
        cli_refusal(
            "INVALID_VIEW",
            msg,
            "Fix the installation's view declarations and run telar check.",
        )
    })?;
    let Some(reply) = reply else {
        return Ok(None);
    };
    if !reply.problems.is_empty() {
        let fix = reply
            .problems
            .first()
            .map_or_else(|| String::from("Run telar check."), |p| p.fix.clone());
        let msg = reply
            .problems
            .iter()
            .map(|p| format!("{}: {}", p.path, p.message))
            .collect::<Vec<_>>()
            .join("\n");
        return Err(cli_refusal("INVALID_VIEW", msg, fix));
    }
    for meta in &reply.views {
        admit_view_meta(meta)?;
        for example in &meta.examples {
            parse_view_example(meta, example)?;
        }
    }
    Ok(Some(reply))
}

fn check_view_examples_bind(
    transport: &mut JsTransport,
    views: &[ViewMeta],
) -> Result<(), Refusal> {
    for meta in views {
        if meta.args.is_empty() {
            continue;
        }
        for example in &meta.examples {
            let pos_args = parse_view_example(meta, example)?;
            let raw = installation_call_with(
                transport,
                "install:query",
                json!({ "name": meta.name, "args": pos_args }),
            )
            .map_err(|msg| {
                cli_refusal(
                    "INVALID_VIEW",
                    format!("view {} example {example:?}: {msg}", meta.name),
                    format!("Fix the example on view {} and run telar check.", meta.name),
                )
            })?;
            let resolved: Resolved = serde_json::from_value(raw).map_err(|err| {
                cli_refusal(
                    "INVALID_VIEW",
                    format!("install:query: {err}"),
                    "Fix the view declaration and run telar check.",
                )
            })?;
            if let Resolved::Refused { message, fix, .. } = resolved {
                return Err(cli_refusal(
                    "INVALID_VIEW",
                    format!("view {} example {example:?}: {message}", meta.name),
                    fix,
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn parse_view_example(meta: &ViewMeta, example: &str) -> Result<Vec<String>, Refusal> {
    let invalid = |detail: String| {
        cli_refusal(
            "INVALID_VIEW",
            format!("view {} example {example:?}: {detail}", meta.name),
            format!("Fix the example on view {} and run telar check.", meta.name),
        )
    };
    let tokens =
        tokenize_example(example).ok_or_else(|| invalid(String::from("unclosed quote")))?;
    if tokens.first().map(String::as_str) != Some("telar") {
        return Err(invalid(format!(
            "must start with `telar query {}`",
            meta.name
        )));
    }
    let cli = Cli::try_parse_from(&tokens).map_err(|err| invalid(err.to_string()))?;
    let Some(Verb::Query { all, query }) = cli.verb else {
        return Err(invalid(format!("must invoke `telar query {}`", meta.name)));
    };
    if query.wants_help() || query.name.as_deref() != Some(meta.name.as_str()) {
        return Err(invalid(format!("must run view {}", meta.name)));
    }
    if query.args.len() != meta.args.len() {
        return Err(invalid(format!(
            "passes {} argument(s), expected {}",
            query.args.len(),
            meta.args.len()
        )));
    }
    let inputs = ViewInputs {
        meta: meta.clone(),
        args: BTreeMap::new(),
        instances: Vec::new(),
        multi_instance: all,
        skipped: Vec::new(),
        now: TimestampMs::new(1_796_800_000_000),
    };
    validate_example_filter(&inputs, &query).map_err(invalid)?;
    Ok(query.args)
}

fn validate_example_filter(inputs: &ViewInputs, query: &QueryArgs) -> Result<(), String> {
    let doc = build::view(inputs, &query.filter()).map_err(|err| err.message)?;
    if query.format() != Format::Json
        && let Some(col) = query
            .fields
            .iter()
            .find(|f| doc.columns.get(*f).is_some_and(ColumnRole::is_json))
    {
        return Err(format!(
            "column {col:?} has role \"json\" and requires --json"
        ));
    }
    Ok(())
}

fn tokenize_example(line: &str) -> Option<Vec<String>> {
    let (mut out, mut cur, mut has_token, mut quote) = (Vec::new(), String::new(), false, None);
    for ch in line.chars() {
        if let Some(q) = quote {
            if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
            has_token = true;
        } else if ch.is_whitespace() {
            if has_token {
                out.push(mem::take(&mut cur));
                has_token = false;
            }
        } else {
            cur.push(ch);
            has_token = true;
        }
    }
    if quote.is_some() {
        return None;
    }
    if has_token {
        out.push(cur);
    }
    Some(out)
}

fn check_view_sql_columns(
    views: &[ViewMeta],
    sqls: &BTreeMap<String, String>,
) -> Result<(), Refusal> {
    let store = SqliteTrailStore::open_in_memory().map_err(|err| {
        cli_refusal(
            "INVALID_VIEW",
            format!("could not open in-memory trail store: {err}"),
            "Run telar check again.",
        )
    })?;
    for meta in views {
        let Some(sql) = sqls.get(&meta.name) else {
            continue;
        };
        let cols = store
            .select_column_names(sql, &READ_MODEL_TABLES)
            .map_err(|err| {
                cli_refusal(
                    "INVALID_VIEW",
                    format!("view {} SQL failed to prepare: {err}", meta.name),
                    "Fix the view SQL and run telar check.",
                )
            })?;
        for col in cols {
            if !meta.columns.contains_key(&col) {
                return Err(cli_refusal(
                    "MISSING_COLUMN_ROLE",
                    format!(
                        "view {} row field {col:?} has no column role in columns",
                        meta.name
                    ),
                    format!("Declare a column role for {col:?} in view {}.", meta.name),
                ));
            }
        }
    }
    Ok(())
}

fn admit_view_meta(meta: &ViewMeta) -> Result<(), Refusal> {
    if meta.show.is_empty() || meta.show.len() > 4 {
        return Err(cli_refusal(
            "INVALID_VIEW",
            format!("view {} show must list 1 to 4 columns", meta.name),
            "List between 1 and 4 default columns in show.",
        ));
    }
    let mut has_id_or_title = false;
    for col in &meta.show {
        match meta.columns.get(col) {
            None => {
                return Err(cli_refusal(
                    "INVALID_VIEW",
                    format!("view {} show names undeclared column {col:?}", meta.name),
                    "Declare the column in columns or remove it from show.",
                ));
            }
            Some(role) if role.is_json() => {
                return Err(cli_refusal(
                    "INVALID_VIEW",
                    format!("view {} show cannot include json column {col:?}", meta.name),
                    "Remove the json column from show.",
                ));
            }
            Some(ColumnRole::Scalar(ScalarColumnRole::Id | ScalarColumnRole::Title)) => {
                has_id_or_title = true;
            }
            Some(_) => {}
        }
    }
    if !has_id_or_title {
        return Err(cli_refusal(
            "INVALID_VIEW",
            format!("view {} show must include a title or id column", meta.name),
            "Include at least one title or id column in show.",
        ));
    }
    Ok(())
}

pub(super) fn cmd_query<O: Write, E: Write>(
    query: &QueryArgs,
    (context, dir): (&Context, &Path),
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let cache = cache_for(cli_env);
    let Some(name) = query.name.as_deref() else {
        return list_views_cmd(query.format(), dir, cache, streams);
    };
    if query.wants_help() {
        return view_help_cmd(name, dir, cache, streams);
    }
    let result = match run_query(name, &query.args, (context, dir), cli_env) {
        Ok(res) => res,
        Err(refusal) => return streams.refused(&refusal),
    };
    let instance = context.instance().unwrap_or_default();
    let inputs = ViewInputs {
        meta: result.meta,
        args: result.args,
        instances: vec![InstanceViewRows {
            instance,
            rows: result.rows,
        }],
        multi_instance: false,
        skipped: Vec::new(),
        now: now(),
    };
    emit_view_doc(query, &inputs, cli_env, streams)
}

pub(super) fn cmd_query_all<O: Write, E: Write>(
    query: &QueryArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Err(refusal) = authorize_cross_instance(cli_env) {
        return streams.refused(&refusal);
    }
    let entries = match InstallationHome::list_registered(cli_env) {
        Ok(entries) => entries,
        Err(msg) => {
            return streams.refused(&cli_refusal(
                "HOME_ERROR",
                msg,
                "Check HOME and the XDG directories.",
            ));
        }
    };
    let Some(name) = query.name.as_deref() else {
        return list_views_all_cmd(query.format(), &entries, streams);
    };
    if query.wants_help() {
        return view_help_all_cmd(name, &entries, streams);
    }
    match collect_query_all(name, query, &entries) {
        Ok(inputs) => emit_view_doc(query, &inputs, cli_env, streams),
        Err(refusal) => streams.refused(&refusal),
    }
}

fn emit_view_doc<O: Write, E: Write>(
    query: &QueryArgs,
    inputs: &ViewInputs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let doc = match build::view(inputs, &query.filter()) {
        Ok(doc) => doc,
        Err(err) => return streams.refused(&view_build_refusal(&err)),
    };
    if query.format() == Format::Json {
        let out = if query.fields.is_empty() {
            render::json(&doc).map_err(io::Error::other)?
        } else {
            view_json_fields(&doc, &query.fields)
                .map_err(|e| io::Error::other(format!("unknown field {}", e.field)))?
        };
        writeln!(streams.out, "{out}")?;
        return Ok(ExitCode::SUCCESS);
    }
    if let Some(json_col) = query
        .fields
        .iter()
        .find(|f| doc.columns.get(*f).is_some_and(ColumnRole::is_json))
    {
        let joined = query.fields.join(",");
        return streams.refused(&cli_refusal(
            "JSON_ONLY_COLUMN",
            format!("column {json_col:?} has role \"json\" and cannot be shown in text"),
            doc.cmd_with_options(&["--fields", &joined, "--json"]),
        ));
    }
    let lay = layout(&cli_env.terminal, inputs.now);
    let lines = render::view(&doc, &lay);
    let has_text = query
        .fields
        .iter()
        .any(|f| doc.columns.get(f).is_some_and(ColumnRole::is_text));
    let pager = if has_text {
        query.pager_mode()
    } else {
        PagerMode::Never
    };
    emit_paged(&lines, pager, &cli_env.terminal, streams.out)
}

fn list_views_cmd<O: Write, E: Write>(
    format: Format,
    dir: &Path,
    cache: CachePolicy,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let views = match load_views_in(dir, cache) {
        Ok(v) => v,
        Err(refusal) => return streams.refused(&refusal),
    };
    if format == Format::Json {
        let out = serde_json::to_string(&json!({ "views": views })).map_err(io::Error::other)?;
        writeln!(streams.out, "{out}")?;
        return Ok(ExitCode::SUCCESS);
    }
    if views.is_empty() {
        writeln!(streams.out, "No views declared.")?;
        return Ok(ExitCode::SUCCESS);
    }
    let rows: Vec<Vec<String>> = views.into_iter().map(|v| vec![v.name, v.summary]).collect();
    writeln!(streams.out, "{}", render_table(&["NAME", "SUMMARY"], &rows))?;
    Ok(ExitCode::SUCCESS)
}

fn list_views_all_cmd<O: Write, E: Write>(
    format: Format,
    entries: &[RegisteredEntry],
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut rows = Vec::new();
    let mut json_rows = Vec::new();
    for entry in entries {
        if let RegisteredEntry::Valid(reg) = entry
            && let Ok(views) = load_views_in(&reg.config_dir, CachePolicy::ReadOnly)
        {
            for v in views {
                rows.push(vec![
                    reg.home.name.clone(),
                    v.name.clone(),
                    v.summary.clone(),
                ]);
                json_rows.push(json!({ "instance": reg.home.name, "view": v }));
            }
        }
    }
    if format == Format::Json {
        writeln!(streams.out, "{}", json!({ "views": json_rows }))?;
        return Ok(ExitCode::SUCCESS);
    }
    if rows.is_empty() {
        writeln!(streams.out, "No views declared.")?;
        return Ok(ExitCode::SUCCESS);
    }
    writeln!(
        streams.out,
        "{}",
        render_table(&["INSTANCE", "NAME", "SUMMARY"], &rows)
    )?;
    Ok(ExitCode::SUCCESS)
}

fn view_help_cmd<O: Write, E: Write>(
    name: &str,
    dir: &Path,
    cache: CachePolicy,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let views = match load_views_in(dir, cache) {
        Ok(v) => v,
        Err(refusal) => return streams.refused(&refusal),
    };
    match views.iter().find(|v| v.name == name) {
        Some(meta) => {
            writeln!(streams.out, "{}", view_help(meta))?;
            Ok(ExitCode::SUCCESS)
        }
        None => streams.refused(&unknown_view_refusal(name, &views)),
    }
}

fn view_help_all_cmd<O: Write, E: Write>(
    name: &str,
    entries: &[RegisteredEntry],
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut seen = Vec::new();
    for entry in entries {
        if let RegisteredEntry::Valid(reg) = entry
            && let Ok(views) = load_views_in(&reg.config_dir, CachePolicy::ReadOnly)
        {
            if let Some(meta) = views.iter().find(|v| v.name == name) {
                writeln!(streams.out, "{}", view_help(meta))?;
                return Ok(ExitCode::SUCCESS);
            }
            seen.extend(views);
        }
    }
    streams.refused(&unknown_view_refusal(name, &seen))
}

fn unknown_view_refusal(name: &str, views: &[ViewMeta]) -> Refusal {
    let near = suggest(name, views.iter().map(|v| v.name.as_str()));
    let message = near.as_ref().map_or_else(
        || format!("the installation declares no view {name:?}"),
        |s| format!("the installation declares no view {name:?}; did you mean {s:?}?"),
    );
    let fix = near.map_or_else(
        || String::from("telar query"),
        |s| format!("telar query {s}"),
    );
    cli_refusal("UNKNOWN_QUERY", message, fix)
}

#[derive(Default)]
struct CollectedAll {
    first: FirstMeta,
    instances: Vec<InstanceViewRows>,
    skipped: Vec<SkippedInstance>,
}

fn collect_query_all(
    name: &str,
    query: &QueryArgs,
    entries: &[RegisteredEntry],
) -> Result<ViewInputs, Refusal> {
    let mut state = CollectedAll::default();
    for entry in entries {
        collect_one_instance(name, query, entry, &mut state)?;
    }
    let (meta, args) = state
        .first
        .unwrap_or_else(|| (empty_view_meta(name), BTreeMap::new()));
    Ok(ViewInputs {
        meta,
        args,
        instances: state.instances,
        multi_instance: true,
        skipped: state.skipped,
        now: now(),
    })
}

type FirstMeta = Option<(ViewMeta, BTreeMap<String, String>)>;

fn collect_one_instance(
    name: &str,
    query: &QueryArgs,
    entry: &RegisteredEntry,
    state: &mut CollectedAll,
) -> Result<(), Refusal> {
    let reg = match entry {
        RegisteredEntry::Invalid { home, .. } => {
            state.skipped.push(SkippedInstance {
                instance: home.name.clone(),
                reason: String::from("INVALID_REGISTRATION"),
            });
            return Ok(());
        }
        RegisteredEntry::Valid(reg) => reg,
    };
    if let Some(skip) = probe_query_inputs(reg) {
        state.skipped.push(skip);
        return Ok(());
    }
    let ctx = QueryContext {
        home: reg.home.clone(),
        principal: Principal::Installation,
    };
    match run_query_in(
        name,
        &query.args,
        &ctx,
        &reg.config_dir,
        CachePolicy::ReadOnly,
    ) {
        Ok(res) => {
            state.first.get_or_insert((res.meta, res.args));
            state.instances.push(InstanceViewRows {
                instance: reg.home.name.clone(),
                rows: res.rows,
            });
        }
        Err(refusal) if refusal.code() == "INVALID_QUERY_ARGS" => return Err(refusal),
        Err(refusal) => state.skipped.push(SkippedInstance {
            instance: reg.home.name.clone(),
            reason: refusal.code().to_owned(),
        }),
    }
    Ok(())
}

fn empty_view_meta(name: &str) -> ViewMeta {
    ViewMeta {
        name: name.to_owned(),
        summary: String::new(),
        args: Vec::new(),
        columns: BTreeMap::new(),
        show: Vec::new(),
        match_cols: Vec::new(),
        limit: 50,
        empty: None,
        next: Vec::new(),
        examples: Vec::new(),
    }
}

fn probe_query_inputs(reg: &RegisteredInstance) -> Option<SkippedInstance> {
    let skip = |reason: &str| SkippedInstance {
        instance: reg.home.name.clone(),
        reason: reason.to_owned(),
    };
    match reg.home.probe_trail() {
        Ok(false) => return Some(skip("NO_TRAIL")),
        Err(_) => return Some(skip("TRAIL_ERROR")),
        Ok(true) => {}
    }
    match files_for_dir(&reg.config_dir).and_then(|files| {
        files
            .probe_exists(CONFIG)
            .map_err(|e| format!("{CONFIG}: {e}"))
    }) {
        Ok(false) => Some(skip("CONFIG_NOT_FOUND")),
        Err(_) => Some(skip("CONFIG_ERROR")),
        Ok(true) => None,
    }
}

fn load_views_in(dir: &Path, cache: CachePolicy) -> Result<Vec<ViewMeta>, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let verified = verified_installation_in_with(dir, cache);
    let Some((_, module)) = verified.map_err(|r| failed(render_refusal(&r)))? else {
        return Err(failed(String::from(
            "telar.config.ts imports no installation",
        )));
    };
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|e| failed(e.to_string()))?;
    admit_views_with_installation(&mut transport)
}

pub(super) fn load_views_for_completion_in(
    dir: &Path,
    cache: CachePolicy,
) -> Result<Vec<ViewMeta>, Refusal> {
    let Ok(Some((_, module))) = verified_locked_installation_in_with(dir, cache) else {
        return load_views_in(dir, cache);
    };
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|e| failed(e.to_string()))?;
    admit_views_with_installation(&mut transport)
}

pub(super) type SectionsByCase = BTreeMap<CaseId, Vec<ViewDoc>>;

pub(super) struct SectionTarget<'a> {
    pub(super) case: &'a CaseSnapshot,
    pub(super) sections: &'a [DisplaySectionSpec],
}

pub(super) type SectionReadModel<'a> = (&'a SqliteTrailStore, &'a ReadSnapshot, Option<i64>);
type SectionStore<'a> = (&'a SqliteTrailStore, &'a ReadSnapshot, i64);
type SectionRuntime = (JsTransport, Vec<ViewMeta>, Option<SqliteTrailStore>);

pub(super) fn evaluate_sections(
    home: &InstallationHome,
    precomputed: Option<SectionReadModel<'_>>,
    principal: &Principal,
    (cache, now): (CachePolicy, TimestampMs),
    targets: &[SectionTarget<'_>],
) -> Result<SectionsByCase, Refusal> {
    if !targets.iter().any(|t| !t.sections.is_empty()) {
        return Ok(BTreeMap::new());
    }
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let fallback = precomputed
        .is_none()
        .then(|| {
            let store = open_readonly_store(home).map_err(failure)?;
            let viewed = Viewed::open_for_home(home, &store, principal).map_err(failed)?;
            Ok::<_, Refusal>((store, viewed))
        })
        .transpose()?;
    let (store, snapshot, last_at) = if let Some(rm) = precomputed {
        rm
    } else if let Some((s, v)) = &fallback {
        (s, &v.snapshot, v.last_at)
    } else {
        return Ok(BTreeMap::new());
    };
    let config_dir = home
        .read_config_dir()
        .map_err(failed)?
        .ok_or_else(|| failed(format!("no config directory registered for {}", home.name)))?;
    let Some((_, module)) = verified_installation_in_with(&config_dir, cache)? else {
        return Err(failed(String::from(
            "telar.config.ts imports no installation",
        )));
    };
    let (mut transport, views, prebuilt) =
        open_sections_runtime(home, &module, snapshot, principal)?;
    let now_ms = resolve_now(last_at, Now::Live).map_err(failed)?;
    let sec_store = (prebuilt.as_ref().unwrap_or(store), snapshot, now_ms);
    let mut out: SectionsByCase = BTreeMap::new();
    for target in targets {
        for sec in target.sections {
            if let Some(doc) = eval_one_section(
                &mut transport,
                &views,
                (&home.name, sec_store, now),
                target.case,
                sec,
            )? {
                out.entry(target.case.id().clone()).or_default().push(doc);
            }
        }
    }
    Ok(out)
}

fn open_sections_runtime(
    home: &InstallationHome,
    module: &VerifiedModule,
    snapshot: &ReadSnapshot,
    principal: &Principal,
) -> Result<SectionRuntime, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let wants_view = matches!(principal, Principal::Seat(_) | Principal::Case(_));
    thread::scope(|scope| {
        let view_handle = wants_view.then(|| {
            scope.spawn(|| {
                let bg = open_readonly_store(home).map_err(failure)?;
                build_view_store(&bg, snapshot, principal).map_err(|e| failed(e.to_string()))
            })
        });
        let mut transport = JsTransport::open(module, CallDeadline::default_call())
            .map_err(|e| failed(e.to_string()))?;
        let views = admit_views_with_installation(&mut transport)?;
        let prebuilt = view_handle
            .map(|h| {
                h.join()
                    .map_err(|_p| failed(String::from("view store thread failed")))?
            })
            .transpose()?;
        Ok((transport, views, prebuilt))
    })
}

fn eval_one_section(
    transport: &mut JsTransport,
    views: &[ViewMeta],
    (instance, (store, snapshot, now_ms), now): (&str, SectionStore<'_>, TimestampMs),
    snap: &CaseSnapshot,
    sec: &DisplaySectionSpec,
) -> Result<Option<ViewDoc>, Refusal> {
    let meta = views
        .iter()
        .find(|v| v.name == sec.view.as_str())
        .ok_or_else(|| unknown_view_refusal(sec.view.as_str(), views))?;
    let mut pos_args = Vec::with_capacity(meta.args.len());
    for arg in &meta.args {
        let Some(val) = resolve_section_arg(snap, sec.args.get(&arg.name)) else {
            return Ok(None);
        };
        pos_args.push(val);
    }
    let res = run_query_with_select(transport, sec.view.as_str(), &pos_args, |sql, params| {
        map_selected_rows(select_on_view_store(store, sql, params, snapshot, now_ms))
    })?;
    let inputs = ViewInputs {
        meta: res.meta,
        args: res.args,
        instances: vec![InstanceViewRows {
            instance: instance.to_owned(),
            rows: res.rows,
        }],
        multi_instance: false,
        skipped: Vec::new(),
        now,
    };
    let filter = ViewFilter {
        fields: sec.show.clone().unwrap_or_default(),
        match_patterns: Vec::new(),
        since: None,
        limit: sec.limit.and_then(|n| usize::try_from(n.get()).ok()),
    };
    build::view(&inputs, &filter)
        .map(Some)
        .map_err(|e| view_build_refusal(&e))
}

fn resolve_section_arg(snap: &CaseSnapshot, arg: Option<&SectionArg>) -> Option<String> {
    match arg? {
        SectionArg::Case => Some(snap.id().as_str().to_owned()),
        SectionArg::Parent => snap.parent().map(|p| p.as_str().to_owned()),
        SectionArg::Field(field) => match snap.data().get(field.as_str())? {
            ExactJson::Null => None,
            ExactJson::String(s) => Some(s.clone()),
            other @ (ExactJson::Bool(_)
            | ExactJson::Number(_)
            | ExactJson::Array(_)
            | ExactJson::Object(_)) => Some(other.to_value().to_string()),
        },
    }
}

pub(super) const fn cache_for(cli_env: &CliEnv) -> CachePolicy {
    if cli_env.telar_seat.is_some() {
        CachePolicy::ReadOnly
    } else {
        CachePolicy::ReadWrite
    }
}

fn view_build_refusal(err: &ViewBuildError) -> Refusal {
    cli_refusal(err.code, err.message.clone(), err.fix.clone())
}

fn failure((code, message): QueryFailure) -> Refusal {
    let fix = if code == "NO_TRAIL" {
        "Run telar host first to create the installation trail."
    } else {
        FIX
    };
    cli_refusal(code, message, fix)
}

struct QueryContext {
    home: InstallationHome,
    principal: Principal,
}

fn query_context(context: &Context, cli_env: &CliEnv) -> Result<QueryContext, Refusal> {
    let principal = match context.seat() {
        None => Principal::Installation,
        Some(address) => Principal::Seat(SeatId::new(&address.seat).map_err(|err| {
            cli_refusal(
                "INVALID_SEAT",
                err.to_string(),
                "Use the TELAR_SEAT the host gave this seat.",
            )
        })?),
    };
    Ok(QueryContext {
        home: context.home(cli_env)?,
        principal,
    })
}

fn run_query(
    name: &str,
    args: &[String],
    (resolved, dir): (&Context, &Path),
    cli_env: &CliEnv,
) -> Result<QueryResult, Refusal> {
    let context = query_context(resolved, cli_env)?;
    run_query_in(name, args, &context, dir, cache_for(cli_env))
}

fn run_query_in(
    name: &str,
    args: &[String],
    context: &QueryContext,
    dir: &Path,
    cache: CachePolicy,
) -> Result<QueryResult, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let verified = verified_installation_in_with(dir, cache);
    let Some((_, module)) = verified.map_err(|r| failed(render_refusal(&r)))? else {
        return Err(failed(String::from(
            "telar.config.ts imports no installation",
        )));
    };
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|e| failed(e.to_string()))?;
    run_query_with_transport(&mut transport, name, args, context)
}

fn run_query_with_transport(
    transport: &mut JsTransport,
    name: &str,
    args: &[String],
    context: &QueryContext,
) -> Result<QueryResult, Refusal> {
    run_query_with_select(transport, name, args, |sql, params| {
        select(context, name, sql, params)
    })
}

fn run_query_with_select(
    transport: &mut JsTransport,
    name: &str,
    args: &[String],
    select_rows: impl FnOnce(&str, &Map<String, Value>) -> Result<Vec<Value>, Refusal>,
) -> Result<QueryResult, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let resolved: Resolved = installation_call_with(
        transport,
        "install:query",
        json!({ "name": name, "args": args }),
    )
    .and_then(|v| serde_json::from_value(v).map_err(|e| format!("install:query: {e}")))
    .map_err(failed)?;
    let (sql, params, bound_args, meta) = match resolved {
        Resolved::Bound {
            sql,
            params,
            args,
            meta,
        } => (sql, params, args, *meta),
        Resolved::Refused { code, message, fix } => {
            if code == "UNKNOWN_QUERY"
                && let Ok(Some(reply)) = load_views(transport)
                && let Some(near) = suggest(name, reply.views.iter().map(|v| v.name.as_str()))
            {
                return Err(cli_refusal(
                    "UNKNOWN_QUERY",
                    format!("the installation declares no view {name:?}; did you mean {near:?}?"),
                    format!("telar query {near}"),
                ));
            }
            return Err(cli_refusal(refusal_code(&code), message, fix));
        }
    };
    let raw_rows = select_rows(&sql, &params)?;
    let decoded = installation_call_with(
        transport,
        "install:query-rows",
        json!({ "name": name, "rows": raw_rows }),
    )
    .map_err(failed)?;
    let rows = decode_row_maps(decoded).map_err(failed)?;
    Ok(QueryResult {
        meta,
        args: bound_args,
        rows,
    })
}

pub(super) fn decode_row_maps(value: Value) -> Result<RowMaps, String> {
    let Value::Array(items) = value else {
        return Err(String::from(
            "install:query-rows: expected an array of row objects",
        ));
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::Object(map) => Ok(map),
            Value::Null
            | Value::Bool(_)
            | Value::Number(_)
            | Value::String(_)
            | Value::Array(_) => Err(String::from(
                "install:query-rows: each row must be a JSON object",
            )),
        })
        .collect()
}

fn refusal_code(code: &str) -> &'static str {
    match code {
        "UNKNOWN_QUERY" => "UNKNOWN_QUERY",
        "INVALID_QUERY_ARGS" => "INVALID_QUERY_ARGS",
        "INVALID_VIEW" => "INVALID_VIEW",
        _ => "QUERY_FAILED",
    }
}

fn select(
    context: &QueryContext,
    view: &str,
    sql: &str,
    params: &Map<String, Value>,
) -> Result<Vec<Value>, Refusal> {
    let store = open_readonly_store(&context.home).map_err(failure)?;
    let audit = store
        .statement_audit(sql, &READ_MODEL_TABLES)
        .map_err(select_err_to_refusal)?;
    let slot = prepare_cache_slot(&store, &audit, &context.principal, (view, sql, params));
    if let Some((ref key, _)) = slot
        && let Some(cached) = read_cached_rows(&context.home, key)
    {
        return Ok(cached.into_iter().map(Value::Object).collect());
    }
    let rows = select_with_read_model_for_home(
        &context.home,
        &store,
        (sql, params),
        Now::Live,
        &context.principal,
    )
    .map_err(select_err_to_refusal)?;
    if let Some((ref key, head_seq)) = slot {
        write_cached_rows(&context.home, key, head_seq, &rows);
    }
    Ok(rows.into_iter().map(Value::Object).collect())
}

fn select_err_to_refusal(err: SelectError) -> Refusal {
    match err {
        SelectError::Params(message) => cli_refusal(
            "INVALID_QUERY",
            message,
            "Name each declared argument in the SQL as :<argument>, and declare each :<name> the SQL uses.",
        ),
        SelectError::ReadModel(message) => failure(("QUERY_FAILED", message)),
        SelectError::Store(err) => failure(("QUERY_FAILED", err.to_string())),
    }
}

fn map_selected_rows(rows: Result<RowMaps, SelectError>) -> Result<Vec<Value>, Refusal> {
    Ok(rows
        .map_err(select_err_to_refusal)?
        .into_iter()
        .map(Value::Object)
        .collect())
}

pub(super) fn open_readonly_store(
    home: &InstallationHome,
) -> Result<SqliteTrailStore, QueryFailure> {
    let failed = |message: String| ("TRAIL_ERROR", message);
    let path = home.trail_path_str().map_err(failed)?;
    let no_trail = || {
        (
            "NO_TRAIL",
            format!("{path} does not exist; run telar host first"),
        )
    };
    if !home.probe_trail().map_err(failed)? {
        return Err(no_trail());
    }
    let files = files_for_dir(&home.share_dir).map_err(failed)?;
    let db = match files.open_existing_sqlite(TRAIL_FILE) {
        Ok(db) => db,
        Err(FilesError::NotFound { .. }) => return Err(no_trail()),
        Err(err) => return Err(failed(format!("{path}: {err}"))),
    };
    SqliteTrailStore::open_existing_granted(db).map_err(|e| failed(e.to_string()))
}
