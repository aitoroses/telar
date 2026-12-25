mod acp_client;
mod actions;
mod args;
mod ask;
mod attach;
#[cfg(test)]
mod attach_clock_test;
mod attach_transcript;
mod build;
mod case_moves;
mod case_view;
#[cfg(test)]
mod case_view_test;
mod cases_view;
mod completion;
#[cfg(test)]
mod completion_test;
mod config;
mod config_check;
mod config_imports;
mod config_init;
mod config_modules;
mod config_types;
mod config_update;
mod configuration;
mod context;
mod conversation_admit;
#[cfg(test)]
mod conversation_alloc_proof_test;
#[cfg(test)]
mod conversation_allocation_test;
mod conversation_auth;
#[cfg(test)]
mod conversation_batch_split_test;
#[cfg(test)]
mod conversation_bridge_capture_test;
#[cfg(test)]
mod conversation_bridge_progress_test;
#[cfg(test)]
mod conversation_bridge_r2_test;
#[cfg(test)]
mod conversation_bridge_r3_test;
#[cfg(test)]
mod conversation_bridge_wire_test;
mod conversation_budget;
mod conversation_delivery;
#[cfg(test)]
mod conversation_delivery_test;
mod conversation_echo;
#[cfg(test)]
mod conversation_encoding_test;
mod conversation_endpoint;
mod conversation_focus;
mod conversation_history;
mod conversation_history_avl;
mod conversation_history_batch;
#[cfg(test)]
mod conversation_history_budget_test;
mod conversation_history_compact;
mod conversation_history_index;
mod conversation_history_packed;
#[cfg(test)]
mod conversation_history_proof_test;
#[cfg(test)]
mod conversation_history_pull;
mod conversation_history_resume;
#[cfg(test)]
mod conversation_history_retain_test;
mod conversation_history_stage;
mod conversation_history_state;
#[cfg(test)]
mod conversation_history_test;
mod conversation_host;
mod conversation_inbound_frame;
mod conversation_item_encoder;
mod conversation_json_writer;
#[cfg(test)]
mod conversation_lf_boundary_test;
mod conversation_lifecycle;
#[cfg(test)]
mod conversation_live_ledger;
#[cfg(test)]
mod conversation_native_history_test;
#[cfg(test)]
mod conversation_packed_layout_test;
mod conversation_page_writer;
#[cfg(test)]
mod conversation_partial_test;
mod conversation_range_delta;
mod conversation_range_reduce;
#[cfg(test)]
mod conversation_reopen_r1_test;
mod conversation_requests;
#[cfg(test)]
mod conversation_reserve_test;
mod conversation_source_view;
#[cfg(test)]
mod conversation_stage_proof_test;
mod conversation_stream_reader;
#[cfg(test)]
mod conversation_turn_budget_test;
mod conversation_upsert_encoder;
mod conversation_wire;
mod conversation_wire_frame;
#[cfg(test)]
mod crash_seam_test;
mod disk;
#[cfg(test)]
mod disk_test;
mod disposable_caches;
#[cfg(test)]
mod disposable_caches_test;
mod draft;
mod exe_watch;
mod explore;
mod files_bridge;
#[cfg(test)]
mod files_bridge_test;
mod home;
mod host;
mod host_lease;
mod host_openings;
mod host_runner;
#[cfg(test)]
mod host_runner_test;
mod installation;
mod interview;
mod js_transport;
mod lock_schema;
mod multi_host;
mod network_bridge;
mod observers;
mod plugins;
mod process_stub;
mod query;
mod query_cache;
mod query_rows;
mod read_bridge;
mod read_model;
#[cfg(test)]
mod read_model_test;
#[cfg(test)]
mod recovery_r2_test;
mod refusal;
mod release;
mod replay;
mod reply;
mod retire;
mod runner_impl;
mod sdk;
mod sealed;
mod seam_ids;
mod seat_hold;
mod seat_identity;
mod seat_state;
mod secrets;
mod send;
mod show;
mod sources;
mod status_entries;
mod status_surface;
mod status_view;
mod status_waiting;
mod suite;
mod turn_admission;
mod turn_completion;
mod turn_pool;
#[cfg(test)]
mod turn_pool_test;
mod turn_review;
#[cfg(test)]
mod turn_submit_test;
mod typescript;
mod upgrade;
mod wait_withdraw;
mod watch;
#[cfg(test)]
mod watch_idle_age_test;
mod your_turn;

