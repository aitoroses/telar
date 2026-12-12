use super::Streams;
use super::args::Format;
use super::ask::open_inbox_from_trail;
use super::case_moves::pinned_rows;
use super::case_view::{emit, layout, now};
use super::context::{Context, authorize_cross_instance};
use super::draft::{TrailMode, close_plugins, open_trail_from};
use super::home::{
    CliEnv, ErrorRecord, GateFaultMap, HostLastError, InstallationHome, LastPassRecord, PauseState,
    RUNNER_FAILURE_STUCK_PASSES, RegisteredEntry, RegisteredInstance, RunnerErrorRecord,
    SEAT_KEY_ERRORS, WaitingCheckMap, awaited_check_key, combine_gate_faults, same_dir,
    seat_key_error_key, transient_gate_errors,
};
use super::installation::locked_hashes;
use super::plugins::InstallationSource;
use super::refusal::cli_refusal;
use super::seat_identity::{is_manual_seat, merged_seat_holder};
use super::show::{
    StuckDetail, append_missing_note, stranded_map_with_detail, transient_retry_note,
    waiting_check_note,
};
use super::watch::{
    StateWatch, WatchEnv, WatchFlow, WatchFrame, WatchMode, WatchSource, WatchTarget, open_watcher,
    run_loop, run_loop_with, status_key,
};
use super::your_turn::your_turn_case_kind;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;
use telar_core::case::{CasePhase, CaseProgress, Engine, MissingNeed, Refusal};
use telar_core::protocol::{CaseId, RoleName, data_map_to_value};
use telar_core::seat::{SeatId, SeatKey, SeatRecord};
use telar_core::world::{ManualClock, TimestampMs};
use telar_powers::process::ExitCode;
use telar_std::host::{
    CaseSeatStatus, CaseStatus, RunnerState, StuckReason, TurnRecord, classify_case_status,
    holder_rotations, seat_held_surface,
};
use telar_store::sqlite::SqliteTrailStore;
use telar_view::build::{
    DiskUsageInput, StatusCaseInput, StatusCaseKind, StatusInputs, StatusInstanceInput,
    StatusSinceInput, case_title_with_spec, format_missing_need_with, parse_since, status,
};
use telar_view::doc::{
    StatusCheckDoc, StatusCheckErrorDoc, StatusDoc, StatusErrorDoc, StatusHeldDoc,
    StatusInboxItemDoc, StatusPinnedDoc, StatusRotatedDoc, StatusRunnerErrorDoc,
    StatusSeatKeyErrorDoc, StatusUnobservableDoc,
};
use telar_view::render::{self, format_bytes};

type TrailEngine = Engine<SqliteTrailStore, ManualClock>;

