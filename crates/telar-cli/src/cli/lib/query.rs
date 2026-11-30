use super::Streams;
use super::config::load_installation_name_from_cwd;
use super::configuration::installation_call_with;
use super::home::{CliEnv, InstallationHome, TRAIL_FILE, files_for_dir};
use super::installation::{verified_installation, verified_installation_in};
use super::js_transport::JsTransport;
use super::read_model::{Now, select_with_read_model};
use super::refusal::{cli_refusal, render_refusal};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use std::path::PathBuf;
use telar_core::case::Refusal;
use telar_core::seat::{Principal, SeatId};
use telar_powers::files::FilesError;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_store::sqlite::{SelectError, SqliteTrailStore};

const FIX: &str = "Run telar show <query> [<arg>...] from the configuration directory with a query the installation declares.";

pub(super) type QueryFailure = (&'static str, String);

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
    name: &str,
    args: &[String],
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match run_query(name, args, cli_env) {
        Ok(rows) => {
            writeln!(streams.out, "{}", json!({ "query": name, "rows": rows }))?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            Ok(ExitCode::from(1))
        }
    }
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
    config_dir: Option<PathBuf>,
}

fn query_context(cli_env: &CliEnv) -> Result<QueryContext, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let Some(addr) = cli_env.seat_address().map_err(failed)? else {
        let installation = load_installation_name_from_cwd().map_err(failed)?;
        return Ok(QueryContext {
            home: InstallationHome::resolve(&installation, cli_env).map_err(failed)?,
            principal: Principal::Installation,
            config_dir: None,
        });
    };
    let home = InstallationHome::resolve(&addr.installation, cli_env).map_err(failed)?;
    let seat = SeatId::new(&addr.seat).map_err(|err| {
        cli_refusal(
            "INVALID_SEAT",
            err.to_string(),
            "Use the TELAR_SEAT the host gave this seat.",
        )
    })?;
    Ok(QueryContext {
        config_dir: home.read_config_dir().map_err(failed)?,
        home,
        principal: Principal::Seat(seat),
    })
}

fn run_query(name: &str, args: &[String], cli_env: &CliEnv) -> Result<Value, Refusal> {
    let context = query_context(cli_env)?;
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let verified = (context.config_dir.as_deref())
        .map_or_else(verified_installation, verified_installation_in);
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
    let rows = select(&context, &sql, &params)?;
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
    let failed = |message: String| ("QUERY_FAILED", message);
    let path = home.trail_path_str().map_err(failed)?;
    let no_trail = || {
        (
            "NO_TRAIL",
            format!("{path} does not exist; run telar host first"),
        )
    };
    if !home.has_trail() {
        return Err(no_trail());
    }
    let files = files_for_dir(&home.share_dir).map_err(failed)?;
    let db = match files.open_existing_sqlite(TRAIL_FILE) {
        Ok(db) => db,
        Err(FilesError::NotFound { .. } | FilesError::InvalidRoot { .. }) => return Err(no_trail()),
        Err(err) => return Err(failed(format!("{path}: {err}"))),
    };
    SqliteTrailStore::open_existing_granted(db).map_err(|e| failed(e.to_string()))
}
