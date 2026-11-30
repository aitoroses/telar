use super::Streams;
use super::config::load_installation_name_from_cwd;
use super::configuration::{installation_call_with, refuse};
use super::home::{CliEnv, InstallationHome, TRAIL_FILE, files_for_dir};
use super::installation::verified_installation;
use super::js_transport::JsTransport;
use super::refusal::render_refusal;
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Write};
use telar_powers::files::FilesError;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_store::sqlite::SqliteTrailStore;

const FIX: &str = "Run telar show <query> from the configuration directory with a query the installation declares.";

#[derive(Deserialize)]
struct DeclaredQuery {
    name: String,
    sql: String,
}

pub(super) fn cmd_query<O: Write, E: Write>(
    name: &str,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if cli_env.telar_seat.is_some() {
        return refuse(
            streams.err,
            "QUERY_NEEDS_HOST",
            "a query reads every case on the trail, and a seat sees only its own view",
            "Run telar show <query> without TELAR_SEAT.",
        );
    }
    match run_query(name, cli_env) {
        Ok(rows) => {
            writeln!(streams.out, "{}", json!({ "query": name, "rows": rows }))?;
            Ok(ExitCode::SUCCESS)
        }
        Err((code, message)) => refuse(streams.err, code, &message, FIX),
    }
}

type Failure = (&'static str, String);

fn run_query(name: &str, cli_env: &CliEnv) -> Result<Value, Failure> {
    let failed = |message: String| ("QUERY_FAILED", message);
    let installation = load_installation_name_from_cwd().map_err(failed)?;
    let home = InstallationHome::resolve(&installation, cli_env).map_err(failed)?;
    let Some((_, module)) = verified_installation().map_err(|r| failed(render_refusal(&r)))? else {
        return Err(failed(String::from(
            "telar.config.ts imports no installation",
        )));
    };
    let mut transport = JsTransport::open(&module, CallDeadline::default_call())
        .map_err(|e| failed(e.to_string()))?;
    let declared: Vec<DeclaredQuery> =
        installation_call_with(&mut transport, "install:queries", json!({}))
            .and_then(|v| serde_json::from_value(v).map_err(|e| format!("install:queries: {e}")))
            .map_err(failed)?;
    let Some(query) = declared.iter().find(|q| q.name == name) else {
        let names: Vec<&str> = declared.iter().map(|q| q.name.as_str()).collect();
        return Err((
            "UNKNOWN_QUERY",
            format!("{installation} declares no query {name:?} (declared: {names:?})"),
        ));
    };
    let rows = select(&home, &query.sql)?;
    installation_call_with(
        &mut transport,
        "install:query-rows",
        json!({ "name": name, "rows": rows }),
    )
    .map_err(failed)
}

fn select(home: &InstallationHome, sql: &str) -> Result<Vec<Value>, Failure> {
    let failed = |message: String| ("QUERY_FAILED", message);
    let path = home.trail_path_str().map_err(failed)?;
    let files = files_for_dir(&home.data_dir).map_err(failed)?;
    let db = match files.open_existing_sqlite(TRAIL_FILE) {
        Ok(db) => db,
        Err(FilesError::NotFound { .. } | FilesError::InvalidRoot { .. }) => {
            return Err((
                "NO_TRAIL",
                format!("{path} does not exist; run telar host first"),
            ));
        }
        Err(err) => return Err(failed(format!("{path}: {err}"))),
    };
    let store = SqliteTrailStore::open_existing_granted(db).map_err(|e| failed(e.to_string()))?;
    let rows = store.select_rows(sql).map_err(|e| failed(e.to_string()))?;
    Ok(rows.into_iter().map(Value::Object).collect())
}