const STOPPED_HOST_HINT: &str = "No telar host is running. Start it with `telar host`, or run it under launchd, systemd, or cron (see docs/reference/host.md).";
const STALE_PASS_MS: i64 = 300_000;
const ONBOARDING_LINE: &str = "no instance is registered; start with telar init <installation>";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum StatusScope {
    Single,
    All,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckMode {
    Normal,
    Check,
}

#[derive(Clone)]
pub(super) struct StatusCmd {
    pub scope: StatusScope,
    pub since_raw: Option<String>,
    pub check: CheckMode,
    pub watch: WatchMode,
    pub format: Format,
}

type ParsedSince = (String, TimestampMs);

#[derive(Clone, Copy, PartialEq, Eq)]
enum LockState {
    Held,
    Free,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrailHealth {
    Ok,
    Error,
}

#[derive(Default)]
struct SinceCounts {
    opened: usize,
    closed: usize,
    cancelled: usize,
}

struct HostProbe {
    host: &'static str,
    last_pass: Option<LastPassRecord>,
    error: Option<StatusErrorDoc>,
}

struct TrailInspect {
    install_name: Option<String>,
    cases: Vec<StatusCaseInput>,
    unobservable: Vec<StatusUnobservableDoc>,
    check_errors: Vec<StatusCheckErrorDoc>,
    seat_key_errors: Vec<StatusSeatKeyErrorDoc>,
    runner_errors: Vec<StatusRunnerErrorDoc>,
    pinned: Vec<StatusPinnedDoc>,
    rotated_seats: Vec<StatusRotatedDoc>,
    inbox: Vec<StatusInboxItemDoc>,
    held_seats: Vec<StatusHeldDoc>,
    has_waiting_work: bool,
}

pub(super) fn cmd_bare<O: Write, E: Write>(
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    match Context::resolve(cli_env) {
        Ok(_) => {
            let cmd = StatusCmd {
                scope: StatusScope::Single,
                since_raw: None,
                check: CheckMode::Normal,
                watch: WatchMode::Once,
                format: Format::Text,
            };
            cmd_status(&cmd, cli_env, streams)
        }
        Err(refusal) if refusal.code() == "NO_INSTANCE" => {
            let entries = match InstallationHome::list_registered(cli_env) {
                Ok(entries) => entries,
                Err(msg) => {
                    return streams.refused(&cli_refusal(
                        "HOME_ERROR",
                        msg,
                        "Check HOME and the XDG directories.",
                    ));
                }
            };
            if entries.is_empty() {
                writeln!(streams.out, "{ONBOARDING_LINE}")?;
                return Ok(ExitCode::SUCCESS);
            }
            let cmd = StatusCmd {
                scope: StatusScope::All,
                since_raw: None,
                check: CheckMode::Normal,
                watch: WatchMode::Once,
                format: Format::Text,
            };
            cmd_status(&cmd, cli_env, streams)
        }
        Err(refusal) => streams.refused(&refusal),
    }
}

pub(super) fn cmd_status<O: Write, E: Write>(
    cmd: &StatusCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if cmd.watch == WatchMode::Watch {
        return watch_status(cmd, cli_env, streams);
    }
    let now = now();
    let since_opt = match parse_since_opt(cmd.since_raw.as_deref(), now) {
        Ok(opt) => opt,
        Err(refusal) => return streams.refused(&refusal),
    };
    let doc = match build_status_doc((cmd.scope, cmd.check), since_opt, now, cli_env, streams.err) {
        Ok(doc) => doc,
        Err(refusal) => return streams.refused(&refusal),
    };
    emit_status(&doc, cmd.format, now, cli_env, streams.out)?;
    if cmd.check == CheckMode::Check && has_check_failure(&doc) {
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}

fn watch_status<O: Write, E: Write>(
    cmd: &StatusCmd,
    cli_env: &CliEnv,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    if let Err(refusal) = parse_since_opt(cmd.since_raw.as_deref(), now()) {
        return streams.refused(&refusal);
    }
    let entries = match resolve_entries(cmd.scope, cli_env) {
        Ok(entries) => entries,
        Err(refusal) => return streams.refused(&refusal),
    };
    let targets: Vec<WatchTarget<'_>> = entries
        .iter()
        .filter_map(|entry| match entry {
            RegisteredEntry::Valid(reg) => Some(WatchTarget {
                home: &reg.home,
                state: StateWatch::FullTrees,
            }),
            RegisteredEntry::Invalid { .. } => None,
        })
        .collect();
    let watcher = match open_watcher(&targets) {
        Ok(watcher) => watcher,
        Err(refusal) => return streams.refused(&refusal),
    };
    run_loop(watcher, cmd.format, &cli_env.terminal, streams, |err| {
        render_status_frame(cmd, cli_env, err)
    })
}

pub fn watch_status_with_source<S: WatchSource, O: Write, E: Write>(
    env: WatchEnv,
    source: S,
    out: &mut O,
    err: &mut E,
) -> io::Result<ExitCode> {
    let cli_env = env.into_cli_env();
    let cmd = StatusCmd {
        scope: StatusScope::Single,
        since_raw: None,
        check: CheckMode::Normal,
        watch: WatchMode::Watch,
        format: Format::Json,
    };
    let mut streams = Streams::new(out, err, Format::Json);
    run_loop_with(
        Some(source),
        cmd.format,
        &cli_env.terminal,
        &mut streams,
        |err| render_status_frame(&cmd, &cli_env, err),
    )
}

fn render_status_frame<E: Write>(
    cmd: &StatusCmd,
    cli_env: &CliEnv,
    err: &mut E,
) -> io::Result<Result<WatchFrame, Refusal>> {
    let now = now();
    let since_opt = match parse_since_opt(cmd.since_raw.as_deref(), now) {
        Ok(opt) => opt,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let doc = match build_status_doc((cmd.scope, cmd.check), since_opt, now, cli_env, err) {
        Ok(doc) => doc,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let key = status_key(&doc)?;
    let mut output = Vec::new();
    emit_status(&doc, cmd.format, now, cli_env, &mut output)?;
    Ok(Ok(WatchFrame {
        key,
        output,
        flow: WatchFlow::Continue,
    }))
}

fn parse_since_opt(raw: Option<&str>, now: TimestampMs) -> Result<Option<ParsedSince>, Refusal> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    parse_since(raw, now)
        .map(|cutoff| Some((raw.to_owned(), cutoff)))
        .ok_or_else(|| {
            cli_refusal(
                "INVALID_SINCE",
                format!("invalid --since value {raw:?}"),
                "Use a duration like 1h or 7d, or an ISO-8601 date like 2026-01-01.",
            )
        })
}

#[derive(Clone, Copy)]
struct InspectOpts {
    cutoff: Option<TimestampMs>,
    check_mode: CheckMode,
    now: TimestampMs,
}

fn build_status_doc(
    (scope, check_mode): (StatusScope, CheckMode),
    since_opt: Option<ParsedSince>,
    now: TimestampMs,
    cli_env: &CliEnv,
    err: &mut impl Write,
) -> Result<StatusDoc, Refusal> {
    let opts = InspectOpts {
        cutoff: since_opt.as_ref().map(|(_, ts)| *ts),
        check_mode,
        now,
    };
    let mut counts = SinceCounts::default();
    let entries = resolve_entries(scope, cli_env)?;
    let mut instances = Vec::with_capacity(entries.len());
    for entry in &entries {
        instances.push(inspect_entry(entry, opts, &mut counts, err));
    }
    let since = since_opt.map(|(raw, cutoff)| StatusSinceInput {
        raw,
        cutoff,
        opened: counts.opened,
        closed: counts.closed,
        cancelled: counts.cancelled,
    });
    Ok(status(&StatusInputs {
        multi_instance: scope == StatusScope::All,
        instances,
        since,
        now,
    }))
}

fn resolve_entries(scope: StatusScope, cli_env: &CliEnv) -> Result<Vec<RegisteredEntry>, Refusal> {
    if scope == StatusScope::All {
        authorize_cross_instance(cli_env)?;
        return InstallationHome::list_registered(cli_env)
            .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."));
    }
    let context = Context::resolve(cli_env)?;
    if context.seat().is_some() {
        return Err(cli_refusal(
            "STATUS_NEEDS_HOST",
            "the host view shows every case, and a seat sees only its own view",
            "Run telar show for this seat's view, or telar status without TELAR_SEAT.",
        ));
    }
    if let Context::Config(dir) = &context {
        return resolve_status_config_dir(dir, cli_env);
    }
    let home = context.home(cli_env)?;
    let config_dir = context.require_config_dir(cli_env)?;
    let meta = home
        .read_host_meta()
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check host.json for this instance."))?;
    let (paused, disk_budget_bytes) = meta.map_or((PauseState::Active, None), |m| {
        (m.paused, m.disk_budget_bytes)
    });
    Ok(vec![RegisteredEntry::Valid(RegisteredInstance {
        home,
        config_dir,
        paused,
        disk_budget_bytes,
    })])
}

fn resolve_status_config_dir(
    dir: &Path,
    cli_env: &CliEnv,
) -> Result<Vec<RegisteredEntry>, Refusal> {
    let entries = InstallationHome::list_registered(cli_env)
        .map_err(|msg| cli_refusal("HOME_ERROR", msg, "Check HOME and the XDG directories."))?;
    let (mut matched, mut names, mut invalid_err) = (Vec::new(), Vec::new(), None);
    for entry in entries {
        match entry {
            RegisteredEntry::Valid(reg) => {
                names.push(reg.home.name.clone());
                if reg.config_dir == dir || same_dir(&reg.config_dir, dir) {
                    matched.push(reg);
                }
            }
            RegisteredEntry::Invalid { home, error } => {
                names.push(home.name);
                invalid_err.get_or_insert(error);
            }
        }
    }
    if matched.len() == 1 {
        return Ok(matched.into_iter().map(RegisteredEntry::Valid).collect());
    }
    if matched.is_empty() {
        return Err(invalid_err.map_or_else(
            || unregistered_dir_refusal(dir, &names),
            |e| cli_refusal("HOME_ERROR", e, "Check host.json for this instance."),
        ));
    }
    let live: Vec<_> = matched
        .iter()
        .filter(|r| r.home.has_trail())
        .cloned()
        .collect();
    if live.len() == 1 {
        return Ok(live.into_iter().map(RegisteredEntry::Valid).collect());
    }
    let list: Vec<_> = matched.iter().map(|r| r.home.name.as_str()).collect();
    Err(cli_refusal(
        "NO_INSTANCE",
        format!(
            "multiple registered instances match configuration directory {}: {}",
            dir.display(),
            list.join(", ")
        ),
        "Pass -i <instance> or run telar status --all.",
    ))
}

fn unregistered_dir_refusal(dir: &Path, names: &[String]) -> Refusal {
    let suffix = if names.is_empty() {
        String::new()
    } else {
        format!("; registered: {}", names.join(", "))
    };
    cli_refusal(
        "NO_INSTANCE",
        format!(
            "no registered instance matches configuration directory {}{suffix}",
            dir.display()
        ),
        "Run telar check or telar host --once here to register it, or pass -i <instance> or --all.",
    )
}

fn inspect_entry(
    entry: &RegisteredEntry,
    opts: InspectOpts,
    counts: &mut SinceCounts,
    err: &mut impl Write,
) -> StatusInstanceInput {
    match entry {
        RegisteredEntry::Valid(reg) => inspect_instance(reg, opts, counts, err),
        RegisteredEntry::Invalid { home, error } => inspect_invalid(home, error, opts.check_mode),
    }
}

fn inspect_invalid(
    home: &InstallationHome,
    error: &str,
    check_mode: CheckMode,
) -> StatusInstanceInput {
    let last_pass = home.read_last_pass().ok().flatten();
    let telar_version = last_pass.as_ref().and_then(|p| p.version.clone());
    let cli_version = mismatched_cli_version(telar_version.as_deref());
    let err_doc = StatusErrorDoc {
        code: String::from("INVALID_REGISTRATION"),
        message: error.to_owned(),
    };
    let checks = (check_mode == CheckMode::Check).then(|| {
        vec![StatusCheckDoc {
            name: String::from("registration"),
            ok: false,
            detail: Some(error.to_owned()),
        }]
    });
    StatusInstanceInput {
        name: home.name.clone(),
        host: String::from("error"),
        telar_version,
        cli_version,
        install_name: None,
        install_version: None,
        imports: Vec::new(),
        last_pass_at: last_pass.map(|p| p.last_pass_at),
        hint: None,
        error: Some(err_doc),
        unobservable: Vec::new(),
        check_errors: Vec::new(),
        seat_key_errors: Vec::new(),
        runner_errors: Vec::new(),
        pinned: Vec::new(),
        rotated_seats: Vec::new(),
        held_seats: Vec::new(),
        checks,
        disk: None,
        inbox: Vec::new(),
        cases: Vec::new(),
    }
}

fn inspect_instance(
    reg: &RegisteredInstance,
    opts: InspectOpts,
    counts: &mut SinceCounts,
    err: &mut impl Write,
) -> StatusInstanceInput {
    let budget = resolve_disk_budget(reg.disk_budget_bytes);
    let imports: Vec<String> = locked_hashes(&reg.config_dir)
        .into_keys()
        .map(|s| s.strip_prefix("github:").unwrap_or(&s).to_owned())
        .collect();
    let install_version = first_install_version(&imports);
    let trail = inspect_trail(reg, opts.cutoff, counts, err);
    let (disk_inspect, disk_err) = inspect_disk(&reg.home, budget);
    let live_err = trail.as_ref().err().cloned().or(disk_err);
    let probe = probe_host(reg, live_err, opts.now);
    let telar_version = probe.last_pass.as_ref().and_then(|p| p.version.clone());
    let cli_version = mismatched_cli_version(telar_version.as_deref());
    let last_pass_at = probe.last_pass.map(|p| p.last_pass_at);
    let trail_health = if trail.is_ok() {
        TrailHealth::Ok
    } else {
        TrailHealth::Error
    };
    let data = trail.unwrap_or_else(|_| empty_trail_inspect());
    let hint =
        (probe.host == "stopped" && data.has_waiting_work).then(|| STOPPED_HOST_HINT.to_owned());
    let checks = (opts.check_mode == CheckMode::Check)
        .then(|| build_instance_checks(probe.host, trail_health, &data, &disk_inspect));
    StatusInstanceInput {
        name: reg.home.name.clone(),
        host: probe.host.to_owned(),
        telar_version,
        cli_version,
        install_name: data.install_name,
        install_version,
        imports,
        last_pass_at,
        hint,
        error: probe.error,
        unobservable: data.unobservable,
        check_errors: data.check_errors,
        seat_key_errors: data.seat_key_errors,
        runner_errors: data.runner_errors,
        pinned: data.pinned,
        rotated_seats: data.rotated_seats,
        held_seats: data.held_seats,
        checks,
        disk: disk_inspect.into_usage(),
        inbox: data.inbox,
        cases: data.cases,
    }
}

enum DiskBudgetState {
    Configured(u64),
    Unverified(String),
}

enum DiskInspect {
    Measured(DiskUsageInput),
    Unverified(String),
    Unreadable(String),
}

impl DiskInspect {
    fn into_usage(self) -> Option<DiskUsageInput> {
        match self {
            Self::Measured(usage) => Some(usage),
            Self::Unverified(_) | Self::Unreadable(_) => None,
        }
    }
}

fn resolve_disk_budget(disk_budget_bytes: Option<u64>) -> DiskBudgetState {
    disk_budget_bytes.map_or_else(
        || DiskBudgetState::Unverified(String::from("host.json has no recorded diskBudgetBytes")),
        DiskBudgetState::Configured,
    )
}

fn inspect_disk(
    home: &InstallationHome,
    budget: DiskBudgetState,
) -> (DiskInspect, Option<StatusErrorDoc>) {
    match budget {
        DiskBudgetState::Configured(budget_bytes) => match measure_disk_usage(home, budget_bytes) {
            Ok(usage) => (DiskInspect::Measured(usage), None),
            Err(msg) => (
                DiskInspect::Unreadable(msg.clone()),
                Some(status_err("STATE_ERROR", msg)),
            ),
        },
        DiskBudgetState::Unverified(reason) => (DiskInspect::Unverified(reason), None),
    }
}

fn measure_disk_usage(
    home: &InstallationHome,
    budget_bytes: u64,
) -> Result<DiskUsageInput, String> {
    let share_bytes = home
        .share_files()?
        .dir_size_bytes(".")
        .map_err(|e| format!("share directory: {e}"))?;
    let state_bytes = home
        .state_files()?
        .dir_size_bytes(".")
        .map_err(|e| format!("state directory: {e}"))?;
    let total_bytes = share_bytes.saturating_add(state_bytes);
    Ok(DiskUsageInput {
        total_bytes,
        share_bytes,
        state_bytes,
        budget_bytes,
        over_budget: total_bytes > budget_bytes,
    })
}

fn build_instance_checks(
    host: &str,
    trail_health: TrailHealth,
    data: &TrailInspect,
    disk: &DiskInspect,
) -> Vec<StatusCheckDoc> {
    let trail_ok = trail_health == TrailHealth::Ok;
    let stuck_count = data
        .cases
        .iter()
        .filter(|c| matches!(c.kind, StatusCaseKind::Stuck { .. }))
        .count();
    let failing_runners = data
        .runner_errors
        .iter()
        .filter(|e| e.consecutive_failures >= RUNNER_FAILURE_STUCK_PASSES)
        .count();
    vec![
        StatusCheckDoc {
            name: String::from("trail"),
            ok: trail_ok,
            detail: (!trail_ok).then(|| String::from("trail unreadable")),
        },
        StatusCheckDoc {
            name: String::from("host"),
            ok: host != "error",
            detail: Some(host.to_owned()),
        },
        StatusCheckDoc {
            name: String::from("stuck"),
            ok: stuck_count == 0,
            detail: Some(format!("{stuck_count} stuck")),
        },
        StatusCheckDoc {
            name: String::from("unobservable"),
            ok: data.unobservable.is_empty(),
            detail: (!data.unobservable.is_empty())
                .then(|| format!("{} unobservable", data.unobservable.len())),
        },
        StatusCheckDoc {
            name: String::from("runner"),
            ok: failing_runners == 0,
            detail: (failing_runners > 0).then(|| format!("{failing_runners} failing")),
        },
        disk_check(disk),
    ]
}

fn disk_check(disk: &DiskInspect) -> StatusCheckDoc {
    match disk {
        DiskInspect::Measured(d) if d.over_budget => StatusCheckDoc {
            name: String::from("disk"),
            ok: false,
            detail: Some(format!(
                "disk budget exceeded: {} / {}",
                format_bytes(d.total_bytes),
                format_bytes(d.budget_bytes)
            )),
        },
        DiskInspect::Measured(d) => StatusCheckDoc {
            name: String::from("disk"),
            ok: true,
            detail: Some(format!(
                "{} / {}",
                format_bytes(d.total_bytes),
                format_bytes(d.budget_bytes)
            )),
        },
        DiskInspect::Unverified(reason) => StatusCheckDoc {
            name: String::from("disk"),
            ok: false,
            detail: Some(format!("disk budget unverified: {reason}")),
        },
        DiskInspect::Unreadable(reason) => StatusCheckDoc {
            name: String::from("disk"),
            ok: false,
            detail: Some(format!("disk usage unreadable: {reason}")),
        },
    }
}

const fn empty_trail_inspect() -> TrailInspect {
    TrailInspect {
        install_name: None,
        cases: Vec::new(),
        unobservable: Vec::new(),
        check_errors: Vec::new(),
        seat_key_errors: Vec::new(),
        runner_errors: Vec::new(),
        pinned: Vec::new(),
        rotated_seats: Vec::new(),
        inbox: Vec::new(),
        held_seats: Vec::new(),
        has_waiting_work: false,
    }
}

fn probe_host(
    reg: &RegisteredInstance,
    trail_err: Option<StatusErrorDoc>,
    now: TimestampMs,
) -> HostProbe {
    let mut probe_err: Option<StatusErrorDoc> = None;
    let lock = match reg.home.is_host_running() {
        Ok(true) => LockState::Held,
        Ok(false) => LockState::Free,
        Err(msg) => {
            probe_err = Some(status_err("STATE_ERROR", msg));
            LockState::Free
        }
    };
    let last_pass = match reg.home.read_last_pass() {
        Ok(rec) => rec,
        Err(msg) => {
            probe_err.get_or_insert_with(|| status_err("STATE_ERROR", msg));
            None
        }
    };
    let persisted = match reg.home.read_last_error() {
        Ok(err) => err.map(host_last_to_err),
        Err(msg) => {
            probe_err.get_or_insert_with(|| status_err("STATE_ERROR", msg));
            None
        }
    };
    if let Some(err) = trail_err {
        probe_err.get_or_insert(err);
    }
    let error = probe_err.clone().or(persisted);
    let host = classify_host_state(
        reg.paused,
        lock,
        (probe_err.is_some(), error.is_some()),
        last_pass.as_ref().map(|p| p.last_pass_at),
        now,
    );
    HostProbe {
        host,
        last_pass,
        error,
    }
}

const fn classify_host_state(
    paused: PauseState,
    lock: LockState,
    (live_err, any_err): (bool, bool),
    last_pass_at: Option<i64>,
    now: TimestampMs,
) -> &'static str {
    if live_err {
        "error"
    } else if matches!(paused, PauseState::Paused) {
        "paused"
    } else if any_err {
        "error"
    } else if matches!(lock, LockState::Held) {
        match last_pass_at {
            Some(at) if now.as_i64().saturating_sub(at) > STALE_PASS_MS => "stale",
            Some(_) | None => "ok",
        }
    } else {
        "stopped"
    }
}

fn inspect_trail(
    reg: &RegisteredInstance,
    cutoff: Option<TimestampMs>,
    counts: &mut SinceCounts,
    err: &mut impl Write,
) -> Result<TrailInspect, StatusErrorDoc> {
    let has_trail = reg
        .home
        .probe_trail()
        .map_err(|msg| status_err("TRAIL_ERROR", msg))?;
    if !has_trail {
        return Ok(empty_trail_inspect());
    }
    let opened = open_trail_from(&reg.home, TrailMode::Inspect, InstallationSource::None)
        .map_err(|raw| split_error_code(&raw))?;
    let res = inspect_engine(&opened.engine, &reg.home, cutoff, counts, err);
    close_plugins(&opened.plugins, err).map_err(|e| status_err("TRAIL_ERROR", e.to_string()))?;
    res
}

fn inspect_engine(
    engine: &TrailEngine,
    home: &InstallationHome,
    cutoff: Option<TimestampMs>,
    counts: &mut SinceCounts,
    err: &mut impl Write,
) -> Result<TrailInspect, StatusErrorDoc> {
    if let Some(cut) = cutoff {
        accumulate_since(engine, cut, counts);
    }
    let unobs_map = home.read_unobservable(err);
    let waiting_map = home.read_waiting_checks(err);
    let pins = home.read_case_pins(err);
    let check_err_map = home.read_check_errors(err);
    let runner_err_map = home.read_runner_errors(err);
    let seat_err_map: BTreeMap<String, ErrorRecord> = home
        .read_state_map(SEAT_KEY_ERRORS)
        .map_err(|msg| status_err("STATE_ERROR", msg))?;
    let active_ids = active_seat_ids(engine);
    let turns = home
        .read_turns(&active_ids)
        .map_err(|msg| status_err("STATE_ERROR", msg))?;
    let replies = read_active_replies(home, &active_ids);
    let faults = combine_gate_faults(&unobs_map, &check_err_map);
    let transient = transient_gate_errors(&check_err_map);
    let mut stranded = stranded_map(engine, &faults);
    merge_active_gate_notices(engine, home, &mut stranded);
    let maps = StatusCaseMaps {
        home,
        turns: &turns,
        replies: &replies,
        stranded: &stranded,
        waiting: &waiting_map,
        transient: &transient,
        runner_errors: &runner_err_map,
    };
    let cases = collect_cases(home, engine, &maps);
    let inbox = build_inbox_docs(engine);
    let has_waiting_work = cases
        .iter()
        .any(|c| !matches!(c.kind, StatusCaseKind::Idle))
        || engine.awaited_checks().iter().any(|c| !c.advisory())
        || !engine.pending_actions().is_empty()
        || engine.next_deadline().is_some();
    Ok(TrailInspect {
        install_name: Some(engine.cases_spec().name().to_owned()),
        cases,
        unobservable: build_unobservable_docs(engine, &unobs_map),
        check_errors: build_check_error_docs(engine, &check_err_map),
        seat_key_errors: build_seat_key_error_docs(&seat_err_map),
        runner_errors: build_runner_error_docs(&active_ids, &runner_err_map),
        pinned: build_pinned_docs(engine, &pins),
        rotated_seats: build_rotated_docs(home, engine),
        inbox,
        held_seats: build_held_docs(engine),
        has_waiting_work,
    })
}

fn build_inbox_docs(engine: &TrailEngine) -> Vec<StatusInboxItemDoc> {
    let asks = open_inbox_from_trail(engine);
    #[cfg(test)]
    super::case_view_test::note_status_sql(engine.store().handle().query_count());
    asks.into_iter()
        .map(|ask| StatusInboxItemDoc {
            id: ask.id,
            seat: ask.seat,
            role: ask.role,
            cases: ask.cases,
            question: ask.question,
            asked_at_ms: ask.asked_at_ms,
        })
        .collect()
}

fn active_seat_ids(engine: &TrailEngine) -> BTreeSet<String> {
    engine
        .seats()
        .iter()
        .filter(|(_, r)| r.as_active().is_some())
        .map(|(id, _)| id.as_str().to_owned())
        .collect()
}

fn merge_active_gate_notices(
    engine: &TrailEngine,
    home: &InstallationHome,
    stranded: &mut BTreeMap<CaseId, String>,
) {
    let Ok(notices) = home.read_stuck_notices() else {
        return;
    };
    for (key, notice) in notices {
        if !key.starts_with("gate:") {
            continue;
        }
        let StuckReason::GateBroken { ref check, .. } = notice.reason else {
            continue;
        };
        for raw in &notice.cases {
            if let Ok(cid) = CaseId::new(raw)
                && engine
                    .case_awaited_checks(&cid)
                    .iter()
                    .any(|c| !c.advisory() && c.check().as_str() == check)
            {
                stranded
                    .entry(cid)
                    .or_insert_with(|| notice.reason.summary());
            }
        }
    }
}

fn read_active_replies(
    home: &InstallationHome,
    active: &BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for sid in active {
        if let Ok(state) = home.read_seat_state(sid)
            && let Some(reply) = state.last_reply
        {
            out.insert(sid.clone(), reply);
        }
    }
    out
}

fn accumulate_since(engine: &TrailEngine, cutoff: TimestampMs, counts: &mut SinceCounts) {
    let cut = cutoff.as_i64();
    let bump = |n: &mut usize, hit: bool| *n = n.saturating_add(usize::from(hit));
    for snap in engine.case_snapshots() {
        if let Some((opened, ended, _)) = engine.case_timing(snap.id()) {
            let (end, ph) = (ended.is_some_and(|e| e.as_i64() >= cut), snap.phase());
            bump(&mut counts.opened, opened.as_i64() >= cut);
            bump(&mut counts.closed, end && ph == CasePhase::Closed);
            bump(&mut counts.cancelled, end && ph == CasePhase::Cancelled);
        }
    }
}

fn stranded_map(engine: &TrailEngine, faults: &GateFaultMap) -> BTreeMap<CaseId, String> {
    stranded_map_with_detail(engine, faults, StuckDetail::Host)
}

struct StatusCaseMaps<'a> {
    home: &'a InstallationHome,
    turns: &'a BTreeMap<String, TurnRecord>,
    replies: &'a BTreeMap<String, String>,
    stranded: &'a BTreeMap<CaseId, String>,
    waiting: &'a WaitingCheckMap,
    transient: &'a BTreeMap<String, ErrorRecord>,
    runner_errors: &'a BTreeMap<String, RunnerErrorRecord>,
}

fn collect_cases(
    home: &InstallationHome,
    engine: &TrailEngine,
    maps: &StatusCaseMaps<'_>,
) -> Vec<StatusCaseInput> {
    let instance = home.name.as_str();
    let manual_roles = collect_manual_roles(home, engine);
    let mut out = Vec::new();
    for (cid, snap) in engine.snapshots() {
        if snap.phase() != CasePhase::Open {
            continue;
        }
        let Some(progress) = engine.case_progress(&cid) else {
            continue;
        };
        let last_step_at = engine
            .case_last_step_at(&cid)
            .unwrap_or_else(|| progress_since(&progress));
        let (kind, running_turn_started_at) =
            classify_for_status(engine, &cid, &progress, &manual_roles, maps);
        let (title, _) = case_title_with_spec(engine.spec_for_case(&cid), &snap);
        out.push(StatusCaseInput {
            case: cid.as_str().to_owned(),
            instance: instance.to_owned(),
            protocol: snap.protocol().as_str().to_owned(),
            state: snap.state().as_str().to_owned(),
            title,
            since_ms: last_step_at,
            running_turn_started_at,
            kind,
        });
    }
    out
}

const fn progress_since(progress: &CaseProgress) -> TimestampMs {
    match progress {
        CaseProgress::Actionable { since_ms, .. }
        | CaseProgress::Waiting { since_ms, .. }
        | CaseProgress::Idle { since_ms } => *since_ms,
    }
}

fn find_runner_failed_status(
    engine: &TrailEngine,
    cid: &CaseId,
    progress: &CaseProgress,
    runner_errors: &BTreeMap<String, RunnerErrorRecord>,
    replies: &BTreeMap<String, String>,
) -> Option<StatusCaseKind> {
    let CaseProgress::Actionable { roles, .. } = progress else {
        return None;
    };
    for (sid, rec) in engine.seats() {
        if rec.as_active().is_none()
            || !roles.contains(rec.role())
            || !seat_covers_case(engine, sid, cid)
        {
            continue;
        }
        if let Some(err) = runner_errors.get(sid.as_str()).filter(|e| e.is_stuck()) {
            return Some(StatusCaseKind::Stuck {
                role: Some(rec.role().as_str().to_owned()),
                reason: format!(
                    "runner failed ({}): {}; inspect host.log or telar case <id>",
                    err.operation.as_str(),
                    status_runner_error_code(&err.code)
                ),
                last_reply: replies.get(sid.as_str()).cloned(),
            });
        }
    }
    None
}

fn classify_for_status(
    engine: &TrailEngine,
    cid: &CaseId,
    progress: &CaseProgress,
    manual_roles: &BTreeSet<RoleName>,
    maps: &StatusCaseMaps<'_>,
) -> (StatusCaseKind, Option<TimestampMs>) {
    if let Some(why) = maps.stranded.get(cid) {
        return (
            StatusCaseKind::Stuck {
                role: None,
                reason: why.clone(),
                last_reply: None,
            },
            None,
        );
    }
    if let Some(stuck) =
        find_runner_failed_status(engine, cid, progress, maps.runner_errors, maps.replies)
    {
        return (stuck, None);
    }
    let seats = case_seat_statuses(engine, cid, maps.turns, maps.replies);
    let status = classify_case_status(progress, |role| manual_roles.contains(role), &seats);
    let running_turn_started_at = match &status {
        CaseStatus::Running(a) => Some(a.since_ms),
        CaseStatus::YourTurn(_)
        | CaseStatus::Waiting { .. }
        | CaseStatus::Idle { .. }
        | CaseStatus::Stuck { .. } => None,
    };
    let kind = match status {
        CaseStatus::YourTurn(a) => your_turn_case_kind(maps.home, engine, cid, &a.roles),
        CaseStatus::Running(a) => StatusCaseKind::Running {
            roles: a.roles.iter().map(|r| r.as_str().to_owned()).collect(),
        },
        CaseStatus::Waiting { missing, .. } => StatusCaseKind::Waiting {
            missing: format_waiting_missing(engine, cid, &missing, maps.waiting, maps.transient),
        },
        CaseStatus::Idle { .. } => StatusCaseKind::Idle,
        CaseStatus::Stuck {
            role,
            reason,
            last_reply,
            ..
        } => StatusCaseKind::Stuck {
            role: Some(role.as_str().to_owned()),
            reason: status_stuck_reason(&reason),
            last_reply,
        },
    };
    (kind, running_turn_started_at)
}

fn format_waiting_missing(
    engine: &TrailEngine,
    cid: &CaseId,
    missing: &MissingNeed,
    waiting: &WaitingCheckMap,
    transient: &BTreeMap<String, ErrorRecord>,
) -> String {
    let mut text = format_missing_need_with(missing, |id| engine.snapshot(id), None);
    let wait_note = waiting_check_note(engine, cid, waiting);
    append_missing_note(&mut text, wait_note.as_deref());
    let retry_note = transient_retry_note(engine, cid, transient);
    append_missing_note(&mut text, retry_note.as_deref());
    text
}

fn case_seat_statuses<'a>(
    engine: &'a TrailEngine,
    cid: &CaseId,
    turns: &'a BTreeMap<String, TurnRecord>,
    replies: &'a BTreeMap<String, String>,
) -> Vec<CaseSeatStatus<'a>> {
    let mut out = Vec::new();
    for (sid, rec) in engine.seats() {
        if rec.as_active().is_none() || !seat_covers_case(engine, sid, cid) {
            continue;
        }
        let turn = turns
            .get(sid.as_str())
            .filter(|t| t.cases.is_empty() || t.cases.iter().any(|c| c == cid.as_str()));
        out.push(CaseSeatStatus {
            role: rec.role().clone(),
            seat: sid.as_str(),
            runner_state: RunnerState::Idle,
            turn,
            last_reply: replies.get(sid.as_str()).map(String::as_str),
        });
    }
    out
}

