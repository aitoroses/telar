use super::Streams;
use super::args::Format;
use super::ask::build_input_observation;
use super::context::{Context, seat_address};
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, open_home_trail, read_input_text,
};
use super::home::CliEnv;
use super::refusal::{cli_refusal, render_refusal};
use serde::Serialize;
use serde_json::json;
use std::io::{self, Write};
use std::path::PathBuf;
use telar_core::case::{REPLY_INPUT, REPLY_READ_INPUT, Refusal, SeatReply};
use telar_core::protocol::FactId;
use telar_core::seat::SeatId;
use telar_powers::process::ExitCode;

#[derive(clap::Args)]
pub(super) struct ReplyArgs {
    #[arg(
        value_name = "QUESTION",
        help = "The question's id, as telar status shows it"
    )]
    ask: String,
    #[arg(
        value_name = "ANSWER",
        conflicts_with = "file",
        help = "The answer for the seat that asked"
    )]
    answer: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "answer",
        help = "Read the answer from a file (or - for stdin)"
    )]
    file: Option<PathBuf>,
    #[arg(long, help = "Print JSON")]
    json: bool,
}

impl ReplyArgs {
    pub(super) const fn format(&self) -> Format {
        if self.json {
            Format::Json
        } else {
            Format::Text
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct TrailReply {
    id: String,
    ask_id: String,
    seat: String,
    answer: String,
}

pub(super) fn cmd_reply<O: Write, E: Write>(
    args: &ReplyArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let refused = |code, msg: String, fix| Err(render_refusal(&cli_refusal(code, msg, fix)));
    let checked = match seat_address(cli_env) {
        Err(refusal) => Err(render_refusal(&refusal)),
        Ok(Some(addr)) => refused(
            "SEAT_VIEW_REFUSED",
            format!(
                "telar reply is an Operator verb; seat {} cannot run it",
                addr.seat
            ),
            "Unset TELAR_SEAT and run telar reply as the User.",
        ),
        Ok(None) => read_answer(args).and_then(|a| Ok((parse_ask_id(&args.ask)?, a))),
    };
    let (ask_id, answer) = match checked {
        Ok(pair) => pair,
        Err(msg) => return streams.failed(&msg),
    };
    let home = match Context::resolve(cli_env).and_then(|c| c.home(cli_env)) {
        Ok(home) => home,
        Err(refusal) => return streams.refused(&refusal),
    };
    let mut opened = match open_home_trail(&home, TrailMode::ReadWrite) {
        Ok(opened) => opened,
        Err(msg) => return streams.failed(&msg),
    };
    let recorded = append_reply(&mut opened, &ask_id, &answer);
    close_plugins(&opened.plugins, streams.err)?;
    match (recorded, args.format()) {
        (Ok(reply), Format::Json) => {
            let encoded = serde_json::to_string(&reply).map_err(io::Error::other)?;
            writeln!(streams.out, "{encoded}")?;
            Ok(ExitCode::SUCCESS)
        }
        (Ok(reply), Format::Text) => {
            writeln!(streams.out, "REPLY_RECORDED {} {}", reply.ask_id, reply.id)?;
            Ok(ExitCode::SUCCESS)
        }
        (Err(msg), _) => streams.failed(&msg),
    }
}

fn read_answer(args: &ReplyArgs) -> Result<String, String> {
    let raw = match (&args.file, &args.answer) {
        (Some(path), _) => read_input_text(
            path.to_str()
                .ok_or_else(|| String::from("READ_ERROR: non-UTF-8 file path"))?,
        )?,
        (None, Some(text)) => text.clone(),
        (None, None) => String::new(),
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(render_refusal(&cli_refusal(
            "EMPTY_REPLY",
            "the answer must not be empty",
            "Pass a non-empty answer as an argument or via --file <path>.",
        )));
    }
    Ok(trimmed.to_owned())
}

fn parse_ask_id(raw: &str) -> Result<FactId, String> {
    let digits = raw.strip_prefix("f-").unwrap_or_default();
    let valid = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    valid
        .then(|| FactId::new(raw).ok())
        .flatten()
        .ok_or_else(|| {
            render_refusal(&cli_refusal(
                "INVALID_QUESTION",
                format!("{raw:?} is not a question id"),
                "Pass the f-... id that telar status shows beside the question.",
            ))
        })
}

fn not_open(ask_id: &FactId) -> Refusal {
    cli_refusal(
        "QUESTION_NOT_OPEN",
        format!("no active seat has an open question {ask_id} on this trail"),
        "Run telar status and reply to an id listed under inbox in the same instance.",
    )
}

fn append_reply(
    opened: &mut OpenedTrail,
    ask_id: &FactId,
    answer: &str,
) -> Result<TrailReply, String> {
    let engine = &opened.engine;
    let asker = engine.open_asks().iter().find_map(|(seat, asks)| {
        let open = asks.iter().any(|(id, _, _)| id == ask_id.as_str());
        open.then(|| SeatId::new(seat).ok()).flatten()
    });
    let active =
        asker.filter(|sid| (engine.seats().get(sid)).is_some_and(|r| r.as_active().is_some()));
    let seat = active.ok_or_else(|| render_refusal(&not_open(ask_id)))?;
    let record = json!({"askId": ask_id.as_str(), "seat": seat.as_str(), "answer": answer});
    let obs = build_input_observation(engine, REPLY_INPUT, record)?;
    let provenance = format!("{REPLY_INPUT}:{ask_id}");
    let entry = (opened
        .engine
        .record_extension_observation(obs, Some(provenance)))
    .map_err(|e| engine_err(&e))?;
    opened.commit()?;
    Ok(TrailReply {
        id: entry.id().as_str().to_owned(),
        ask_id: ask_id.as_str().to_owned(),
        seat: seat.as_str().to_owned(),
        answer: answer.to_owned(),
    })
}

pub(super) fn read_reply(
    opened: &mut OpenedTrail,
    seat: &SeatId,
    id: &FactId,
) -> Option<Result<String, String>> {
    let replies = opened.engine.seat_replies(seat);
    let reply = replies.into_iter().find(|r| &r.id == id)?;
    Some(record_reply_read(opened, seat, &reply))
}

fn record_reply_read(
    opened: &mut OpenedTrail,
    seat: &SeatId,
    reply: &SeatReply,
) -> Result<String, String> {
    let record = json!({"seat": seat.as_str(), "replyId": reply.id.as_str()});
    let obs = build_input_observation(&opened.engine, REPLY_READ_INPUT, record)?;
    (opened
        .engine
        .record_extension_observation(obs, Some(seat.as_str().to_owned())))
    .map_err(|e| engine_err(&e))?;
    opened.commit()?;
    let (ask, id) = (&reply.ask_id, &reply.id);
    Ok(format!("READ_RECORDED {ask} {seat} {id} (1 entries)"))
}
