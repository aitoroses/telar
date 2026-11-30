use super::Streams;
use super::config::load_installation_name_from_cwd;
use super::configuration::{installation_call_with, refuse};
use super::home::{CliEnv, InstallationHome};
use super::installation::verified_installation;
use super::js_transport::JsTransport;
use super::read_model::{Now, select_with_read_model};
use super::refusal::{cli_refusal, render_refusal};
use super::std_queries::{QueryFailure, open_readonly_store, try_run_std_query};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::io::{self, Write};
use telar_core::case::Refusal;
use telar_powers::process::{CallDeadline, ExitCode};
use telar_store::sqlite::SelectError;

const FIX: &str = "Run telar show <query> [<arg>...] from the configuration directory with a std query (cases, case-story <id>) or a query the installation declares.";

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
    if cli_env.telar_seat.is_some() {
        return refuse(
            streams.err,
            "QUERY_NEEDS_HOST",
            "a query reads every case on the trail, and a seat sees only its own view",
            "Run telar show <query> without TELAR_SEAT.",
        );
    }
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

fn fix_for(code: &str) -> &'static str {
    match code {
        "NO_TRAIL" => "Run telar host first to create the installation trail.",
        "INVALID_CASE" => "Pass a case id such as c-000001: telar show case-story <case-id>.",
        "INVALID_QUERY_ARGS" => {
            "Check the query's arguments: telar show cases or telar show case-story <case-id>."
        }
        _ => FIX,
    }
}

fn failure((code, message): QueryFailure) -> Refusal {
    cli_refusal(code, message, fix_for(code))
}

fn run_query(name: &str, args: &[String], cli_env: &CliEnv) -> Result<Value, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let installation = load_installation_name_from_cwd().map_err(failed)?;
    let home = InstallationHome::resolve(&installation, cli_env).map_err(failed)?;
    if let Some(result) = try_run_std_query(name, args, &home) {
        return result.map_err(failure);
    }
    run_declared_query(name, args, &home)
}

fn run_declared_query(
    name: &str,
    args: &[String],
    home: &InstallationHome,
) -> Result<Value, Refusal> {
    let failed = |message: String| failure(("QUERY_FAILED", message));
    let Some((_, module)) = verified_installation().map_err(|r| failed(render_refusal(&r)))? else {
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
    let rows = select(home, &sql, &params)?;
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
    home: &InstallationHome,
    sql: &str,
    params: &Map<String, Value>,
) -> Result<Vec<Value>, Refusal> {
    let (_, store) = open_readonly_store(home).map_err(failure)?;
    let rows = select_with_read_model(&store, sql, params, Now::Live).map_err(|err| match err {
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