pub(super) fn seat_covers_case(engine: &TrailEngine, sid: &SeatId, cid: &CaseId) -> bool {
    engine
        .seat_debts(sid)
        .iter()
        .any(|d| d.case_id() == cid && d.is_waiting())
        || engine
            .seat_messages(sid)
            .iter()
            .any(|m| &m.case_id == cid && m.is_actionable_unread())
}

fn collect_manual_roles(home: &InstallationHome, engine: &TrailEngine) -> BTreeSet<RoleName> {
    engine
        .seats()
        .iter()
        .filter(|(id, rec)| {
            rec.as_active().is_some() && is_manual_seat(home, id.as_str(), rec.holder())
        })
        .map(|(_, rec)| rec.role().clone())
        .collect()
}

fn build_unobservable_docs(
    engine: &TrailEngine,
    unobs: &super::home::UnobservableMap,
) -> Vec<StatusUnobservableDoc> {
    engine
        .awaited_checks()
        .iter()
        .filter(|chk| !chk.advisory())
        .filter_map(|chk| {
            let key = awaited_check_key(chk);
            let rec = unobs.get(&key)?;
            Some(StatusUnobservableDoc {
                check: chk.check().as_str().to_owned(),
                args: data_map_to_value(chk.args()),
                why: rec.why.clone(),
                since: rec.since,
            })
        })
        .collect()
}

