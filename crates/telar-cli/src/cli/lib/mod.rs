mod adopt;
mod build;
mod config;
mod config_imports;
mod configuration;
mod context;
mod draft;
mod effect_adapters;
mod explore;
mod home;
mod host;
mod host_actions;
mod host_openings;
mod host_runner;
mod installation;
mod js_transport;
mod lock_schema;
mod network_bridge;
mod observers;
mod plugins;
mod process_stub;
mod query;
mod read_bridge;
mod read_model;
mod refusal;
mod release;
mod replay;
mod runner_impl;
mod sdk;
mod seam_ids;
mod seat_identity;
mod secrets;
mod show;
mod sources;
mod suite;
mod typescript;

use self::adopt::{cmd_adopt, parse_adopt_args};
use self::build::{BuildArgs, cmd_build, parse_build_args};
use self::configuration::{cmd_check_config, cmd_init, cmd_update};
use self::context::{Context, describe, use_instance};
use self::draft::{SeatAnswerArgs, cmd_answer, parse_answer_args};
use self::explore::{ExploreArgs, cmd_explore, parse_explore_args};
use self::home::CliEnv;
use self::host::{HostMode, cmd_host, parse_host_args};
use self::query::cmd_query;
use self::refusal::render_refusal;
use self::replay::cmd_replay;
use self::show::{ShowArgs, Verb, cmd_show, parse_show_args};
use self::suite::cmd_test;
use core::slice;
use std::env;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use telar_core::case::Refusal;
use telar_core::protocol::ValidatorRegistry;
use telar_core::world::{EvaluatorRegistry, GrantIssuer, PowerKind};
use telar_powers::files::FilesPower;
use telar_powers::process::ExitCode;
use telar_scenario::loader::ValidationIssue;
use telar_scenario::runner::ScenarioOutcome;
use telar_std::{register_evaluators, register_validators};

pub(super) fn default_validators() -> ValidatorRegistry {
    let mut registry = ValidatorRegistry::new();
    register_validators(&mut registry);
    registry
}

pub(super) fn default_evaluators() -> EvaluatorRegistry {
    let mut registry = EvaluatorRegistry::new();
    register_evaluators(&mut registry);
    registry
}

const QUERY_USAGE: &str = "usage: telar query <name> [<arg>...]";

const HELP: &str = "usage: telar <verb>

  init <installation>   write telar.config.ts, telar.lock and tsconfig.json
  use <instance>        make an instance the active one
  context               print the instance and seat this directory resolves to, and by which rule
  update                pin the installation imports again in telar.lock and refresh their types
  check                 check telar.config.ts against its installation and telar.lock
  adopt                 show the installation's version change and adopt it
  host [--once]         run the installation
  status                the host view: awaited checks, seats and unseated debts
  query <name> [args]   run a query the installation declares (std ships cases, case-story <id>)
  show                  the seat's debts, cases and messages
  read <message>        print a message and record the read
  answer <case> [file]  print the draft, or check and submit the file (--dry-run only checks)
  build <mod> <types>   pack and verify the installation into <name>.telar.json ([--out <dir>])
  test                  run the installation's scenarios
  replay                replay the installation's trail
  explore --depth <n>   explore every world the installation's scenarios reach ([--max-states <m>])
  --version             print the version";

enum Command {
    Help,
    Version,
    Init(String),
    Use(String),
    Build(BuildArgs),
    Context,
    Replay,
    Answer(SeatAnswerArgs),
    Show(ShowArgs),
    InConfig(ConfigVerb),
}

enum ConfigVerb {
    Update,
    Check,
    Adopt(Option<String>),
    Test,
    Explore(ExploreArgs),
    Query(String, Vec<String>),
    Host(HostMode),
}

pub(super) struct Streams<'a, O: Write, E: Write> {
    pub(super) out: &'a mut O,
    pub(super) err: &'a mut E,
}

