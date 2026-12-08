use super::case_view::now;
use super::context::Context;
use super::draft::{TrailMode, close_plugins, open_trail_from};
use super::home::{CliEnv, InstallationHome, RegisteredEntry};
use super::plugins::InstallationSource;
use super::show::unseated;
use std::env;
use std::io::{self, Write};
use telar_core::case::CasePhase;
use telar_core::world::TimestampMs;
use telar_powers::process::ExitCode;
use telar_view::render::ago;

const ABOUT: &str = "telar runs an installation: its host, its seats and its trail.";
const NEXT: &str = "next: telar status · telar case <id> · telar --help";

pub(super) fn cmd_home(
    cli_env: &CliEnv,
    out: &mut impl Write,
    err: &mut impl Write,
) -> io::Result<ExitCode> {
    let bin =
        env::current_exe().map_or_else(|_| String::from("telar"), |p| p.display().to_string());
    writeln!(out, "bin: {bin}\n{ABOUT}")?;
    for line in instance_lines(cli_env, err) {
        writeln!(out, "{line}")?;
    }
    writeln!(out, "{NEXT}")?;
    Ok(ExitCode::SUCCESS)
}

fn instance_lines(cli_env: &CliEnv, err: &mut impl Write) -> Vec<String> {
    let now = now();
    if let Ok(home) = Context::resolve(cli_env).and_then(|context| context.home(cli_env)) {
        return vec![counts(&home, now, err)];
    }
    let entries = InstallationHome::list_registered(cli_env).unwrap_or_default();
    if entries.is_empty() {
        return vec![String::from(
            "no instance is registered; start with telar init <installation>",
        )];
    }
    (entries.iter())
        .map(|entry| match entry {
            RegisteredEntry::Valid(reg) => counts(&reg.home, now, err),
            RegisteredEntry::Invalid { home, error } => format!("{}: {error}", home.name),
        })
        .collect()
}

fn counts(home: &InstallationHome, now: TimestampMs, err: &mut impl Write) -> String {
    let trail = trail_counts(home, err).map_or_else(
        |error| format!("trail unreadable ({error})"),
        |(open, unseated)| format!("{open} open cases, {unseated} unseated debts"),
    );
    let pass = (home.read_last_pass().ok().flatten()).map_or_else(
        || String::from("never"),
        |p| ago(TimestampMs::new(p.last_pass_at), now),
    );
    format!("{}: {trail}, host last pass {pass}", home.name)
}

fn trail_counts(home: &InstallationHome, err: &mut impl Write) -> Result<(usize, usize), String> {
    if !home.probe_trail()? {
        return Ok((0, 0));
    }
    let opened = open_trail_from(
        &home.trail_path_str()?,
        TrailMode::Inspect,
        InstallationSource::None,
    )?;
    let open = (opened.engine.snapshots().values())
        .filter(|case| {
            matches!(
                case.phase(),
                CasePhase::Open | CasePhase::FinalPendingEffects
            )
        })
        .count();
    let unseated = unseated(&opened.engine).len();
    close_plugins(&opened.plugins, err).map_err(|e| e.to_string())?;
    Ok((open, unseated))
}