fn build_check_error_docs(
    engine: &TrailEngine,
    errors: &BTreeMap<String, ErrorRecord>,
) -> Vec<StatusCheckErrorDoc> {
    engine
        .awaited_checks()
        .iter()
        .filter(|chk| !chk.advisory())
        .filter_map(|chk| {
            let key = awaited_check_key(chk);
            let err = errors.get(&key)?;
            Some(StatusCheckErrorDoc {
                check: chk.check().as_str().to_owned(),
                args: data_map_to_value(chk.args()),
                code: err.code.clone(),
                message: err.message.clone(),
                fix: err.fix.clone(),
            })
        })
        .collect()
}

fn build_seat_key_error_docs(errors: &BTreeMap<String, ErrorRecord>) -> Vec<StatusSeatKeyErrorDoc> {
    errors
        .iter()
        .filter_map(|(key, err)| {
            let (role, case) = key.split_once('|')?;
            if seat_key_error_key(role, case) != *key {
                return None;
            }
            Some(StatusSeatKeyErrorDoc {
                role: role.to_owned(),
                case: case.to_owned(),
                code: err.code.clone(),
                message: err.message.clone(),
                fix: err.fix.clone(),
            })
        })
        .collect()
}

fn status_stuck_reason(reason: &StuckReason) -> String {
    match reason {
        StuckReason::WakeFailed(_) => {
            String::from("wake failed (inspect host.log or telar case <id>)")
        }
        StuckReason::RunnerFailed { operation, .. } => {
            format!("runner failed ({operation}): inspect host.log or telar case <id>")
        }
        StuckReason::EndedIdleWithoutActing
        | StuckReason::GateBroken { .. }
        | StuckReason::TurnExitUnproven { .. } => reason.summary(),
    }
}

