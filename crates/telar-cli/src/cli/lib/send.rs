use super::Streams;
use super::completion::{self, CaseCompleter};
use super::config::{HostConfig, SeatingMode};
use super::context::Context;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, open_seat_trail, open_trail_with,
    read_input_text,
};
use super::home::CliEnv;
use super::host::{bind_configured_seat, is_manual_role, load_host_state};
use super::refusal::{cli_refusal, render_refusal};
use super::seat_identity::resolve_seat_context;
use clap_complete::engine::{ArgValueCandidates, ArgValueCompleter};
use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;
use telar_core::case::SendMessageRequest;
use telar_core::protocol::{
    CaseId, DataMap, ExactJson, MessageKindName, RoleName, parse_exact_json,
};
use telar_core::seat::{SeatId, SeatLabels};
use telar_core::trail::{Entry, Fact, FactId};
use telar_powers::process::ExitCode;
use telar_scenario::plugin::PluginHost;

#[derive(clap::Args)]
pub(super) struct SendArgs {
    #[arg(
        add = ArgValueCompleter::new(CaseCompleter),
        help = "The case the message is about"
    )]
    case: String,
    #[arg(help = "JSON file holding { to, kind, payload }, or - for stdin")]
    file: String,
    #[arg(
        long,
        value_name = "SEAT",
        add = ArgValueCandidates::new(completion::seats),
        help = "Send as this seat when TELAR_SEAT is not set"
    )]
    seat: Option<String>,
    #[arg(
        long = "as",
        value_name = "ROLE",
        add = ArgValueCandidates::new(completion::roles),
        help = "Send as this manual role"
    )]
    sender: Option<String>,
    #[arg(long, help = "Check the message without sending it")]
    dry_run: bool,
}

struct Letter {
    to: RoleName,
    kind: MessageKindName,
    payload: DataMap,
}

pub(super) enum Sender {
    Seat(SeatId),
    Manual(RoleName, Box<HostConfig>),
}

pub(super) fn cmd_send<O: Write, E: Write>(
    args: &SendArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let opened = read_letter(&args.file).and_then(|letter| {
        let context = resolve_seat_context(args.seat.as_deref(), cli_env)?;
        open_as_sender(args.sender.as_deref(), "send", &context, cli_env)
            .map(|(opened, sender)| (opened, sender, letter))
    });
    let (mut opened, sender, letter) = match opened {
        Ok(opened) => opened,
        Err(msg) => return streams.failed(&msg),
    };
    let result = send_letter(args, &mut opened, sender, letter);
    close_plugins(&opened.plugins, streams.err)?;
    let result = result.and_then(|lines| {
        if !args.dry_run {
            opened.commit()?;
        }
        Ok(lines)
    });
    match result {
        Ok(lines) => {
            writeln!(streams.out, "{lines}")?;
            Ok(ExitCode::SUCCESS)
        }
        Err(msg) => streams.failed(&msg),
    }
}

fn read_letter(path: &str) -> Result<Letter, String> {
    let invalid =
        |what: &str| format!("INVALID_DRAFT: {what}; the file is {{ to, kind, payload }}");
    let exact = parse_exact_json(&read_input_text(path)?).map_err(|e| invalid(&e.to_string()))?;
    let obj = exact
        .as_object()
        .ok_or_else(|| invalid("expected a JSON object"))?;
    if let Some(key) = obj
        .keys()
        .find(|key| !matches!(key.as_str(), "to" | "kind" | "payload"))
    {
        return Err(invalid(&format!("unknown key {key}")));
    }
    let text = |key: &str| {
        obj.get(key)
            .and_then(ExactJson::as_str)
            .ok_or_else(|| invalid(&format!("{key} must be a string")))
    };
    let to = RoleName::new(text("to")?).map_err(|e| invalid(&format!("to: {e}")))?;
    let kind = MessageKindName::new(text("kind")?).map_err(|e| invalid(&format!("kind: {e}")))?;
    let payload = obj
        .get("payload")
        .and_then(ExactJson::as_object)
        .cloned()
        .ok_or_else(|| invalid("payload must be a JSON object"))?;
    Ok(Letter { to, kind, payload })
}

pub(super) fn open_as_sender(
    sender_role: Option<&str>,
    verb: &str,
    context: &Context,
    cli_env: &CliEnv,
) -> Result<(OpenedTrail, Sender), String> {
    let home = context.home(cli_env).map_err(|r| render_refusal(&r))?;
    if let Some(address) = context.seat() {
        if let Some(role) = sender_role {
            return Err(refused(
                "SENDER_CONFLICT",
                &format!("seat {} acts as itself, not as {role}", address.seat),
                format!(
                    "Drop --as, or unset TELAR_SEAT and --seat to run {verb} as a manual role."
                ),
            ));
        }
        let seat = SeatId::new(&address.seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
        let opened = open_seat_trail(&home, &address.seat, TrailMode::ReadWrite)?;
        return Ok((opened, Sender::Seat(seat)));
    }
    let dir = context
        .require_config_dir(cli_env)
        .map_err(|r| render_refusal(&r))?;
    let loaded = load_host_state(&dir)?;
    let role = manual_sender(sender_role, verb, &loaded.config)?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(&loaded.plugins))));
    let opened = open_trail_with(
        &home.trail_path_str()?,
        TrailMode::ReadWrite,
        plugins,
        Some(&loaded.config.spec),
    )?;
    Ok((opened, Sender::Manual(role, Box::new(loaded.config))))
}

