use super::Streams;
use super::args::Format;
use super::context::Context;
use super::disk::is_managed_seat_temp_descendant;
use super::home::{CliEnv, InstallationHome, RegisteredEntry, TRAIL_FILE, Terminal, files_for_dir};
use super::query::open_readonly_store;
use super::refusal::cli_refusal;
use core::time::Duration;
use std::io::{self, ErrorKind, Write};
use std::path::PathBuf;
use telar_core::case::Refusal;
use telar_powers::files::{FileWatcher, FilesError, FilesPower, WatchChange};
use telar_powers::process::ExitCode;
use telar_store::sqlite::SqliteTrailStore;
use telar_view::doc::{CaseDoc, CasesDoc, StatusDiskDoc, StatusDoc, StoryDoc};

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
    FullTrees,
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

struct TrailProbe {
    home: InstallationHome,
    store: Option<SqliteTrailStore>,
    last_state: Option<(i64, u64)>,
}

impl TrailProbe {
    fn open(home: InstallationHome) -> Self {
        let store = open_readonly_store(&home).ok();
        let last_state = store.as_ref().and_then(|s| s.watch_state().ok());
        Self {
            home,
            store,
            last_state,
        }
    }

    fn sample(&mut self) -> Option<(i64, u64)> {
        if !self.home.has_trail() {
            self.store = None;
            return None;
        }
        if self.store.is_none() {
            self.store = open_readonly_store(&self.home).ok();
        }
        self.store.as_ref()?.watch_state().ok()
    }

    fn read_seq(&mut self) -> Option<u64> {
        let sampled = self.sample();
        self.last_state = sampled;
        sampled.map(|(_, seq)| seq)
    }

    fn has_changed(&mut self) -> bool {
        let sampled = self.sample();
        let changed = match (sampled, self.last_state) {
            (Some(now), Some(prev)) => now != prev,
            (None | Some(_), None) | (None, Some(_)) => true,
        };
        self.last_state = sampled;
        changed
    }
}

pub(super) struct WatchHandle {
    watcher: FileWatcher,
    pending_state: Vec<PendingState>,
    probes: Vec<TrailProbe>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BurstKind {
    CloseWriteOnly,
    Other,
}

const MAX_BURST_DRAIN: usize = 64;

fn watch_runtime_refusal(err: &FilesError) -> Refusal {
    cli_refusal(
        "TRAIL_ERROR",
        format!("file watcher failed: {err}"),
        "Restart telar status --watch and check permissions and watcher limits.",
    )
}

impl WatchHandle {
    fn any_trail_changed(&mut self) -> bool {
        let mut changed = false;
        for probe in &mut self.probes {
            if probe.has_changed() {
                changed = true;
            }
        }
        changed
    }

    fn apply_burst(&mut self, kind: BurstKind) -> Result<bool, Refusal> {
        attach_pending_state(self)?;
        Ok(kind == BurstKind::Other || self.any_trail_changed())
    }

    fn process_burst(&mut self, first: WatchChange) -> Result<bool, Refusal> {
        let mut kind = if first == WatchChange::FileCloseWrite {
            BurstKind::CloseWriteOnly
        } else {
            BurstKind::Other
        };
        for _ in 0..MAX_BURST_DRAIN {
            let next = self
                .watcher
                .recv_timeout(Duration::ZERO)
                .map_err(|err| watch_runtime_refusal(&err))?;
            let Some(change) = next else {
                break;
            };
            if change != WatchChange::FileCloseWrite {
                kind = BurstKind::Other;
            }
        }
        self.apply_burst(kind)
    }
}

impl WatchSource for WatchHandle {
    fn wait_change(&mut self) -> Result<bool, Refusal> {
        loop {
            let first = self
                .watcher
                .recv()
                .map_err(|err| watch_runtime_refusal(&err))?;
            if self.process_burst(first)? {
                return Ok(true);
            }
        }
    }