fn status_runner_error_code(code: &str) -> &'static str {
    match code {
        "HANDLER_ERROR" => "HANDLER_ERROR",
        "INVALID_RUNNER_OUTPUT" => "INVALID_RUNNER_OUTPUT",
        "RUNNER_NOT_FOUND" => "RUNNER_NOT_FOUND",
        "GRANT_REFUSED" => "GRANT_REFUSED",
        "FILES_ERROR" => "FILES_ERROR",
        "SECRET_NOT_GRANTED" => "SECRET_NOT_GRANTED",
        "SECRET_NOT_FOUND" => "SECRET_NOT_FOUND",
        "SECRET_ERROR" => "SECRET_ERROR",
        "GITHUB_AUTH_MISSING" => "GITHUB_AUTH_MISSING",
        "INVALID_NETWORK_REQUEST" => "INVALID_NETWORK_REQUEST",
        "NETWORK_ERROR" => "NETWORK_ERROR",
        "PROCESS_ERROR" => "PROCESS_ERROR",
        "INVALID_INPUT" => "INVALID_INPUT",
        "INVALID_SEATING" => "INVALID_SEATING",
        "INVALID_RUNNER" => "INVALID_RUNNER",
        "UNKNOWN_RUNNER" => "UNKNOWN_RUNNER",
        _ => "RUNNER_ERROR",
    }
}