fn manual_sender(
    sender: Option<&str>,
    verb: &str,
    config: &HostConfig,
) -> Result<RoleName, String> {
    let manual: Vec<&str> = config
        .seating
        .roles
        .iter()
        .filter(|(_, role)| role.mode == SeatingMode::Manual)
        .map(|(name, _)| name.as_str())
        .collect();
    let roster = if manual.is_empty() {
        String::from("This installation's seating has no role with manual: true.")
    } else {
        format!("The manual roles are: {}.", manual.join(", "))
    };
    let Some(raw) = sender else {
        return Err(refused(
            "SENDER_REQUIRED",
            &format!("no seat resolves from this context, so {verb} needs --as <role>"),
            format!("Pass --as <role> or set TELAR_SEAT. {roster}"),
        ));
    };
    if !is_manual_role(config, raw) {
        return Err(refused(
            "NOT_A_MANUAL_ROLE",
            &format!("role {raw} is not seated manually, so it cannot be acted as from outside"),
            format!("Pass --as with a role that seating marks manual: true. {roster}"),
        ));
    }
    RoleName::new(raw).map_err(|e| format!("UNKNOWN_ROLE: {e}"))
}

fn refused(code: &'static str, message: &str, fix: String) -> String {
    let rendered = render_refusal(&cli_refusal(code, message, fix));
    format!("{code}: {message}\n{rendered}")
}

fn send_letter(
    args: &SendArgs,
    opened: &mut OpenedTrail,
    sender: Sender,
    letter: Letter,
) -> Result<String, String> {
    let case_id = CaseId::new(&args.case).map_err(|e| format!("INVALID_CASE: {e}"))?;
    let seat_id = resolve_sender_seat(opened, sender, &case_id)?;
    let to = letter.to.clone();
    let entries = opened
        .engine
        .send_message(SendMessageRequest {
            case_id: case_id.clone(),
            seat_id,
            to_role: letter.to,
            message_kind: letter.kind,
            payload: letter.payload,
        })
        .map_err(|e| engine_err(&e))?;
    let word = if args.dry_run { "DRY_RUN" } else { "SENT" };
    report(&entries, word, (&to, &case_id))
}

pub(super) fn resolve_sender_seat(
    opened: &mut OpenedTrail,
    sender: Sender,
    case_id: &CaseId,
) -> Result<SeatId, String> {
    match sender {
        Sender::Seat(seat) => Ok(seat),
        Sender::Manual(role, config) => manual_seat(opened, &config, role, case_id),
    }
}

fn manual_seat(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    role: RoleName,
    case_id: &CaseId,
) -> Result<SeatId, String> {
    let engine = &opened.engine;
    let binding = engine
        .seat_key_for(&role, case_id)
        .map_err(|e| engine_err(&e))?;
    let held = engine.seats().iter().find(|(id, rec)| {
        rec.as_active().is_some()
            && rec.role() == &role
            && rec.binding() == &binding
            && engine.seat_matches_binding(id)
    });
    if let Some((seat, _)) = held {
        return Ok(seat.clone());
    }
    bind_configured_seat(
        &mut opened.engine,
        config,
        (role, binding, SeatLabels::new()),
    )
    .map_err(|e| engine_err(&e))
}

fn report(
    entries: &[Entry],
    word: &str,
    (to, case_id): (&RoleName, &CaseId),
) -> Result<String, String> {
    let message = entries
        .iter()
        .find(|entry| matches!(entry.fact(), Fact::MessageRecorded { .. }))
        .map(Entry::id)
        .ok_or_else(|| String::from("TRAIL_ERROR: the send recorded no message"))?;
    let mut lines = vec![format!("{word} {message} to {to} on {case_id}")];
    lines.extend(
        entries
            .iter()
            .filter_map(|entry| seat_line(entry.fact(), message)),
    );
    if lines.len() == 1 {
        lines.push(String::from("PENDING"));
    }
    Ok(lines.join("\n"))
}

fn seat_line(fact: &Fact, message: &FactId) -> Option<String> {
    if let Fact::MessageDelivered(delivery) = fact
        && delivery.message() == message
    {
        return Some(format!("DELIVERED {}", delivery.seat_id()));
    }
    if let Fact::MessageWithheld {
        message: withheld,
        seat_id,
        ..
    } = fact
        && withheld == message
    {
        return Some(format!("WITHHELD {seat_id}"));
    }
    None
}