pub fn run(args: &[String], out: &mut impl Write, err: &mut impl Write) -> io::Result<ExitCode> {
    let cli_env = CliEnv::from_process();
    let mut streams = Streams { out, err };
    match parse_args(args) {
        Ok(Command::Help) => {
            writeln!(streams.out, "{HELP}")?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Command::Version) => {
            writeln!(streams.out, "telar {}", env!("CARGO_PKG_VERSION"))?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Command::Init(source)) => {
            let Some(cwd) = cli_env.cwd.as_deref() else {
                writeln!(streams.err, "error: cannot read the working directory")?;
                return Ok(ExitCode::from(1));
            };
            cmd_init(&source, cwd, &mut streams)
        }
        Ok(Command::Build(build_args)) => cmd_build(&build_args, &mut streams),
        Ok(Command::Use(instance)) => print_line(use_instance(&instance, &cli_env), &mut streams),
        Ok(Command::Context) => print_line(describe(&cli_env), &mut streams),
        Ok(Command::Answer(answer_cmd)) => cmd_answer(&answer_cmd, &cli_env, &mut streams),
        Ok(Command::Show(show_args)) => cmd_show(&show_args, &cli_env, &mut streams),
        Ok(Command::Replay) => cmd_replay(&cli_env, &mut streams),
        Ok(Command::InConfig(verb)) => in_config_dir(verb, &cli_env, &mut streams),
        Err(msg) => {
            writeln!(streams.err, "error: {msg}")?;
            let explore = args.first().is_some_and(|verb| verb == "explore");
            Ok(ExitCode::from(if explore { 2 } else { 1 }))
        }
    }
}

fn in_config_dir<O: Write, E: Write>(
    verb: ConfigVerb,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let resolved = Context::resolve(cli_env).and_then(|context| {
        context
            .require_config_dir(cli_env)
            .map(|dir| (context, dir))
    });
    let (context, dir) = match resolved {
        Ok(resolved) => resolved,
        Err(refusal) => return print_line(Err(refusal), streams),
    };
    match verb {
        ConfigVerb::Update => cmd_update(&dir, streams),
        ConfigVerb::Check => cmd_check_config(&dir, streams),
        ConfigVerb::Adopt(seat) => cmd_adopt(&context, &dir, seat.as_deref(), cli_env, streams),
        ConfigVerb::Test => cmd_test(&dir, streams),
        ConfigVerb::Explore(explore_args) => cmd_explore(&dir, &explore_args, streams),
        ConfigVerb::Query(name, query_args) => {
            cmd_query(&name, &query_args, (&context, &dir), cli_env, streams)
        }
        ConfigVerb::Host(mode) => cmd_host(mode, &dir, cli_env, streams),
    }
}

fn print_line<O: Write, E: Write>(
    result: Result<String, Refusal>,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match result {
        Ok(line) => {
            writeln!(streams.out, "{line}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            Ok(ExitCode::from(1))
        }
    }
}

fn parse_context_args(args: &[String]) -> Result<Command, String> {
    match args {
        [verb, instance] if verb == "use" => Ok(Command::Use(instance.clone())),
        [verb] if verb == "context" => Ok(Command::Context),
        [verb, ..] if verb == "context" => Err(String::from("usage: telar context")),
        _ => Err(String::from("usage: telar use <instance>")),
    }
}

fn bare_verb(verb: &str) -> Command {
    match verb {
        "update" => Command::InConfig(ConfigVerb::Update),
        "check" => Command::InConfig(ConfigVerb::Check),
        "test" => Command::InConfig(ConfigVerb::Test),
        _ => Command::Replay,
    }
}

fn parse_query_args(rest: &[String]) -> Result<Command, String> {
    match rest {
        [name, query_args @ ..]
            if !name.starts_with('-') && !query_args.iter().any(|arg| arg.starts_with('-')) =>
        {
            Ok(Command::InConfig(ConfigVerb::Query(
                name.to_owned(),
                query_args.to_vec(),
            )))
        }
        _ => Err(String::from(QUERY_USAGE)),
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let first = args.first().map(String::as_str);
    let second = args.get(1).map(String::as_str);
    if args.len() == 1 && first == Some("--version") {
        return Ok(Command::Version);
    }
    if args.len() == 1 && matches!(first, Some("--help" | "-h" | "help")) {
        return Ok(Command::Help);
    }
    match (first, second) {
        (Some("init"), Some(source)) if args.len() == 2 => Ok(Command::Init(source.to_owned())),
        (Some("init"), _) => Err(String::from("usage: telar init <installation>")),
        (Some("use" | "context"), _) => parse_context_args(args),
        (Some("build"), _) => {
            parse_build_args(args.get(1..).unwrap_or_default()).map(Command::Build)
        }
        (Some("adopt"), _) => parse_adopt_args(args.get(1..).unwrap_or_default())
            .map(|seat| Command::InConfig(ConfigVerb::Adopt(seat))),
        (Some(verb @ ("update" | "check" | "test" | "replay")), None) => Ok(bare_verb(verb)),
        (Some(verb @ ("update" | "check" | "test" | "replay")), _) => {
            Err(format!("usage: telar {verb}"))
        }
        (Some("explore"), _) => parse_explore_args(args.get(1..).unwrap_or_default())
            .map(|explore| Command::InConfig(ConfigVerb::Explore(explore))),
        (Some("answer"), _) => {
            parse_answer_args(args.get(1..).unwrap_or_default()).map(Command::Answer)
        }
        (Some("query"), _) => parse_query_args(args.get(1..).unwrap_or_default()),
        (Some("show"), _) => {
            parse_show_args(args.get(1..).unwrap_or_default(), Verb::Show).map(Command::Show)
        }
        (Some("status"), _) => {
            parse_show_args(args.get(1..).unwrap_or_default(), Verb::Status).map(Command::Show)
        }
        (Some("read"), _) => {
            parse_show_args(args.get(1..).unwrap_or_default(), Verb::Read).map(Command::Show)
        }
        (Some("host"), _) => parse_host_args(args.get(1..).unwrap_or_default())
            .map(|mode| Command::InConfig(ConfigVerb::Host(mode))),
        _ => Err(String::from(HELP)),
    }
}

pub(super) fn req_flag_val<'a>(
    iter: &mut slice::Iter<'a, String>,
    flag: &str,
) -> Result<&'a str, String> {
    iter.next()
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

pub(super) fn report_outcome<O: Write, E: Write>(
    raw_path: &str,
    id: &str,
    outcome: ScenarioOutcome,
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
        ScenarioOutcome::Invalid { errors } => {
            write_issues(raw_path, &errors, streams.err)?;
            Ok(1)
        }
        ScenarioOutcome::Unsupported { .. }
        | ScenarioOutcome::Failed { .. }
        | ScenarioOutcome::ReplayMismatch { .. } => {
            let (label, lines) = outcome_lines(&outcome);
            writeln!(streams.err, "{label} {raw_path} ({id}):")?;
            for line in lines {
                writeln!(streams.err, "  {line}")?;
            }
            Ok(if label == "UNSUPPORTED" { 2 } else { 1 })
        }
    }
}

