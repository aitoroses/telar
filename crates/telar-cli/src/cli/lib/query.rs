use super::Streams;
use super::configuration::installation_call_with;
use super::context::{Context, authorize_cross_instance};
use super::home::{
    CliEnv, InstallationHome, RegisteredEntry, RegisteredInstance, TRAIL_FILE, files_for_dir,
};
use super::installation::{CONFIG, verified_installation_in_with};
use super::js_transport::JsTransport;
use super::read_model::{Now, select_with_read_model};
use super::refusal::{cli_refusal, render_refusal};
use super::release::CachePolicy;
use super::table::{OutputFormat, render_query_all_table, wants_json};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::path::Path;
use telar_core::case::Refusal;
use telar_core::seat::{Principal, SeatId};
use telar_powers::files::FilesError;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_store::sqlite::{SelectError, SqliteTrailStore};

const FIX: &str = "Run telar query <name> [<arg>...] with a query the installation declares.";
const QUERY_USAGE: &str = "usage: telar query [--all] [--json] <name> [<arg>...]";

pub(super) type QueryFailure = (&'static str, String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QueryScope {
    Single,
    All,
}

pub(super) struct QueryArgs {
    pub scope: QueryScope,
    pub format: OutputFormat,
    pub name: String,
    pub args: Vec<String>,
}

