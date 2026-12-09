use super::Streams;
use super::args::Format;
use super::context::Context;
use super::home::{CliEnv, InstallationHome, RegisteredEntry, TRAIL_FILE, Terminal};
use super::refusal::cli_refusal;
use std::io::{self, ErrorKind, Write};
use telar_core::case::Refusal;
use telar_powers::files::{FileWatcher, FilesError, FilesPower};
use telar_powers::process::ExitCode;
use telar_view::doc::{CaseDoc, CasesDoc, StatusDoc, StoryDoc};

const CLEAR_HOME: &[u8] = b"\x1b[2J\x1b[H";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WatchMode {
    Once,
    Watch,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StateWatch {
    TrailOnly,
    TrailAndState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WatchFlow {
    Continue,
    Done,
}

pub(super) struct WatchTarget<'a> {
    pub home: &'a InstallationHome,
    pub state: StateWatch,
}

pub(super) struct WatchFrame {
    pub key: String,
    pub output: Vec<u8>,
    pub flow: WatchFlow,
}

pub(super) fn open_context_watcher(
    cli_env: &CliEnv,
    state: StateWatch,
) -> Result<Option<FileWatcher>, Refusal> {
    let homes = match Context::resolve(cli_env) {
        Ok(ctx) => vec![ctx.home(cli_env)?],
        Err(r)
            if r.code() == "NO_INSTANCE"
                && cli_env.explicit_instance.is_none()
                && cli_env.telar_seat.is_none() =>
        {
            let entries = InstallationHome::list_registered(cli_env).map_err(|msg| {
                cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories.")
            })?;
            let valid: Vec<InstallationHome> = entries
                .into_iter()
                .filter_map(|e| match e {
                    RegisteredEntry::Valid(reg) => Some(reg.home),
                    RegisteredEntry::Invalid { .. } => None,
                })
                .collect();
            if valid.is_empty() {
                return Err(r);
            }
            valid
        }
        Err(r) => return Err(r),
    };
    let targets: Vec<WatchTarget<'_>> = homes
        .iter()
        .map(|home| WatchTarget { home, state })
        .collect();
    open_watcher(&targets)
}

pub(super) fn open_watcher(targets: &[WatchTarget<'_>]) -> Result<Option<FileWatcher>, Refusal> {
    let mut watcher: Option<FileWatcher> = None;
    for target in targets {
        let share = target
            .home
            .share_files()
            .map_err(|msg| cli_refusal("TRAIL_ERROR", msg, "Check the installation home."))?;
        match attach_trail(&mut watcher, &share, &target.home.name) {
            Ok(()) => {}
            Err(_) if targets.len() > 1 => continue,
            Err(refusal) => return Err(refusal),
        }
        if target.state == StateWatch::TrailAndState
            && let Some(existing) = &mut watcher
        {
            attach_state_watches(existing, target.home)?;
        }
    }
    Ok(watcher)
}

fn attach_state_watches(watcher: &mut FileWatcher, home: &InstallationHome) -> Result<(), Refusal> {
    let state_files = home.state_files().map_err(|msg| {
        cli_refusal(
            "TRAIL_ERROR",
            msg,
            "Check the installation state directory.",
        )
    })?;
    for rel in [".", "turns", "seats"] {
        match watcher.add_dir_json(&state_files, rel) {
            Ok(()) | Err(FilesError::NotFound { .. }) => {}
            Err(err) => {
                return Err(cli_refusal(
                    "TRAIL_ERROR",
                    format!("cannot watch state {rel:?} for {}: {err}", home.name),
                    "Check permissions and watcher limits on the state directory.",
                ));
            }
        }
    }
    Ok(())
}

fn attach_trail(
    watcher: &mut Option<FileWatcher>,
    share: &FilesPower,
    instance: &str,
) -> Result<(), Refusal> {
    let map_err = |err: FilesError| {
        cli_refusal(
            "TRAIL_ERROR",
            format!("cannot watch trail for {instance}: {err}"),
            "Run telar host once to create the trail.",
        )
    };
    match watcher {
        None => *watcher = Some(share.watch(TRAIL_FILE).map_err(map_err)?),
        Some(existing) => existing.add(share, TRAIL_FILE).map_err(map_err)?,
    }
    Ok(())
}

pub(super) fn run_loop<O: Write, E: Write>(
    watcher: Option<FileWatcher>,
    format: Format,
    terminal: &Terminal,
    streams: &mut Streams<'_, O, E>,
    mut render: impl FnMut(&mut E) -> io::Result<Result<WatchFrame, Refusal>>,
) -> io::Result<ExitCode> {
    let first = match render(streams.err)? {
        Ok(frame) => frame,
        Err(refusal) => return streams.refused(&refusal),
    };
    if !write_frame(&first.output, format, terminal, streams.out)? {
        return Ok(ExitCode::SUCCESS);
    }
    if first.flow == WatchFlow::Done {
        return Ok(ExitCode::SUCCESS);
    }
    let Some(watcher) = watcher else {
        return Ok(ExitCode::SUCCESS);
    };
    let mut last_key = first.key;
    loop {
        if watcher.recv().is_err() {
            return Ok(ExitCode::SUCCESS);
        }
        while watcher.try_recv().is_some() {}
        let frame = match render(streams.err)? {
            Ok(frame) => frame,
            Err(refusal) => return streams.refused(&refusal),
        };
        if frame.key != last_key {
            if !write_frame(&frame.output, format, terminal, streams.out)? {
                return Ok(ExitCode::SUCCESS);
            }
            last_key = frame.key;
        }
        if frame.flow == WatchFlow::Done {
            return Ok(ExitCode::SUCCESS);
        }
    }
}

fn write_frame(
    bytes: &[u8],
    format: Format,
    terminal: &Terminal,
    out: &mut impl Write,
) -> io::Result<bool> {
    if format == Format::Text && terminal.tty && !write_or_broken_pipe(out, CLEAR_HOME)? {
        return Ok(false);
    }
    if !write_or_broken_pipe(out, bytes)? {
        return Ok(false);
    }
    match out.flush() {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::BrokenPipe => Ok(false),
        Err(err) => Err(err),
    }
}

fn write_or_broken_pipe(out: &mut impl Write, bytes: &[u8]) -> io::Result<bool> {
    match out.write_all(bytes) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::BrokenPipe => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) fn status_key(doc: &StatusDoc) -> io::Result<String> {
    let mut normalized = doc.clone();
    for inst in &mut normalized.instances {
        inst.last_pass_at = None;
        inst.last_pass_age_ms = None;
    }
    for row in normalized
        .your_turn
        .iter_mut()
        .chain(normalized.running.iter_mut())
    {
        row.age_ms = 0;
    }
    for row in &mut normalized.stuck {
        row.age_ms = 0;
    }
    for row in &mut normalized.waiting {
        row.age_ms = 0;
    }
    serde_json::to_string(&normalized).map_err(io::Error::other)
}

pub(super) fn cases_key(doc: &CasesDoc) -> io::Result<String> {
    let mut normalized = doc.clone();
    for row in &mut normalized.rows {
        row.age_ms = 0;
    }
    serde_json::to_string(&normalized).map_err(io::Error::other)
}

pub(super) fn case_key(doc: &CaseDoc) -> io::Result<String> {
    let mut normalized = doc.clone();
    for item in &mut normalized.time {
        item.duration_ms = 0;
    }
    serde_json::to_string(&normalized).map_err(io::Error::other)
}

pub(super) fn story_key(doc: &StoryDoc) -> io::Result<String> {
    serde_json::to_string(doc).map_err(io::Error::other)
}