pub(super) fn outcome_lines(outcome: &ScenarioOutcome) -> (&'static str, Vec<String>) {
    match outcome {
        ScenarioOutcome::Passed { .. } => ("PASSED", Vec::new()),
        ScenarioOutcome::Unsupported { reasons } => (
            "UNSUPPORTED",
            reasons
                .iter()
                .map(|r| format!("{} [{}]: {}", r.path, r.feature, r.reason))
                .collect(),
        ),
        ScenarioOutcome::Failed { failures } => (
            "FAILED",
            failures
                .iter()
                .map(|f| format!("steps[{}] {}: {}", f.step_index, f.check, f.message))
                .collect(),
        ),
        ScenarioOutcome::ReplayMismatch { diffs } => (
            "REPLAY_MISMATCH",
            diffs.iter().map(|d| d.detail.clone()).collect(),
        ),
        ScenarioOutcome::Invalid { errors } => {
            ("INVALID", errors.iter().map(ToString::to_string).collect())
        }
    }
}

pub(super) fn write_issues(
    raw_path: &str,
    issues: &[ValidationIssue],
    err: &mut impl Write,
) -> io::Result<()> {
    writeln!(err, "INVALID {raw_path}:")?;
    for issue in issues {
        writeln!(err, "  {issue}")?;
    }
    Ok(())
}

pub(super) fn grant_for_path(raw_path: &str) -> Result<(FilesPower, String), String> {
    let cwd =
        env::current_dir().map_err(|err| format!("failed to resolve working directory: {err}"))?;
    let path = Path::new(raw_path);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let abs = normalize_lexical(&joined);
    let (root, rel) = split_root_and_rel(&abs, &cwd)?;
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

fn split_root_and_rel(abs: &Path, cwd: &Path) -> Result<(PathBuf, String), String> {
    let file_name = abs
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| format!("invalid file path {}", abs.display()))?
        .to_owned();
    let parent = abs
        .parent()
        .ok_or_else(|| format!("path has no parent directory: {}", abs.display()))?;
    if let Some(rel) = relative_within(abs, cwd) {
        return Ok((cwd.to_path_buf(), rel));
    }
    Ok((parent.to_path_buf(), file_name))
}

fn relative_within(abs: &Path, base: &Path) -> Option<String> {
    let rel = abs.strip_prefix(base).ok()?;
    let rel_str = rel.to_str()?;
    if rel_str.is_empty() {
        None
    } else {
        Some(rel_str.to_owned())
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::RootDir | Component::Prefix(_) | Component::Normal(_) => out.push(comp),
        }
    }
    out
}
