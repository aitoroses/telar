use super::Streams;
use super::config::HostConfig;
use super::context::{forget_active, refuse_seat_host};
use super::draft::{OpenedTrail, TrailMode, close_plugins, open_trail_with};
use super::home::{CliEnv, ConfigHome, InstallationHome, PauseState};
use super::host::{hold_host_lock, load_host_state, mint_clock_power};
use super::host_runner::{
    BackoffPolicy, RoutePolicy, end_and_settle_seats, sweep_closed_seat_state,
};
use super::refusal::{cli_refusal, render_refusal};
use super::turn_pool::TurnPool;
use core::slice;
use std::cell::RefCell;
use std::io::{self, Write};
use std::path::Path;
use std::rc::Rc;
use telar_core::case::{Engine, Refusal};
use telar_core::seat::SeatId;
use telar_core::world::{Clock, ManualClock};
use telar_powers::process::ExitCode;
use telar_scenario::plugin::PluginHost;
use telar_std::host::format_utc_iso;
use telar_store::sqlite::SqliteTrailStore;

struct Settled {
    closed: Vec<SeatId>,
    open: Vec<SeatId>,
}

pub(super) fn cmd_retire<O: Write, E: Write>(
    instance: &str,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match retire(instance, cli_env, streams) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(msg) => streams.failed(&msg),
    }
}

fn retire<O: Write, E: Write>(
    instance: &str,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> Result<(), String> {
    refuse_seat_host(cli_env, "retire").map_err(|r| render_refusal(&r))?;
    let home = InstallationHome::resolve(instance, cli_env).map_err(home_refusal)?;
    let config_home = home.config_home().map_err(home_refusal)?;
    if matches!(config_home, ConfigHome::Symlink) {
        return Err(render_refusal(&home_overlap(&home, None)));
    }
    let Some(meta) = home.read_host_meta().map_err(home_refusal)? else {
        if home.is_archived().map_err(home_refusal)? {
            return say(streams.out, &format!("RETIRED {instance} (already)"));
        }
        return Err(render_refusal(&unknown_instance(instance)));
    };
    if let Some(kept) = home
        .kept_under(&config_home, &meta.config_dir)
        .map_err(home_refusal)?
    {
        return Err(render_refusal(&home_overlap(&home, Some(&kept))));
    }
    let _held = hold_host_lock(&home).map_err(|r| render_refusal(&r))?;
    home.set_paused(PauseState::Paused).map_err(home_refusal)?;
    say(streams.out, &format!("PAUSED {instance}"))?;
    if home.probe_trail()? {
        end_every_seat(&home, &meta.config_dir, streams)?;
    }
    forget_active(instance, cli_env).map_err(|r| render_refusal(&r))?;
    let date = today()?;
    let archived = home.archive(&date).map_err(home_refusal)?;
    say(
        streams.out,
        &format!("RETIRED {instance} {}", archived.display()),
    )
}

fn end_every_seat<O: Write, E: Write>(
    home: &InstallationHome,
    config_dir: &Path,
    streams: &mut Streams<'_, O, E>,
) -> Result<(), String> {
    let loaded = load_host_state(config_dir)?;
    let plugins = Rc::new(RefCell::new(PluginHost::new(Some(&loaded.plugins))));
    let mut opened = open_trail_with(
        home,
        TrailMode::ReadWrite,
        plugins,
        Some(&loaded.config.spec),
    )?;
    let settled = settle_every_seat(&mut opened, &loaded.config, home, streams.err);
    drop(close_plugins(&opened.plugins, streams.err));
    let settled = settled?;
    for seat in &settled.closed {
        say(streams.out, &format!("CLOSED {seat}"))?;
    }
    if settled.open.is_empty() {
        return Ok(());
    }
    Err(render_refusal(&seats_open(&home.name, &settled.open)))
}

fn settle_every_seat(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
    err: &mut impl Write,
) -> Result<Settled, String> {
    let active = active_seat_ids(&opened.engine);
    opened.commit()?;
    let clock = mint_clock_power()?;
    let _ = end_and_settle_seats(
        (config, home, &clock),
        (&mut *opened, err),
        (
            &active,
            RoutePolicy::AllowCurrentSeating,
            BackoffPolicy::Bypass,
        ),
        active_seat_ids,
    )?;
    opened.begin_write()?;
    opened.sync_from_store(slice::from_ref(config.spec.cases()))?;
    let open = active_seat_ids(&opened.engine);
    opened.commit()?;
    sweep_closed_seat_state(&opened.engine, home, &TurnPool::default())?;
    let closed = active
        .into_iter()
        .filter(|seat| !open.contains(seat))
        .collect();
    Ok(Settled { closed, open })
}

fn active_seat_ids(engine: &Engine<SqliteTrailStore, ManualClock>) -> Vec<SeatId> {
    engine
        .seats()
        .iter()
        .filter(|(_, record)| record.as_active().is_some())
        .map(|(id, _)| id.clone())
        .collect()
}

fn today() -> Result<String, String> {
    let now = format_utc_iso(mint_clock_power()?.now_utc_ms().as_i64());
    now.split_once('T')
        .map(|(date, _)| date.to_owned())
        .ok_or_else(|| format!("HOME_ERROR: unexpected UTC time {now}"))
}

fn say(out: &mut impl Write, line: &str) -> Result<(), String> {
    writeln!(out, "{line}").map_err(|e| e.to_string())
}

fn seats_open(instance: &str, open: &[SeatId]) -> Refusal {
    let seats: Vec<&str> = open.iter().map(SeatId::as_str).collect();
    cli_refusal(
        "RETIRE_SEATS_OPEN",
        format!(
            "seats {} of {instance} are still open, so {instance} stays paused and registered",
            seats.join(", ")
        ),
        format!("Fix the runner end shown above and run telar retire {instance} again."),
    )
}

fn home_overlap(home: &InstallationHome, kept: Option<&Path>) -> Refusal {
    let instance = &home.name;
    let config = home.config_dir.display();
    let problem = kept.map_or_else(
        || String::from("is reached through a symlink"),
        |kept| format!("holds {}, which retire keeps", kept.display()),
    );
    cli_refusal(
        "RETIRE_HOME_OVERLAP",
        format!("the config home {config} of {instance} {problem}, so {instance} stays registered"),
        format!(
            "Keep XDG_CONFIG_HOME apart from XDG_DATA_HOME, XDG_STATE_HOME and the config checkout, make {config} a real directory, then run telar retire {instance} again."
        ),
    )
}

fn unknown_instance(instance: &str) -> Refusal {
    cli_refusal(
        "UNKNOWN_INSTANCE",
        format!("instance {instance} has no home on this machine"),
        "Run telar check --all to list the registered instances.",
    )
}

fn home_refusal(msg: String) -> String {
    render_refusal(&cli_refusal(
        "HOME_ERROR",
        msg,
        "Check HOME and the XDG directories.",
    ))
}