fn build_runner_error_docs(
    active_ids: &BTreeSet<String>,
    errors: &BTreeMap<String, RunnerErrorRecord>,
) -> Vec<StatusRunnerErrorDoc> {
    errors
        .iter()
        .filter(|(seat, rec)| active_ids.contains(*seat) && rec.is_stuck())
        .map(|(_, rec)| StatusRunnerErrorDoc {
            role: rec.role.clone(),
            operation: rec.operation.as_str().to_owned(),
            code: status_runner_error_code(&rec.code).to_owned(),
            message: format!(
                "runner {} failed; inspect host.log or telar case <id>",
                rec.operation.as_str()
            ),
            consecutive_failures: rec.consecutive_failures,
            since_ms: rec.first_failed_at_ms,
            next_retry_at_ms: rec.next_retry_at_ms,
        })
        .collect()
}

fn build_pinned_docs(engine: &TrailEngine, pins: &super::home::CasePins) -> Vec<StatusPinnedDoc> {
    let snaps = engine.snapshots();
    pinned_rows(engine, pins)
        .into_iter()
        .map(|row| {
            let snap = snaps.get(&row.case);
            StatusPinnedDoc {
                case: row.case.as_str().to_owned(),
                protocol: snap.map_or_else(String::new, |s| s.protocol().as_str().to_owned()),
                state: snap.map_or_else(String::new, |s| s.state().as_str().to_owned()),
                version: row.version.as_str().to_owned(),
                why: row.why,
            }
        })
        .collect()
}

