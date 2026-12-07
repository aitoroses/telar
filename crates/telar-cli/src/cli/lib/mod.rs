mod actions;
mod build;
mod case_moves;
mod config;
mod config_check;
mod config_imports;
mod config_init;
mod config_modules;
mod config_types;
mod config_update;
mod configuration;
mod context;
mod draft;
mod exe_watch;
mod explore;
mod files_bridge;
mod home;
mod host;
mod host_openings;
mod host_runner;
mod installation;
mod js_transport;
mod lock_schema;
mod multi_host;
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
mod retire;
mod runner_impl;
mod sdk;
mod seam_ids;
mod seat_identity;
mod secrets;
mod send;
mod show;
mod sources;
mod status_all;
mod status_text;
mod suite;
mod table;
mod typescript;
mod upgrade;

use self::build::{BuildArgs, cmd_build, parse_build_args};
use self::config_check::{cmd_check_all, cmd_check_config};
use self::config_init::cmd_init;
use self::config_update::cmd_update;
use self::context::{
    Context, describe, pause_instance, resume_instance, seat_address, unresolved_names,
    use_instance,
};
use self::draft::{SeatAnswerArgs, cmd_answer, parse_answer_args};
use self::explore::{ExploreArgs, cmd_explore, parse_explore_args};
use self::home::CliEnv;
use self::host::{HostMode, HostScope, cmd_host, parse_host_args};
use self::multi_host::cmd_host_all;
use self::query::{QueryArgs, QueryScope, cmd_query, cmd_query_all, parse_query_args};
use self::refusal::{cli_refusal, render_refusal};
use self::replay::cmd_replay;
use self::retire::cmd_retire;
use self::send::{SendArgs, cmd_send, parse_send_args};
use self::show::{ShowArgs, Verb, cmd_show, parse_show_args};
use self::suite::cmd_test;
use self::table::OutputFormat;
use self::upgrade::cmd_upgrade;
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
use telar_std::host::SeatAddress;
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

const HELP: &str = "usage: telar <verb>  (global: -i, --instance <instance>)
instance resolution: docs/reference/cli.md#instance-resolution

  init <installation>        write telar.config.ts, telar.lock and tsconfig.json
  use <instance>             make an instance the active one
  context                    print the instance and seat this directory resolves to, and by which rule
  pause [instance]           mark an instance paused so host --all skips it
  resume [instance]          clear paused on an instance so host --all runs it
  retire <instance>          end every seat, unregister the instance and keep its trail
  update                     pin the installation imports again in telar.lock and refresh their types
  check [--all] [--json]     check telar.config.ts, or check all non-paused registered instances
  host [--all] [--once]      run one installation, or supervise all non-paused registered instances
  status [--all] [--json]    the host view: awaited checks, seats and unseated debts
  query [--all] <name> [args] run a query the installation declares (std ships cases, case-story <id>)
  show                       the seat's debts, cases and messages
  read <message>             print a message and record the read
  answer <case> [file]       print the draft, or check and submit the file (--dry-run only checks)
  send <case> <file>         send the file's message to a role on a case ([--as <role>] [--dry-run])
  build <mod> <types>        pack and verify the installation into <name>.telar.json ([--out <dir>])
  test                       run the installation's scenarios
  replay                     replay the installation's trail
  explore --depth <n>        explore every world the installation's scenarios reach ([--max-states <m>])
  upgrade <version>          install a telar release after checking and replaying every instance with it
  --version                  print the version";

enum Command {
    Help,
    Version,
    Init(String),
    Use(String),
    Pause(Option<String>),
    Resume(Option<String>),
    Retire(String),
    Upgrade(String),
    Build(BuildArgs),
    Context,
    Replay,
    Answer(SeatAnswerArgs),
    Send(SendArgs),
    Show(ShowArgs),
    CheckAll(OutputFormat),
    QueryAll(QueryArgs),
    HostAll(HostMode),
    InConfig(ConfigVerb),
}

enum ConfigVerb {
    Update,
    Check,
    Test,
    Explore(ExploreArgs),
    Query(QueryArgs),
    Host(HostMode),
}

