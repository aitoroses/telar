use super::Streams;
use super::acp_client::acp_ordinal;
use super::args::Format;
use super::attach::resolve_target;
use super::config::HostConfig;
use super::draft::{OpenedTrail, TrailMode, close_plugins, open_trail_with, read_input_text};
use super::home::{CliEnv, InstallationHome};
use super::host::load_host_state;
use super::seat_state::{guard_seat, read_seat_state_opt};
use clap::Args;
use core::cell::RefCell;
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use telar_core::protocol::data_map_to_value;
use telar_core::seat::{SeatId, SeatPhase};
use telar_core::trail::Fact;
use telar_powers::process::ExitCode;
use telar_scenario::plugin::PluginHost;

mod acp;
mod adapters;
mod claude;
mod isolation;

#[derive(Args)]
pub(super) struct InterviewArgs {
    #[arg(help = "Closed seat id, optionally prefixed by <instance>/")]
    pub seat: String,
    #[arg(help = "Recorded work fact id for this seat")]
    pub work: String,
    #[arg(help = "Question file or - for stdin")]
    pub question: String,
    #[arg(long)]
    pub json: bool,
}

impl InterviewArgs {
    pub(super) const fn format(&self) -> Format {
        if self.json {
            Format::Json
        } else {
            Format::Text
        }
    }
}

struct Source {
    profile: String,
    session: String,
    config: Value,
}

struct Answer {
    recollection: String,
    usd: Option<f64>,
}

impl Answer {
    fn json(&self, args: &InterviewArgs) -> Value {
        let mut result =
            json!({"seat": args.seat, "work": args.work, "recollection": self.recollection});
        if let (Value::Object(fields), Some(usd)) = (&mut result, self.usd) {
            fields.insert("usd".into(), json!(usd));
        }
        result
    }
}

fn select(trail: &OpenedTrail, cfg: &HostConfig, sid: &SeatId, id: &str) -> Result<Source, String> {
    let seat = trail.engine.seats().get(sid).ok_or("unknown seat")?;
    if seat.phase() != SeatPhase::Closed {
        return Err("interviews require a closed seat".into());
    }
    let entries = trail
        .engine
        .store()
        .read_seat_work(sid)
        .map_err(|e| e.to_string())?;
    let entry = entries
        .iter()
        .find(|e| e.id().as_str() == id)
        .ok_or("work fact does not belong to this seat")?;
    let Fact::WorkRecorded { work, .. } = entry.fact() else {
        return Err("expected recorded work".into());
    };
    if acp_ordinal(sid, work).is_none() {
        return Err("expected a recorded runtime turn".into());
    }
    let session = work
        .session
        .as_ref()
        .ok_or("missing native session")?
        .as_str()
        .to_owned();
    let key = work.profile.as_ref().ok_or("missing profile")?.as_str();
    let mut profiles = cfg
        .seating
        .effective_profiles(seat.role().as_str())
        .iter()
        .filter(|p| p.key() == key);
    let p = profiles
        .next()
        .ok_or("the recorded profile is no longer configured")?;
    if profiles.next().is_some() {
        return Err("ambiguous profile".into());
    }
    Ok(Source {
        profile: key.to_owned(),
        session,
        config: data_map_to_value(&p.cfg),
    })
}

fn resolve(
    home: &InstallationHome,
    dir: &Path,
    sid: &SeatId,
    work: &str,
    err: &mut impl Write,
) -> Result<Source, String> {
    let loaded = load_host_state(dir)?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(&loaded.plugins))));
    let trail = open_trail_with(home, TrailMode::ReadOnly, plugins, None)?;
    let source = select(&trail, &loaded.config, sid, work);
    close_plugins(&trail.plugins, err).map_err(|e| e.to_string())?;
    source
}

fn ask(args: &InterviewArgs, env: &CliEnv, err: &mut impl Write) -> Result<Answer, String> {
    let (home, dir, sid) = resolve_target(&args.seat, env, "interview")?;
    let input = read_input_text(&args.question)?;
    let question = input.trim();
    if question.is_empty() || question.len() > 4096 || question.contains('\0') {
        return Err("provide a question of 1 to 4096 UTF-8 bytes".into());
    }
    let source = resolve(&home, &dir, &sid, &args.work, err)?;
    let _guard = guard_seat(&home, sid.as_str())?;
    if read_seat_state_opt(&home, sid.as_str())?.is_some() {
        return Err("wait for the closed seat to finish cleanup".into());
    }
    let user = env.home.as_deref().ok_or("missing home")?;
    if !cfg!(target_os = "linux")
        || !isolation::safe_path(user, "/home")
        || user.split('/').count() != 3
    {
        return Err("interview requires a Linux user service under /home".into());
    }
    let state = home.state_files()?;
    if source.config.get("transcriptLayout").is_some() {
        claude::interview(&state, user, &source, question)
    } else {
        acp::interview(&state, user, &source, question).map(|recollection| Answer {
            recollection,
            usd: None,
        })
    }
}

pub(super) fn run<O: Write, E: Write>(
    args: &InterviewArgs,
    env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let result = match ask(args, env, streams.err) {
        Ok(text) => text,
        Err(message) => return streams.failed(&format!("INTERVIEW_REFUSED: {message}")),
    };
    match args.format() {
        Format::Json => writeln!(streams.out, "{}", result.json(args))?,
        Format::Text => writeln!(streams.out, "{}", result.recollection)?,
    }
    Ok(ExitCode::SUCCESS)
}
