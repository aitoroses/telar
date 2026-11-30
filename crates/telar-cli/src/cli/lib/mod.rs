mod adopt;
mod apply;
mod config;
mod config_imports;
mod configuration;
mod draft;
mod effect_adapters;
mod explore;
mod home;
mod host;
mod host_actions;
mod host_runner;
mod installation;
mod js_transport;
mod lock_schema;
mod plugins;
mod refusal;
mod release;
mod sdk;
mod show;
mod suite;
mod typescript;

use self::adopt::{cmd_adopt, parse_adopt_args};
use self::apply::{ApplyArgs, cmd_apply, parse_apply_args};
use self::configuration::{cmd_check_config, cmd_init};
use self::draft::{
    AnswerCommand, DraftArgs, DraftFileArgs, cmd_answer, cmd_check_draft, cmd_draft,
    parse_answer_args, parse_draft_args, parse_draft_file_args,
};
use self::explore::{ExploreArgs, cmd_explore, parse_explore_args};
use self::home::CliEnv;
use self::host::{HostMode, cmd_host, parse_host_args};
use self::installation::verified_installation;
use self::plugins::{PluginArgParser, PluginSpec, load_plugins};
use self::refusal::render_refusal;
use self::show::{ShowArgs, Verb, cmd_show, parse_show_args};
use self::suite::cmd_test;
use core::slice;
use std::env;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use telar_core::case::replay_from_store_with;
use telar_core::protocol::ValidatorRegistry;
use telar_core::world::{EvaluatorRegistry, GrantIssuer, PowerKind};
use telar_powers::files::FilesPower;
use telar_powers::process::ExitCode;
use telar_scenario::loader::{ValidationIssue, load_scenario};
use telar_scenario::plugin::PluginSet;
use telar_scenario::runner::{
    RunOptions, ScenarioOutcome, admit_check_literals, run_loaded_scenario,
};
use telar_std::{register_evaluators, register_validators};
use telar_store::sqlite::SqliteTrailStore;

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum UnsupportedPolicy {
    Fail,
    Allow,
}

enum Command {
    Version,
    Init(String),
    CheckConfig,
    Adopt,
    Test,
    CheckScenario {
        paths: Vec<String>,
    },
    ScenarioRun {
        paths: Vec<String>,
        unsupported: UnsupportedPolicy,
        trail: Option<String>,
        plugins: Vec<PluginSpec>,
    },
    ScenarioReplay {
        trail_path: String,
    },
    ScenarioExplore(ExploreArgs),
    Draft(DraftArgs),
    CheckDraft(DraftFileArgs),
    Answer(AnswerCommand),
    Show(ShowArgs),
    Apply(ApplyArgs),
    Host(HostMode),
}

pub(super) struct Streams<'a, O: Write, E: Write> {
    pub(super) out: &'a mut O,
    pub(super) err: &'a mut E,
}

struct ExpandedScenario {
    display: String,
    files: FilesPower,
    rel: String,
}