use self::args::{Cli, CompletionShell, Format, Verb};
use self::ask::{AskArgs, cmd_ask};
use self::attach::{AttachArgs, cmd_attach};
use self::build::{BuildArgs, cmd_build};
pub use self::case_view::watch_case_with_source;
use self::case_view::{CaseCmd, CaseMode, PagerMode, cmd_case, qualifier_conflict};
use self::cases_view::{CasesCmd, cmd_cases};
use self::completion::cmd_completion;
pub use self::completion::{
    CaseCompletionReport, CompletionEntry, CompletionStats, complete_cases_in,
    complete_cases_with_stats_in, try_complete,
};
use self::config_check::{cmd_check_all, cmd_check_config};
use self::config_init::cmd_init;
use self::config_update::cmd_update;
use self::context::{
    Context, describe, pause_instance, resume_instance, seat_address, unresolved_names,
    use_instance,
};
pub use self::conversation_auth::Binding;
pub use self::conversation_budget::TurnBudget;
pub use self::conversation_endpoint::{
    ConversationEndpoint, Page, Paged, SnapshotSource, UpsertItem, Upserts, WireFrame,
    WitnessStatus,
};
pub use self::conversation_focus::{FocusEnv, FocusTarget, request_focus};
pub use self::conversation_host::{Authority, ConversationDriver, ConversationService};
pub use self::conversation_lifecycle::{
    ActivityEvent, AuthorityUpdate, EndpointCounters, LivePermissions, Permissions, StreamOwner,
};
pub use self::conversation_requests::{Candidate, ConversationRequests, Reason, Receipt, Target};
pub use self::disk::{
    MeasuredDisk, ReclaimCandidate, ReclaimClass, ReclaimPlan, ReclaimRefusal, plan_reclaim,
};
pub use self::disposable_caches::{DisposableCache, DisposableOwner};
use self::draft::{SeatAnswerArgs, cmd_answer};
use self::explore::{ExploreArgs, cmd_explore};
use self::home::{CliEnv, Terminal};
pub use self::host::turns::RequestStatus;
use self::host::{HostMode, cmd_host};
pub use self::host::{HostSession, PassStats, host_once_with_clock};
use self::multi_host::cmd_host_all;
use self::query::{QueryArgs, cmd_query, cmd_query_all};
use self::refusal::{cli_refusal, write_failure, write_refusal};
use self::replay::cmd_replay;
use self::reply::{ReplyArgs, cmd_reply};
use self::retire::cmd_retire;
use self::send::{SendArgs, cmd_send};
pub use self::show::watch_show_with_source;
use self::show::{ShowArgs, cmd_show};
pub use self::status_surface::watch_status_surface_with_source;
use self::status_surface::{SurfaceCmd, cmd_status_surface, status_needs_host};
use self::status_view::{CheckMode, StatusCmd, cmd_bare, cmd_status};
pub use self::status_view::{StatusScope, watch_status_with_source};
use self::suite::cmd_test;
use self::upgrade::cmd_upgrade;
use self::wait_withdraw::{WaitArgs, WithdrawArgs, cmd_wait, cmd_withdraw};
use self::watch::WatchMode;
pub use self::watch::{WatchEnv, WatchSource};
use anstream::AutoStream;
use clap::builder::StyledStr;
use clap::error::{Error as ClapError, ErrorKind};
use clap::{CommandFactory, Parser};
use core::iter;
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
use telar_view::build::{ShowMode, StoryMode};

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

enum Command {
    Home,
    Case(CaseCmd),
    Cases(CasesCmd),
    Init(String),
    Use(String),
    Pause(Option<String>),
    Resume(Option<String>),
    Retire(String),
    Upgrade(String),
    Attach(AttachArgs),
    Interview(interview::InterviewArgs),
    Completion(CompletionShell),
    Build(BuildArgs),
    Context,
    Replay,
    Answer(SeatAnswerArgs),
    Send(SendArgs),
    Wait(WaitArgs),
    Withdraw(WithdrawArgs),
    Ask(AskArgs),
    Reply(ReplyArgs),
    Show(ShowArgs),
    Status(StatusCmd),
    StatusSurface(SurfaceCmd),
    CheckAll { format: Format },
    QueryAll(QueryArgs),
    HostAll(HostMode),
    InConfig(ConfigVerb),
}