    fn trail_seq(&mut self) -> Vec<Option<u64>> {
        self.probes.iter_mut().map(TrailProbe::read_seq).collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingKind {
    StateJson,
    StateTree,
}

struct PendingState {
    home: InstallationHome,
    rel: &'static str,
    kind: PendingKind,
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
    let mut probes = Vec::new();
    for target in targets {
        let share = target
            .home
            .share_files()
            .map_err(|msg| cli_refusal("TRAIL_ERROR", msg, "Check the installation home."))?;
        match attach_trail(&mut watcher, &share, &target.home.name) {
            Ok(()) => probes.push(TrailProbe::open(target.home.clone())),
            Err(_) if targets.len() > 1 => continue,
            Err(refusal) => return Err(refusal),
        }
        if matches!(
            target.state,
            StateWatch::TrailAndState | StateWatch::FullTrees
        ) && let Some(existing) = &mut watcher
        {
            attach_state_watches(existing, target.home, &mut pending_state)?;
        }
        if target.state == StateWatch::FullTrees
            && let Some(existing) = &mut watcher
        {
            attach_disk_watches(existing, &share, target.home, &mut pending_state)?;
        }
    }
    Ok(watcher.map(|w| WatchHandle {
        watcher: w,
        pending_state,
        probes,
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

fn attach_disk_watches(
    watcher: &mut FileWatcher,
    share: &FilesPower,
    home: &InstallationHome,
    pending: &mut Vec<PendingState>,
) -> Result<(), Refusal> {
    if let Err(err) = watcher.add_tree(share, ".")
        && !matches!(err, FilesError::NotFound { .. })
    {
        return Err(cli_refusal(
            "TRAIL_ERROR",
            format!("cannot watch share directory for {}: {err}", home.name),
            "Check permissions and watcher limits on the share directory.",
        ));
    }
    if !watch_state_tree(watcher, home)? {
        pending.push(PendingState {
            home: home.clone(),
            rel: ".",
            kind: PendingKind::StateTree,
        });
    }
    Ok(())
}

fn watch_state_tree(watcher: &mut FileWatcher, home: &InstallationHome) -> Result<bool, Refusal> {
    let state_files = home.state_files().map_err(|msg| {
        cli_refusal(
            "TRAIL_ERROR",
            msg,
            "Check the installation state directory.",
        )
    })?;
    match watcher.add_tree_with_denied_policy(&state_files, ".", is_managed_seat_temp_descendant) {
        Ok(()) => Ok(true),
        Err(FilesError::NotFound { .. }) => Ok(false),
        Err(err) => Err(cli_refusal(
            "TRAIL_ERROR",
            format!("cannot watch state tree for {}: {err}", home.name),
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
                kind: PendingKind::StateJson,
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
        let attached = match item.kind {
            PendingKind::StateJson => watch_state_rel(&mut handle.watcher, &item.home, item.rel)?,
            PendingKind::StateTree => watch_state_tree(&mut handle.watcher, &item.home)?,
        };
        if !attached {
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
        let has_measured_disk = inst.disk.is_some();
        match &mut inst.disk {
            Some(StatusDiskDoc::Disk(disk)) => {
                disk.total_bytes = 0;
                disk.share_bytes = 0;
                disk.state_bytes = 0;
            }
            Some(StatusDiskDoc::DiskLowerBound(lb)) => {
                lb.total_bytes_at_least = 0;
                lb.share_bytes = 0;
                lb.state_bytes_at_least = 0;
            }
            None => {}
        }
        if has_measured_disk && let Some(checks) = &mut inst.checks {
            for check in checks.iter_mut().filter(|check| check.name == "disk") {
                check.detail = None;
            }
        }
    }
    for row in &mut normalized.your_turn {
        row.age_ms = 0;
    }
    for row in &mut normalized.running {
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

#[cfg(test)]
mod tests {
    use super::{
        BurstKind, StateWatch, WatchFlow, WatchFrame, WatchHandle, WatchSource, WatchTarget,
        open_watcher, run_loop_with, status_key,
    };
    use crate::cli::lib::Streams;
    use crate::cli::lib::args::Format;
    use crate::cli::lib::home::{InstallationHome, TRAIL_FILE, Terminal};
    use crate::cli::lib::query::open_readonly_store;
    use core::str;
    use std::fs;
    use telar_core::case::Refusal;
    use telar_core::world::{GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_powers::process::ExitCode;
    use telar_store::sqlite::SqliteTrailStore;
    use telar_view::doc::{
        DiskLowerBoundDoc, DiskUsageDoc, InstanceSelection, LowerBoundOverBudget, StatusCheckDoc,
        StatusDiskDoc, StatusDoc, StatusInstanceDoc,
    };

    fn open_rw_trail(home: &InstallationHome) -> SqliteTrailStore {
        fs::create_dir_all(&home.share_dir).unwrap();
        let kind = PowerKind::Files {
            root: home.share_dir.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let files = FilesPower::from_grant(grant).unwrap();
        let db = files.open_sqlite(TRAIL_FILE).unwrap();
        SqliteTrailStore::open_granted(db).unwrap()
    }

    #[test]
    fn idle_wal_writer_and_ro_reader_closes_do_not_trigger_probe_change() {
        let dir = telar_scratch::scratch("watch-idle-wal").unwrap();
        let home = InstallationHome {
            name: String::from("idle"),
            config_dir: dir.join("cfg"),
            share_dir: dir.join("share"),
            state_dir: dir.join("state"),
        };
        let writer = open_rw_trail(&home);
        writer
            .handle()
            .execute_batch("INSERT INTO spec_artifacts (cases_hash, canonical_json, stored_at_ms) VALUES ('h0', '{}', 1)")
            .unwrap();

        let target = [WatchTarget {
            home: &home,
            state: StateWatch::TrailOnly,
        }];
        let mut handle = open_watcher(&target).unwrap().unwrap();
        assert!(!handle.apply_burst(BurstKind::CloseWriteOnly).unwrap());

        for _ in 0..3 {
            let reader = open_readonly_store(&home).unwrap();
            let (_, seq) = reader.watch_state().unwrap();
            assert_eq!(seq, 0);
            drop(reader);
            assert!(!handle.apply_burst(BurstKind::CloseWriteOnly).unwrap());
        }

        let initial_state = handle.probes[0].last_state;
        writer
            .handle()
            .execute_batch("INSERT INTO spec_artifacts (cases_hash, canonical_json, stored_at_ms) VALUES ('h1', '{}', 2)")
            .unwrap();
        assert!(handle.apply_burst(BurstKind::CloseWriteOnly).unwrap());
        assert_ne!(handle.probes[0].last_state, initial_state);
        assert!(!handle.apply_burst(BurstKind::CloseWriteOnly).unwrap());
        assert!(handle.apply_burst(BurstKind::Other).unwrap());
        drop(writer);
    }

    fn insert_fact(writer: &SqliteTrailStore, id: &str, at_ms: i64) {
        let sql = format!(
            "INSERT INTO facts (batch_id, id, at_ms, kind, case_id, spec_version, source, ref, method, payload) VALUES ('b-{id}', '{id}', {at_ms}, 'case-opened', 'c-000001', 'h0', 'host', NULL, 'direct', '{{}}')"
        );
        writer.handle().execute_batch(&sql).unwrap();
    }

    struct LateTrailSource<'a> {
        home: &'a InstallationHome,
        handle: WatchHandle,
        writer: Option<SqliteTrailStore>,
        step: u8,
        probe_acquired: &'a mut bool,
    }

    fn seed_late_trail(home: &InstallationHome) -> SqliteTrailStore {
        let writer = open_rw_trail(home);
        writer
            .handle()
            .execute_batch("INSERT INTO spec_artifacts (cases_hash, canonical_json, stored_at_ms) VALUES ('h0', '{}', 1)")
            .unwrap();
        insert_fact(&writer, "f-000001", 1);
        writer
    }

    fn render_seq_frame(home: &InstallationHome) -> WatchFrame {
        let seq = open_readonly_store(home)
            .ok()
            .and_then(|s| s.watch_state().ok())
            .map(|(_, seq)| seq);
        let line = seq.map_or_else(
            || String::from("{\"seq\":null}\n"),
            |n| format!("{{\"seq\":{n}}}\n"),
        );
        WatchFrame {
            key: line.clone(),
            output: line.into_bytes(),
            flow: WatchFlow::Continue,
        }
    }

    impl LateTrailSource<'_> {
        fn create_and_commit_first(&mut self) -> Result<bool, Refusal> {
            self.writer = Some(seed_late_trail(self.home));
            let woke = self.handle.apply_burst(BurstKind::CloseWriteOnly)?;
            *self.probe_acquired = self.handle.probes[0].store.is_some();
            Ok(woke)
        }

        fn commit_second(&mut self) -> Result<bool, Refusal> {
            if let Some(writer) = &self.writer {
                insert_fact(writer, "f-000002", 2);
            }
            self.handle.apply_burst(BurstKind::CloseWriteOnly)
        }
    }

    impl WatchSource for LateTrailSource<'_> {
        fn wait_change(&mut self) -> Result<bool, Refusal> {
            let cur = self.step;
            self.step = self.step.saturating_add(1);
            match cur {
                0 => self.create_and_commit_first(),
                1 => self.commit_second(),
                _ => Ok(false),
            }
        }

        fn trail_seq(&mut self) -> Vec<Option<u64>> {
            self.handle.trail_seq()
        }
    }

    #[test]
    fn watch_started_before_trail_exists_acquires_probe_and_emits_committed_frame() {
        let dir = telar_scratch::scratch("watch-late-trail").unwrap();
        let home = InstallationHome {
            name: String::from("late"),
            config_dir: dir.join("cfg"),
            share_dir: dir.join("share"),
            state_dir: dir.join("state"),
        };
        fs::create_dir_all(&home.share_dir).unwrap();
        let target = [WatchTarget {
            home: &home,
            state: StateWatch::TrailOnly,
        }];
        let mut handle = open_watcher(&target).unwrap().unwrap();
        assert!(handle.probes[0].store.is_none());
        assert_eq!(handle.trail_seq(), vec![None]);

        let mut probe_acquired = false;
        let source = LateTrailSource {
            home: &home,
            handle,
            writer: None,
            step: 0,
            probe_acquired: &mut probe_acquired,
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams::new(&mut out, &mut err, Format::Json);
        let code = run_loop_with(
            Some(source),
            Format::Json,
            &Terminal::default(),
            &mut streams,
            |_err| Ok(Ok(render_seq_frame(&home))),
        )
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        assert!(probe_acquired);
        let lines: Vec<&str> = str::from_utf8(&out).unwrap().lines().collect();
        assert_eq!(lines, vec!["{\"seq\":null}", "{\"seq\":1}", "{\"seq\":2}"]);
    }

    fn status_doc_for_key(disk: Option<StatusDiskDoc>, disk_check: StatusCheckDoc) -> StatusDoc {
        StatusDoc {
            format: StatusDoc::FORMAT,
            multi_instance: false,
            instances: vec![StatusInstanceDoc {
                name: String::from("demo"),
                host: String::from("ok"),
                telar_version: None,
                cli_version: None,
                install_name: None,
                install_version: None,
                imports: Vec::new(),
                last_pass_at: None,
                last_pass_age_ms: None,
                hint: None,
                error: None,
                unobservable: Vec::new(),
                check_errors: Vec::new(),
                seat_key_errors: Vec::new(),
                runner_errors: Vec::new(),
                pinned: Vec::new(),
                rotated_seats: Vec::new(),
                held_seats: Vec::new(),
                checks: Some(vec![disk_check]),
                disk,
                inbox: Vec::new(),
            }],
            your_turn: Vec::new(),
            stuck: Vec::new(),
            running: Vec::new(),
            waiting: Vec::new(),
            idle: Vec::new(),
            since: None,
            next: Vec::new(),
            selection: InstanceSelection::Implicit,
        }
    }

    #[test]
    fn status_key_suppresses_measured_disk_check_detail_but_preserves_unverified_reason() {
        let chk = |ok, detail: &str| StatusCheckDoc {
            name: String::from("disk"),
            ok,
            detail: Some(detail.to_owned()),
        };
        let under_a = status_doc_for_key(
            Some(StatusDiskDoc::Disk(DiskUsageDoc {
                total_bytes: 1_000,
                share_bytes: 900,
                state_bytes: 100,
                budget_bytes: 1_000_000,
                over_budget: false,
            })),
            chk(true, "1.0 KiB / 976.6 KiB"),
        );
        let under_b = status_doc_for_key(
            Some(StatusDiskDoc::Disk(DiskUsageDoc {
                total_bytes: 100_000,
                share_bytes: 900,
                state_bytes: 99_100,
                budget_bytes: 1_000_000,
                over_budget: false,
            })),
            chk(true, "97.7 KiB / 976.6 KiB"),
        );
        let over = status_doc_for_key(
            Some(StatusDiskDoc::Disk(DiskUsageDoc {
                total_bytes: 2_000_000,
                share_bytes: 900,
                state_bytes: 1_999_100,
                budget_bytes: 1_000_000,
                over_budget: true,
            })),
            chk(false, "disk budget exceeded: 1.9 MiB / 976.6 KiB"),
        );
        assert_eq!(status_key(&under_a).unwrap(), status_key(&under_b).unwrap());
        assert_ne!(status_key(&under_a).unwrap(), status_key(&over).unwrap());

        let unverified_a = status_doc_for_key(None, chk(false, "disk budget unverified: lock"));
        let unverified_b = status_doc_for_key(None, chk(false, "disk budget unverified: missing"));
        assert_ne!(
            status_key(&unverified_a).unwrap(),
            status_key(&unverified_b).unwrap()
        );
    }

    #[test]
    fn status_key_tracks_disk_lower_bound_completeness_and_overage_transitions() {
        let chk = |ok, detail: &str| StatusCheckDoc {
            name: String::from("disk"),
            ok,
            detail: Some(detail.to_owned()),
        };
        let complete = |over_budget| {
            status_doc_for_key(
                Some(StatusDiskDoc::Disk(DiskUsageDoc {
                    total_bytes: 1_000,
                    share_bytes: 900,
                    state_bytes: 100,
                    budget_bytes: 1_000_000,
                    over_budget,
                })),
                chk(!over_budget, "1.0 KiB / 976.6 KiB"),
            )
        };
        let lower_bound = |total, over_budget, detail| {
            status_doc_for_key(
                Some(StatusDiskDoc::DiskLowerBound(DiskLowerBoundDoc {
                    total_bytes_at_least: total,
                    share_bytes: 900,
                    state_bytes_at_least: total - 900,
                    budget_bytes: 1_000_000,
                    over_budget,
                    reason: String::from("seat temporary data unreadable"),
                })),
                chk(false, detail),
            )
        };
        let lb_a = lower_bound(1_000, LowerBoundOverBudget::Unknown, "unverified: 1000 B");
        let lb_b = lower_bound(50_000, LowerBoundOverBudget::Unknown, "unverified: 50000 B");
        let lb_over = lower_bound(
            2_000_000,
            LowerBoundOverBudget::Proven,
            "exceeded: 2000000 B",
        );
        assert_eq!(status_key(&lb_a).unwrap(), status_key(&lb_b).unwrap());
        assert_ne!(
            status_key(&lb_a).unwrap(),
            status_key(&complete(false)).unwrap()
        );
        assert_ne!(status_key(&lb_a).unwrap(), status_key(&lb_over).unwrap());
        assert_ne!(
            status_key(&lb_over).unwrap(),
            status_key(&complete(true)).unwrap()
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watch_handle_fatal_error_surfaces_trail_error_refusal_instead_of_success() {
        let dir = telar_scratch::scratch("watch-fatal-refusal").unwrap();
        let home = InstallationHome {
            name: String::from("fatal"),
            config_dir: dir.join("cfg"),
            share_dir: dir.join("share"),
            state_dir: dir.join("state"),
        };
        let _writer = open_rw_trail(&home);
        fs::create_dir_all(&home.state_dir).unwrap();
        let target = [WatchTarget {
            home: &home,
            state: StateWatch::FullTrees,
        }];
        let handle = open_watcher(&target).unwrap().unwrap();
        fs::remove_dir_all(&home.state_dir).unwrap();

        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut streams = Streams::new(&mut out, &mut err, Format::Json);
        let code = run_loop_with(
            Some(handle),
            Format::Json,
            &Terminal::default(),
            &mut streams,
            |_err| {
                Ok(Ok(WatchFrame {
                    key: String::from("k1"),
                    output: b"{\"frame\":1}\n".to_vec(),
                    flow: WatchFlow::Continue,
                }))
            },
        )
        .unwrap();
        assert_eq!(code, ExitCode::FAILURE);
        let text = str::from_utf8(&out).unwrap();
        assert!(text.contains("TRAIL_ERROR"), "{text}");
    }
}