pub fn run(args: &[String], out: &mut impl Write, err: &mut impl Write) -> io::Result<ExitCode> {
    let cli_env = CliEnv::from_process();
    let mut streams = Streams { out, err };
    let command = parse_args(args);
    if matches!(
        &command,
        Ok(Command::CheckScenario { .. } | Command::ScenarioReplay { .. })
    ) && let Err(refusal) = verified_installation()
    {
        writeln!(streams.err, "{}", render_refusal(&refusal))?;
        return Ok(ExitCode::from(1));
    }
    match command {
        Ok(Command::Version) => {
            writeln!(streams.out, "telar {}", env!("CARGO_PKG_VERSION"))?;
            Ok(ExitCode::SUCCESS)
        }
        Ok(Command::Init(source)) => cmd_init(&source, &mut streams),
        Ok(Command::CheckConfig) => cmd_check_config(&mut streams),
        Ok(Command::Adopt) => cmd_adopt(&cli_env, &mut streams),
        Ok(Command::Test) => cmd_test(&mut streams),
        Ok(Command::CheckScenario { paths }) => cmd_check(&paths, &mut streams),
        Ok(Command::ScenarioRun {
            paths,
            unsupported,
            trail,
            plugins,
        }) => cmd_run(
            &paths,
            unsupported,
            trail.as_deref(),
            &plugins,
            &mut streams,
        ),
        Ok(Command::ScenarioReplay { trail_path }) => cmd_replay(&trail_path, &mut streams),
        Ok(Command::ScenarioExplore(explore_args)) => cmd_explore(&explore_args, &mut streams),
        Ok(Command::Draft(draft_args)) => cmd_draft(&draft_args, &mut streams),
        Ok(Command::CheckDraft(file_args)) => cmd_check_draft(&file_args, &mut streams),
        Ok(Command::Answer(answer_cmd)) => cmd_answer(&answer_cmd, &cli_env, &mut streams),
        Ok(Command::Show(show_args)) => cmd_show(&show_args, &cli_env, &mut streams),
        Ok(Command::Apply(apply_args)) => cmd_apply(&apply_args, &mut streams),
        Ok(Command::Host(mode)) => cmd_host(mode, &cli_env, &mut streams),
        Err(msg) => {
            writeln!(streams.err, "error: {msg}")?;
            let explore = args
                .get(..2)
                .is_some_and(|head| head == ["scenario", "explore"]);
            Ok(ExitCode::from(if explore { 2 } else { 1 }))
        }
    }
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let first = args.first().map(String::as_str);
    let second = args.get(1).map(String::as_str);
    if args.len() == 1 && first == Some("--version") {
        return Ok(Command::Version);
    }
    match (first, second) {
        (Some("init"), Some(source)) if args.len() == 2 => Ok(Command::Init(source.to_owned())),
        (Some("init"), _) => Err(String::from("usage: telar init <installation>")),
        (Some("adopt"), _) => {
            parse_adopt_args(args.get(1..).unwrap_or_default()).map(|()| Command::Adopt)
        }
        (Some("check"), None) => Ok(Command::CheckConfig),
        (Some("test"), None) => Ok(Command::Test),
        (Some("test"), _) => Err(String::from("usage: telar test")),
        (Some("check"), Some("scenario")) => parse_check_args(args.get(2..).unwrap_or_default()),
        (Some("check"), _) => parse_draft_file_args(args.get(1..).unwrap_or_default(), "check")
            .map(Command::CheckDraft),
        (Some("draft"), _) => {
            parse_draft_args(args.get(1..).unwrap_or_default()).map(Command::Draft)
        }
        (Some("answer"), _) => {
            parse_answer_args(args.get(1..).unwrap_or_default()).map(Command::Answer)
        }
        (Some("show"), _) => {
            parse_show_args(args.get(1..).unwrap_or_default(), Verb::Show).map(Command::Show)
        }
        (Some("read"), _) => {
            parse_show_args(args.get(1..).unwrap_or_default(), Verb::Read).map(Command::Show)
        }
        (Some("apply"), _) => {
            parse_apply_args(args.get(1..).unwrap_or_default()).map(Command::Apply)
        }
        (Some("host"), _) => parse_host_args(args.get(1..).unwrap_or_default()).map(Command::Host),
        (Some("scenario"), Some("run")) => parse_run_args(args.get(2..).unwrap_or_default()),
        (Some("scenario"), Some("replay")) => parse_replay_args(args.get(2..).unwrap_or_default()),
        (Some("scenario"), Some("explore")) => {
            parse_explore_args(args.get(2..).unwrap_or_default()).map(Command::ScenarioExplore)
        }
        _ => Err(String::from(
            "usage: telar <--version | init <installation> | adopt | test | host [--once] | apply ... | draft ... | check [file | scenario ...] | answer ... | show ... | read ... | scenario run ... | scenario replay <trail.sqlite> | scenario explore ...>",
        )),
    }
}

fn parse_check_args(rest: &[String]) -> Result<Command, String> {
    let mut paths = Vec::new();
    let mut positional_only = false;
    for arg in rest {
        if !positional_only && arg == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && arg.starts_with('-') {
            return Err(format!("unknown flag {arg}"));
        }
        paths.push(arg.clone());
    }
    if paths.is_empty() {
        return Err(String::from("usage: telar check scenario <paths...>"));
    }
    Ok(Command::CheckScenario { paths })
}

fn parse_replay_args(rest: &[String]) -> Result<Command, String> {
    if rest.len() != 1 {
        return Err(String::from("usage: telar scenario replay <trail.sqlite>"));
    }
    let Some(trail_path) = rest.first().cloned() else {
        return Err(String::from("usage: telar scenario replay <trail.sqlite>"));
    };
    if trail_path.starts_with('-') {
        return Err(format!("unknown flag {trail_path}"));
    }
    Ok(Command::ScenarioReplay { trail_path })
}

fn parse_run_args(rest: &[String]) -> Result<Command, String> {
    let mut paths = Vec::new();
    let mut unsupported = UnsupportedPolicy::Fail;
    let mut trail: Option<String> = None;
    let mut parser = PluginArgParser::default();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--" => {
                parser.finish_active()?;
                paths.extend(iter.cloned());
                break;
            }
            "--plugin" => parser.start_plugin(req_flag_val(&mut iter, "--plugin")?)?,
            "--exec" => parser.set_exec(req_flag_val(&mut iter, "--exec")?)?,
            "--arg" => parser.push_arg(req_flag_val(&mut iter, "--arg")?)?,
            "--allow-unsupported" => {
                parser.finish_active()?;
                unsupported = UnsupportedPolicy::Allow;
            }
            "--trail" => {
                parser.finish_active()?;
                trail = Some(req_flag_val(&mut iter, "--trail")?.to_owned());
            }
            other if other.starts_with('-') => return Err(format!("unknown flag {other}")),
            _ => {
                parser.finish_active()?;
                paths.push(arg.clone());
            }
        }
    }
    let plugins = parser.finish()?;
    if paths.is_empty() {
        return Err(String::from(
            "usage: telar scenario run [--plugin <ns> --exec <bin> [--arg <v>...]] [--allow-unsupported] [--trail <path>] [--] <paths...>",
        ));
    }
    Ok(Command::ScenarioRun {
        paths,
        unsupported,
        trail,
        plugins,
    })
}

