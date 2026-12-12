use super::Streams;
use super::args::Format;
use super::context::seat_address;
use super::draft::{
    OpenedTrail, TrailMode, close_plugins, engine_err, open_seat_trail, read_input_text,
};
use super::home::{CliEnv, InstallationHome};
use super::refusal::{cli_refusal, render_refusal};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::PathBuf;
use telar_core::case::{ASK_INPUT, Engine, Refusal, SeatInput};
use telar_core::protocol::NamespacedName;
use telar_core::seat::SeatId;
use telar_core::trail::{
    ExtensionObservation, ExtensionPoint, InputDigest, Seq, StepIndex, TrailStore,
};
use telar_core::world::{Clock, ManualClock};
use telar_powers::process::ExitCode;
use telar_std::host::SeatAddress;
use telar_store::sqlite::SqliteTrailStore;

#[derive(clap::Args)]
pub(super) struct AskArgs {
    #[arg(
        value_name = "QUESTION",
        conflicts_with = "file",
        help = "The question to ask the User"
    )]
    question: Option<String>,
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with = "question",
        help = "Read the question text from a file (or - for stdin)"
    )]
    file: Option<PathBuf>,
    #[arg(long, help = "Print JSON")]
    json: bool,
}

impl AskArgs {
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
pub(super) struct TrailAsk {
    pub id: String,
    pub seat: String,
    pub role: String,
    pub cases: Vec<String>,
    pub question: String,
    pub asked_at_ms: i64,
}

pub(super) fn cmd_ask<O: Write, E: Write>(
    args: &AskArgs,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let addr = match resolve_ask_seat(cli_env) {
        Ok(addr) => addr,
        Err(refusal) => return streams.refused(&refusal),
    };
    let question = match read_question(args) {
        Ok(q) => q,
        Err(msg) => return streams.failed(&msg),
    };
    let (home, seat_id) = match resolve_home_and_seat(&addr, cli_env) {
        Ok(pair) => pair,
        Err(msg) => return streams.failed(&msg),
    };
    let mut opened = match open_seat_trail(&home, &addr.seat, TrailMode::ReadWrite) {
        Ok(opened) => opened,
        Err(msg) => return streams.failed(&msg),
    };
    let recorded = record_seat_ask(&mut opened, &seat_id, &question);
    close_plugins(&opened.plugins, streams.err)?;
    match recorded {
        Ok(ask) => emit_ask(&ask, args.format(), streams.out),
        Err(msg) => streams.failed(&msg),
    }
}

fn emit_ask<O: Write>(ask: &TrailAsk, format: Format, out: &mut O) -> io::Result<ExitCode> {
    match format {
        Format::Json => {
            let encoded = serde_json::to_string(ask).map_err(io::Error::other)?;
            writeln!(out, "{encoded}")?;
        }
        Format::Text => {
            writeln!(out, "ASK_RECORDED {} {}", ask.seat, ask.id)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn resolve_ask_seat(cli_env: &CliEnv) -> Result<SeatAddress, Refusal> {
    seat_address(cli_env)?.ok_or_else(|| {
        cli_refusal(
            "NO_SEAT",
            "telar ask requires a seat context",
            "Run telar ask with TELAR_SEAT=<installation>/<seat>.",
        )
    })
}

fn read_question(args: &AskArgs) -> Result<String, String> {
    let raw = match (&args.file, &args.question) {
        (Some(path), _) => {
            let text_path = path
                .to_str()
                .ok_or_else(|| String::from("READ_ERROR: non-UTF-8 file path"))?;
            read_input_text(text_path)?
        }
        (None, Some(text)) => text.clone(),
        (None, None) => String::new(),
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(render_refusal(&cli_refusal(
            "EMPTY_QUESTION",
            "question must not be empty",
            "Pass a non-empty question as an argument or via --file <path>.",
        )));
    }
    Ok(trimmed.to_owned())
}

fn resolve_home_and_seat(
    addr: &SeatAddress,
    cli_env: &CliEnv,
) -> Result<(InstallationHome, SeatId), String> {
    let home = InstallationHome::resolve(&addr.installation, cli_env)?;
    let seat_id = SeatId::new(&addr.seat).map_err(|e| format!("INVALID_SEAT: {e}"))?;
    Ok((home, seat_id))
}

fn record_seat_ask(
    opened: &mut OpenedTrail,
    seat_id: &SeatId,
    question: &str,
) -> Result<TrailAsk, String> {
    let Some(seat_rec) = opened.engine.seats().get(seat_id) else {
        return Err(render_refusal(&cli_refusal(
            "UNKNOWN_SEAT",
            format!("no seat {seat_id} exists on this trail"),
            "Use the TELAR_SEAT the host gave this seat.",
        )));
    };
    if seat_rec.as_active().is_none() {
        return Err(render_refusal(&cli_refusal(
            "SEAT_CLOSED",
            format!("seat {seat_id} is closed"),
            "Only an active seat can ask the User a question.",
        )));
    }
    let role = seat_rec.role().as_str().to_owned();
    let mut cases: Vec<String> = opened
        .engine
        .seat_cases(seat_id)
        .into_iter()
        .map(|cid| cid.as_str().to_owned())
        .collect();
    cases.sort();
    let asked_at_ms = opened.engine.clock().now_utc_ms().as_i64();
    let record = json!({
        "seat": seat_id.as_str(),
        "role": role,
        "cases": cases,
        "question": question,
        "askedAtMs": asked_at_ms,
    });
    let obs = build_input_observation(&opened.engine, ASK_INPUT, record)?;
    let entry = opened
        .engine
        .record_extension_observation(obs, Some(seat_id.as_str().to_owned()))
        .map_err(|e| engine_err(&e))?;
    opened.commit()?;
    Ok(TrailAsk {
        id: entry.id().as_str().to_owned(),
        seat: seat_id.as_str().to_owned(),
        role,
        cases,
        question: question.to_owned(),
        asked_at_ms,
    })
}

pub(super) fn build_input_observation(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    input: &str,
    record_val: Value,
) -> Result<ExtensionObservation, String> {
    let next_idx = engine
        .extension_observations()
        .keys()
        .next_back()
        .map_or(0, |k| k.as_u64().saturating_add(1));
    let step_index =
        StepIndex::new(next_idx).ok_or_else(|| String::from("TRAIL_ERROR: step index overflow"))?;
    let name = NamespacedName::new(input).map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let point = ExtensionPoint::Input(name.clone());
    let digest =
        InputDigest::from_call(&record_val, None).map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let entries = BTreeMap::from([(name, record_val)]);
    ExtensionObservation::new(step_index, point, digest, entries)
        .map_err(|e| format!("TRAIL_ERROR: {e}"))
}

pub(super) fn find_seat_ask_since(
    store: &SqliteTrailStore,
    seat: &str,
    after_seq: u64,
) -> Result<Option<String>, String> {
    let stored = Seq::new(after_seq)
        .map_or_else(|| store.read_all(), |seq| store.read_since(seq))
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let asks = stored
        .into_iter()
        .filter(|e| e.kind == "extension-observed");
    let inputs = asks.filter_map(|raw| SeatInput::from_entry(&raw.check().ok()?).ok()?);
    Ok(inputs
        .filter_map(|input| match input {
            SeatInput::Ask {
                seat: asker,
                question,
                ..
            } if asker.as_str() == seat => Some(question),
            SeatInput::Ask { .. } | SeatInput::Reply { .. } | SeatInput::ReplyRead { .. } => None,
        })
        .next_back())
}
