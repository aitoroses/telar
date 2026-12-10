use super::Streams;
use super::args::Format;
use super::context::Context;
use super::home::{CliEnv, InstallationHome, RegisteredEntry, TRAIL_FILE, Terminal, files_for_dir};
use super::query::open_readonly_store;
use super::refusal::cli_refusal;
use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;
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

pub trait WatchSource {
    fn wait_change(&mut self) -> Result<bool, Refusal>;

    fn trail_seq(&mut self) -> Vec<Option<u64>> {
        Vec::new()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WatchEnv {
    pub cwd: PathBuf,
    pub xdg_config: PathBuf,
    pub xdg_data: PathBuf,
    pub xdg_state: PathBuf,
    pub seat: Option<String>,
}

impl WatchEnv {
    pub(super) fn into_cli_env(self) -> CliEnv {
        CliEnv {
            xdg_config_home: Some(self.xdg_config.to_string_lossy().into_owned()),
            xdg_data_home: Some(self.xdg_data.to_string_lossy().into_owned()),
            xdg_state_home: Some(self.xdg_state.to_string_lossy().into_owned()),
            telar_seat: self.seat,
            cwd: Some(self.cwd),
            ..CliEnv::default()
        }
    }
}

pub(super) struct WatchHandle {
    watcher: FileWatcher,
    pending_state: Vec<PendingState>,
    homes: Vec<InstallationHome>,
}

impl WatchSource for WatchHandle {
    fn wait_change(&mut self) -> Result<bool, Refusal> {
        if self.watcher.recv().is_err() {
            return Ok(false);
        }
        while self.watcher.try_recv().is_some() {}
        attach_pending_state(self)?;
        Ok(true)
    }

    fn trail_seq(&mut self) -> Vec<Option<u64>> {
        self.homes.iter().map(read_trail_last_seq).collect()
    }
}

fn read_trail_last_seq(home: &InstallationHome) -> Option<u64> {
    let store = open_readonly_store(home).ok()?;
    store.last_seq().ok()
}

struct PendingState {
    home: InstallationHome,
    rel: &'static str,
}

const STATE_WATCH_SUBDIRS: &[&str] = &["turns", "seats"];

pub(super) fn open_context_watcher(
    cli_env: &CliEnv,
    state: StateWatch,
) -> Result<Option<WatchHandle>, Refusal> {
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

pub(super) fn open_watcher(targets: &[WatchTarget<'_>]) -> Result<Option<WatchHandle>, Refusal> {
    let mut watcher: Option<FileWatcher> = None;
    let mut pending_state = Vec::new();
    let mut homes = Vec::new();
    for target in targets {
        let share = target
            .home
            .share_files()
            .map_err(|msg| cli_refusal("TRAIL_ERROR", msg, "Check the installation home."))?;
        match attach_trail(&mut watcher, &share, &target.home.name) {
            Ok(()) => homes.push(target.home.clone()),
            Err(_) if targets.len() > 1 => continue,
            Err(refusal) => return Err(refusal),
        }
        if target.state == StateWatch::TrailAndState
            && let Some(existing) = &mut watcher
        {
            attach_state_watches(existing, target.home, &mut pending_state)?;
        }
    }
    Ok(watcher.map(|w| WatchHandle {
        watcher: w,
        pending_state,
        homes,
    }))
}

fn watch_state_rel(
    watcher: &mut FileWatcher,
    home: &InstallationHome,
    rel: &'static str,
) -> Result<bool, Refusal> {
    let state_files = home.state_files().map_err(|msg| {
        cli_refusal(
            "TRAIL_ERROR",
            msg,
            "Check the installation state directory.",
        )
    })?;
    let subdirs = if rel == "." { STATE_WATCH_SUBDIRS } else { &[] };
    match watcher.add_dir_json(&state_files, rel, subdirs) {
        Ok(()) => Ok(true),
        Err(FilesError::NotFound { .. }) => Ok(false),
        Err(err) => Err(cli_refusal(
            "TRAIL_ERROR",
            format!("cannot watch state {rel:?} for {}: {err}", home.name),
            "Check permissions and watcher limits on the state directory.",
        )),
    }
}

fn attach_state_watches(
    watcher: &mut FileWatcher,
    home: &InstallationHome,
    pending: &mut Vec<PendingState>,
) -> Result<(), Refusal> {
    let mut root_missing = false;
    for rel in [".", "turns", "seats"] {
        if !watch_state_rel(watcher, home, rel)? {
            if rel == "." {
                root_missing = true;
            }
            pending.push(PendingState {
                home: home.clone(),
                rel,
            });
        }
    }
    if root_missing
        && let Some(parent) = home.state_dir.parent()
        && let Ok(parent_files) = files_for_dir(parent)
        && let Some(leaf) = home.state_dir.file_name().and_then(|n| n.to_str())
    {
        match watcher.add_dir_json(&parent_files, ".", &[leaf]) {
            Ok(()) | Err(FilesError::NotFound { .. }) => {}
            Err(err) => {
                return Err(cli_refusal(
                    "TRAIL_ERROR",
                    format!("cannot watch state parent for {}: {err}", home.name),
                    "Check permissions and watcher limits on the state directory.",
                ));
            }
        }
    }
    Ok(())
}

fn attach_pending_state(handle: &mut WatchHandle) -> Result<(), Refusal> {
    if handle.pending_state.is_empty() {
        return Ok(());
    }
    let mut still_pending = Vec::new();
    for item in handle.pending_state.drain(..) {
        if !watch_state_rel(&mut handle.watcher, &item.home, item.rel)? {
            still_pending.push(item);
        }
    }
    handle.pending_state = still_pending;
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
    watcher: Option<WatchHandle>,
    format: Format,
    terminal: &Terminal,
    streams: &mut Streams<'_, O, E>,
    render: impl FnMut(&mut E) -> io::Result<Result<WatchFrame, Refusal>>,
) -> io::Result<ExitCode> {
    run_loop_with(watcher, format, terminal, streams, render)
}

fn render_stable<S: WatchSource, E: Write>(
    source: Option<&mut S>,
    err: &mut E,
    render: &mut impl FnMut(&mut E) -> io::Result<Result<WatchFrame, Refusal>>,
) -> io::Result<Result<WatchFrame, Refusal>> {
    let Some(source) = source else {
        return render(err);
    };
    loop {
        let before = source.trail_seq();
        let frame = match render(err)? {
            Ok(frame) => frame,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let after = source.trail_seq();
        if before == after {
            return Ok(Ok(frame));
        }
    }
}

pub(super) fn run_loop_with<S: WatchSource, O: Write, E: Write>(
    mut source: Option<S>,
    format: Format,
    terminal: &Terminal,
    streams: &mut Streams<'_, O, E>,
    mut render: impl FnMut(&mut E) -> io::Result<Result<WatchFrame, Refusal>>,
) -> io::Result<ExitCode> {
    let first = match render_stable(source.as_mut(), streams.err, &mut render)? {
        Ok(frame) => frame,
        Err(refusal) => return streams.refused(&refusal),
    };
    if !write_frame(&first.output, format, terminal, streams.out)? {
        return Ok(ExitCode::SUCCESS);
    }
    if first.flow == WatchFlow::Done {
        return Ok(ExitCode::SUCCESS);
    }
    let Some(mut source) = source else {
        return Ok(ExitCode::SUCCESS);
    };
    let mut last_key = first.key;
    loop {
        match source.wait_change() {
            Ok(true) => {}
            Ok(false) => return Ok(ExitCode::SUCCESS),
            Err(refusal) => return streams.refused(&refusal),
        }
        let frame = match render_stable(Some(&mut source), streams.err, &mut render)? {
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
    for row in &mut normalized.idle {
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