struct ParsedInvocation {
    instance: Option<String>,
    command: Command,
}

pub(super) struct Streams<'a, O: Write, E: Write> {
    pub(super) out: &'a mut O,
    pub(super) err: &'a mut E,
}

pub fn run(args: &[String], out: &mut impl Write, err: &mut impl Write) -> io::Result<ExitCode> {
    let mut cli_env = CliEnv::from_process();
    cli_env.argv = args.to_vec();
    let mut streams = Streams { out, err };
    match parse_invocation(args) {
        Ok(parsed) => {
            cli_env.explicit_instance = parsed.instance;
            dispatch(parsed.command, &cli_env, &mut streams)
        }
        Err(msg) => {
            writeln!(streams.err, "error: {msg}")?;
            let explore = strip_global_instance(args)
                .ok()
                .and_then(|(_, rest)| rest.first())
                .is_some_and(|verb| verb == "explore");
            Ok(ExitCode::from(if explore { 2 } else { 1 }))
        }
    }
}

fn dispatch<O: Write, E: Write>(
    command: Command,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Err(refusal) = authorize_seat_command(&command, cli_env) {
        return print_line(Err(refusal), streams);
    }
    let command = fall_back_to_all(command, cli_env, streams.err)?;
    match command {
        Command::Help => {
            writeln!(streams.out, "{HELP}")?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Version => {
            writeln!(streams.out, "telar {}", env!("CARGO_PKG_VERSION"))?;
            Ok(ExitCode::SUCCESS)
        }
        Command::Init(source) => {
            let Some(cwd) = cli_env.cwd.as_deref() else {
                writeln!(streams.err, "error: cannot read the working directory")?;
                return Ok(ExitCode::from(1));
            };
            cmd_init(&source, cwd, cli_env, streams)
        }
        Command::Build(build_args) => cmd_build(&build_args, streams),
        Command::Use(instance) => print_line(use_instance(&instance, cli_env), streams),
        Command::Pause(target) => print_line(pause_instance(target.as_deref(), cli_env), streams),
        Command::Resume(target) => print_line(resume_instance(target.as_deref(), cli_env), streams),
        Command::Retire(instance) => cmd_retire(&instance, cli_env, streams),
        Command::Upgrade(version) => cmd_upgrade(&version, cli_env, streams),
        Command::Context => print_line(describe(cli_env), streams),
        Command::Answer(answer_cmd) => cmd_answer(&answer_cmd, cli_env, streams),
        Command::Send(send_args) => cmd_send(&send_args, cli_env, streams),
        Command::Show(show_args) => cmd_show(&show_args, cli_env, streams),
        Command::CheckAll(format) => cmd_check_all(format, cli_env, streams),
        Command::QueryAll(query_args) => cmd_query_all(&query_args, cli_env, streams),
        Command::HostAll(mode) => cmd_host_all(mode, cli_env, streams),
        Command::Replay => cmd_replay(cli_env, streams),
        Command::InConfig(verb) => in_config_dir(verb, cli_env, streams),
    }
}

fn fall_back_to_all<E: Write>(
    command: Command,
    cli_env: &CliEnv,
    err: &mut E,
) -> io::Result<Command> {
    let has_all = matches!(
        command,
        Command::Show(ShowArgs::Status(_))
            | Command::InConfig(ConfigVerb::Query(_) | ConfigVerb::Check)
    );
    if !has_all || cli_env.explicit_instance.is_some() {
        return Ok(command);
    }
    let Some(names) = unresolved_names(cli_env) else {
        return Ok(command);
    };
    writeln!(
        err,
        "no instance chosen; showing all {} ({}). Pick one with telar use <instance>.",
        names.len(),
        names.join(", ")
    )?;
    if let Command::Show(ShowArgs::Status(format)) = command {
        return Ok(Command::Show(ShowArgs::StatusAll(format)));
    }
    if let Command::InConfig(ConfigVerb::Query(args)) = command {
        let scope = QueryScope::All;
        return Ok(Command::QueryAll(QueryArgs { scope, ..args }));
    }
    Ok(Command::CheckAll(OutputFormat::Auto))
}

fn authorize_seat_command(command: &Command, cli_env: &CliEnv) -> Result<(), Refusal> {
    let Some(address) = seat_address(cli_env)? else {
        return Ok(());
    };
    if let Command::Use(target) = command
        && target != &address.installation
    {
        return Err(foreign_verb_refusal(&address, target));
    }
    let Some(target) = cli_env.explicit_instance.as_deref() else {
        return Ok(());
    };
    let allowed = matches!(
        command,
        Command::Help
            | Command::Version
            | Command::Show(ShowArgs::Status(_))
            | Command::InConfig(ConfigVerb::Query(_) | ConfigVerb::Check)
            | Command::Pause(_)
            | Command::Resume(_)
    );
    if allowed {
        return Ok(());
    }
    if target != address.installation || matches!(command, Command::InConfig(ConfigVerb::Host(_))) {
        return Err(foreign_verb_refusal(&address, target));
    }
    Ok(())
}

fn foreign_verb_refusal(address: &SeatAddress, target: &str) -> Refusal {
    cli_refusal(
        "SEAT_VIEW_REFUSED",
        format!(
            "seat {}/{} cannot run this verb on foreign instance {target}",
            address.installation, address.seat
        ),
        "Under TELAR_SEAT, cross-instance access is limited to status, check, query, pause, and resume for view \"all\" seats. Run without TELAR_SEAT for other verbs.",
    )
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
        ConfigVerb::Check => cmd_check_config(&dir, cli_env, streams),
        ConfigVerb::Test => cmd_test(&dir, streams),
        ConfigVerb::Explore(explore_args) => cmd_explore(&dir, &explore_args, streams),
        ConfigVerb::Query(query_args) => cmd_query(&query_args, (&context, &dir), cli_env, streams),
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

fn parse_invocation(args: &[String]) -> Result<ParsedInvocation, String> {
    let (instance, rest) = strip_global_instance(args)?;
    let command = parse_args(rest)?;
    if instance.is_some() {
        validate_instance_flag_target(&command)?;
    }
    Ok(ParsedInvocation { instance, command })
}

type StrippedInstance<'a> = (Option<String>, &'a [String]);

fn strip_global_instance(args: &[String]) -> Result<StrippedInstance<'_>, String> {
    let Some(first) = args.first().map(String::as_str) else {
        return Ok((None, args));
    };
    let (instance, rest) = match first {
        "-i" | "--instance" => {
            let Some(val) = args.get(1) else {
                return Err(format!("{first} requires an instance name"));
            };
            if val.is_empty() || val.starts_with('-') {
                return Err(format!("{first} requires an instance name"));
            }
            (Some(val.clone()), args.get(2..).unwrap_or_default())
        }
        other if other.starts_with("--instance=") => {
            let val = other.trim_start_matches("--instance=");
            if val.is_empty() {
                return Err(String::from("--instance requires an instance name"));
            }
            (Some(val.to_owned()), args.get(1..).unwrap_or_default())
        }
        _ => return Ok((None, args)),
    };
    if rest
        .first()
        .is_some_and(|arg| arg == "-i" || arg == "--instance" || arg.starts_with("--instance="))
    {
        return Err(String::from("duplicate -i/--instance flag"));
    }
    Ok((instance, rest))
}