enum ConfigVerb {
    Update,
    Check { format: Format },
    Test,
    Explore(ExploreArgs),
    Query(QueryArgs),
    Host(HostMode),
}

pub(super) struct Streams<'a, O: Write, E: Write> {
    pub(super) out: &'a mut O,
    pub(super) err: &'a mut E,
    format: Format,
}

impl<'a, O: Write, E: Write> Streams<'a, O, E> {
    const fn new(out: &'a mut O, err: &'a mut E, format: Format) -> Self {
        Self { out, err, format }
    }

    pub(super) fn refused(&mut self, refusal: &Refusal) -> io::Result<ExitCode> {
        write_refusal(self.out, refusal, self.format)
    }

    pub(super) fn failed(&mut self, failure: &str) -> io::Result<ExitCode> {
        write_failure(self.out, failure, self.format)
    }
}

pub fn run(args: &[String], out: &mut impl Write, err: &mut impl Write) -> io::Result<ExitCode> {
    let mut cli_env = CliEnv::from_process();
    cli_env.argv = args.to_vec();
    let words = iter::once("telar").chain(args.iter().map(String::as_str));
    let parsed = match Cli::try_parse_from(words) {
        Ok(parsed) => parsed,
        Err(error) => return print_usage(&error, &cli_env.terminal, out),
    };
    if parsed.version {
        if parsed.verb.is_some() {
            let message = "--version takes no verb";
            let error = Cli::command().error(ErrorKind::ArgumentConflict, message);
            return print_usage(&error, &cli_env.terminal, out);
        }
        writeln!(out, "telar {}", env!("CARGO_PKG_VERSION"))?;
        return Ok(ExitCode::SUCCESS);
    }
    cli_env.terminal.color = parsed.color.applied_to(cli_env.terminal.color);
    if let Some(Verb::Query { ref query, .. }) = parsed.verb
        && query.is_general_help()
    {
        let mut cmd = Cli::command();
        if let Some(sub) = cmd.find_subcommand_mut("query") {
            print_styled(&sub.render_help(), &cli_env.terminal, out)?;
            return Ok(ExitCode::SUCCESS);
        }
    }
    let command = into_command(parsed.verb);
    if let Some(instance) = parsed.instance.as_deref()
        && let Err(message) = validate_instance_flag_target(&command, instance)
    {
        let error = Cli::command().error(ErrorKind::ArgumentConflict, message);
        return print_usage(&error, &cli_env.terminal, out);
    }
    cli_env.explicit_instance = parsed.instance;
    let format = format_of(&command);
    let mut streams = Streams { out, err, format };
    dispatch(command, &cli_env, &mut streams)
}

fn print_usage(
    error: &ClapError,
    terminal: &Terminal,
    out: &mut impl Write,
) -> io::Result<ExitCode> {
    print_styled(&error.render(), terminal, out)?;
    Ok(ExitCode::from(u8::try_from(error.exit_code()).unwrap_or(2)))
}

fn print_styled(styled: &StyledStr, terminal: &Terminal, out: &mut impl Write) -> io::Result<()> {
    let mut stream = AutoStream::new(Vec::new(), terminal.color);
    write!(stream, "{}", styled.ansi())?;
    out.write_all(&stream.into_inner())
}

const fn format_of(command: &Command) -> Format {
    match command {
        Command::CheckAll { format }
        | Command::InConfig(ConfigVerb::Check { format })
        | Command::Show(ShowArgs::Show { format, .. }) => *format,
        Command::Status(cmd) => cmd.format,
        Command::Case(cmd) => cmd.format,
        Command::Cases(cmd) => cmd.format,
        Command::Ask(args) => args.format(),
        Command::Interview(args) => args.format(),
        Command::Reply(args) => args.format(),
        Command::QueryAll(args) | Command::InConfig(ConfigVerb::Query(args)) => args.format(),
        Command::Home
        | Command::StatusSurface(_)
        | Command::Init(_)
        | Command::Use(_)
        | Command::Pause(_)
        | Command::Resume(_)
        | Command::Retire(_)
        | Command::Upgrade(_)
        | Command::Attach(_)
        | Command::Completion(_)
        | Command::Build(_)
        | Command::Context
        | Command::Replay
        | Command::Answer(_)
        | Command::Send(_)
        | Command::Wait(_)
        | Command::Withdraw(_)
        | Command::Show(ShowArgs::Read { .. })
        | Command::HostAll(_)
        | Command::InConfig(
            ConfigVerb::Update | ConfigVerb::Test | ConfigVerb::Explore(_) | ConfigVerb::Host(_),
        ) => Format::Text,
    }
}

