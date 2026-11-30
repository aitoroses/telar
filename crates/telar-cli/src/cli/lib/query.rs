use super::Streams;
use super::config::load_installation_name_from_cwd;
use super::configuration::{installation_call_with, refuse};
use super::home::{CliEnv, InstallationHome};
use super::installation::verified_installation;
use super::js_transport::JsTransport;
use super::refusal::render_refusal;
use super::std_queries::{QueryFailure, STD_QUERY_NAMES, open_readonly_store, try_run_std_query};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Write};
use telar_powers::process::{CallDeadline, ExitCode};

const FIX: &str = "Run telar show <query> [<arg>...] from the configuration directory with a std query (cases, case-story <id>) or a query the installation declares.";

#[derive(Deserialize)]
struct DeclaredQuery {
    name: String,
    sql: String,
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
        Err((code, message)) => refuse(streams.err, code, &message, fix_for(code)),
    }
}

fn fix_for(code: &str) -> &'static str {
    match code {
        "NO_TRAIL" => "Run telar host first to create the installation trail.",
        "INVALID_CASE" => "Pass a case id such as c-000001: telar show case-story <case-id>.",
        "INVALID_QUERY_ARGS" => {
            "Check the query's arguments: telar show cases, telar show case-story <case-id>, or telar show <query>."
        }
        _ => FIX,
    }
}

fn run_query(name: &str, args: &[String], cli_env: &CliEnv) -> Result<Value, QueryFailure> {
    let failed = |message: String| ("QUERY_FAILED", message);
    let installation = load_installation_name_from_cwd().map_err(failed)?;
    let home = InstallationHome::resolve(&installation, cli_env).map_err(failed)?;
    if let Some(result) = try_run_std_query(name, args, &home) {
        return result;
    }
    if !args.is_empty() {
        return Err((
            "INVALID_QUERY_ARGS",
            format!("query {name:?} takes no arguments"),
        ));
    }
    run_declared_query(&installation, name, &home)
}

fn run_declared_query(
    installation: &str,
    name: &str,
    home: &InstallationHome,
) -> Result<Value, QueryFailure> {
    let failed = |message: String| ("QUERY_FAILED", message);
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
            format!(
                "{installation} declares no query {name:?} (std: {STD_QUERY_NAMES:?}, declared: {names:?})"
            ),
        ));
    };
    let rows = select(home, &query.sql)?;
    installation_call_with(
        &mut transport,
        "install:query-rows",
        json!({ "name": name, "rows": rows }),
    )
    .map_err(failed)
}

fn select(home: &InstallationHome, sql: &str) -> Result<Vec<Value>, QueryFailure> {
    let (_, store) = open_readonly_store(home)?;
    let rows = store
        .select_rows(sql)
        .map_err(|e| ("QUERY_FAILED", e.to_string()))?;
    Ok(rows.into_iter().map(Value::Object).collect())
}