pub(super) fn req_flag_val<'a>(
    iter: &mut slice::Iter<'a, String>,
    flag: &str,
) -> Result<&'a str, String> {
    iter.next()
        .map(String::as_str)
        .ok_or_else(|| format!("{flag} requires a value"))
}

fn cmd_check<O: Write, E: Write>(
    paths: &[String],
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let expanded = match expand_cli_paths(paths) {
        Ok(items) => items,
        Err(msg) => {
            writeln!(streams.err, "error: {msg}")?;
            return Ok(ExitCode::from(1));
        }
    };
    let mut invalid = false;
    for item in &expanded {
        let admitted = load_scenario(&item.files, &item.rel).and_then(|loaded| {
            let issues = admit_check_literals(loaded.spec.cases(), &default_evaluators());
            if issues.is_empty() {
                Ok(loaded)
            } else {
                Err(issues)
            }
        });
        match admitted {
            Ok(loaded) => {
                writeln!(
                    streams.out,
                    "VALID {}: {} ({} steps)",
                    item.display,
                    loaded.id,
                    loaded.steps.len()
                )?;
            }
            Err(issues) => {
                invalid = true;
                write_issues(&item.display, &issues, streams.err)?;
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
    plugin_specs: &[PluginSpec],
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let expanded = match expand_cli_paths(paths) {
        Ok(items) => items,
        Err(msg) => {
            writeln!(streams.err, "error: {msg}")?;
            return Ok(ExitCode::from(1));
        }
    };
    if trail.is_some() && expanded.len() > 1 {
        writeln!(
            streams.err,
            "error: --trail supports one scenario path at a time"
        )?;
        return Ok(ExitCode::from(1));
    }
    let plugin_set = match load_plugins(plugin_specs) {
        Ok(plugins) => plugins,
        Err(refusal) => {
            writeln!(streams.err, "{}", render_refusal(&refusal))?;
            return Ok(ExitCode::from(1));
        }
    };
    let mut exit_code: u8 = 0;
    for item in &expanded {
        let code = run_one_item(item, policy, trail, plugin_set.as_ref(), streams)?;
        if code == 1 {
            exit_code = 1;
        } else if code == 2 && exit_code == 0 {
            exit_code = 2;
        }
    }
    Ok(ExitCode::from(exit_code))
}

fn run_one_item<O: Write, E: Write>(
    item: &ExpandedScenario,
    policy: UnsupportedPolicy,
    trail: Option<&str>,
    plugins: Option<&PluginSet>,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<u8> {
    let loaded = match load_scenario(&item.files, &item.rel) {
        Ok(s) => s,
        Err(issues) => {
            write_issues(&item.display, &issues, streams.err)?;
            return Ok(1);
        }
    };
    let base_opts = RunOptions::in_memory(default_validators())
        .with_evaluators(default_evaluators())
        .with_plugins(plugins);
    let outcome = if let Some(trail_path) = trail {
        match grant_for_path(trail_path) {
            Ok((files, rel)) => run_loaded_scenario(&loaded, base_opts.with_trail(&files, &rel)),
            Err(msg) => {
                writeln!(streams.err, "FAILED {}: {msg}", item.display)?;
                return Ok(1);
            }
        }
    } else {
        run_loaded_scenario(&loaded, base_opts)
    };
    report_outcome(&item.display, &loaded.id, outcome, policy, streams)
}

pub(super) fn report_outcome<O: Write, E: Write>(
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

pub(super) fn write_issues(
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
    let granted = match files.open_existing_sqlite(&rel) {
        Ok(db) => db,
        Err(error) => {
            writeln!(streams.err, "REPLAY_ERROR {trail_path}: {error}")?;
            return Ok(ExitCode::from(1));
        }
    };
    let store = match SqliteTrailStore::open_existing_granted(granted) {
        Ok(s) => s,
        Err(error) => {
            writeln!(streams.err, "REPLAY_ERROR {trail_path}: {error}")?;
            return Ok(ExitCode::from(1));
        }
    };
    match replay_from_store_with(&store, &default_validators(), &mut default_evaluators()) {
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

fn expand_cli_paths(paths: &[String]) -> Result<Vec<ExpandedScenario>, String> {
    let mut out = Vec::new();
    for raw_path in paths {
        let (files, rel) = grant_for_path(raw_path)?;
        let entries = files
            .expand_scenario_paths(&rel)
            .map_err(|err| format!("{raw_path}: {err}"))?;
        if entries.is_empty() {
            return Err(format!("no *.scenario.json files found in {raw_path}"));
        }
        let single_same = entries.len() == 1 && entries.first().map(String::as_str) == Some(&rel);
        for item_rel in entries {
            let display = if single_same {
                raw_path.clone()
            } else {
                item_rel.clone()
            };
            out.push(ExpandedScenario {
                display,
                files: files.clone(),
                rel: item_rel,
            });
        }
    }
    Ok(out)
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