fn into_command(verb: Option<Verb>) -> Command {
    let Some(verb) = verb else {
        return Command::Home;
    };
    let format = |json| if json { Format::Json } else { Format::Text };
    let host_mode = |once| if once { HostMode::Once } else { HostMode::Loop };
    match verb {
        Verb::Check { all: true, json } => Command::CheckAll {
            format: format(json),
        },
        Verb::Check { all: false, json } => Command::InConfig(ConfigVerb::Check {
            format: format(json),
        }),
        Verb::Host { all: true, once } => Command::HostAll(host_mode(once)),
        Verb::Host { all: false, once } => Command::InConfig(ConfigVerb::Host(host_mode(once))),
        Verb::Status { .. } => status_cmd(verb),
        Verb::Query { all: true, query } => Command::QueryAll(query),
        Verb::Query { all: false, query } => Command::InConfig(ConfigVerb::Query(query)),
        verb @ (Verb::Init { .. }
        | Verb::Use { .. }
        | Verb::Context
        | Verb::Pause { .. }
        | Verb::Resume { .. }
        | Verb::Retire { .. }
        | Verb::Update
        | Verb::Cases { .. }
        | Verb::Case { .. }
        | Verb::Show { .. }
        | Verb::Read { .. }
        | Verb::Answer(_)
        | Verb::Send(_)
        | Verb::Wait(_)
        | Verb::Withdraw(_)
        | Verb::Ask(_)
        | Verb::Reply(_)
        | Verb::Build(_)
        | Verb::Test
        | Verb::Replay
        | Verb::Explore(_)
        | Verb::Upgrade { .. }
        | Verb::Attach(_)
        | Verb::Interview(_)
        | Verb::Completion { .. }) => into_act_command(verb),
    }
}

fn into_act_command(verb: Verb) -> Command {
    match verb {
        Verb::Init { installation } => Command::Init(installation),
        Verb::Use { name } => Command::Use(name),
        Verb::Context => Command::Context,
        Verb::Pause { name } => Command::Pause(name),
        Verb::Resume { name } => Command::Resume(name),
        Verb::Retire { name } => Command::Retire(name),
        Verb::Update => Command::InConfig(ConfigVerb::Update),
        Verb::Cases { .. } => cases_view::from_verb(verb).map_or(Command::Home, Command::Cases),
        Verb::Case { .. } => case_cmd(verb),
        Verb::Show { .. } => show_cmd(verb),
        Verb::Read { message, seat } => Command::Show(ShowArgs::Read { message, seat }),
        Verb::Answer(args) => Command::Answer(args.into_seat()),
        Verb::Send(args) => Command::Send(args),
        Verb::Wait(args) => Command::Wait(args),
        Verb::Withdraw(args) => Command::Withdraw(args),
        Verb::Ask(args) => Command::Ask(args),
        Verb::Reply(args) => Command::Reply(args),
        Verb::Build(args) => Command::Build(args),
        Verb::Test => Command::InConfig(ConfigVerb::Test),
        Verb::Replay => Command::Replay,
        Verb::Explore(args) => Command::InConfig(ConfigVerb::Explore(args)),
        Verb::Upgrade { version } => Command::Upgrade(version),
        Verb::Attach(args) => Command::Attach(args),
        Verb::Interview(args) => Command::Interview(args),
        Verb::Completion { shell } => Command::Completion(shell),
        Verb::Check { .. } | Verb::Host { .. } | Verb::Status { .. } | Verb::Query { .. } => {
            Command::Home
        }
    }
}

