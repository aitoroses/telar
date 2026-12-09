use super::Streams;
use super::completion::{self, CaseCompleter};
use super::draft::{OpenedTrail, close_plugins, engine_err};
use super::home::CliEnv;
use super::seat_identity::resolve_seat_context;
use super::send::{Sender, open_as_sender, resolve_sender_seat};
use clap::ArgAction;
use clap_complete::engine::{ArgValueCandidates, ArgValueCompleter};
use std::io::{self, Write};
use telar_core::protocol::{CaseId, CheckId, DataMap, NonEmptyString, parse_exact_json};
use telar_core::trail::WaitTarget;
use telar_powers::process::ExitCode;

#[derive(clap::Args)]
pub(super) struct WaitArgs {
    #[arg(
        add = ArgValueCompleter::new(CaseCompleter),
        help = "The open case to wait"
    )]
    case: String,
    #[arg(
        long = "on",
        value_name = "CASE",
        action = ArgAction::Append,
        add = ArgValueCompleter::new(CaseCompleter),
        help = "Wait until this open case ends (repeatable)"
    )]
    on: Vec<String>,
    #[arg(
        long = "check",
        value_name = "CHECK",
        help = "Wait until this observed check passes"
    )]
    check: Option<String>,
    #[arg(
        long = "args",
        value_name = "JSON",
        requires = "check",
        help = "JSON object of arguments for --check"
    )]
    args: Option<String>,
    #[arg(long, value_name = "TEXT", help = "Reason for waiting")]
    reason: Option<String>,
    #[arg(
        long,
        value_name = "SEAT",
        add = ArgValueCandidates::new(completion::seats),
        help = "Wait as this seat when TELAR_SEAT is not set"
    )]
    seat: Option<String>,
    #[arg(
        long = "as",
        value_name = "ROLE",
        add = ArgValueCandidates::new(completion::roles),
        help = "Wait as this manual role"
    )]
    sender: Option<String>,
    #[arg(long, help = "Check the wait without recording it")]
    dry_run: bool,
}

#[derive(clap::Args)]
pub(super) struct WithdrawArgs {
    #[arg(
        add = ArgValueCompleter::new(CaseCompleter),
        help = "The open case to withdraw"
    )]
    case: String,
    #[arg(long, value_name = "TEXT", help = "Reason for withdrawing")]
    reason: Option<String>,
    #[arg(
        long,
        value_name = "SEAT",
        add = ArgValueCandidates::new(completion::seats),
        help = "Withdraw as this seat when TELAR_SEAT is not set"
    )]
    seat: Option<String>,
    #[arg(
        long = "as",
        value_name = "ROLE",
        add = ArgValueCandidates::new(completion::roles),
        help = "Withdraw as this manual role"
    )]
    sender: Option<String>,
    #[arg(long, help = "Check the withdraw without recording it")]
    dry_run: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WriteMode {
    Commit,
    DryRun,
}

pub(super) fn cmd_wait<O: Write, E: Write>(
    args: &WaitArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let opened = parse_wait_inputs(args).and_then(|inputs| {
        let context = resolve_seat_context(args.seat.as_deref(), cli_env)?;
        open_as_sender(args.sender.as_deref(), "wait", &context, cli_env)
            .map(|(opened, sender)| (opened, sender, inputs))
    });
    let (mut opened, sender, inputs) = match opened {
        Ok(opened) => opened,
        Err(msg) => return streams.failed(&msg),
    };
    let mode = if args.dry_run {
        WriteMode::DryRun
    } else {
        WriteMode::Commit
    };
    let result = apply_wait(mode, &mut opened, sender, inputs);
    close_plugins(&opened.plugins, streams.err)?;
    finish_write(mode, &opened, result, streams)
}

pub(super) fn cmd_withdraw<O: Write, E: Write>(
    args: &WithdrawArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let opened = parse_withdraw_inputs(args).and_then(|inputs| {
        let context = resolve_seat_context(args.seat.as_deref(), cli_env)?;
        open_as_sender(args.sender.as_deref(), "withdraw", &context, cli_env)
            .map(|(opened, sender)| (opened, sender, inputs))
    });
    let (mut opened, sender, inputs) = match opened {
        Ok(opened) => opened,
        Err(msg) => return streams.failed(&msg),
    };
    let mode = if args.dry_run {
        WriteMode::DryRun
    } else {
        WriteMode::Commit
    };
    let result = apply_withdraw(mode, &mut opened, sender, inputs);
    close_plugins(&opened.plugins, streams.err)?;
    finish_write(mode, &opened, result, streams)
}

