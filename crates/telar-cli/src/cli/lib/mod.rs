use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use telar_core::case::replay_from_store;
use telar_core::protocol::ValidatorRegistry;
use telar_core::world::{GrantIssuer, PowerKind};
use telar_powers::files::FilesPower;
use telar_powers::process::ExitCode;
use telar_scenario::loader::{LoadedScenario, ValidationIssue, load_scenario};
use telar_scenario::runner::{
    ScenarioOutcome, run_loaded_scenario_in_memory, run_loaded_scenario_with_trail,
};
use telar_store::sqlite::SqliteTrailStore;

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnsupportedPolicy {
    Fail,
    Allow,
}

enum Command {
    CheckScenario {
        paths: Vec<String>,
    },
    ScenarioRun {
        paths: Vec<String>,
        unsupported: UnsupportedPolicy,
        trail: Option<String>,
    },
    ScenarioReplay {
        trail_path: String,
    },
}

struct Streams<'a, O: Write, E: Write> {
    out: &'a mut O,
    err: &'a mut E,
}

pub fn run(args: &[String], out: &mut impl Write, err: &mut impl Write) -> io::Result<ExitCode> {
    let mut streams = Streams { out, err };
    match parse_args(args) {
        Ok(Command::CheckScenario { paths }) => cmd_check(&paths, &mut streams),
        Ok(Command::ScenarioRun {
            paths,
            unsupported,
            trail,
        }) => cmd_run(&paths, unsupported, trail.as_deref(), &mut streams),
        Ok(Command::ScenarioReplay { trail_path }) => cmd_replay(&trail_path, &mut streams),
        Err(msg) => {
            writeln!(streams.err, "error: {msg}")?;
            Ok(ExitCode::from(1))
        }
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let first = args.first().map(String::as_str);
    let second = args.get(1).map(String::as_str);
    match (first, second) {
        (Some("check"), Some("scenario")) => {
            let paths = args.get(2..).unwrap_or_default().to_vec();
            if paths.is_empty() {
                return Err(String::from("usage: telar check scenario <paths...>"));
            }
            Ok(Command::CheckScenario { paths })
        }
        (Some("scenario"), Some("run")) => parse_run_args(args.get(2..).unwrap_or_default()),
        (Some("scenario"), Some("replay")) => {
            let rest = args.get(2..).unwrap_or_default();
            if rest.len() != 1 {
                return Err(String::from("usage: telar scenario replay <trail.sqlite>"));
            }
            let Some(trail_path) = rest.first().cloned() else {
                return Err(String::from("usage: telar scenario replay <trail.sqlite>"));
            };
            Ok(Command::ScenarioReplay { trail_path })
        }
        _ => Err(String::from(
            "usage: telar <check scenario <paths...> | scenario run <paths...> [--allow-unsupported] [--trail <path>] | scenario replay <trail.sqlite>>",
        )),
    }
}

fn parse_run_args(rest: &[String]) -> Result<Command, String> {
    let mut paths = Vec::new();
    let mut unsupported = UnsupportedPolicy::Fail;
    let mut trail: Option<String> = None;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--allow-unsupported" => unsupported = UnsupportedPolicy::Allow,
            "--trail" => {
                let value = iter
                    .next()
                    .ok_or_else(|| String::from("--trail requires a path argument"))?;
                trail = Some(value.clone());
            }
            other if other.starts_with('-') => {
                return Err(format!("unknown flag {other}"));
            }
            _ => paths.push(arg.clone()),
        }
    }
    if paths.is_empty() {
        return Err(String::from(
            "usage: telar scenario run <paths...> [--allow-unsupported] [--trail <path>]",
        ));
    }
    if trail.is_some() && paths.len() > 1 {
        return Err(String::from("--trail supports one scenario path at a time"));
    }
    Ok(Command::ScenarioRun {
        paths,
        unsupported,
        trail,
    })
}

fn cmd_check<O: Write, E: Write>(
    paths: &[String],
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut invalid = false;
    for raw_path in paths {
        match load_from_cli_path(raw_path) {
            Ok(loaded) => {
                writeln!(
                    streams.out,
                    "VALID {raw_path}: {} ({} steps)",
                    loaded.id,
                    loaded.steps.len()
                )?;
            }
            Err(issues) => {
                invalid = true;
                write_issues(raw_path, &issues, streams.err)?;
            }
        }
    }
    Ok(if invalid {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    })
}

fn cmd_run<O: Write, E: Write>(
    paths: &[String],
    policy: UnsupportedPolicy,
    trail: Option<&str>,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let mut exit_code: u8 = 0;
    for raw_path in paths {
        let code = run_one_path(raw_path, policy, trail, streams)?;
        if code == 1 {
            exit_code = 1;
        } else if code == 2 && exit_code == 0 {
            exit_code = 2;
        }
    }
    Ok(ExitCode::from(exit_code))
}