fn build_rotated_docs(home: &InstallationHome, engine: &TrailEngine) -> Vec<StatusRotatedDoc> {
    engine
        .seats()
        .iter()
        .filter(|(_, rec)| rec.as_active().is_some())
        .filter_map(|(id, rec)| {
            let holder = merged_seat_holder(Some(home), id.as_str(), rec.holder());
            let rotations = holder_rotations(&holder)?;
            Some(StatusRotatedDoc {
                role: rec.role().as_str().to_owned(),
                case: seat_case_id(rec),
                rotations,
            })
        })
        .collect()
}

fn build_held_docs(engine: &TrailEngine) -> Vec<StatusHeldDoc> {
    engine
        .seats()
        .values()
        .filter(|r| r.as_active().is_some())
        .filter_map(|r| {
            let surface = seat_held_surface(r)?.to_owned();
            Some(StatusHeldDoc {
                role: r.role().as_str().to_owned(),
                case: seat_case_id(r),
                surface,
            })
        })
        .collect()
}

fn seat_case_id(rec: &SeatRecord) -> Option<String> {
    match rec.binding() {
        SeatKey::Case { case_id } | SeatKey::Ancestor { case_id, .. } => {
            Some(case_id.as_str().to_owned())
        }
        SeatKey::All | SeatKey::Field { .. } => None,
    }
}

