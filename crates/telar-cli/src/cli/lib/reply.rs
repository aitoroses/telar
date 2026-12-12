use super::Streams;
use super::args::Format;
use super::ask::build_input_observation;
use super::context::{Context, seat_address};
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, open_home_trail, read_input_text,
};
use super::home::CliEnv;
use super::refusal::{cli_refusal, render_refusal};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::PathBuf;
use telar_core::case::{REPLY_INPUT, REPLY_READ_INPUT};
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
    let (id, seat) = match recorded {
        Ok(pair) => pair,
        Err(msg) => return streams.failed(&msg),
    };
    match args.format() {
        Format::Json => {
            let doc = json!({"id": id, "askId": ask_id.as_str(), "seat": seat, "answer": answer});
            writeln!(streams.out, "{doc}")?;
        }
        Format::Text => writeln!(streams.out, "REPLY_RECORDED {ask_id} {id}")?,
    }
    Ok(ExitCode::SUCCESS)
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

fn append_reply(
    opened: &mut OpenedTrail,
    ask_id: &FactId,
    answer: &str,
) -> Result<(String, String), String> {
    let asker = (opened.engine)
        .open_questions()
        .into_iter()
        .find(|q| &q.id == ask_id);
    let seat = asker.map(|q| q.seat).ok_or_else(|| {
        render_refusal(&cli_refusal(
            "QUESTION_NOT_OPEN",
            format!("no active seat has an open question {ask_id} on this trail"),
            "Run telar status and reply to an id listed under inbox in the same instance.",
        ))
    })?;
    let record = json!({"askId": ask_id.as_str(), "seat": seat.as_str(), "answer": answer});
    let id = record_input(
        opened,
        REPLY_INPUT,
        record,
        format!("{REPLY_INPUT}:{ask_id}"),
    )?;
    Ok((id, seat.to_string()))
}

fn record_input(
    opened: &mut OpenedTrail,
    input: &str,
    record: Value,
    by: String,
) -> Result<String, String> {
    let obs = build_input_observation(&opened.engine, input, record)?;
    let recorded = opened.engine.record_extension_observation(obs, Some(by));
    let id = recorded.map_err(|e| engine_err(&e))?.id().to_string();
    opened.commit()?;
    Ok(id)
}

pub(super) fn read_reply(
    opened: &mut OpenedTrail,
    seat: &SeatId,
    id: &FactId,
) -> Option<Result<String, String>> {
    let replies = opened.engine.seat_replies(seat);
    let ask = replies.into_iter().find(|r| &r.id == id)?.ask_id;
    let record = json!({"seat": seat.as_str(), "replyId": id.as_str()});
    let recorded = record_input(opened, REPLY_READ_INPUT, record, seat.to_string());
    Some(recorded.map(|_| format!("READ_RECORDED {ask} {seat} {id} (1 entries)")))
}