fn run_one_path<O: Write, E: Write>(
    raw_path: &str,
    policy: UnsupportedPolicy,
    trail: Option<&str>,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<u8> {
    let loaded = match load_from_cli_path(raw_path) {
        Ok(s) => s,
        Err(issues) => {
            write_issues(raw_path, &issues, streams.err)?;
            return Ok(1);
        }
    };
    let outcome = if let Some(trail_path) = trail {
        match grant_for_path(trail_path) {
            Ok((files, rel)) => run_loaded_scenario_with_trail(&loaded, &files, &rel),
            Err(msg) => {
                writeln!(streams.err, "FAILED {raw_path}: {msg}")?;
                return Ok(1);
            }
        }
    } else {
        run_loaded_scenario_in_memory(&loaded)
    };
    report_outcome(raw_path, &loaded.id, outcome, policy, streams)
}

fn report_outcome<O: Write, E: Write>(
    raw_path: &str,
    id: &str,
    outcome: ScenarioOutcome,
    policy: UnsupportedPolicy,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<u8> {
    match outcome {
        ScenarioOutcome::Passed { steps_run } => {
            writeln!(
                streams.out,
                "PASSED {raw_path} ({id}, {steps_run} steps, replay ok)"
            )?;
            Ok(0)
        }
        ScenarioOutcome::Unsupported { reasons } => {
            writeln!(streams.err, "UNSUPPORTED {raw_path} ({id}):")?;
            for reason in reasons {
                writeln!(
                    streams.err,
                    "  {} [{}]: {}",
                    reason.path, reason.feature, reason.reason
                )?;
            }
            Ok(if policy == UnsupportedPolicy::Allow {
                0
            } else {
                2
            })
        }
        ScenarioOutcome::Failed { failures } => {
            writeln!(streams.err, "FAILED {raw_path} ({id}):")?;
            for f in failures {
                writeln!(
                    streams.err,
                    "  steps[{}] {}: {}",
                    f.step_index, f.check, f.message
                )?;
            }
            Ok(1)
        }
        ScenarioOutcome::ReplayMismatch { diffs } => {
            writeln!(streams.err, "REPLAY_MISMATCH {raw_path} ({id}):")?;
            for d in diffs {
                writeln!(streams.err, "  {}", d.detail)?;
            }
            Ok(1)
        }
        ScenarioOutcome::Invalid { errors } => {
            write_issues(raw_path, &errors, streams.err)?;
            Ok(1)
        }
    }
}

fn write_issues(
    raw_path: &str,
    issues: &[ValidationIssue],
    err: &mut impl Write,
) -> io::Result<()> {
    writeln!(err, "INVALID {raw_path}:")?;
    for issue in issues {
        writeln!(err, "  {}: {}", issue.path, issue.message)?;
    }
    Ok(())
}

fn cmd_replay<O: Write, E: Write>(
    trail_path: &str,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let (files, rel) = match grant_for_path(trail_path) {
        Ok(pair) => pair,
        Err(msg) => {
            writeln!(streams.err, "REPLAY_ERROR {trail_path}: {msg}")?;
            return Ok(ExitCode::from(1));
        }
    };
    let granted = match files.open_sqlite(&rel) {
        Ok(db) => db,
        Err(error) => {
            writeln!(streams.err, "REPLAY_ERROR {trail_path}: {error}")?;
            return Ok(ExitCode::from(1));
        }
    };
    let store = match SqliteTrailStore::open_granted(granted) {
        Ok(s) => s,
        Err(error) => {
            writeln!(streams.err, "REPLAY_ERROR {trail_path}: {error}")?;
            return Ok(ExitCode::from(1));
        }
    };
    match replay_from_store(&store, &ValidatorRegistry::new()) {
        Ok(world) => {
            writeln!(
                streams.out,
                "REPLAY_OK {trail_path}: {} cases, {} entries",
                world.cases().len(),
                world.entries().len()
            )?;
            Ok(ExitCode::SUCCESS)
        }
        Err(error) => {
            writeln!(streams.err, "REPLAY_ERROR {trail_path}: {error}")?;
            Ok(ExitCode::from(1))
        }
    }
}

fn load_from_cli_path(raw_path: &str) -> Result<LoadedScenario, Vec<ValidationIssue>> {
    let (files, rel) =
        grant_for_path(raw_path).map_err(|msg| vec![ValidationIssue::new("", msg)])?;
    load_scenario(&files, &rel)
}

fn grant_for_path(raw_path: &str) -> Result<(FilesPower, String), String> {
    let path = Path::new(raw_path);
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|err| format!("failed to resolve working directory: {err}"))?
            .join(path)
    };
    let (root, rel) = split_root_and_rel(&abs)?;
    let root_str = root
        .to_str()
        .ok_or_else(|| String::from("non-UTF-8 path root"))?
        .to_owned();
    let kind = PowerKind::Files { root: root_str };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|err| err.to_string())?;
    let files = FilesPower::from_grant(grant).map_err(|err| err.to_string())?;
    Ok((files, rel))
}

fn split_root_and_rel(abs: &Path) -> Result<(PathBuf, String), String> {
    let file_name = abs
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid file path {}", abs.display()))?
        .to_owned();
    let parent = abs
        .parent()
        .ok_or_else(|| format!("path has no parent directory: {}", abs.display()))?;
    Ok((parent.to_path_buf(), file_name))
}
