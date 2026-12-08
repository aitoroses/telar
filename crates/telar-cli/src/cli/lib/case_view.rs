use super::Streams;
use super::args::Format;
use super::context::Context;
use super::home::{CliEnv, Links, Terminal};
use super::host::mint_clock_power;
use super::query::open_readonly_store;
use super::refusal::cli_refusal;
use super::{default_evaluators, default_validators};
use anstream::{AutoStream, ColorChoice};
use anstyle::{AnsiColor, Style as Ansi};
use std::io::{self, Write};
use telar_core::case::{Refusal, ReplayedWorld, replay_from_store_with};
use telar_core::protocol::CaseId;
use telar_core::world::{Clock, TimestampMs};
use telar_powers::process::ExitCode;
use telar_view::build::{case, case_inputs};
use telar_view::layout::{Layout, Toggle};
use telar_view::render::{self, Line, Style};

pub(super) fn cmd_case<O: Write, E: Write>(
    raw: &str,
    format: Format,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let (world, instance) = match load(cli_env) {
        Ok(loaded) => loaded,
        Err(refusal) => return streams.refused(&refusal),
    };
    let now = now();
    let inputs = CaseId::new(raw)
        .ok()
        .and_then(|id| case_inputs(&world, &id, now));
    let Some(inputs) = inputs else {
        return streams.refused(&not_found(raw, &world, &instance));
    };
    let doc = case(&inputs);
    match format {
        Format::Json => writeln!(
            streams.out,
            "{}",
            render::json(&doc).map_err(io::Error::other)?
        )?,
        Format::Text => {
            let lines =
                render::case(&doc, &layout(cli_env.terminal, now)).map_err(io::Error::other)?;
            emit(&lines, cli_env.terminal, streams.out)?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn now() -> TimestampMs {
    mint_clock_power().map_or(TimestampMs::new(0), |clock| clock.now_utc_ms())
}

fn load(cli_env: &CliEnv) -> Result<(ReplayedWorld, String), Refusal> {
    let context = Context::resolve(cli_env)?;
    if context.seat().is_some() {
        return Err(cli_refusal(
            "CASE_NEEDS_HOST",
            "telar case shows a whole case, and a seat sees only its own view",
            "Run telar show for this seat's view, or telar case without TELAR_SEAT.",
        ));
    }
    let store = open_readonly_store(&context.home(cli_env)?).map_err(|(code, message)| {
        cli_refusal(code, message, "Run telar host once to create the trail.")
    })?;
    let world = replay_from_store_with(&store, &default_validators(), &mut default_evaluators())
        .map_err(|err| {
            cli_refusal(
                "REPLAY_ERROR",
                err.to_string(),
                "Run telar replay to see where the trail breaks.",
            )
        })?;
    Ok((world, context.instance()?))
}

fn not_found(raw: &str, world: &ReplayedWorld, instance: &str) -> Refusal {
    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    let wanted = digits.parse::<u64>().ok();
    let number = |id: &CaseId| id.as_str().trim_start_matches("c-").parse::<u64>().ok();
    let nearest = (world.cases().keys()).min_by_key(|id| {
        wanted
            .zip(number(id))
            .map_or(u64::MAX, |(a, b)| a.abs_diff(b))
    });
    cli_refusal(
        "NOT_FOUND",
        format!("no case {raw} on this trail (case ids look like c-000001)"),
        nearest.map_or_else(
            || format!("telar status -i {instance}"),
            |id| format!("telar case {} -i {instance}", id.as_str()),
        ),
    )
}

fn layout(terminal: Terminal, now: TimestampMs) -> Layout {
    let on = |yes: bool| if yes { Toggle::On } else { Toggle::Off };
    Layout {
        width: terminal.width,
        color: on(matches!(
            terminal.color,
            ColorChoice::Always | ColorChoice::AlwaysAnsi
        )),
        links: on(matches!(terminal.links, Links::Osc8)),
        now,
    }
}

fn emit(lines: &[Line], terminal: Terminal, out: &mut impl Write) -> io::Result<()> {
    let mut stream = AutoStream::new(Vec::new(), terminal.color);
    for line in lines {
        for span in line {
            let style = ansi(span.style);
            write!(stream, "{style}{}{style:#}", span.text)?;
        }
        writeln!(stream)?;
    }
    out.write_all(&stream.into_inner())
}

const fn ansi(style: Style) -> Ansi {
    match style {
        Style::Plain => Ansi::new(),
        Style::Label => Ansi::new().bold(),
        Style::Id => AnsiColor::Cyan.on_default(),
        Style::State => AnsiColor::Green.on_default(),
        Style::Dim => Ansi::new().dimmed(),
    }
}