fn show_cmd(verb: Verb) -> Command {
    let Verb::Show {
        seat,
        fields,
        full,
        no_pager,
        watch,
        json,
    } = verb
    else {
        return Command::Home;
    };
    Command::Show(ShowArgs::Show {
        seat,
        fields,
        mode: if full {
            ShowMode::Full
        } else {
            ShowMode::Compact
        },
        pager: if no_pager || watch {
            PagerMode::Never
        } else {
            PagerMode::Auto
        },
        watch: if watch {
            WatchMode::Watch
        } else {
            WatchMode::Once
        },
        format: if json { Format::Json } else { Format::Text },
    })
}

fn status_cmd(verb: Verb) -> Command {
    let Verb::Status {
        all,
        all_cases,
        since,
        check,
        watch,
        json,
        surface,
    } = verb
    else {
        return Command::Home;
    };
    let watch = if watch {
        WatchMode::Watch
    } else {
        WatchMode::Once
    };
    if let Some(surface) = surface {
        return Command::StatusSurface(SurfaceCmd { surface, watch });
    }
    Command::Status(StatusCmd {
        all_cases,
        scope: if all {
            StatusScope::All
        } else {
            StatusScope::Single
        },
        since_raw: since,
        check: if check {
            CheckMode::Check
        } else {
            CheckMode::Normal
        },
        watch,
        format: if json { Format::Json } else { Format::Text },
    })
}

fn case_cmd(verb: Verb) -> Command {
    let Verb::Case {
        query,
        story,
        all,
        data,
        fields,
        no_pager,
        watch,
        json,
    } = verb
    else {
        return Command::Home;
    };
    Command::Case(CaseCmd {
        query,
        mode: match (story, all, data) {
            (true, true, _) => CaseMode::Story(StoryMode::All),
            (true, false, _) => CaseMode::Story(StoryMode::Folded),
            (false, _, true) => CaseMode::Data,
            (false, _, false) => CaseMode::Summary,
        },
        fields,
        pager: if no_pager || watch {
            PagerMode::Never
        } else {
            PagerMode::Auto
        },
        watch: if watch {
            WatchMode::Watch
        } else {
            WatchMode::Once
        },
        format: if json { Format::Json } else { Format::Text },
    })
}

fn apply_case_qualifier(mut command: Command, cli_env: &CliEnv) -> (Command, CliEnv) {
    let mut env = cli_env.clone();
    if let Command::Case(ref mut cmd) = command
        && let Some((inst, rest)) = case_view::split_qualifier(&cmd.query)
    {
        env.explicit_instance = Some(inst.to_owned());
        cmd.query = rest;
    } else if let Command::Cases(ref mut cmd) = command
        && let Some(raw) = cmd.filter.under.as_deref()
        && let Some((inst, rest)) = case_view::split_qualifier(&[raw.to_owned()])
        && let Some(case_id) = rest.into_iter().next()
    {
        env.explicit_instance = Some(inst.to_owned());
        cmd.filter.under = Some(case_id);
    }
    (command, env)
}