pub(super) fn parse_query_args(rest: &[String]) -> Result<QueryArgs, String> {
    let (mut scope, mut format) = (QueryScope::Single, OutputFormat::Auto);
    let mut name: Option<String> = None;
    let mut query_args = Vec::new();
    for arg in rest {
        match arg.as_str() {
            "--all" if name.is_none() && scope == QueryScope::Single => scope = QueryScope::All,
            "--json" if format == OutputFormat::Auto => format = OutputFormat::Json,
            other if other.starts_with('-') => return Err(String::from(QUERY_USAGE)),
            other if name.is_none() => name = Some(other.to_owned()),
            other => query_args.push(other.to_owned()),
        }
    }
    let Some(name) = name else {
        return Err(String::from(QUERY_USAGE));
    };
    Ok(QueryArgs {
        scope,
        format,
        name,
        args: query_args,
    })
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Resolved {
    Bound {
        sql: String,
        params: Map<String, Value>,
    },
    Refused {
        code: String,
        message: String,
        fix: String,
    },
}

pub(super) fn cmd_query<O: Write, E: Write>(
    query: &QueryArgs,
    (context, dir): (&Context, &Path),
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match run_query(&query.name, &query.args, (context, dir), cli_env) {
        Ok(rows) => {
            writeln!(
                streams.out,
                "{}",
                json!({ "query": query.name, "rows": rows })
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            Ok(ExitCode::from(1))
        }
    }
}

pub(super) fn cmd_query_all<O: Write, E: Write>(
    query: &QueryArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match run_query_all(query, cli_env) {
        Ok(rendered) => {
            writeln!(streams.out, "{rendered}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            Ok(ExitCode::from(1))
        }
    }
}

fn run_query_all(query: &QueryArgs, cli_env: &CliEnv) -> Result<String, Refusal> {
    authorize_cross_instance(cli_env)?;
    let entries = InstallationHome::list_registered(cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."))?;
    let mut rows = Vec::new();
    let mut skipped = Vec::new();
    for entry in entries {
        match entry {
            RegisteredEntry::Invalid { home, error } => {
                skipped.push(json!({
                    "instance": home.name,
                    "reason": "INVALID_REGISTRATION",
                    "message": error,
                }));
            }
            RegisteredEntry::Valid(reg) => {
                query_registered_instance(query, &reg, &mut rows, &mut skipped)?;
            }
        }
    }
    if wants_json(query.format, cli_env.terminal) {
        Ok(json!({ "query": query.name, "rows": rows, "skipped": skipped }).to_string())
    } else {
        Ok(render_query_all_table(&query.name, &rows, &skipped))
    }
}

fn probe_query_inputs(reg: &RegisteredInstance) -> Option<Value> {
    match reg.home.probe_trail() {
        Ok(false) => return Some(json!({ "instance": reg.home.name, "reason": "NO_TRAIL" })),
        Err(msg) => {
            return Some(json!({
                "instance": reg.home.name,
                "reason": "TRAIL_ERROR",
                "message": msg,
            }));
        }
        Ok(true) => {}
    }
    match files_for_dir(&reg.config_dir).and_then(|files| {
        files
            .probe_exists(CONFIG)
            .map_err(|e| format!("{CONFIG}: {e}"))
    }) {
        Ok(false) => Some(json!({
            "instance": reg.home.name,
            "reason": "CONFIG_NOT_FOUND",
            "message": format!("{} has no {CONFIG}", reg.config_dir.display()),
        })),
        Err(msg) => Some(json!({
            "instance": reg.home.name,
            "reason": "CONFIG_ERROR",
            "message": msg,
        })),
        Ok(true) => None,
    }
}

fn query_registered_instance(
    query: &QueryArgs,
    reg: &RegisteredInstance,
    rows: &mut Vec<Value>,
    skipped: &mut Vec<Value>,
) -> Result<(), Refusal> {
    if let Some(skip) = probe_query_inputs(reg) {
        skipped.push(skip);
        return Ok(());
    }
    let ctx = QueryContext {
        home: reg.home.clone(),
        principal: Principal::Installation,
    };
    match run_query_in(
        &query.name,
        &query.args,
        &ctx,
        &reg.config_dir,
        CachePolicy::ReadOnly,
    ) {
        Ok(decoded) => append_instance_rows(&reg.home.name, decoded, rows),
        Err(refusal) if matches!(refusal.code(), "UNKNOWN_QUERY" | "NO_TRAIL") => {
            skipped.push(json!({ "instance": reg.home.name, "reason": refusal.code() }));
        }
        Err(refusal) if refusal.code() == "INVALID_QUERY_ARGS" => return Err(refusal),
        Err(refusal) => {
            skipped.push(json!({
                "instance": reg.home.name,
                "reason": refusal.code(),
                "message": refusal.message(),
            }));
        }
    }
    Ok(())
}

fn append_instance_rows(instance: &str, decoded: Value, out: &mut Vec<Value>) {
    let items = match decoded {
        Value::Array(items) => items,
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Object(_)) => vec![other],
    };
    for item in items {
        out.push(attach_instance_field(instance, item));
    }
}

fn attach_instance_field(instance: &str, item: Value) -> Value {
    let mut map = Map::new();
    map.insert(String::from("instance"), json!(instance));
    match item {
        Value::Object(fields) => {
            for (k, v) in fields {
                if k != "instance" {
                    map.insert(k, v);
                }
            }
        }
        other @ (Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)) => {
            map.insert(String::from("value"), other);
        }
    }
    Value::Object(map)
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
) -> Result<Value, Refusal> {
    let context = query_context(resolved, cli_env)?;
    let cache = if cli_env.telar_seat.is_some() {
        CachePolicy::ReadOnly
    } else {
        CachePolicy::ReadWrite
    };
    run_query_in(name, args, &context, dir, cache)
}

fn run_query_in(
    name: &str,
    args: &[String],
    context: &QueryContext,
    dir: &Path,
    cache: CachePolicy,
) -> Result<Value, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let verified = verified_installation_in_with(dir, cache);
    let Some((_, module)) = verified.map_err(|r| failed(render_refusal(&r)))? else {
        return Err(failed(String::from(
            "telar.config.ts imports no installation",
        )));
    };
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|e| failed(e.to_string()))?;
    let resolved: Resolved = installation_call_with(
        &mut transport,
        "install:query",
        json!({ "name": name, "args": args }),
    )
    .and_then(|v| serde_json::from_value(v).map_err(|e| format!("install:query: {e}")))
    .map_err(failed)?;
    let (sql, params) = match resolved {
        Resolved::Bound { sql, params } => (sql, params),
        Resolved::Refused { code, message, fix } => {
            return Err(cli_refusal(refusal_code(&code), message, fix));
        }
    };
    let rows = select(context, &sql, &params)?;
    installation_call_with(
        &mut transport,
        "install:query-rows",
        json!({ "name": name, "rows": rows }),
    )
    .map_err(failed)
}

fn refusal_code(code: &str) -> &'static str {
    match code {
        "UNKNOWN_QUERY" => "UNKNOWN_QUERY",
        "INVALID_QUERY_ARGS" => "INVALID_QUERY_ARGS",
        _ => "QUERY_FAILED",
    }
}

fn select(
    context: &QueryContext,
    sql: &str,
    params: &Map<String, Value>,
) -> Result<Vec<Value>, Refusal> {
    let store = open_readonly_store(&context.home).map_err(failure)?;
    let rows = select_with_read_model(&store, sql, params, Now::Live, &context.principal);
    let rows = rows.map_err(|err| match err {
        SelectError::Params(message) => cli_refusal(
            "INVALID_QUERY",
            message,
            "Name each declared argument in the SQL as :<argument>, and declare each :<name> the SQL uses.",
        ),
        SelectError::ReadModel(message) => failure(("QUERY_FAILED", message)),
        SelectError::Store(err) => failure(("QUERY_FAILED", err.to_string())),
    })?;
    Ok(rows.into_iter().map(Value::Object).collect())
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