fn first_install_version(imports: &[String]) -> Option<String> {
    imports
        .iter()
        .find_map(|imp| imp.rsplit_once('@').map(|(_, tag)| tag.to_owned()))
}

fn mismatched_cli_version(version: Option<&str>) -> Option<String> {
    let cli = env!("CARGO_PKG_VERSION");
    (version != Some(cli)).then(|| cli.to_owned())
}

fn status_err(code: &str, message: String) -> StatusErrorDoc {
    StatusErrorDoc {
        code: code.to_owned(),
        message,
    }
}

fn host_last_to_err(err: HostLastError) -> StatusErrorDoc {
    StatusErrorDoc {
        code: err.code,
        message: err.message,
    }
}

fn split_error_code(raw: &str) -> StatusErrorDoc {
    raw.split_once(": ").map_or_else(
        || status_err("TRAIL_ERROR", raw.to_owned()),
        |(code, msg)| status_err(code, msg.to_owned()),
    )
}

fn has_check_failure(doc: &StatusDoc) -> bool {
    !doc.stuck.is_empty()
        || doc.instances.iter().any(|inst| {
            inst.error.is_some()
                || inst
                    .checks
                    .as_ref()
                    .is_some_and(|list| list.iter().any(|c| !c.ok))
        })
}

fn emit_status<O: Write>(
    doc: &StatusDoc,
    format: Format,
    now: TimestampMs,
    cli_env: &CliEnv,
    out: &mut O,
) -> io::Result<()> {
    if format == Format::Json {
        let text = render::json(doc).map_err(io::Error::other)?;
        writeln!(out, "{text}")?;
        return Ok(());
    }
    let lay = layout(&cli_env.terminal, now);
    let lines = render::status(doc, &lay);
    emit(&lines, &cli_env.terminal, out)
}