fn dispatch<O: Write, E: Write>(
    command: Command,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let (command, env) = apply_case_qualifier(command, cli_env);
    let cli_env = &env;
    if let Err(refusal) = authorize_seat_command(&command, cli_env) {
        return streams.refused(&refusal);
    }
    let command = fall_back_to_all(command, cli_env, streams.err)?;
    match command {
        Command::Home => cmd_bare(cli_env, streams),
        Command::Case(cmd) => cmd_case(&cmd, cli_env, streams),
        Command::Cases(cmd) => cmd_cases(&cmd, cli_env, streams),
        Command::Init(source) => {
            let Some(cwd) = cli_env.cwd.as_deref() else {
                return streams.refused(&cli_refusal(
                    "INIT_FAILED",
                    "cannot read the working directory",
                    "Run telar init from a directory that exists.",
                ));
            };
            cmd_init(&source, cwd, cli_env, streams)
        }
        Command::Build(build_args) => cmd_build(&build_args, streams),
        Command::Use(instance) => print_line(use_instance(&instance, cli_env), streams),
        Command::Pause(target) => print_line(pause_instance(target.as_deref(), cli_env), streams),
        Command::Resume(target) => print_line(resume_instance(target.as_deref(), cli_env), streams),
        Command::Retire(instance) => cmd_retire(&instance, cli_env, streams),
        Command::Upgrade(version) => cmd_upgrade(&version, cli_env, streams),
        Command::Attach(attach_args) => cmd_attach(&attach_args, cli_env, streams),
        Command::Interview(args) => interview::run(&args, cli_env, streams),
        Command::Completion(shell) => cmd_completion(shell, streams.out),
        Command::Context => print_line(describe(cli_env), streams),
        Command::Answer(answer_cmd) => cmd_answer(&answer_cmd, cli_env, streams),
        Command::Send(send_args) => cmd_send(&send_args, cli_env, streams),
        Command::Wait(wait_args) => cmd_wait(&wait_args, cli_env, streams),
        Command::Withdraw(withdraw_args) => cmd_withdraw(&withdraw_args, cli_env, streams),
        Command::Ask(ask_args) => cmd_ask(&ask_args, cli_env, streams),
        Command::Reply(reply_args) => cmd_reply(&reply_args, cli_env, streams),
        Command::Show(show_args) => cmd_show(&show_args, cli_env, streams),
        Command::Status(status_cmd) => cmd_status(&status_cmd, cli_env, streams),
        Command::StatusSurface(cmd) => cmd_status_surface(&cmd, cli_env, streams),
        Command::CheckAll { format } => cmd_check_all(format, cli_env, streams),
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
        Command::Status(StatusCmd {
            scope: StatusScope::Single,
            ..
        }) | Command::InConfig(ConfigVerb::Query(_) | ConfigVerb::Check { .. })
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
    if let Command::Status(mut cmd) = command {
        cmd.scope = StatusScope::All;
        return Ok(Command::Status(cmd));
    }
    if let Command::InConfig(ConfigVerb::Query(args)) = command {
        return Ok(Command::QueryAll(args));
    }
    if let Command::InConfig(ConfigVerb::Check { format }) = command {
        return Ok(Command::CheckAll { format });
    }
    Ok(Command::CheckAll {
        format: Format::Text,
    })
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
    if matches!(command, Command::StatusSurface(_)) {
        return Err(status_needs_host());
    }
    let Some(target) = cli_env.explicit_instance.as_deref() else {
        return Ok(());
    };
    let allowed = matches!(
        command,
        Command::Home
            | Command::Status(_)
            | Command::InConfig(ConfigVerb::Query(_) | ConfigVerb::Check { .. })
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
        Err(refusal) => return streams.refused(&refusal),
    };
    match verb {
        ConfigVerb::Update => cmd_update(&dir, cli_env, streams),
        ConfigVerb::Check { format } => cmd_check_config(&dir, format, cli_env, streams),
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
        Err(refusal) => streams.refused(&refusal),
    }
}

fn validate_instance_flag_target(command: &Command, instance: &str) -> Result<(), String> {
    match command {
        Command::Status(StatusCmd {
            scope: StatusScope::All,
            ..
        })
        | Command::CheckAll { .. }
        | Command::QueryAll(_)
        | Command::HostAll(_) => Err(String::from("-i/--instance cannot be combined with --all")),
        Command::Pause(Some(_)) | Command::Resume(Some(_)) => Err(String::from(
            "pass either -i <instance> or an instance argument, not both",
        )),
        Command::Home
        | Command::Init(_)
        | Command::Use(_)
        | Command::Retire(_)
        | Command::Upgrade(_)
        | Command::Completion(_)
        | Command::Build(_) => Err(String::from(
            "-i/--instance is not supported with this verb",
        )),
        Command::Case(cmd) => qualifier_conflict(&cmd.query, instance),
        Command::Attach(cmd) => qualifier_conflict(slice::from_ref(&cmd.seat), instance),
        Command::Interview(cmd) => qualifier_conflict(slice::from_ref(&cmd.seat), instance),
        Command::Cases(cmd) => cmd
            .filter
            .under
            .as_ref()
            .map_or(Ok(()), |u| qualifier_conflict(slice::from_ref(u), instance)),
        Command::Pause(None)
        | Command::Resume(None)
        | Command::Context
        | Command::Replay
        | Command::Answer(_)
        | Command::Send(_)
        | Command::Wait(_)
        | Command::Withdraw(_)
        | Command::Ask(_)
        | Command::Reply(_)
        | Command::StatusSurface(_)
        | Command::Status(StatusCmd {
            scope: StatusScope::Single,
            ..
        })
        | Command::Show(ShowArgs::Show { .. } | ShowArgs::Read { .. })
        | Command::InConfig(_) => Ok(()),
    }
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