fn validate_instance_flag_target(command: &Command) -> Result<(), String> {
    match command {
        Command::Show(ShowArgs::StatusAll(_))
        | Command::CheckAll(_)
        | Command::QueryAll(_)
        | Command::HostAll(_) => Err(String::from("-i/--instance cannot be combined with --all")),
        Command::Pause(Some(_)) | Command::Resume(Some(_)) => Err(String::from(
            "pass either -i <instance> or an instance argument, not both",
        )),
        Command::Help
        | Command::Version
        | Command::Init(_)
        | Command::Use(_)
        | Command::Retire(_)
        | Command::Upgrade(_)
        | Command::Build(_) => Err(String::from(
            "-i/--instance is not supported with this verb",
        )),
        Command::Pause(None)
        | Command::Resume(None)
        | Command::Context
        | Command::Replay
        | Command::Answer(_)
        | Command::Send(_)
        | Command::Show(ShowArgs::Show { .. } | ShowArgs::Read { .. } | ShowArgs::Status(_))
        | Command::InConfig(_) => Ok(()),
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

fn parse_pause_args(verb: &str, rest: &[String]) -> Result<Command, String> {
    let target = match rest {
        [] => None,
        [instance] if !instance.starts_with('-') => Some(instance.clone()),
        _ => return Err(format!("usage: telar {verb} [instance]")),
    };
    Ok(if verb == "pause" {
        Command::Pause(target)
    } else {
        Command::Resume(target)
    })
}

fn bare_verb(verb: &str) -> Command {
    match verb {
        "update" => Command::InConfig(ConfigVerb::Update),
        "test" => Command::InConfig(ConfigVerb::Test),
        _ => Command::Replay,
    }
}

fn parse_check_args(rest: &[String]) -> Result<Command, String> {
    const USAGE: &str = "usage: telar check [--all] [--json]";
    let (mut all, mut format) = (false, OutputFormat::Auto);
    for arg in rest {
        match arg.as_str() {
            "--all" if !all => all = true,
            "--json" if format == OutputFormat::Auto => format = OutputFormat::Json,
            _ => return Err(USAGE.to_owned()),
        }
    }
    if all {
        Ok(Command::CheckAll(format))
    } else if format == OutputFormat::Json {
        Err(USAGE.to_owned())
    } else {
        Ok(Command::InConfig(ConfigVerb::Check))
    }
}

fn parse_query_command(rest: &[String]) -> Result<Command, String> {
    let parsed = parse_query_args(rest)?;
    match parsed.scope {
        QueryScope::All => Ok(Command::QueryAll(parsed)),
        QueryScope::Single => Ok(Command::InConfig(ConfigVerb::Query(parsed))),
    }
}

fn parse_host_command(rest: &[String]) -> Result<Command, String> {
    let parsed = parse_host_args(rest)?;
    match parsed.scope {
        HostScope::All => Ok(Command::HostAll(parsed.mode)),
        HostScope::Single => Ok(Command::InConfig(ConfigVerb::Host(parsed.mode))),
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let first = args.first().map(String::as_str);
    let second = args.get(1).map(String::as_str);
    let rest = args.get(1..).unwrap_or_default();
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
        (Some(verb @ ("pause" | "resume")), _) => parse_pause_args(verb, rest),
        (Some("retire"), Some(instance)) if args.len() == 2 && !instance.starts_with('-') => {
            Ok(Command::Retire(instance.to_owned()))
        }
        (Some("retire"), _) => Err(String::from("usage: telar retire <instance>")),
        (Some("upgrade"), Some(version)) if args.len() == 2 && !version.starts_with('-') => {
            Ok(Command::Upgrade(version.to_owned()))
        }
        (Some("upgrade"), _) => Err(String::from("usage: telar upgrade <version>")),
        (Some("build"), _) => parse_build_args(rest).map(Command::Build),
        (Some("check"), _) => parse_check_args(rest),
        (Some(verb @ ("update" | "test" | "replay")), None) => Ok(bare_verb(verb)),
        (Some(verb @ ("update" | "test" | "replay")), _) => Err(format!("usage: telar {verb}")),
        (Some("explore"), _) => {
            parse_explore_args(rest).map(|explore| Command::InConfig(ConfigVerb::Explore(explore)))
        }
        (Some("answer"), _) => parse_answer_args(rest).map(Command::Answer),
        (Some("send"), _) => parse_send_args(rest).map(Command::Send),
        (Some("query"), _) => parse_query_command(rest),
        (Some("show"), _) => parse_show_args(rest, Verb::Show).map(Command::Show),
        (Some("status"), _) => parse_show_args(rest, Verb::Status).map(Command::Show),
        (Some("read"), _) => parse_show_args(rest, Verb::Read).map(Command::Show),
        (Some("host"), _) => parse_host_command(rest),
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