fn finish_write<O: Write, E: Write>(
    mode: WriteMode,
    opened: &OpenedTrail,
    result: Result<String, String>,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let result = result.and_then(|line| {
        if mode == WriteMode::Commit {
            opened.commit()?;
        }
        Ok(line)
    });
    match result {
        Ok(line) => {
            writeln!(streams.out, "{line}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(msg) => streams.failed(&msg),
    }
}

struct ParsedWait {
    case_id: CaseId,
    targets: Vec<WaitTarget>,
    reason: Option<NonEmptyString>,
}

struct ParsedWithdraw {
    case_id: CaseId,
    reason: Option<NonEmptyString>,
}

fn parse_wait_inputs(args: &WaitArgs) -> Result<ParsedWait, String> {
    let case_id = CaseId::new(&args.case).map_err(|e| format!("INVALID_CASE: {e}"))?;
    let mut targets = Vec::new();
    for raw_on in &args.on {
        let target_id = CaseId::new(raw_on).map_err(|e| format!("INVALID_CASE: {e}"))?;
        targets.push(WaitTarget::Case { case_id: target_id });
    }
    if let Some(raw_check) = &args.check {
        let check = CheckId::new(raw_check).map_err(|e| format!("INVALID_CHECK: {e}"))?;
        let check_args = parse_check_args(args.args.as_deref())?;
        targets.push(WaitTarget::Check {
            check,
            args: check_args,
        });
    }
    let reason = args
        .reason
        .as_deref()
        .map(|raw| NonEmptyString::new(raw).map_err(|e| format!("INVALID_WAIT: reason: {e}")))
        .transpose()?;
    Ok(ParsedWait {
        case_id,
        targets,
        reason,
    })
}

fn parse_check_args(raw: Option<&str>) -> Result<DataMap, String> {
    let Some(text) = raw else {
        return Ok(DataMap::new());
    };
    let exact = parse_exact_json(text).map_err(|e| format!("INVALID_CHECK_ARGS: {e}"))?;
    exact
        .as_object()
        .cloned()
        .ok_or_else(|| String::from("INVALID_CHECK_ARGS: --args must be a JSON object"))
}

fn parse_withdraw_inputs(args: &WithdrawArgs) -> Result<ParsedWithdraw, String> {
    let case_id = CaseId::new(&args.case).map_err(|e| format!("INVALID_CASE: {e}"))?;
    let reason = args
        .reason
        .as_deref()
        .map(|raw| NonEmptyString::new(raw).map_err(|e| format!("INVALID_CANCEL: reason: {e}")))
        .transpose()?;
    Ok(ParsedWithdraw { case_id, reason })
}

fn apply_wait(
    mode: WriteMode,
    opened: &mut OpenedTrail,
    sender: Sender,
    inputs: ParsedWait,
) -> Result<String, String> {
    let seat_id = resolve_sender_seat(opened, sender, &inputs.case_id)?;
    let res = match mode {
        WriteMode::DryRun => {
            opened
                .engine
                .rehearse_wait(&inputs.case_id, &seat_id, inputs.targets, inputs.reason)
        }
        WriteMode::Commit => {
            opened
                .engine
                .record_wait(&inputs.case_id, &seat_id, inputs.targets, inputs.reason)
        }
    };
    let _entries = res.map_err(|e| engine_err(&e))?;
    let word = match mode {
        WriteMode::DryRun => "DRY_RUN",
        WriteMode::Commit => "WAITING",
    };
    Ok(format!("{word} {}", inputs.case_id))
}

fn apply_withdraw(
    mode: WriteMode,
    opened: &mut OpenedTrail,
    sender: Sender,
    inputs: ParsedWithdraw,
) -> Result<String, String> {
    let seat_id = resolve_sender_seat(opened, sender, &inputs.case_id)?;
    let res = match mode {
        WriteMode::DryRun => {
            opened
                .engine
                .rehearse_withdraw(&inputs.case_id, &seat_id, inputs.reason)
        }
        WriteMode::Commit => opened
            .engine
            .withdraw_case(&inputs.case_id, &seat_id, inputs.reason),
    };
    let _entries = res.map_err(|e| engine_err(&e))?;
    let word = match mode {
        WriteMode::DryRun => "DRY_RUN",
        WriteMode::Commit => "WITHDRAWN",
    };
    Ok(format!("{word} {}", inputs.case_id))
}
