use super::acp_client::{
    AcpRunOut, AcpTurnOutcome, PreparedSharedCaches, finish_acp_turn, prepare_acp_turn,
};
use super::ask::find_seat_ask_since;
use super::config::{HostConfig, ProfileConfig, SeatingConfig, SeatingMode};
use super::draft::{OpenedTrail, engine_err};
use super::home::{
    GateFault, GateFaultMap, InstallationHome, LegacyStuckNotice, RUNNER_ERRORS,
    RUNNER_FAILURE_STUCK_PASSES, RunnerErrorRecord, SeatRootPaths, SeatRunnerEntry,
    SeatRunnerRoute, awaited_check_key, runner_notice_key, write_seat_state,
};
use super::host::{HostMode, bind_configured_seat, is_manual_role};
use super::host_lease::{self, Admission};
use super::refusal::{cli_refusal, render_refusal};
use super::runner_impl::RunnerRegistry;
use super::seat_identity::is_manual_seat;
use super::turn_pool::{TurnLaunch, TurnMeta, TurnPool, WorkerDone, WorkerTurn};
use core::time::Duration;
use core::{mem, slice};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::io::Write;
use std::path::Path;
use telar_core::case::{
    CasePhase, CaseProgress, DebtSubject, Engine, EngineError, OpenDebt, RecordNoticeRequest,
    Refusal, SeatDelivery, SeatMessage,
};
use telar_core::protocol::{
    CaseId, DataMap, ExactJson, FactId, MessageKindName, NonEmptyString, RoleName,
    canonicalize_json, data_map_to_value, parse_exact_json, sha256_hex,
};
use telar_core::seat::{SeatHolder, SeatId, SeatKey, SeatLabels, SeatRecord};
use telar_core::trail::{Entry, Fact, MessageOrigin, Seq, TrailStore, WorkOutcome};
use telar_core::world::{AllowedCommand, Clock, GrantIssuer, ManualClock, PowerKind, TimestampMs};
use telar_powers::process::{
    CommandOutput, CommandRequest, ProcessPower, StdioRequest, is_pgid_gone,
};
use telar_scenario::explore::stranded_cases;
use telar_std::host::{
    RelayRefusal, RunnerOp, RunnerReport, RunnerState, SeatAddress, SeatCli, SeatRef,
    SeatRunnerState, SeatWork, SpillDelta, StuckNotice, StuckNoticeToken, StuckReason, StuckTarget,
    ThreadSnapshot, ThreadStatus, Turn, TurnOutcome, TurnPhase, TurnRecord, WakeFailure, WakeKind,
    decide_turn, fit_trail_seat, hold_ref, initial_turn_record, initial_wake_kind,
    normalize_runner_failure, partition_holder, record_report, record_turn_wake_failure,
    recorded_ref, resolve_stuck_role, runner_backoff_ms, runner_failure_episode, short_digest,
    start_prompt, stuck_notice_rendered, turn_prompt,
};
use telar_std::observe::{ObserverAnswer, parse_observer_answer};
use telar_store::sqlite::SqliteTrailStore;

#[derive(Debug, Clone)]
pub(super) struct UnreadLine {
    pub case_id: CaseId,
    pub message: FactId,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone)]
pub(super) struct ActiveSeatInfo {
    pub id: String,
    pub role: String,
    pub binding: SeatKey,
    pub work: SeatWork,
    pub cases: Vec<CaseId>,
    pub work_cases: Vec<CaseId>,
    pub debt_lines: Vec<String>,
    pub unread_lines: Vec<UnreadLine>,
    pub wake_debts: Vec<ExactJson>,
}

pub(super) struct BuiltSeatWork {
    pub work: SeatWork,
    pub cases: Vec<CaseId>,
    pub work_cases: Vec<CaseId>,
    pub debt_lines: Vec<String>,
    pub unread_lines: Vec<UnreadLine>,
    pub wake_debts: Vec<ExactJson>,
}

pub(super) struct WakeRequest<'a> {
    pub seat: SeatRef,
    pub prompt: String,
    pub debts: &'a [ExactJson],
    pub runner_ref: Option<&'a str>,
    pub continuing: bool,
    pub options: &'a BTreeMap<String, ExactJson>,
}

pub(super) struct PollRequest<'a> {
    pub runner_ref: &'a str,
    pub options: &'a BTreeMap<String, ExactJson>,
}

pub(super) struct EndRequest<'a> {
    pub seat: SeatRef,
    pub runner_ref: &'a str,
    pub options: &'a BTreeMap<String, ExactJson>,
}

pub(super) fn granted_process(executable: &str, args: &[String]) -> Result<ProcessPower, String> {
    let allowed = AllowedCommand::new(executable, args.to_vec())
        .map_err(|e| format!("invalid command {executable:?}: {e}"))?;
    let kind = PowerKind::Process {
        allowed_execs: vec![allowed],
    };
    let grant = GrantIssuer::new(vec![kind.clone()])
        .issue(kind)
        .map_err(|e| e.to_string())?;
    ProcessPower::from_grant(grant).map_err(|e| e.to_string())
}

fn run_granted_command(
    executable: &str,
    args: &[String],
    cwd: &Path,
    stdin: &str,
) -> Result<CommandOutput, String> {
    let power = granted_process(executable, args).map_err(|e| format!("CHECK_ERROR: {e}"))?;
    let req = CommandRequest::new(executable, args.to_vec())
        .with_cwd(cwd.to_path_buf())
        .with_stdin(stdin);
    power
        .run_command(&req)
        .map_err(|e| format!("CHECK_ERROR: {e}"))
}

pub(super) fn observe_check_command(
    cmd: &[String],
    check: &str,
    args: &Value,
    cwd: &Path,
) -> Result<ObserverAnswer, String> {
    let Some((exe, rest)) = cmd.split_first() else {
        return Ok(ObserverAnswer::pending());
    };
    let payload = json!({"check": check, "args": args}).to_string();
    let out = run_granted_command(exe, rest, cwd, &payload)?;
    if out.exit_code() != 0 {
        let detail = out.stderr().trim();
        return Err(if detail.is_empty() {
            format!("{check} observer exited {}", out.exit_code())
        } else {
            format!("{check} observer exited {}: {detail}", out.exit_code())
        });
    }
    parse_check_command_stdout(check, out.stdout())
}

fn parse_check_command_stdout(check: &str, stdout: &str) -> Result<ObserverAnswer, String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return Ok(ObserverAnswer::pending());
    }
    let parsed =
        parse_exact_json(trimmed).map_err(|e| format!("invalid observer JSON for {check}: {e}"))?;
    if parsed.get("ok").is_none()
        && parsed.get("unobservable").is_none()
        && parsed.get("waiting").is_none()
        && parsed.get("evidence").is_none()
    {
        return Ok(ObserverAnswer::pending());
    }
    parse_observer_answer(&parsed.to_value())
        .map_err(|e| format!("invalid observer reply for {check}: {e}"))
}

enum SeatPassError {
    Runner(String),
    StuckWake,
    Host(String),
}

impl From<String> for SeatPassError {
    fn from(e: String) -> Self {
        Self::Host(e)
    }
}

fn report_seat_failure(err: &mut impl Write, seat: &str, e: &str) -> Result<(), String> {
    writeln!(err, "seat {seat}: {e}").map_err(|e| e.to_string())
}

fn report_relay_refusals(
    err: &mut impl Write,
    seat: &str,
    refused: &[RelayRefusal],
) -> Result<(), String> {
    for r in refused {
        writeln!(
            err,
            "seat {seat} relayed answer on {} refused: {}: {}",
            r.target, r.code, r.message
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn report_seat_notes(err: &mut impl Write, notes: &[String]) -> Result<(), String> {
    for note in notes {
        writeln!(err, "{note}").map_err(|e| e.to_string())?;
    }
    Ok(())
}

struct PendingStuckNotice {
    storage_key: String,
    episode: String,
    seat: String,
    seat_role: String,
    cases: Vec<String>,
    reason: StuckReason,
    last_reply: Option<String>,
    runner_episode: Option<String>,
}

impl PendingStuckNotice {
    fn from_token(seat_role: String, token: &StuckNoticeToken, last_reply: Option<String>) -> Self {
        Self {
            storage_key: token.seat().to_owned(),
            episode: token.episode().to_owned(),
            seat: token.seat().to_owned(),
            seat_role,
            cases: token.cases().to_vec(),
            reason: token.reason().clone(),
            last_reply,
            runner_episode: None,
        }
    }

    fn from_legacy(legacy: LegacyStuckNotice) -> Self {
        Self {
            storage_key: legacy.seat.clone(),
            episode: legacy.episode,
            seat: legacy.seat,
            seat_role: legacy.role,
            cases: legacy.cases,
            reason: legacy.reason,
            last_reply: legacy.last_reply,
            runner_episode: None,
        }
    }

    fn to_notice(&self, target: StuckTarget) -> StuckNotice {
        StuckNotice {
            episode: self.episode.clone(),
            seat: self.seat.clone(),
            role: self.seat_role.clone(),
            cases: self.cases.clone(),
            reason: self.reason.clone(),
            last_reply: self.last_reply.clone(),
            target,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BackoffPolicy {
    Honor,
    Bypass,
}

struct RunnerFailureInput<'a> {
    seat: &'a str,
    role: &'a str,
    op: RunnerOp,
    work_digest: Option<&'a str>,
    raw_err: &'a str,
    cases: Vec<String>,
    last_reply: Option<String>,
    now_ms: i64,
    poll_interval_ms: u64,
    min_retry_at_ms: Option<i64>,
    suppress_notice: bool,
}

fn is_runner_backed_off(
    home: &InstallationHome,
    seat: &str,
    op: RunnerOp,
    work_digest: Option<&str>,
    now_ms: i64,
) -> Result<bool, String> {
    let map: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS)?;
    let Some(rec) = map
        .get(seat)
        .filter(|r| now_ms < r.next_retry_at_ms && r.operation == op)
    else {
        return Ok(false);
    };
    Ok(
        op != RunnerOp::Wake
            || (work_digest.is_some() && rec.work_digest.as_deref() == work_digest),
    )
}

fn mark_runner_episode_notified(
    home: &InstallationHome,
    seat: &str,
    episode: &str,
) -> Result<(), String> {
    let mut map: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS)?;
    if let Some(rec) = map.get_mut(seat)
        && runner_failure_episode(seat, &rec.fingerprint) == episode
        && rec.notified_episode.as_deref() != Some(episode)
    {
        rec.notified_episode = Some(episode.to_owned());
        home.write_state_map(RUNNER_ERRORS, &map)?;
    }
    Ok(())
}

type RecordedFailure = (bool, Option<PendingStuckNotice>);

fn trail_head_seq(engine: &Engine<SqliteTrailStore, ManualClock>) -> Result<u64, String> {
    engine
        .store()
        .head_meta()
        .map(|meta| meta.map_or(0, |m| m.last_seq.as_u64()))
        .map_err(|e| format!("TRAIL_ERROR: {e}"))
}

fn has_committed_stuck_notice(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat: &str,
    episode: &str,
    after_seq: u64,
) -> Result<bool, String> {
    let Some(after) = Seq::new(after_seq) else {
        return Ok(false);
    };
    let entries = engine
        .store()
        .read_since(after)
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let mut recorded = BTreeSet::new();
    for stored in entries {
        if stored.kind != "message-recorded" && stored.kind != "message-delivered" {
            continue;
        }
        let Ok(entry) = stored.check() else {
            continue;
        };
        if let Fact::MessageRecorded {
            message_kind,
            payload,
            ..
        } = entry.fact()
        {
            if message_kind.as_str() == "stuck-notice"
                && payload.get("seat") == Some(&ExactJson::String(seat.to_owned()))
                && payload.get("episode") == Some(&ExactJson::String(episode.to_owned()))
            {
                recorded.insert(entry.id().clone());
            }
        } else if let Fact::MessageDelivered(delivery) = entry.fact()
            && recorded.contains(delivery.message())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn is_outage_notice_delivered(
    (home, engine): (&InstallationHome, &Engine<SqliteTrailStore, ManualClock>),
    (seat, episode): (&str, &str),
    same_rec: Option<&RunnerErrorRecord>,
    after_seq: Option<u64>,
) -> Result<bool, String> {
    if same_rec.is_some_and(|rec| rec.notified_episode.as_deref() == Some(episode))
        || has_delivered_stuck_notice(home, seat, episode)?
    {
        return Ok(true);
    }
    after_seq.map_or(Ok(false), |seq| {
        has_committed_stuck_notice(engine, seat, episode, seq)
    })
}

fn build_runner_stuck_notice(
    input: &RunnerFailureInput<'_>,
    episode: String,
    detail: String,
) -> PendingStuckNotice {
    PendingStuckNotice {
        storage_key: runner_notice_key(input.seat),
        episode: episode.clone(),
        seat: input.seat.to_owned(),
        seat_role: input.role.to_owned(),
        cases: input.cases.clone(),
        reason: StuckReason::RunnerFailed {
            operation: input.op.as_str().to_owned(),
            detail,
        },
        last_reply: input.last_reply.clone(),
        runner_episode: Some(episode),
    }
}

fn resolved_runner_notified_episode(
    (home, engine): (&InstallationHome, &Engine<SqliteTrailStore, ManualClock>),
    (seat, episode): (&str, &str),
    same: Option<&RunnerErrorRecord>,
) -> Result<Option<String>, String> {
    let existing = same.and_then(|p| p.notified_episode.clone());
    if existing.as_deref() == Some(episode) {
        return Ok(existing);
    }
    let after_seq = same.and_then(|p| p.first_failed_seq);
    if is_outage_notice_delivered((home, engine), (seat, episode), same, after_seq)? {
        return Ok(Some(episode.to_owned()));
    }
    Ok(existing)
}

fn record_runner_failure(
    (home, engine): (&InstallationHome, &Engine<SqliteTrailStore, ManualClock>),
    input: &RunnerFailureInput<'_>,
) -> Result<RecordedFailure, String> {
    let norm = normalize_runner_failure(input.op, input.raw_err);
    let mut map: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS)?;
    let same = map
        .get(input.seat)
        .filter(|p| p.fingerprint == norm.fingerprint);
    let should_log = same.is_none();
    let consecutive_failures = same.map_or(1, |p| p.consecutive_failures.saturating_add(1));
    let first_failed_at_ms = same.map_or(input.now_ms, |p| p.first_failed_at_ms);
    let first_failed_seq = match same {
        Some(p) => p.first_failed_seq,
        None => Some(trail_head_seq(engine)?),
    };
    let episode = runner_failure_episode(input.seat, &norm.fingerprint);
    let notified_episode =
        resolved_runner_notified_episode((home, engine), (input.seat, &episode), same)?;
    let backoff = runner_backoff_ms(consecutive_failures, input.poll_interval_ms);
    let notice = (!input.suppress_notice
        && consecutive_failures >= RUNNER_FAILURE_STUCK_PASSES
        && notified_episode.as_deref() != Some(episode.as_str()))
    .then(|| build_runner_stuck_notice(input, episode, norm.message.clone()));
    let rec = RunnerErrorRecord {
        role: input.role.to_owned(),
        operation: input.op,
        code: norm.code,
        message: norm.message,
        fingerprint: norm.fingerprint,
        consecutive_failures,
        first_failed_at_ms,
        first_failed_seq,
        last_failed_at_ms: input.now_ms,
        next_retry_at_ms: input
            .now_ms
            .saturating_add(backoff)
            .max(input.min_retry_at_ms.unwrap_or(i64::MIN)),
        notified_episode,
        work_digest: input.work_digest.map(ToOwned::to_owned),
    };
    let below_threshold = !rec.is_stuck();
    map.insert(input.seat.to_owned(), rec);
    home.write_state_map(RUNNER_ERRORS, &map)?;
    if below_threshold && !input.suppress_notice {
        home.clear_stuck_notice(&runner_notice_key(input.seat))?;
        if input.op == RunnerOp::Wake {
            home.clear_stuck_notice(input.seat)?;
        }
    }
    Ok((should_log, notice))
}

fn clear_runner_failure_if(
    home: &InstallationHome,
    seat: &str,
    pred: impl FnOnce(&RunnerErrorRecord) -> bool,
) -> Result<(), String> {
    let map: BTreeMap<String, RunnerErrorRecord> = home.read_state_map(RUNNER_ERRORS)?;
    if map.get(seat).is_some_and(pred) {
        home.clear_runner_failure(seat)?;
    }
    Ok(())
}

fn finish_seat_pass(
    err: &mut impl Write,
    seat: &str,
    ctx: &mut SeatPassCtx<'_>,
    passed: Result<(), SeatPassError>,
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    report_relay_refusals(err, seat, &ctx.refused)?;
    report_seat_notes(err, &ctx.notes)?;
    pending_notices.append(&mut ctx.pending_notices);
    if ctx.ended_under {
        writeln!(
            err,
            "seat {seat}: its thread ended under it; waking a new one"
        )
        .map_err(|e| e.to_string())?;
    }
    match passed {
        Ok(()) | Err(SeatPassError::StuckWake) => Ok(None),
        Err(SeatPassError::Runner(e)) => report_seat_failure(err, seat, &e).map(|()| None),
        Err(SeatPassError::Host(e)) => Ok(Some(e)),
    }
}

struct PassEnv<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
    clock: &'a dyn Clock,
    registry: &'a RunnerRegistry<'a>,
}

type SeatJob = (ActiveSeatInfo, Option<(TurnMeta, WorkerDone)>);

fn run_one_seat(
    env: &PassEnv<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    turns: &mut TurnPool,
    (seat, collected): SeatJob,
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    let config = env.config;
    let Some(runner_id) = seat_runner_id(config, &seat.role) else {
        let field = format!("seating.roles.{}.runner", seat.role);
        return Ok(Some(render_refusal(&env.registry.missing_runner(&field))));
    };
    let (id, options) = (
        seat.id.clone(),
        config.seating.effective_options(&seat.role),
    );
    let mut ctx = SeatPassCtx {
        config,
        home: env.home,
        clock: env.clock,
        trail,
        registry: env.registry,
        profiles: config.seating.effective_profiles(&seat.role),
        seat,
        runner_id,
        options: &options,
        turns,
        refused: Vec::new(),
        notes: Vec::new(),
        ended_under: false,
        pending_notices: Vec::new(),
    };
    let passed = match collected {
        Some((meta, done)) => collect_runtime_turn(&mut ctx, meta, done),
        None => pass_seat(&mut ctx),
    };
    finish_seat_pass(err, &id, &mut ctx, passed, pending_notices)
}

fn collect_turns(
    env: &PassEnv<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (turns, collected): (&mut TurnPool, &mut BTreeSet<String>),
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    let mut pass_err = None;
    for (meta, done) in turns.take_finished() {
        collected.insert(meta.seat.id.clone());
        let job = (meta.seat.clone(), Some((meta, done)));
        let failed = run_one_seat(env, (&mut *trail, &mut *err), turns, job, pending_notices)?;
        pass_err = pass_err.or(failed);
    }
    for (seat, start_seq) in turns.running() {
        if find_seat_ask_since(trail.engine.store(), &seat, start_seq)?.is_some() {
            turns.cancel(&seat);
        }
    }
    let now = env.clock.now_utc_ms().as_i64();
    for (seat, lease) in turns.leases_mut() {
        if let Err(e) = host_lease::heartbeat(env.home, seat, lease, now) {
            report_seat_failure(err, seat, &e)?;
        }
    }
    Ok(pass_err)
}

fn join_turns(
    env: &PassEnv<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    turns: &mut TurnPool,
    pending_notices: &mut Vec<PendingStuckNotice>,
) -> Result<Option<String>, String> {
    let mut pass_err = None;
    let mut collected = BTreeSet::new();
    loop {
        let pool = (&mut *turns, &mut collected);
        let failed = collect_turns(env, (&mut *trail, &mut *err), pool, pending_notices)?;
        pass_err = pass_err.or(failed);
        if turns.is_empty() {
            return Ok(pass_err);
        }
        turns.wait(JOIN_POLL_STEP);
    }
}

const JOIN_POLL_STEP: Duration = Duration::from_millis(25);

fn starts_no_turn(
    config: &HostConfig,
    (turns, collected): (&TurnPool, &BTreeSet<String>),
    seat: &ActiveSeatInfo,
) -> bool {
    turns.contains(&seat.id)
        || collected.contains(&seat.id)
        || (turns.is_holding() && !config.seating.effective_profiles(&seat.role).is_empty())
}

pub(super) fn run_seat_turn_pass(
    config: &HostConfig,
    home: &InstallationHome,
    clock: &dyn Clock,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (seats, turns, mode): (&[ActiveSeatInfo], &mut TurnPool, HostMode),
) -> Result<u64, String> {
    let registry = RunnerRegistry::new(config, home);
    let env = PassEnv {
        config,
        home,
        clock,
        registry: &registry,
    };
    let mut pending_notices = Vec::new();
    let mut collected = BTreeSet::new();
    let pool = (&mut *turns, &mut collected);
    let mut pass_err = collect_turns(&env, (&mut *trail, &mut *err), pool, &mut pending_notices);
    for seat in seats {
        if !matches!(pass_err, Ok(None)) {
            break;
        }
        if starts_no_turn(config, (turns, &collected), seat) {
            continue;
        }
        let job = (seat.clone(), None);
        pass_err = run_one_seat(
            &env,
            (&mut *trail, &mut *err),
            turns,
            job,
            &mut pending_notices,
        );
    }
    if mode == HostMode::Once {
        let joined = join_turns(&env, (&mut *trail, &mut *err), turns, &mut pending_notices);
        pass_err = pass_err.and_then(|first| joined.map(|later| first.or(later)));
    }
    let migrated = migrate_legacy_stuck_notices(config, home, (trail, err));
    let flushed = flush_pending_stuck_notices(config, home, (trail, err), &pending_notices);
    if let Some(err) = pass_err? {
        return Err(err);
    }
    migrated.and(flushed).map(|()| registry.runner_spawns())
}

fn normalize_case_ids(cases: &[CaseId]) -> Vec<CaseId> {
    cases
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn parse_case_id_set(raw: &[String]) -> Vec<CaseId> {
    let unique: BTreeSet<CaseId> = raw
        .iter()
        .filter_map(|item| CaseId::new(item.as_str()).ok())
        .collect();
    unique.into_iter().collect()
}

fn turn_case_ids(home: &InstallationHome, seat: &str) -> Result<Vec<CaseId>, String> {
    let Some(turn) = home.read_turn(seat)? else {
        return Ok(Vec::new());
    };
    Ok(parse_case_id_set(&turn.cases))
}

fn in_flight_work_cases(
    home: &InstallationHome,
    seat: &str,
    state: &SeatRunnerState,
) -> Result<Vec<CaseId>, String> {
    let persisted = parse_case_id_set(&state.in_flight_cases);
    if !persisted.is_empty() {
        return Ok(persisted);
    }
    if state.last_state == RunnerState::Working {
        return turn_case_ids(home, seat);
    }
    Ok(Vec::new())
}

fn attribute_report_work(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    report: &RunnerReport,
    binding: &SeatKey,
    in_flight: &[CaseId],
) -> RunnerReport {
    let mut out = report.clone();
    let valid_in_flight: Vec<CaseId> = in_flight
        .iter()
        .filter(|cid| engine.snapshot(cid).is_some())
        .cloned()
        .collect();
    for work in &mut out.work {
        work.cases.retain(|cid| engine.snapshot(cid).is_some());
        if work.cases.is_empty()
            && !matches!(binding, SeatKey::Case { .. })
            && !valid_in_flight.is_empty()
        {
            work.cases.clone_from(&valid_in_flight);
        }
    }
    out
}

fn seed_in_flight_cases(
    home: &InstallationHome,
    seat: &str,
    state: &mut SeatRunnerState,
) -> Result<(), String> {
    if state.in_flight_cases.is_empty() && state.last_state == RunnerState::Working {
        let seeded = turn_case_ids(home, seat)?;
        if !seeded.is_empty() {
            state.in_flight_cases = seat_case_strings(&seeded);
        }
    }
    Ok(())
}

fn persist_displaced_runtime(
    home: &InstallationHome,
    seat_id: &str,
    seat_holder: Option<&SeatHolder>,
    spilled: &BTreeMap<String, String>,
    state: &mut SeatRunnerState,
) -> Result<(), String> {
    let prev = state.runtime_state.clone();
    if let Some(holder) = seat_holder {
        state.seed_displaced_runtime(holder, spilled);
    } else {
        for (key, value) in spilled {
            if !value.is_empty() {
                state.runtime_state.insert(key.clone(), value.clone());
            }
        }
    }
    if state.runtime_state != prev {
        write_seat_state(home, seat_id, state)?;
    }
    Ok(())
}

fn existing_spilled_from_holder(
    seat_holder: &SeatHolder,
    spilled: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    spilled
        .keys()
        .filter_map(|k| {
            let key = NonEmptyString::new(k).ok()?;
            Some((k.clone(), seat_holder.get(&key)?.as_str().to_owned()))
        })
        .collect()
}

fn invalid_runner_budget_err(reason: String) -> SeatPassError {
    let refusal = cli_refusal(
        "INVALID_RUNNER_OUTPUT",
        reason,
        "Keep report.ref and report.identity short so the encoded seat-bound fact stays under 1024 bytes.",
    );
    SeatPassError::Runner(render_refusal(&refusal))
}

fn record_polled_report(
    ctx: &mut SeatPassCtx<'_>,
    polled: &RunnerReport,
    state: &mut SeatRunnerState,
) -> Result<SpillDelta, SeatPassError> {
    seed_in_flight_cases(ctx.home, &ctx.seat.id, state)?;
    let in_flight = if polled.work.is_empty() || matches!(ctx.seat.binding, SeatKey::Case { .. }) {
        Vec::new()
    } else {
        in_flight_work_cases(ctx.home, &ctx.seat.id, state)?
    };
    record_on_trail(ctx, polled, &in_flight, state)
}

fn record_on_trail(
    ctx: &mut SeatPassCtx<'_>,
    report: &RunnerReport,
    in_flight: &[CaseId],
    state: &mut SeatRunnerState,
) -> Result<SpillDelta, SeatPassError> {
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    if let Some(seat) = ctx.trail.engine.seats().get(&seat_id) {
        let fitted = fit_trail_seat(seat, report, None).map_err(invalid_runner_budget_err)?;
        if report.work.is_empty()
            && report.answers.is_empty()
            && seat.holder() == &fitted.holder
            && seat.identity() == fitted.identity.as_ref()
        {
            return Ok(fitted.delta);
        }
        let displaced = existing_spilled_from_holder(seat.holder(), &fitted.delta.spilled);
        persist_displaced_runtime(
            ctx.home,
            &ctx.seat.id,
            Some(seat.holder()),
            &displaced,
            state,
        )?;
    }
    commit_report_on_trail(ctx, &seat_id, report, in_flight, state)
}

fn commit_report_on_trail(
    ctx: &mut SeatPassCtx<'_>,
    seat_id: &SeatId,
    report: &RunnerReport,
    in_flight: &[CaseId],
    state: &mut SeatRunnerState,
) -> Result<SpillDelta, SeatPassError> {
    let trail = &mut *ctx.trail;
    trail.begin_write()?;
    trail.sync_from_store(slice::from_ref(ctx.config.spec.cases()))?;
    let prev_holder = trail
        .engine
        .seats()
        .get(seat_id)
        .map(|s| s.holder().clone());
    let attributed = attribute_report_work(&trail.engine, report, &ctx.seat.binding, in_flight);
    match record_report(&mut trail.engine, seat_id, &attributed) {
        Ok(recorded) => {
            if let Err(err) = persist_displaced_runtime(
                ctx.home,
                &ctx.seat.id,
                prev_holder.as_ref(),
                &recorded.delta.spilled,
                state,
            ) {
                trail.rollback();
                return Err(SeatPassError::Host(err));
            }
            if let Err(err) = trail.commit() {
                trail.rollback();
                return Err(SeatPassError::Host(err));
            }
            ctx.refused.extend(recorded.refused);
            Ok(recorded.delta)
        }
        Err(EngineError::InvalidSeatBinding { reason }) => {
            trail.rollback();
            Err(invalid_runner_budget_err(reason))
        }
        Err(err) => {
            trail.rollback();
            Err(SeatPassError::Host(engine_err(&err)))
        }
    }
}

fn hold_ref_on_trail(
    ctx: &mut SeatPassCtx<'_>,
    runner_ref: Option<&str>,
    state: &mut SeatRunnerState,
) -> Result<(), String> {
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let trail = &mut *ctx.trail;
    trail.begin_write()?;
    trail.sync_from_store(slice::from_ref(ctx.config.spec.cases()))?;
    let prev_holder = trail
        .engine
        .seats()
        .get(&seat_id)
        .map(|s| s.holder().clone());
    let held = match hold_ref(&mut trail.engine, &seat_id, runner_ref) {
        Ok(held) => held,
        Err(err) => {
            trail.rollback();
            return Err(engine_err(&err));
        }
    };
    if let Err(err) = persist_displaced_runtime(
        ctx.home,
        &ctx.seat.id,
        prev_holder.as_ref(),
        &held.spilled,
        state,
    ) {
        trail.rollback();
        return Err(err);
    }
    if let Err(err) = trail.commit() {
        trail.rollback();
        return Err(err);
    }
    Ok(())
}

fn persist_ctx_route(ctx: &SeatPassCtx<'_>) -> Result<(), String> {
    ctx.home.write_seat_runner(
        &ctx.seat.id,
        &SeatRunnerRoute {
            runner: ctx.runner_id.to_owned(),
            options: ctx.options.clone(),
        },
    )
}

fn seat_ref(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
) -> Result<Option<String>, String> {
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    if let Some(found) = recorded_ref(&ctx.trail.engine, &seat_id) {
        return Ok(Some(found));
    }
    let Some(legacy) = state.legacy_ref.take() else {
        return Ok(None);
    };
    persist_ctx_route(ctx)?;
    hold_ref_on_trail(ctx, Some(&legacy), state)?;
    Ok(Some(legacy))
}

fn live_seat_ref(
    home: &InstallationHome,
    trail: &OpenedTrail,
    sid: &SeatId,
) -> Result<Option<String>, String> {
    recorded_ref(&trail.engine, sid).map_or_else(
        || legacy_seat_ref(home, sid.as_str()),
        |found| Ok(Some(found)),
    )
}

type EndingRef = (String, RefCleanup);

fn ending_ref(
    home: &InstallationHome,
    trail: &OpenedTrail,
    sid: &SeatId,
) -> Result<Option<EndingRef>, String> {
    if let Some(found) = live_seat_ref(home, trail, sid)? {
        return Ok(Some((found, RefCleanup::Clear)));
    }
    if let Some(lost) = read_seat_state(home, sid.as_str())?.lost_ref {
        return Ok(Some((lost, RefCleanup::Lost)));
    }
    if home.read_seat_runner(sid.as_str())?.is_some() {
        return Ok(Some((String::new(), RefCleanup::Keep)));
    }
    Ok(None)
}

fn is_seat_ended_in_trail(engine: &Engine<SqliteTrailStore, ManualClock>, seat: &str) -> bool {
    SeatId::new(seat)
        .ok()
        .and_then(|sid| engine.seats().get(&sid))
        .is_some_and(|rec| rec.as_active().is_none())
}

fn can_delete_seat_root(home: &InstallationHome, seat: &str) -> bool {
    read_seat_state(home, seat).is_ok_and(|state| {
        state.lease.is_none()
            && !state.launch_unresolved
            && state.active_pgid.is_none_or(is_pgid_gone)
    })
}

pub(super) fn sweep_ended_seat_roots_for_engine(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    turns: &TurnPool,
) -> Result<(), String> {
    home.sweep_ended_seat_roots(|seat| {
        !turns.contains(seat)
            && is_seat_ended_in_trail(engine, seat)
            && can_delete_seat_root(home, seat)
    })
}

fn cleanup_safe(home: &InstallationHome, seat: &str) -> Result<bool, String> {
    let mut state = read_seat_state(home, seat)?;
    if state.lease.is_some() {
        return Ok(reconcile_active_launch(home, seat, &mut state)?.is_none());
    }
    Ok(true)
}

pub(super) fn sweep_closed_seat_state(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    turns: &TurnPool,
) -> Result<(), String> {
    let mut first_err = None;
    for seat in home.tracked_seat_state_ids()? {
        if !turns.contains(&seat)
            && is_seat_ended_in_trail(engine, &seat)
            && cleanup_safe(home, &seat)?
            && can_delete_seat_root(home, &seat)
            && let Err(err) = home.clean_seat_private_state(&seat)
        {
            first_err.get_or_insert(err);
        }
    }
    if let Err(err) = sweep_ended_seat_roots_for_engine(engine, home, turns) {
        first_err.get_or_insert(err);
    }
    first_err.map_or(Ok(()), Err)
}

struct CleanupCtx<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
    clock: &'a dyn Clock,
    backoff: BackoffPolicy,
    registry: &'a RunnerRegistry<'a>,
    pending_notices: Vec<PendingStuckNotice>,
}

#[derive(Clone, Copy)]
enum RefCleanup {
    Keep,
    Clear,
    Lost,
}

#[derive(Clone, Copy)]
pub(super) enum RoutePolicy {
    RequireStored,
    AllowCurrentSeating,
}

fn missing_stored_route_refusal(sid: &SeatId, ref_id: &str) -> Refusal {
    cli_refusal(
        "ADOPTION_REFUSED",
        format!(
            "displaced seat {sid} holds live runner ref {ref_id} with no recorded cleanup route"
        ),
        "Let the displaced seat finish and close on its current binding before changing its binding.",
    )
}

fn seat_has_legacy_holder(engine: &Engine<SqliteTrailStore, ManualClock>, sid: &SeatId) -> bool {
    engine.seats().get(sid).is_some_and(|rec| {
        NonEmptyString::new("runner").is_ok_and(|key| rec.holder().contains_key(&key))
    })
}

fn is_manual_in_seating(seating: &SeatingConfig, role: &str) -> bool {
    seating
        .roles
        .get(role)
        .is_some_and(|r| r.mode == SeatingMode::Manual)
}

fn seat_has_runtime_provenance(rec: &SeatRecord, state: &SeatRunnerState) -> bool {
    let get = |k: &str| {
        NonEmptyString::new(k)
            .ok()
            .and_then(|key| rec.holder().get(&key))
            .map(NonEmptyString::as_str)
    };
    if get("runner").is_some() {
        return false;
    }
    if !state.profile_sessions.is_empty() {
        return true;
    }
    get("runtime").is_some_and(|rt| rt.contains("/runtime/")) && get("account").is_some()
}

fn seat_is_runner_runtime_migrated(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    home: &InstallationHome,
    seating: &SeatingConfig,
    routes: &BTreeMap<String, SeatRunnerEntry>,
    (sid, rec): (&SeatId, &SeatRecord),
) -> Result<bool, String> {
    let role = rec.role().as_str();
    if rec.as_active().is_none() || is_manual_in_seating(seating, role) {
        return Ok(false);
    }
    let configured_is_runtime = !seating.effective_profiles(role).is_empty();
    if let Some(entry) = routes.get(sid.as_str()) {
        return Ok(entry.primary.runner.contains("/runtime/") != configured_is_runtime);
    }
    let state = read_seat_state(home, sid.as_str())?;
    let has_ref = recorded_ref(engine, sid).is_some()
        || state.legacy_ref.is_some()
        || state.lost_ref.is_some();
    if !has_ref {
        return Ok(false);
    }
    Ok(seat_has_runtime_provenance(rec, &state) != configured_is_runtime)
}

pub(super) fn displaced_seat_ids_for_seating(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seating: &SeatingConfig,
    home: &InstallationHome,
) -> Result<Vec<SeatId>, String> {
    let mut ids: BTreeSet<SeatId> = engine.mismatched_seat_ids().into_iter().collect();
    let routes = home.read_seat_runners()?;
    for (sid, rec) in engine.seats() {
        if seat_is_runner_runtime_migrated(engine, home, seating, &routes, (sid, rec))? {
            ids.insert(sid.clone());
        }
    }
    Ok(ids.into_iter().collect())
}

pub(super) fn displaced_seat_ids(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    config: &HostConfig,
    home: &InstallationHome,
) -> Result<Vec<SeatId>, String> {
    displaced_seat_ids_for_seating(engine, &config.seating, home)
}

fn fallback_cleanup_route(
    ctx: &CleanupCtx<'_>,
    trail: &OpenedTrail,
    sid: &SeatId,
    role: &str,
) -> Option<SeatRunnerRoute> {
    if is_manual_role(ctx.config, role) {
        return None;
    }
    if let Some(runner) = ctx.config.seating.effective_runner(role) {
        return Some(SeatRunnerRoute {
            runner: runner.to_owned(),
            options: ctx.config.seating.effective_options(role),
        });
    }
    if seat_has_legacy_holder(&trail.engine, sid)
        && let Some(runner) = ctx.config.seating.runner.as_deref()
    {
        return Some(SeatRunnerRoute {
            runner: runner.to_owned(),
            options: ctx.config.seating.options.clone(),
        });
    }
    let runner = seat_runner_id(ctx.config, role)?;
    Some(SeatRunnerRoute {
        runner: runner.to_owned(),
        options: BTreeMap::new(),
    })
}

fn resolve_cleanup_route(
    ctx: &CleanupCtx<'_>,
    trail: &OpenedTrail,
    (sid, role, ref_id): (&SeatId, &str, &str),
    policy: RoutePolicy,
) -> Result<SeatRunnerEntry, String> {
    if let Some(stored) = ctx.home.read_seat_runner(sid.as_str())? {
        return Ok(stored);
    }
    let path = format!("seating.roles.{role}.runner");
    let route = if matches!(policy, RoutePolicy::AllowCurrentSeating)
        && let Some(route) = fallback_cleanup_route(ctx, trail, sid, role)
    {
        route
    } else if matches!(policy, RoutePolicy::RequireStored) {
        return Err(render_refusal(&missing_stored_route_refusal(sid, ref_id)));
    } else {
        return Err(render_refusal(&ctx.registry.missing_runner(&path)));
    };
    Ok(SeatRunnerEntry::new(route))
}

pub(super) fn check_displaced_cleanup_routes<V>(
    home: &InstallationHome,
    trail: &OpenedTrail,
    seating: Option<&SeatingConfig>,
    mut verify_route: V,
) -> Result<Option<Refusal>, String>
where
    V: FnMut(&str, &SeatRunnerRoute) -> Result<(), String>,
{
    let displaced = match seating {
        Some(cfg) => displaced_seat_ids_for_seating(&trail.engine, cfg, home)?,
        None => trail.engine.mismatched_seat_ids(),
    };
    if displaced.is_empty() {
        return Ok(None);
    }
    for sid in &displaced {
        let Some(record) = trail.engine.seats().get(sid) else {
            continue;
        };
        let Some((ref_id, _)) = ending_ref(home, trail, sid)? else {
            continue;
        };
        let Some(entry) = home.read_seat_runner(sid.as_str())? else {
            return Ok(Some(missing_stored_route_refusal(sid, &ref_id)));
        };
        let path = format!("seating.roles.{}.runner", record.role());
        let check = entry
            .remaining_routes()
            .try_for_each(|route| verify_route(&path, route));
        if let Err(err) = check {
            return Ok(Some(cli_refusal(
                "ADOPTION_REFUSED",
                format!(
                    "displaced seat {sid} holds live runner ref {ref_id} whose cleanup runner is unavailable: {err}"
                ),
                "Keep the displaced seat's runner declared with compatible options until it closes, then adopt again.",
            )));
        }
    }
    Ok(None)
}

pub(super) fn end_and_settle_seats<F>(
    (config, home, clock): (&HostConfig, &InstallationHome, &dyn Clock),
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (ended, policy, backoff): (&[SeatId], RoutePolicy, BackoffPolicy),
    still_closable: F,
) -> Result<u64, String>
where
    F: Fn(&Engine<SqliteTrailStore, ManualClock>) -> Vec<SeatId>,
{
    if ended.is_empty() {
        return Ok(0);
    }
    let registry = RunnerRegistry::new(config, home);
    let mut ctx = CleanupCtx {
        config,
        home,
        clock,
        backoff,
        registry: &registry,
        pending_notices: Vec::new(),
    };
    for sid in ended {
        end_and_settle_one_seat(
            &mut ctx,
            (&mut *trail, &mut *err),
            (sid, policy),
            &still_closable,
        )?;
    }
    flush_pending_stuck_notices(config, home, (trail, err), &ctx.pending_notices)?;
    Ok(registry.runner_spawns())
}

fn record_cleanup_report(
    ctx: &CleanupCtx<'_>,
    trail: &mut OpenedTrail,
    sid: &SeatId,
    report: &RunnerReport,
) -> Result<(), String> {
    let mut state = read_seat_state(ctx.home, sid.as_str())?;
    let prev_runtime = state.runtime_state.clone();
    if let Some(seat) = trail.engine.seats().get(sid) {
        state.seed_legacy_runtime(seat.holder());
    }
    let delta = trail
        .engine
        .seats()
        .get(sid)
        .and_then(|seat| fit_trail_seat(seat, report, None).ok())
        .map_or_default(|fitted| fitted.delta);
    state.merge_holder_with_delta(&report.holder, &delta);
    if state.runtime_state != prev_runtime {
        write_seat_state(ctx.home, sid.as_str(), &state)?;
    }
    if report.work.is_empty()
        && partition_holder(&report.holder).trail.is_empty()
        && report.identity.is_none()
    {
        return Ok(());
    }
    commit_cleanup_report(ctx, trail, sid, report, &mut state)
}

fn commit_cleanup_report(
    ctx: &CleanupCtx<'_>,
    trail: &mut OpenedTrail,
    sid: &SeatId,
    report: &RunnerReport,
    state: &mut SeatRunnerState,
) -> Result<(), String> {
    trail.begin_write()?;
    trail.sync_from_store(slice::from_ref(ctx.config.spec.cases()))?;
    let seat = trail
        .engine
        .seats()
        .get(sid)
        .filter(|rec| rec.as_active().is_some())
        .map(|rec| (rec.binding().clone(), rec.holder().clone()));
    if let Some((binding, prev_holder)) = seat {
        let in_flight = if report.work.is_empty() || matches!(binding, SeatKey::Case { .. }) {
            Vec::new()
        } else {
            in_flight_work_cases(ctx.home, sid.as_str(), state)?
        };
        let mut ending = attribute_report_work(&trail.engine, report, &binding, &in_flight);
        ending.answers.clear();
        let recorded = match record_report(&mut trail.engine, sid, &ending) {
            Ok(recorded) => recorded,
            Err(err) => {
                trail.rollback();
                return Err(engine_err(&err));
            }
        };
        if let Err(err) = persist_displaced_runtime(
            ctx.home,
            sid.as_str(),
            Some(&prev_holder),
            &recorded.delta.spilled,
            state,
        ) {
            trail.rollback();
            return Err(err);
        }
    }
    if let Err(err) = trail.commit() {
        trail.rollback();
        return Err(err);
    }
    Ok(())
}

fn resolve_runtime_end_profile(
    ctx: &CleanupCtx<'_>,
    trail: &OpenedTrail,
    (sid, role): (&SeatId, &str),
    route: &SeatRunnerRoute,
) -> (String, Value) {
    let opt_account = route
        .options
        .get("account")
        .and_then(ExactJson::as_str)
        .filter(|s| !s.is_empty());
    let opt_cfg = route.options.get("cfg").map(ExactJson::to_value);
    let matched = ctx
        .config
        .seating
        .effective_profiles(role)
        .iter()
        .find(|p| p.runtime == route.runner && opt_account.is_none_or(|a| p.account == a));
    let holder_account = trail.engine.seats().get(sid).and_then(|rec| {
        NonEmptyString::new("account")
            .ok()
            .and_then(|k| rec.holder().get(&k))
            .map(|v| v.as_str().to_owned())
    });
    let account = opt_account
        .map(ToOwned::to_owned)
        .or_else(|| matched.map(|p| p.account.clone()))
        .or(holder_account)
        .unwrap_or_default();
    let cfg =
        opt_cfg.unwrap_or_else(|| matched.map_or_else(|| json!({}), |p| data_map_to_value(&p.cfg)));
    (account, cfg)
}

fn resolve_runtime_end_session(
    home: &InstallationHome,
    trail: &OpenedTrail,
    (sid, runtime, account): (&SeatId, &str, &str),
    ref_id: &str,
) -> Result<Option<String>, String> {
    if account.is_empty() {
        return Ok(None);
    }
    let state = read_seat_state(home, sid.as_str())?;
    let key = format!("{runtime}@{account}");
    if let Some(found) = state.profile_sessions.get(&key) {
        return Ok(Some(found.clone()));
    }
    if !state.profile_sessions.is_empty() || ref_id.is_empty() {
        return Ok(None);
    }
    let holder_matches = trail.engine.seats().get(sid).is_some_and(|rec| {
        let get = |k: &str| {
            NonEmptyString::new(k)
                .ok()
                .and_then(|key| rec.holder().get(&key))
                .map(NonEmptyString::as_str)
        };
        get("runner").is_none()
            && get("runtime") == Some(runtime)
            && get("account") == Some(account)
    });
    Ok(holder_matches.then(|| ref_id.to_owned()))
}

fn end_runtime_route(
    ctx: &CleanupCtx<'_>,
    trail: &OpenedTrail,
    (sid, role, binding): (&SeatId, &str, &SeatKey),
    (route, ref_id): (&SeatRunnerRoute, &str),
) -> Result<Result<(), String>, String> {
    let path = format!("seating.roles.{role}.runner");
    if let Err(e) = ctx
        .registry
        .verify_runner_route(&path, &route.runner, &route.options)
    {
        return Ok(Err(e));
    }
    let (account, cfg) = resolve_runtime_end_profile(ctx, trail, (sid, role), route);
    let session =
        resolve_runtime_end_session(ctx.home, trail, (sid, &route.runner, &account), ref_id)?;
    let seat_root = ctx.home.seat_root_paths(sid.as_str())?;
    let seat = SeatRef {
        installation: ctx.config.name.clone(),
        seat: sid.as_str().to_owned(),
        role: role.to_owned(),
        binding: binding.clone(),
    };
    let mut args = Map::from_iter([
        (String::from("runtime"), json!(route.runner)),
        (
            String::from("profile"),
            json!({ "runtime": route.runner, "account": account, "cfg": cfg }),
        ),
        (
            String::from("workspace"),
            json!(seat_root.work.display().to_string()),
        ),
        (String::from("seat"), json!(seat)),
    ]);
    if let Some(sref) = session {
        args.insert(String::from("session"), json!(sref));
    }
    ctx.registry.record_spawn();
    match ctx.registry.call_runtime(
        &trail.engine,
        sid.as_str(),
        "runtime:end",
        Value::Object(args),
    ) {
        Ok(_) => Ok(Ok(())),
        Err(e) => Ok(Err(e)),
    }
}

fn end_one_route(
    ctx: &CleanupCtx<'_>,
    trail: &mut OpenedTrail,
    (sid, role, binding): (&SeatId, &str, &SeatKey),
    (route, ref_id): (&SeatRunnerRoute, &str),
) -> Result<Result<(), String>, String> {
    if route.runner.contains("/runtime/") {
        return end_runtime_route(ctx, trail, (sid, role, binding), (route, ref_id));
    }
    let path = format!("seating.roles.{role}.runner");
    if let Err(e) = ctx
        .registry
        .verify_runner_route(&path, &route.runner, &route.options)
    {
        return Ok(Err(e));
    }
    let poll_req = PollRequest {
        runner_ref: ref_id,
        options: &route.options,
    };
    let mut pre_working = false;
    if !ref_id.is_empty()
        && let Ok(report) = ctx
            .registry
            .poll(&trail.engine, sid.as_str(), &route.runner, &poll_req)
    {
        pre_working = report.state == RunnerState::Working;
        record_cleanup_report(ctx, trail, sid, &report)?;
    }
    let req = EndRequest {
        seat: SeatRef {
            installation: ctx.config.name.clone(),
            seat: sid.as_str().to_owned(),
            role: role.to_owned(),
            binding: binding.clone(),
        },
        runner_ref: ref_id,
        options: &route.options,
    };
    if let Err(e) = ctx.registry.end(&trail.engine, &route.runner, &req) {
        return Ok(Err(e));
    }
    if pre_working
        && let Ok(post) = ctx
            .registry
            .poll(&trail.engine, sid.as_str(), &route.runner, &poll_req)
    {
        record_cleanup_report(ctx, trail, sid, &post)?;
    }
    Ok(Ok(()))
}

fn end_live_seat(
    ctx: &mut CleanupCtx<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (sid, role, binding): (&SeatId, String, SeatKey),
    (ref_id, policy): (&str, RoutePolicy),
) -> Result<bool, String> {
    let now_ms = ctx.clock.now_utc_ms().as_i64();
    if ctx.backoff == BackoffPolicy::Honor
        && is_runner_backed_off(ctx.home, sid.as_str(), RunnerOp::End, None, now_ms)?
    {
        return Ok(false);
    }
    let mut entry = resolve_cleanup_route(ctx, trail, (sid, &role, ref_id), policy)?;
    let target = (sid, role.as_str(), &binding);
    let mut failures = Vec::new();
    for route in mem::take(&mut entry.pending_cleanup) {
        if let Err(e) = end_one_route(ctx, trail, target, (&route, ""))? {
            entry.pending_cleanup.push(route);
            failures.push(e);
        }
    }
    if !entry.primary_done {
        match end_one_route(ctx, trail, target, (&entry.primary, ref_id))? {
            Ok(()) => entry.primary_done = true,
            Err(e) => failures.push(e),
        }
    }
    if failures.is_empty() {
        ctx.home.clear_runner_failure(sid.as_str())?;
        return Ok(true);
    }
    ctx.home.save_seat_runner(sid.as_str(), &entry)?;
    let combined = failures.join("; ");
    record_end_failure(ctx, (trail, err), (sid, &role), (&combined, now_ms))?;
    Ok(false)
}

fn record_end_failure(
    ctx: &mut CleanupCtx<'_>,
    (trail, err): (&OpenedTrail, &mut impl Write),
    (sid, role): (&SeatId, &str),
    (raw_err, now_ms): (&str, i64),
) -> Result<(), String> {
    let cases = seat_case_strings(&trail.engine.seat_cases(sid));
    let (should_log, notice) = record_runner_failure(
        (ctx.home, &trail.engine),
        &RunnerFailureInput {
            seat: sid.as_str(),
            role,
            op: RunnerOp::End,
            work_digest: None,
            raw_err,
            cases,
            last_reply: read_seat_state(ctx.home, sid.as_str())
                .ok()
                .and_then(|s| s.last_reply),
            now_ms,
            poll_interval_ms: ctx.config.poll_interval_ms,
            min_retry_at_ms: None,
            suppress_notice: ctx.backoff == BackoffPolicy::Bypass,
        },
    )?;
    if ctx.backoff == BackoffPolicy::Bypass || should_log {
        report_seat_failure(err, sid.as_str(), raw_err)?;
    }
    ctx.pending_notices.extend(notice);
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActiveLaunchGuard {
    Unresolved,
    LivePgid(u32),
}

impl ActiveLaunchGuard {
    const fn pgid(self) -> Option<u32> {
        match self {
            Self::Unresolved => None,
            Self::LivePgid(pgid) => Some(pgid),
        }
    }
}

const fn current_unproven_launch(state: &SeatRunnerState) -> Option<ActiveLaunchGuard> {
    if state.launch_unresolved {
        Some(ActiveLaunchGuard::Unresolved)
    } else if let Some(pgid) = state.active_pgid {
        Some(ActiveLaunchGuard::LivePgid(pgid))
    } else {
        None
    }
}

fn unproven_exit_episode(seat: &str, guard: ActiveLaunchGuard) -> String {
    match guard {
        ActiveLaunchGuard::LivePgid(pgid) => format!("unproven-exit:{seat}:{pgid}"),
        ActiveLaunchGuard::Unresolved => format!("unproven-exit:{seat}:unresolved"),
    }
}

fn clear_unproven_exit_turn(home: &InstallationHome, seat: &str) -> Result<(), String> {
    if home
        .read_turn(seat)?
        .is_some_and(|rec| matches!(rec.reason, Some(StuckReason::TurnExitUnproven { .. })))
    {
        home.remove_turn(seat)?;
        home.clear_stuck_notice(seat)?;
    }
    Ok(())
}

fn reconcile_active_launch(
    home: &InstallationHome,
    seat: &str,
    state: &mut SeatRunnerState,
) -> Result<Option<ActiveLaunchGuard>, String> {
    if state.launch_unresolved {
        return Ok(Some(ActiveLaunchGuard::Unresolved));
    }
    let Some(pgid) = state.active_pgid else {
        host_lease::release(home, seat, state)?;
        return Ok(None);
    };
    if is_pgid_gone(pgid) {
        state.active_pgid = None;
        write_seat_state(home, seat, state)?;
        host_lease::release(home, seat, state)?;
        clear_unproven_exit_turn(home, seat)?;
        return Ok(None);
    }
    Ok(Some(ActiveLaunchGuard::LivePgid(pgid)))
}

type UnprovenWork<'a> = (Vec<String>, Option<String>, Option<&'a SeatWork>);

fn record_unproven_exit_stuck(
    home: &InstallationHome,
    (seat, role, state, guard): (&str, &str, &SeatRunnerState, ActiveLaunchGuard),
    (cases, digest, work): UnprovenWork<'_>,
) -> Result<Option<PendingStuckNotice>, String> {
    let episode = unproven_exit_episode(seat, guard);
    let prev = home.read_turn(seat)?;
    let already = prev.as_ref().is_some_and(|p| {
        p.phase == TurnPhase::Stuck && p.notified_episode.as_deref() == Some(episode.as_str())
    }) || has_delivered_stuck_notice(home, seat, &episode)?;
    let reason = StuckReason::TurnExitUnproven { pgid: guard.pgid() };
    let record = TurnRecord {
        seat: seat.to_owned(),
        thread: prev.as_ref().map_or_default(|p| p.thread.clone()),
        digest: digest.unwrap_or_else(|| prev.as_ref().map_or_default(|p| p.digest.clone())),
        told_turn: prev.as_ref().map_or_else(
            || format!("turn:{}", state.completed_turns),
            |p| p.told_turn.clone(),
        ),
        phase: TurnPhase::Stuck,
        cases: cases.clone(),
        debt_digests: work.map_or_else(
            || prev.as_ref().map_or_default(|p| p.debt_digests.clone()),
            |w| w.debt_digests().unwrap_or_default(),
        ),
        standing_only: work.map_or_else(
            || prev.as_ref().is_some_and(|p| p.standing_only),
            |w| w.standing_only,
        ),
        standing_digests: work.map_or_else(
            || prev.as_ref().map_or_default(|p| p.standing_digests.clone()),
            |w| w.standing_digests().unwrap_or_default(),
        ),
        reason: Some(reason.clone()),
        notified_episode: Some(episode.clone()),
        started_at_ms: None,
    };
    home.write_turn(&record)?;
    Ok((!already).then(|| PendingStuckNotice {
        storage_key: seat.to_owned(),
        episode,
        seat: seat.to_owned(),
        seat_role: role.to_owned(),
        cases,
        reason,
        last_reply: state.last_reply.clone(),
        runner_episode: None,
    }))
}

fn end_and_settle_one_seat<F>(
    ctx: &mut CleanupCtx<'_>,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (sid, policy): (&SeatId, RoutePolicy),
    still_closable: &F,
) -> Result<(), String>
where
    F: Fn(&Engine<SqliteTrailStore, ManualClock>) -> Vec<SeatId>,
{
    let Some(record) = trail.engine.seats().get(sid) else {
        return Ok(());
    };
    if record.as_active().is_none() {
        return Ok(());
    }
    let role = record.role().as_str().to_owned();
    let binding = record.binding().clone();
    let mut state = read_seat_state(ctx.home, sid.as_str())?;
    if let Some(guard) = reconcile_active_launch(ctx.home, sid.as_str(), &mut state)? {
        let cases = seat_case_strings(&trail.engine.seat_cases(sid));
        let notice = record_unproven_exit_stuck(
            ctx.home,
            (sid.as_str(), &role, &state, guard),
            (cases, None, None),
        )?;
        if let Some(item) = notice {
            report_seat_failure(err, sid.as_str(), &item.reason.summary())?;
            ctx.pending_notices.push(item);
        }
        return Ok(());
    }
    let cleanup = if let Some((ref_id, cleanup)) = ending_ref(ctx.home, trail, sid)? {
        if !end_live_seat(ctx, (trail, err), (sid, role, binding), (&ref_id, policy))? {
            return Ok(());
        }
        cleanup
    } else {
        RefCleanup::Keep
    };
    commit_settled_seat(ctx, trail, (sid, cleanup), still_closable)
}

fn commit_settled_seat<F>(
    ctx: &CleanupCtx<'_>,
    trail: &mut OpenedTrail,
    (sid, cleanup): (&SeatId, RefCleanup),
    still_closable: &F,
) -> Result<(), String>
where
    F: Fn(&Engine<SqliteTrailStore, ManualClock>) -> Vec<SeatId>,
{
    trail.begin_write()?;
    trail.sync_from_store(slice::from_ref(ctx.config.spec.cases()))?;
    let still = still_closable(&trail.engine);
    if let Err(err) = settle_ended_seat(ctx.home, trail, sid, cleanup, &still) {
        trail.rollback();
        return Err(err);
    }
    if let Err(err) = trail.commit() {
        trail.rollback();
        return Err(err);
    }
    ctx.home.clean_seat_private_state(sid.as_str())
}

fn settle_ended_seat(
    home: &InstallationHome,
    trail: &mut OpenedTrail,
    seat_id: &SeatId,
    cleanup: RefCleanup,
    still_ended: &[SeatId],
) -> Result<(), String> {
    let Some(prev_holder) = trail
        .engine
        .seats()
        .get(seat_id)
        .filter(|rec| rec.as_active().is_some())
        .map(|rec| rec.holder().clone())
    else {
        return Ok(());
    };
    if matches!(cleanup, RefCleanup::Clear) {
        let held = hold_ref(&mut trail.engine, seat_id, None).map_err(|e| engine_err(&e))?;
        let mut state = read_seat_state(home, seat_id.as_str())?;
        persist_displaced_runtime(
            home,
            seat_id.as_str(),
            Some(&prev_holder),
            &held.spilled,
            &mut state,
        )?;
    }
    if still_ended.contains(seat_id) {
        drop(
            trail
                .engine
                .close_seat(seat_id)
                .map_err(|e| engine_err(&e))?,
        );
    }
    Ok(())
}

struct SeatPassCtx<'a> {
    config: &'a HostConfig,
    home: &'a InstallationHome,
    clock: &'a dyn Clock,
    trail: &'a mut OpenedTrail,
    registry: &'a RunnerRegistry<'a>,
    seat: ActiveSeatInfo,
    runner_id: &'a str,
    profiles: &'a [ProfileConfig],
    options: &'a BTreeMap<String, ExactJson>,
    turns: &'a mut TurnPool,
    refused: Vec<RelayRefusal>,
    notes: Vec<String>,
    ended_under: bool,
    pending_notices: Vec<PendingStuckNotice>,
}

fn seat_context(ctx: &SeatPassCtx<'_>) -> SeatRef {
    SeatRef {
        installation: ctx.config.name.clone(),
        seat: ctx.seat.id.clone(),
        role: ctx.seat.role.clone(),
        binding: ctx.seat.binding.clone(),
    }
}

fn seat_case_strings(cases: &[CaseId]) -> Vec<String> {
    cases.iter().map(|c| c.as_str().to_owned()).collect()
}

fn build_seat_turn(ctx: &SeatPassCtx<'_>, digest: String) -> Result<Option<Turn>, String> {
    let role = RoleName::new(&ctx.seat.role).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let progresses: Vec<(CaseId, CaseProgress)> = ctx
        .seat
        .cases
        .iter()
        .filter_map(|cid| Some((cid.clone(), ctx.trail.engine.case_progress(cid)?)))
        .collect();
    let refs: Vec<(&CaseId, &CaseProgress)> = progresses.iter().map(|(cid, p)| (cid, p)).collect();
    Ok(Turn::from_actionable(
        ctx.seat.id.clone(),
        &role,
        &refs,
        digest,
    ))
}

fn refresh_seat_work(ctx: &mut SeatPassCtx<'_>) -> Result<(), String> {
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let debts = ctx.trail.engine.seat_debts(&seat_id);
    let messages = ctx.trail.engine.seat_messages(&seat_id);
    let built = build_seat_work(&ctx.trail.engine, seat_id.as_str(), &debts, &messages);
    ctx.seat.work = built.work;
    ctx.seat.cases = built.cases;
    ctx.seat.work_cases = built.work_cases;
    ctx.seat.debt_lines = built.debt_lines;
    ctx.seat.unread_lines = built.unread_lines;
    ctx.seat.wake_debts = built.wake_debts;
    Ok(())
}

fn end_polled_seat(
    ctx: &mut SeatPassCtx<'_>,
    ref_id: &str,
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    ctx.home.remove_turn(&ctx.seat.id)?;
    ctx.home.clear_stuck_notice(&ctx.seat.id)?;
    ctx.home.clear_runner_failure(&ctx.seat.id)?;
    state.mark_lost(ref_id);
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    hold_ref_on_trail(ctx, None, state)?;
    ctx.ended_under = true;
    Ok(())
}

fn sync_and_refresh_seat(ctx: &mut SeatPassCtx<'_>) -> Result<bool, String> {
    ctx.trail
        .sync_from_store(slice::from_ref(ctx.config.spec.cases()))?;
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let active = ctx.trail.engine.seats().get(&seat_id).is_some_and(|rec| {
        rec.as_active().is_some() && ctx.trail.engine.seat_matches_binding(&seat_id)
    });
    if !active {
        return Ok(false);
    }
    refresh_seat_work(ctx)?;
    Ok(true)
}

fn reset_wake_failed_turn(home: &InstallationHome, seat: &str) -> Result<(), String> {
    if home
        .read_turn(seat)?
        .is_some_and(|rec| rec.is_wake_failure())
    {
        home.remove_turn(seat)?;
        home.clear_stuck_notice(seat)?;
    }
    Ok(())
}

fn clear_poll_failure(
    home: &InstallationHome,
    seat: &str,
    state: RunnerState,
) -> Result<(), String> {
    clear_runner_failure_if(home, seat, |r| {
        r.operation == RunnerOp::Poll
            || (r.operation == RunnerOp::Wake && state == RunnerState::Working)
    })
}

fn seat_backoff_status(
    ctx: &mut SeatPassCtx<'_>,
    now_ms: i64,
) -> Result<(bool, bool), SeatPassError> {
    let map: BTreeMap<String, RunnerErrorRecord> = ctx.home.read_state_map(RUNNER_ERRORS)?;
    let Some(rec) = map.get(&ctx.seat.id) else {
        return Ok((false, false));
    };
    if rec.operation == RunnerOp::End {
        return Ok((false, false));
    }
    if now_ms >= rec.next_retry_at_ms {
        return Ok((false, true));
    }
    match rec.operation {
        RunnerOp::Poll => Ok((true, true)),
        RunnerOp::Wake => {
            if !sync_and_refresh_seat(ctx)? {
                return Ok((true, true));
            }
            let digest = ctx
                .seat
                .work
                .digest()
                .map_err(|e| format!("HOST_ERROR: {e}"))?;
            Ok((rec.work_digest.as_deref() == Some(digest.as_str()), true))
        }
        RunnerOp::End => Ok((false, false)),
    }
}

pub(super) fn can_skip_idle_poll(
    state: &SeatRunnerState,
    prev_turn: Option<&TurnRecord>,
    seat: &ActiveSeatInfo,
    (ref_id, config_name, now_ms): (&str, &str, TimestampMs),
) -> Result<bool, String> {
    if state.last_state != RunnerState::Idle {
        return Ok(false);
    }
    if prev_turn.map(|t| t.phase) != Some(TurnPhase::Clear) {
        return Ok(false);
    }
    let turn_marker = prev_turn.map_or_else(
        || format!("turn:{}", state.completed_turns),
        |turn| turn.told_turn.clone(),
    );
    let idle_snapshot = ThreadSnapshot {
        id: ref_id.to_owned(),
        title: format!("telar {config_name} {} · {}", seat.id, seat.role),
        status: ThreadStatus::Idle,
        turn_marker,
    };
    let cases = seat_case_strings(&seat.cases);
    let outcome = decide_turn(prev_turn, &seat.work, cases, &idle_snapshot, now_ms)
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    Ok(matches!(outcome, TurnOutcome::NoOp))
}

fn polled_snapshot(
    config_name: &str,
    seat: &ActiveSeatInfo,
    ref_id: &str,
    state: &SeatRunnerState,
    polled: &RunnerReport,
) -> ThreadSnapshot {
    let turn_marker = polled.work.last().map_or_else(
        || format!("turn:{}", state.completed_turns),
        |w| format!("turn:{}:{}", state.completed_turns, w.id.as_str()),
    );
    ThreadSnapshot {
        id: ref_id.to_owned(),
        title: format!("telar {config_name} {} · {}", seat.id, seat.role),
        status: match state.last_state {
            RunnerState::Working => ThreadStatus::Busy,
            RunnerState::Idle | RunnerState::Ended => ThreadStatus::Idle,
        },
        turn_marker,
    }
}

fn apply_polled_report(
    ctx: &mut SeatPassCtx<'_>,
    ref_id: &str,
    state: &mut SeatRunnerState,
    polled: &RunnerReport,
) -> Result<bool, SeatPassError> {
    let delta = record_polled_report(ctx, polled, state)?;
    if state.apply_poll_with_delta(polled, &delta) {
        end_polled_seat(ctx, ref_id, state)?;
        return Ok(true);
    }
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    Ok(false)
}

fn pass_seat(ctx: &mut SeatPassCtx<'_>) -> Result<(), SeatPassError> {
    if !ctx.profiles.is_empty() {
        return pass_runtime_seat(ctx);
    }
    let (config, home) = (ctx.config, ctx.home);
    let mut state = read_seat_state(home, &ctx.seat.id)?;
    let Some(ref_id) = seat_ref(ctx, &mut state)? else {
        return wake_initial_seat(ctx, &mut state);
    };
    let now = ctx.clock.now_utc_ms();
    let (backed_off, has_error) = seat_backoff_status(ctx, now.as_i64())?;
    if backed_off {
        return Ok(());
    }
    let prev = home.read_turn(&ctx.seat.id)?;
    if !has_error
        && can_skip_idle_poll(
            &state,
            prev.as_ref(),
            &ctx.seat,
            (&ref_id, &config.name, now),
        )?
    {
        return Ok(());
    }
    let polled = match ctx.registry.poll(
        &ctx.trail.engine,
        &ctx.seat.id,
        ctx.runner_id,
        &PollRequest {
            runner_ref: &ref_id,
            options: ctx.options,
        },
    ) {
        Ok(polled) => polled,
        Err(err) => {
            reset_wake_failed_turn(home, &ctx.seat.id)?;
            return handle_poll_failure(ctx, state.last_reply.clone(), &err, now.as_i64());
        }
    };
    clear_poll_failure(home, &ctx.seat.id, polled.state)?;
    if apply_polled_report(ctx, &ref_id, &mut state, &polled)? {
        return Ok(());
    }
    if !sync_and_refresh_seat(ctx)? {
        return Ok(());
    }
    let snapshot = polled_snapshot(&config.name, &ctx.seat, &ref_id, &state, &polled);
    let prev = home.read_turn(&ctx.seat.id)?;
    apply_pass_outcome(ctx, &ref_id, &mut state, prev.as_ref(), &snapshot)
}

fn seat_runner_id<'a>(c: &'a HostConfig, role: &str) -> Option<&'a str> {
    c.seating
        .effective_profiles(role)
        .first()
        .map(|p| p.runtime.as_str())
        .or_else(|| c.seating.effective_runner(role))
}

fn runtime_idle_snapshot(ctx: &SeatPassCtx<'_>, id: &str, completed_turns: u64) -> ThreadSnapshot {
    ThreadSnapshot {
        id: id.to_owned(),
        title: format!(
            "telar {} {} · {}",
            ctx.config.name, ctx.seat.id, ctx.seat.role
        ),
        status: ThreadStatus::Idle,
        turn_marker: format!("turn:{completed_turns}"),
    }
}

fn mark_turn_exit_unproven(
    ctx: &mut SeatPassCtx<'_>,
    state: &SeatRunnerState,
    guard: ActiveLaunchGuard,
) -> Result<(), SeatPassError> {
    let _ = sync_and_refresh_seat(ctx)?;
    let cases = if ctx.seat.cases.is_empty() {
        SeatId::new(ctx.seat.id.as_str())
            .ok()
            .map_or_else(Vec::new, |sid| {
                seat_case_strings(&ctx.trail.engine.seat_cases(&sid))
            })
    } else {
        seat_case_strings(&ctx.seat.cases)
    };
    let digest = ctx.seat.work.digest().ok();
    let notice = record_unproven_exit_stuck(
        ctx.home,
        (&ctx.seat.id, &ctx.seat.role, state, guard),
        (cases, digest, Some(&ctx.seat.work)),
    )?;
    ctx.pending_notices.extend(notice);
    Ok(())
}

fn pass_runtime_seat(ctx: &mut SeatPassCtx<'_>) -> Result<(), SeatPassError> {
    let mut state = read_seat_state(ctx.home, &ctx.seat.id)?;
    if let Some(guard) = reconcile_active_launch(ctx.home, &ctx.seat.id, &mut state)? {
        return mark_turn_exit_unproven(ctx, &state, guard);
    }
    let sref = seat_ref(ctx, &mut state)?;
    let now = ctx.clock.now_utc_ms();
    let (backed_off, has_error) = seat_backoff_status(ctx, now.as_i64())?;
    if backed_off || !sync_and_refresh_seat(ctx)? {
        return Ok(());
    }
    let prev = ctx.home.read_turn(&ctx.seat.id)?;
    let relaunch = state.last_state == RunnerState::Working;
    if !relaunch && let Some(id) = sref {
        if !has_error
            && can_skip_idle_poll(
                &state,
                prev.as_ref(),
                &ctx.seat,
                (&id, &ctx.config.name, now),
            )?
        {
            return Ok(());
        }
        let snap = runtime_idle_snapshot(ctx, &id, state.completed_turns);
        return apply_pass_outcome(ctx, &id, &mut state, prev.as_ref(), &snap);
    }
    if relaunch {
        state.last_state = RunnerState::Idle;
        state.in_flight_cases.clear();
        write_seat_state(ctx.home, &ctx.seat.id, &state)?;
    }
    if !ctx.seat.work.has_work() {
        if let Some(id) = sref {
            let snap = runtime_idle_snapshot(ctx, &id, state.completed_turns);
            return apply_pass_outcome(ctx, &id, &mut state, prev.as_ref(), &snap);
        }
        return Ok(clear_initial_empty_work(ctx, prev.as_ref())?);
    }
    let digest = ctx
        .seat
        .work
        .digest()
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    if !relaunch && initial_wake_skipped(ctx, prev.as_ref(), &digest)? {
        return Ok(());
    }
    let kind = initial_wake_kind(&ctx.seat.work);
    run_runtime_turn(ctx, &mut state, (prev.as_ref(), kind, &digest), None)
}

type WakeMeta<'a> = (Option<&'a TurnRecord>, Option<&'a str>, &'a str);
type RuntimeWakeMeta<'a> = (Option<&'a TurnRecord>, WakeKind, &'a str);
type RefreshedWake = (WakeKind, String);
type FinishTurnInputs<'a> = (u64, u64, &'a [CaseId], TurnRecord, &'a AcpRunOut);

enum ProfileTurnStep {
    Done,
    Limited {
        retry_after_ms: Option<i64>,
        reason: String,
        runner_ref: String,
    },
}

fn profile_session_ref(
    ctx: &SeatPassCtx<'_>,
    state: &SeatRunnerState,
    profile: &ProfileConfig,
) -> Option<String> {
    if let Some(found) = state.profile_sessions.get(&profile.key()) {
        return Some(found.clone());
    }
    if !state.profile_sessions.is_empty() {
        return None;
    }
    let seat_id = SeatId::new(ctx.seat.id.as_str()).ok()?;
    let holder = ctx.trail.engine.seats().get(&seat_id)?.holder();
    let get = |k: &str| NonEmptyString::new(k).ok().and_then(|key| holder.get(&key));
    let ref_val = get("ref")?.as_str();
    if get("runner").is_some() {
        return None;
    }
    let rt = get("runtime").map(NonEmptyString::as_str);
    let acct = get("account").map(NonEmptyString::as_str);
    let matches = (rt == Some(profile.runtime.as_str()) && acct == Some(profile.account.as_str()))
        || (rt.is_none() && acct.is_none() && ctx.profiles.len() == 1);
    matches.then(|| ref_val.to_owned())
}

fn is_profile_cooled_down(state: &SeatRunnerState, profile: &ProfileConfig, now_ms: i64) -> bool {
    state
        .profile_retry_after_ms
        .get(&profile.key())
        .is_some_and(|&until| now_ms < until)
}

fn next_profile_after_exhaustion(
    profiles: &[ProfileConfig],
    state: &SeatRunnerState,
    now_ms: i64,
) -> (Option<usize>, Option<i64>) {
    if let Some((idx, _)) = profiles
        .iter()
        .enumerate()
        .find(|(_, prof)| !is_profile_cooled_down(state, prof, now_ms))
    {
        return (Some(idx), None);
    }
    profiles
        .iter()
        .enumerate()
        .filter_map(|(idx, prof)| {
            let ts = *state.profile_retry_after_ms.get(&prof.key())?;
            Some((idx, ts))
        })
        .min_by_key(|&(_, ts)| ts)
        .map_or((None, None), |(idx, ts)| (Some(idx), Some(ts)))
}

fn runtime_turn_prompt(
    ctx: &mut SeatPassCtx<'_>,
    sref: Option<&str>,
    kind: WakeKind,
    digest: &str,
) -> Result<String, String> {
    if sref.is_some() {
        build_followup_prompt(ctx, kind, digest)
    } else {
        build_initial_prompt(ctx, digest)
    }
}

fn prepare_runtime_seat_dirs(
    home: &InstallationHome,
    seat: &str,
    cfg: &HostConfig,
) -> Result<(SeatRootPaths, PreparedSharedCaches), String> {
    let seat_root = home.ensure_seat_root(seat)?;
    let mut shared_caches = PreparedSharedCaches::new();
    for (name, cache) in &cfg.shared_caches {
        let dir = home.prepare_shared_cache(name, cache.max_bytes)?;
        shared_caches.insert(name.clone(), dir);
    }
    Ok((seat_root, shared_caches))
}

fn save_completed_runtime_turn(
    ctx: &SeatPassCtx<'_>,
    rec: &mut TurnRecord,
    (runner_ref, completed_turns): (String, u64),
    outcome: WorkOutcome,
) -> Result<(), String> {
    ctx.home.clear_runner_failure(&ctx.seat.id)?;
    ctx.home.clear_stuck_notice(&ctx.seat.id)?;
    rec.thread = runner_ref;
    if outcome == WorkOutcome::Asked {
        rec.phase = TurnPhase::Asked;
        rec.told_turn = format!("turn:{completed_turns}");
        rec.started_at_ms = None;
    } else {
        rec.started_at_ms = Some(ctx.clock.now_utc_ms().as_i64());
    }
    ctx.home.write_turn(rec)
}

fn refresh_after_limited_turn(
    ctx: &mut SeatPassCtx<'_>,
) -> Result<Option<RefreshedWake>, SeatPassError> {
    if !sync_and_refresh_seat(ctx)? || !ctx.seat.work.has_work() {
        ctx.home.clear_runner_failure(&ctx.seat.id)?;
        ctx.home.clear_stuck_notice(&ctx.seat.id)?;
        return Ok(None);
    }
    let next_digest = ctx
        .seat
        .work
        .digest()
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    if build_seat_turn(ctx, next_digest.clone())?.is_none() {
        ctx.home.clear_runner_failure(&ctx.seat.id)?;
        ctx.home.clear_stuck_notice(&ctx.seat.id)?;
        return Ok(None);
    }
    Ok(Some((initial_wake_kind(&ctx.seat.work), next_digest)))
}

type RoutedProfiles<'a> = Vec<(usize, &'a ProfileConfig)>;

fn profile_order(
    ctx: &SeatPassCtx<'_>,
    hook: &str,
    selected: &[(usize, &ProfileConfig)],
) -> Result<Vec<String>, String> {
    let accounts: Vec<_> = selected.iter().map(|(_, p)| &p.account).collect();
    let cases: Vec<_> = ctx
        .seat
        .work_cases
        .iter()
        .filter_map(|id| ctx.trail.engine.snapshot(id))
        .map(|case| {
            json!({
                "protocol": case.protocol().as_str(),
                "data": data_map_to_value(case.data()),
                "scope": case.scope()
            })
        })
        .collect();
    let seat = serde_json::to_value(seat_context(ctx)).map_err(|e| e.to_string())?;
    let args = json!({
        "config": ctx.config.profile_config,
        "binding": seat.get("binding"),
        "role": ctx.seat.role,
        "cases": cases,
        "accounts": accounts
    });
    let value = ctx.registry.call_runtime(
        &ctx.trail.engine,
        &ctx.seat.id,
        &format!("hook:{hook}"),
        args,
    )?;

    serde_json::from_value(value).map_err(|e| format!("PROFILE_ROUTE_INVALID: {e}"))
}

fn routed_profiles<'a>(
    ctx: &SeatPassCtx<'a>,
    state: &SeatRunnerState,
    now: i64,
) -> Result<RoutedProfiles<'a>, String> {
    let selected: Vec<_> = ctx
        .profiles
        .iter()
        .enumerate()
        .filter(|(_, p)| !is_profile_cooled_down(state, p, now))
        .collect();
    let Some(hook) = ctx
        .config
        .seating
        .roles
        .get(&ctx.seat.role)
        .and_then(|r| r.profile_hook.as_ref())
    else {
        return Ok(selected);
    };
    let order = profile_order(ctx, hook, &selected)?;
    let mut available: BTreeMap<_, _> = selected
        .into_iter()
        .map(|item| (item.1.account.as_str(), item))
        .collect();
    order
        .iter()
        .map(|account| {
            available.remove(account.as_str()).ok_or_else(|| {
                String::from("PROFILE_ROUTE_INVALID: expected a subset of eligible accounts")
            })
        })
        .collect()
}

fn select_runtime_profile(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    idx: usize,
) -> Result<Option<usize>, String> {
    let Some(machine) = ctx
        .config
        .seating
        .roles
        .get(&ctx.seat.role)
        .and_then(|r| r.machine.as_deref())
    else {
        return Ok(Some(idx));
    };
    let now = ctx.clock.now_utc_ms().as_i64();
    let profiles = routed_profiles(ctx, state, now)?;
    let request = host_lease::Request {
        home: ctx.home,
        machine,
        seat: &ctx.seat.id,
        now,
        profiles,
    };
    match host_lease::acquire(&request, state)? {
        Admission::Granted(index) => Ok(Some(index)),
        Admission::Wait { reason, retry_at } => {
            let retry = retry_at.map_or_else(String::new, |at| format!("; retry at {at}"));
            ctx.notes.push(format!("CAPACITY_WAIT: {reason}{retry}"));
            Ok(None)
        }
    }
}

fn run_runtime_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    meta: RuntimeWakeMeta<'_>,
    rec_opt: Option<TurnRecord>,
) -> Result<(), SeatPassError> {
    if build_seat_turn(ctx, meta.2.to_owned())?.is_none() || ctx.profiles.is_empty() {
        return Ok(());
    }
    start_next_profile(ctx, state, meta, (BTreeSet::new(), None), rec_opt)
}

type Attempts = (BTreeSet<String>, Option<(String, String)>);

fn start_next_profile(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, kind, digest): RuntimeWakeMeta<'_>,
    (attempted, last_limited): Attempts,
    rec_opt: Option<TurnRecord>,
) -> Result<(), SeatPassError> {
    let len = ctx.profiles.len();
    let start = state.active_profile_index.checked_rem(len).unwrap_or(0);
    for offset in 0..len {
        if let Some(guard) = current_unproven_launch(state) {
            return mark_turn_exit_unproven(ctx, state, guard);
        }
        let idx = start.saturating_add(offset).checked_rem(len).unwrap_or(0);
        let Some(idx) = select_runtime_profile(ctx, state, idx)? else {
            return Ok(());
        };
        let Some(profile) = ctx.profiles.get(idx) else {
            break;
        };
        let now_ms = ctx.clock.now_utc_ms().as_i64();
        let tried =
            attempted.contains(&profile.key()) || is_profile_cooled_down(state, profile, now_ms);
        if state.lease.is_none() && tried {
            continue;
        }
        state.profile_retry_after_ms.remove(&profile.key());
        state.active_profile_index = idx;
        let meta = (prev, kind, digest);
        let started = execute_one_profile_turn(ctx, profile, state, meta, (attempted, rec_opt));
        if !ctx.turns.contains(&ctx.seat.id) {
            host_lease::release(ctx.home, &ctx.seat.id, state)?;
        }
        return started;
    }
    fail_all_profiles_limited(ctx, state, (prev, digest), last_limited)
}

fn seat_authored_case(entry: &Entry, seat: &SeatId) -> Option<CaseId> {
    if let Fact::AnswerRecorded {
        case_id, seat_id, ..
    }
    | Fact::MessageRead {
        case_id, seat_id, ..
    }
    | Fact::MessageAcked {
        case_id, seat_id, ..
    } = entry.fact()
    {
        return (seat_id == seat).then(|| case_id.clone());
    }
    if let Fact::MessageRecorded {
        case_id,
        origin: MessageOrigin::DirectSeat { from_seat },
        ..
    } = entry.fact()
    {
        return (from_seat == seat).then(|| case_id.clone());
    }
    if let Fact::CaseWaitRecorded {
        case_id, by_seat, ..
    }
    | Fact::CaseWithdrawn {
        case_id, by_seat, ..
    } = entry.fact()
    {
        return (by_seat == seat).then(|| case_id.clone());
    }
    if let Fact::CaseOpened { case_id, .. } = entry.fact() {
        let p = entry.provenance();
        let owned = p.reference() == Some(seat.as_str()) || p.source() == seat.as_str();
        return owned.then(|| case_id.clone());
    }
    None
}

fn served_runtime_turn_cases(
    ctx: &SeatPassCtx<'_>,
    start_seq: u64,
    woken: &[CaseId],
) -> Result<Vec<CaseId>, String> {
    if matches!(ctx.seat.binding, SeatKey::Case { .. }) {
        return Ok(woken.to_vec());
    }
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let store = ctx.trail.engine.store();
    let stored = Seq::new(start_seq)
        .map_or_else(|| store.read_all(), |after| store.read_since(after))
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let mut served: BTreeSet<CaseId> = woken.iter().cloned().collect();
    for raw in stored {
        if let Ok(entry) = raw.check()
            && let Some(cid) = seat_authored_case(&entry, &seat_id)
        {
            served.insert(cid);
        }
    }
    Ok(served.into_iter().collect())
}

fn runtime_route(profile: &ProfileConfig) -> SeatRunnerRoute {
    let mut options = BTreeMap::new();
    options.insert(
        String::from("account"),
        ExactJson::String(profile.account.clone()),
    );
    options.insert(String::from("cfg"), ExactJson::Object(profile.cfg.clone()));
    SeatRunnerRoute {
        runner: profile.runtime.clone(),
        options,
    }
}

fn pin_leased_account(req: &mut StdioRequest, profile: &ProfileConfig) {
    req.env.retain(|(key, _)| key != "TELAR_ACCOUNT");
    req.env
        .push(("TELAR_ACCOUNT".to_owned(), profile.account.clone()));
}

fn execute_one_profile_turn(
    ctx: &mut SeatPassCtx<'_>,
    profile: &ProfileConfig,
    state: &mut SeatRunnerState,
    (prev, kind, digest): RuntimeWakeMeta<'_>,
    (attempted, rec_opt): (BTreeSet<String>, Option<TurnRecord>),
) -> Result<(), SeatPassError> {
    let tb = state.completed_turns;
    let woken = normalize_case_ids(&ctx.seat.work_cases);
    let sref = profile_session_ref(ctx, state, profile);
    let prompt = runtime_turn_prompt(ctx, sref.as_deref(), kind, digest)?;
    let (seat, timeout) = (seat_context(ctx), ctx.config.seating.wake_timeout_ms);
    let (root, caches) = prepare_runtime_seat_dirs(ctx.home, &ctx.seat.id, ctx.config)?;
    ctx.home
        .write_seat_runner(&ctx.seat.id, &runtime_route(profile))?;
    let inp = (sref.as_deref(), prompt.as_str(), &root, &caches, timeout);
    let (pv, mut req, deadline, eff_prompt) =
        match prepare_acp_turn((ctx.registry, &ctx.trail.engine), (&seat, profile), inp) {
            Ok(p) => p,
            Err(e) => {
                return fail_runtime_turn(ctx, state, (prev, sref.as_deref(), digest), tb, &e);
            }
        };
    if state.lease.is_some() {
        pin_leased_account(&mut req, profile);
    }
    let start_seq = trail_head_seq(&ctx.trail.engine)?;
    let rec = begin_runtime_turn(ctx, state, (sref.as_deref(), digest, tb), (&woken, rec_opt))?;
    ctx.registry.record_spawn();
    let worker = WorkerTurn {
        home: ctx.home.clone(),
        seat: ctx.seat.id.clone(),
        profile_key: profile.key(),
        state: state.clone(),
        rec,
    };
    let meta = TurnMeta {
        seat: ctx.seat.clone(),
        profile: profile.clone(),
        attempted,
        prev: prev.cloned(),
        digest: digest.to_owned(),
        sref: sref.clone(),
        turns_before: tb,
        start_seq,
        woken,
        lease: state.lease.clone(),
    };
    let launch = TurnLaunch {
        pv,
        req,
        deadline,
        sref,
        prompt: eff_prompt,
    };
    Ok(ctx.turns.start(meta, worker, launch)?)
}

fn adopt_turn_session_and_ask(
    ctx: &mut SeatPassCtx<'_>,
    meta: &TurnMeta,
    state: &mut SeatRunnerState,
    out: &mut AcpRunOut,
) -> Result<(), String> {
    let session = out.2.get("session").and_then(Value::as_str);
    if let Some(sid) = session.filter(|sid| meta.sref.as_deref() != Some(*sid)) {
        let sid = sid.to_owned();
        hold_ref_on_trail(ctx, Some(&sid), state)?;
    }
    let store = ctx.trail.engine.store();
    if let Some(ask) = find_seat_ask_since(store, &ctx.seat.id, meta.start_seq)?
        && let Some(payload) = out.2.as_object_mut()
    {
        payload.insert(String::from("asked"), Value::String(ask.question));
    }
    Ok(())
}

fn finish_collected_turn(
    ctx: &mut SeatPassCtx<'_>,
    meta: &TurnMeta,
    state: &mut SeatRunnerState,
    (rec, out): (TurnRecord, Result<AcpRunOut, String>),
) -> Result<ProfileTurnStep, SeatPassError> {
    let mut out = out?;
    adopt_turn_session_and_ask(ctx, meta, state, &mut out)?;
    let wake = (
        meta.prev.as_ref(),
        meta.sref.as_deref(),
        meta.digest.as_str(),
    );
    let turn = (
        meta.turns_before,
        meta.start_seq,
        meta.woken.as_slice(),
        rec,
        &out,
    );
    finish_profile_turn(ctx, &meta.profile, state, wake, turn)
}

fn collect_runtime_turn(
    ctx: &mut SeatPassCtx<'_>,
    mut meta: TurnMeta,
    done: WorkerDone,
) -> Result<(), SeatPassError> {
    let mut state = done.state;
    state.lease = meta.lease.take();
    if let Some(guard) = current_unproven_launch(&state) {
        return mark_turn_exit_unproven(ctx, &state, guard);
    }
    let step = finish_collected_turn(ctx, &meta, &mut state, (done.rec, done.out));
    if let Ok(ProfileTurnStep::Limited { retry_after_ms, .. }) = &step {
        let idx = state.active_profile_index;
        record_profile_cooldown(ctx, &mut state, &meta.profile, idx, *retry_after_ms)?;
    }
    host_lease::release(ctx.home, &ctx.seat.id, &mut state)?;
    let ProfileTurnStep::Limited {
        reason, runner_ref, ..
    } = step?
    else {
        return Ok(());
    };
    let limited = Some((reason, runner_ref));
    if ctx.turns.is_holding() {
        let wake = (meta.prev.as_ref(), meta.digest.as_str());
        return fail_all_profiles_limited(ctx, &mut state, wake, limited);
    }
    let Some((kind, digest)) = refresh_after_limited_turn(ctx)? else {
        return Ok(());
    };
    meta.attempted.insert(meta.profile.key());
    let attempts = (meta.attempted, limited);
    let wake = (meta.prev.as_ref(), kind, digest.as_str());
    start_next_profile(ctx, &mut state, wake, attempts, None)
}

fn finish_profile_turn(
    ctx: &mut SeatPassCtx<'_>,
    profile: &ProfileConfig,
    state: &mut SeatRunnerState,
    (prev, sref, digest): WakeMeta<'_>,
    (tb, start_seq, woken, mut rec, out): FinishTurnInputs<'_>,
) -> Result<ProfileTurnStep, SeatPassError> {
    let served = served_runtime_turn_cases(ctx, start_seq, woken)?;
    let next = (served.as_slice(), tb.saturating_add(1));
    let pair = (ctx.registry, &ctx.trail.engine);
    let (rep, turn_outcome) = match finish_acp_turn(pair, (&ctx.seat.id, profile), next, out) {
        Ok(r) => r,
        Err(e) => {
            let cur = out.2.get("session").and_then(Value::as_str).or(sref);
            return fail_runtime_turn(ctx, state, (prev, cur, digest), tb, &e)
                .map(|()| ProfileTurnStep::Done);
        }
    };
    if !rep.runner_ref.is_empty() {
        state
            .profile_sessions
            .insert(profile.key(), rep.runner_ref.clone());
    }
    let delta = record_on_trail(ctx, &rep, &served, state)?;
    state.apply_wake_for_cases_with_delta(&rep, seat_case_strings(&served), &delta);
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    match turn_outcome {
        AcpTurnOutcome::Done | AcpTurnOutcome::Asked => {
            let outcome = if turn_outcome == AcpTurnOutcome::Asked {
                WorkOutcome::Asked
            } else {
                WorkOutcome::Done
            };
            let done = (rep.runner_ref, state.completed_turns);
            save_completed_runtime_turn(ctx, &mut rec, done, outcome)?;
            Ok(ProfileTurnStep::Done)
        }
        AcpTurnOutcome::Limited {
            retry_after_ms,
            reason,
        } => Ok(ProfileTurnStep::Limited {
            retry_after_ms,
            reason,
            runner_ref: rep.runner_ref,
        }),
        AcpTurnOutcome::Failed { reason } => {
            let mark = (rep.runner_ref, format!("turn:{tb}"));
            handle_wake_failure(
                ctx,
                prev,
                mark,
                state.last_reply.clone(),
                (digest, &reason, None),
            )
            .map(|()| ProfileTurnStep::Done)
        }
    }
}

fn record_profile_cooldown(
    ctx: &SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    profile: &ProfileConfig,
    idx: usize,
    retry_after_ms: Option<i64>,
) -> Result<(), String> {
    let now_ms = ctx.clock.now_utc_ms().as_i64();
    let fallback_delay = i64::try_from(ctx.config.poll_interval_ms)
        .unwrap_or(5_000)
        .max(1_000);
    let until = retry_after_ms
        .filter(|&ts| ts > now_ms)
        .unwrap_or_else(|| now_ms.saturating_add(fallback_delay));
    if let Some(lease) = &mut state.lease {
        lease.limited_until = Some(until);
    }
    state.profile_retry_after_ms.insert(profile.key(), until);
    let len = ctx.profiles.len();
    if len > 0 {
        state.active_profile_index = idx.saturating_add(1).checked_rem(len).unwrap_or(0);
    }
    write_seat_state(ctx.home, &ctx.seat.id, state)
}

fn fail_all_profiles_limited(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, digest): (Option<&TurnRecord>, &str),
    last_limited: Option<(String, String)>,
) -> Result<(), SeatPassError> {
    let now_ms = ctx.clock.now_utc_ms().as_i64();
    let (next_idx, min_retry_at_ms) = next_profile_after_exhaustion(ctx.profiles, state, now_ms);
    if let Some(idx) = next_idx {
        state.active_profile_index = idx;
    }
    state.last_state = RunnerState::Idle;
    state.in_flight_cases.clear();
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    let (reason, runner_ref) = last_limited.unwrap_or_else(|| {
        (
            String::from("ACP_RATE_LIMITED: all profiles cooling down"),
            String::new(),
        )
    });
    let mark = (runner_ref, format!("turn:{}", state.completed_turns));
    handle_wake_failure(
        ctx,
        prev,
        mark,
        state.last_reply.clone(),
        (digest, &reason, min_retry_at_ms),
    )
}

fn fail_runtime_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, sref, digest): WakeMeta<'_>,
    tb: u64,
    err: &str,
) -> Result<(), SeatPassError> {
    state.last_state = RunnerState::Idle;
    state.in_flight_cases.clear();
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    let mark = (sref.unwrap_or_default().to_owned(), format!("turn:{tb}"));
    handle_wake_failure(
        ctx,
        prev,
        mark,
        state.last_reply.clone(),
        (digest, err, None),
    )
}

fn begin_runtime_turn(
    ctx: &SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (sref, digest, tb): (Option<&str>, &str, u64),
    (woken, rec_opt): (&[CaseId], Option<TurnRecord>),
) -> Result<TurnRecord, SeatPassError> {
    let mk = || {
        let pair = (sref.unwrap_or_default().to_owned(), format!("turn:{tb}"));
        let (cs, now) = (seat_case_strings(&ctx.seat.cases), ctx.clock.now_utc_ms());
        initial_turn_record(&ctx.seat.work, cs, pair, digest.to_owned(), now)
    };
    let rec = rec_opt
        .map_or_else(mk, Ok)
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    state.last_state = RunnerState::Working;
    state.in_flight_cases = seat_case_strings(woken);
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    ctx.home.write_turn(&rec)?;
    Ok(rec)
}

fn record_seat_pass_failure(
    ctx: &mut SeatPassCtx<'_>,
    op: RunnerOp,
    work_digest: Option<&str>,
    (error, last_reply): (&str, Option<String>),
    (now_ms, suppress_notice, min_retry_at_ms): (i64, bool, Option<i64>),
) -> Result<bool, String> {
    let (should_log, notice) = record_runner_failure(
        (ctx.home, &ctx.trail.engine),
        &RunnerFailureInput {
            seat: &ctx.seat.id,
            role: &ctx.seat.role,
            op,
            work_digest,
            raw_err: error,
            cases: seat_case_strings(&ctx.seat.cases),
            last_reply,
            now_ms,
            poll_interval_ms: ctx.config.poll_interval_ms,
            min_retry_at_ms,
            suppress_notice,
        },
    )?;
    ctx.pending_notices.extend(notice);
    Ok(should_log)
}

fn handle_poll_failure(
    ctx: &mut SeatPassCtx<'_>,
    last_reply: Option<String>,
    error: &str,
    now_ms: i64,
) -> Result<(), SeatPassError> {
    let args = (error, last_reply);
    if record_seat_pass_failure(ctx, RunnerOp::Poll, None, args, (now_ms, false, None))? {
        return Err(SeatPassError::Runner(error.to_owned()));
    }
    Err(SeatPassError::StuckWake)
}

fn has_delivered_stuck_notice(
    home: &InstallationHome,
    seat: &str,
    episode: &str,
) -> Result<bool, String> {
    let notices = home.read_stuck_notices()?;
    let runner_key = runner_notice_key(seat);
    Ok([seat, runner_key.as_str()].into_iter().any(|key| {
        notices
            .get(key)
            .is_some_and(|n| n.seat == seat && n.episode == episode)
    }))
}

fn handle_wake_failure(
    ctx: &mut SeatPassCtx<'_>,
    prev: Option<&TurnRecord>,
    (thread, told_turn): (String, String),
    last_reply: Option<String>,
    (digest, error, min_retry_at_ms): (&str, &str, Option<i64>),
) -> Result<(), SeatPassError> {
    let cases = seat_case_strings(&ctx.seat.cases);
    let WakeFailure { record, notice } =
        record_turn_wake_failure(prev, &ctx.seat.work, cases, (thread, told_turn), error)
            .map_err(|e| SeatPassError::Host(format!("HOST_ERROR: {e}")))?;
    let phase = record.phase;
    ctx.home.write_turn(&record)?;
    let norm = normalize_runner_failure(RunnerOp::Wake, error);
    let ep = runner_failure_episode(&ctx.seat.id, &norm.fingerprint);
    let err_map: BTreeMap<String, RunnerErrorRecord> = ctx.home.read_state_map(RUNNER_ERRORS)?;
    let same_rec = err_map
        .get(&ctx.seat.id)
        .filter(|rec| rec.fingerprint == norm.fingerprint);
    let after_seq = same_rec.and_then(|rec| rec.first_failed_seq);
    let already_delivered = is_outage_notice_delivered(
        (ctx.home, &ctx.trail.engine),
        (&ctx.seat.id, &ep),
        same_rec,
        after_seq,
    )?;
    let turn_notice = if let Some(token) = notice.filter(|_| !already_delivered) {
        let mut pending =
            PendingStuckNotice::from_token(ctx.seat.role.clone(), &token, last_reply.clone());
        pending.runner_episode = Some(ep.clone());
        ctx.pending_notices.push(pending);
        true
    } else {
        false
    };
    let now_ms = ctx.clock.now_utc_ms().as_i64();
    let should_log = record_seat_pass_failure(
        ctx,
        RunnerOp::Wake,
        Some(digest),
        (error, last_reply),
        (now_ms, turn_notice || already_delivered, min_retry_at_ms),
    )?;
    if already_delivered {
        mark_runner_episode_notified(ctx.home, &ctx.seat.id, &ep)?;
    }
    if phase == TurnPhase::WakeFailed && should_log {
        return Err(SeatPassError::Runner(error.to_owned()));
    }
    Err(SeatPassError::StuckWake)
}

fn apply_pass_outcome(
    ctx: &mut SeatPassCtx<'_>,
    ref_id: &str,
    state: &mut SeatRunnerState,
    prev: Option<&TurnRecord>,
    snapshot: &ThreadSnapshot,
) -> Result<(), SeatPassError> {
    let cases = seat_case_strings(&ctx.seat.cases);
    let now_ms = ctx.clock.now_utc_ms();
    let outcome = decide_turn(prev, &ctx.seat.work, cases, snapshot, now_ms)
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    match outcome {
        TurnOutcome::SkipBusy | TurnOutcome::NoOp => {
            clear_runner_failure_if(ctx.home, &ctx.seat.id, |rec| rec.operation != RunnerOp::End)?;
            Ok(())
        }
        TurnOutcome::RecordOnly { record } => {
            if record.phase != TurnPhase::Stuck {
                ctx.home.clear_stuck_notice(&ctx.seat.id)?;
                clear_runner_failure_if(ctx.home, &ctx.seat.id, |rec| {
                    rec.operation != RunnerOp::End
                })?;
            }
            Ok(ctx.home.write_turn(&record)?)
        }
        TurnOutcome::MarkStuck { record, notice } => {
            ctx.home.write_turn(&record)?;
            if let Some(token) = notice {
                ctx.pending_notices.push(PendingStuckNotice::from_token(
                    ctx.seat.role.clone(),
                    &token,
                    state.last_reply.clone(),
                ));
            }
            Ok(())
        }
        TurnOutcome::Wake {
            kind,
            digest,
            record,
        } => execute_followup_wake(
            ctx,
            (ref_id, state),
            (prev, snapshot),
            (kind, digest, record),
        ),
    }
}

fn execute_followup_wake(
    ctx: &mut SeatPassCtx<'_>,
    (ref_id, state): (&str, &mut SeatRunnerState),
    (prev, snapshot): (Option<&TurnRecord>, &ThreadSnapshot),
    (kind, digest, mut record): (WakeKind, String, TurnRecord),
) -> Result<(), SeatPassError> {
    let Some(turn) = build_seat_turn(ctx, digest.clone())? else {
        reset_wake_failed_turn(ctx.home, &ctx.seat.id)?;
        clear_runner_failure_if(ctx.home, &ctx.seat.id, |rec| {
            rec.operation == RunnerOp::Wake
        })?;
        return Ok(());
    };
    if !ctx.profiles.is_empty() {
        return run_runtime_turn(ctx, state, (prev, kind, digest.as_str()), Some(record));
    }
    let prompt = build_followup_prompt(ctx, kind, &digest)?;
    let req = WakeRequest {
        seat: seat_context(ctx),
        prompt,
        debts: &ctx.seat.wake_debts,
        runner_ref: Some(ref_id),
        continuing: prev.is_some_and(|p| p.phase != TurnPhase::Clear),
        options: ctx.options,
    };
    let report = match ctx
        .registry
        .wake(&ctx.trail.engine, ctx.runner_id, &turn, &req)
    {
        Ok(report) => report,
        Err(err) => {
            return handle_wake_failure(
                ctx,
                prev,
                (ref_id.to_owned(), snapshot.turn_marker.clone()),
                state.last_reply.clone(),
                (&digest, &err, None),
            );
        }
    };
    ctx.home.clear_runner_failure(&ctx.seat.id)?;
    persist_ctx_route(ctx)?;
    let woken = normalize_case_ids(&ctx.seat.cases);
    let delta = record_on_trail(ctx, &report, &woken, state)?;
    record.thread.clone_from(&report.runner_ref);
    record.started_at_ms = Some(ctx.clock.now_utc_ms().as_i64());
    state.apply_wake_for_cases_with_delta(&report, seat_case_strings(&woken), &delta);
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    ctx.home.clear_stuck_notice(&ctx.seat.id)?;
    Ok(ctx.home.write_turn(&record)?)
}

fn record_initial_wake(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    report: &RunnerReport,
    digest: String,
    turn_before: u64,
) -> Result<(), SeatPassError> {
    ctx.home.clear_runner_failure(&ctx.seat.id)?;
    persist_ctx_route(ctx)?;
    let woken = normalize_case_ids(&ctx.seat.cases);
    let delta = record_on_trail(ctx, report, &woken, state)?;
    let ref_id = report.runner_ref.clone();
    state.apply_wake_for_cases_with_delta(report, seat_case_strings(&woken), &delta);
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    let record = initial_turn_record(
        &ctx.seat.work,
        seat_case_strings(&ctx.seat.cases),
        (ref_id, format!("turn:{turn_before}")),
        digest,
        ctx.clock.now_utc_ms(),
    )
    .map_err(|e| format!("HOST_ERROR: {e}"))?;
    ctx.home.clear_stuck_notice(&ctx.seat.id)?;
    Ok(ctx.home.write_turn(&record)?)
}

fn clear_initial_empty_work(
    ctx: &SeatPassCtx<'_>,
    prev: Option<&TurnRecord>,
) -> Result<(), String> {
    if prev.is_some() {
        ctx.home.remove_turn(&ctx.seat.id)?;
    }
    ctx.home.clear_runner_failure(&ctx.seat.id)?;
    ctx.home.clear_stuck_notice(&ctx.seat.id)
}

fn initial_wake_skipped(
    ctx: &SeatPassCtx<'_>,
    prev: Option<&TurnRecord>,
    digest: &str,
) -> Result<bool, String> {
    if prev.is_some_and(|p| {
        (p.phase == TurnPhase::Asked || (p.phase == TurnPhase::Stuck && !p.is_wake_failure()))
            && p.digest == digest
    }) {
        return Ok(true);
    }
    let now_ms = ctx.clock.now_utc_ms().as_i64();
    is_runner_backed_off(ctx.home, &ctx.seat.id, RunnerOp::Wake, Some(digest), now_ms)
}

fn persist_initial_wake_route(
    ctx: &SeatPassCtx<'_>,
    state: &SeatRunnerState,
) -> Result<(), String> {
    if state.lost_ref.is_some() {
        return ctx.home.add_pending_cleanup_route(
            &ctx.seat.id,
            &SeatRunnerRoute {
                runner: ctx.runner_id.to_owned(),
                options: ctx.options.clone(),
            },
        );
    }
    persist_ctx_route(ctx)
}

fn wake_initial_seat(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
) -> Result<(), SeatPassError> {
    if !sync_and_refresh_seat(ctx)? {
        return Ok(());
    }
    let prev = ctx.home.read_turn(&ctx.seat.id)?;
    if !ctx.seat.work.has_work() {
        return Ok(clear_initial_empty_work(ctx, prev.as_ref())?);
    }
    let digest = ctx
        .seat
        .work
        .digest()
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    if initial_wake_skipped(ctx, prev.as_ref(), &digest)? {
        return Ok(());
    }
    let Some(turn) = build_seat_turn(ctx, digest.clone())? else {
        reset_wake_failed_turn(ctx.home, &ctx.seat.id)?;
        clear_runner_failure_if(ctx.home, &ctx.seat.id, |rec| {
            rec.operation == RunnerOp::Wake
        })?;
        return Ok(());
    };
    let prompt = build_initial_prompt(ctx, &digest)?;
    let turn_before = state.completed_turns;
    let req = WakeRequest {
        seat: seat_context(ctx),
        prompt,
        debts: &ctx.seat.wake_debts,
        runner_ref: None,
        continuing: false,
        options: ctx.options,
    };
    persist_initial_wake_route(ctx, state)?;
    let report = match ctx
        .registry
        .wake(&ctx.trail.engine, ctx.runner_id, &turn, &req)
    {
        Ok(report) => report,
        Err(err) => {
            return handle_wake_failure(
                ctx,
                prev.as_ref(),
                (String::new(), format!("turn:{turn_before}")),
                state.last_reply.clone(),
                (&digest, &err, None),
            );
        }
    };
    record_initial_wake(ctx, state, &report, digest, turn_before)
}

fn has_active_seat_for_case(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    role: &RoleName,
    case_id: &CaseId,
) -> bool {
    engine.seats().iter().any(|(sid, rec)| {
        rec.as_active().is_some()
            && rec.role() == role
            && engine.seat_matches_binding(sid)
            && engine.seat_cases(sid).contains(case_id)
    })
}

fn push_unique_role(
    out: &mut Vec<String>,
    spec_roles: &BTreeSet<String>,
    stuck_role: &str,
    role: &str,
) {
    if role != stuck_role && spec_roles.contains(role) && !out.iter().any(|r| r == role) {
        out.push(role.to_owned());
    }
}

fn stuck_candidate_roles(
    home: &InstallationHome,
    config: &HostConfig,
    engine: &Engine<SqliteTrailStore, ManualClock>,
    stuck_role: &str,
) -> Vec<String> {
    let spec_roles: BTreeSet<String> = config
        .spec
        .cases()
        .roles()
        .keys()
        .map(|r| r.as_str().to_owned())
        .collect();
    let mut fallbacks = Vec::new();
    for (id, rec) in engine.seats() {
        let role = rec.role().as_str();
        if rec.as_active().is_some()
            && (is_manual_role(config, role) || is_manual_seat(home, id.as_str(), rec.holder()))
        {
            push_unique_role(&mut fallbacks, &spec_roles, stuck_role, role);
        }
    }
    for (role, rc) in &config.seating.roles {
        if rc.mode == SeatingMode::Manual {
            push_unique_role(&mut fallbacks, &spec_roles, stuck_role, role);
        }
    }
    for rec in engine.seats().values() {
        if rec.as_active().is_some() {
            push_unique_role(&mut fallbacks, &spec_roles, stuck_role, rec.role().as_str());
        }
    }
    for role in &spec_roles {
        push_unique_role(&mut fallbacks, &spec_roles, stuck_role, role);
    }
    let on_stuck = config
        .seating
        .on_stuck_role
        .as_deref()
        .filter(|r| spec_roles.contains(*r));
    let mut ordered = Vec::new();
    if let Some(primary) = resolve_stuck_role(on_stuck, stuck_role, &fallbacks) {
        ordered.push(primary);
    }
    for role in fallbacks {
        if !ordered.contains(&role) {
            ordered.push(role);
        }
    }
    ordered
}

fn open_stuck_cases(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    cases: &[String],
) -> Vec<CaseId> {
    cases
        .iter()
        .filter_map(|raw| {
            let cid = CaseId::new(raw.as_str()).ok()?;
            engine
                .snapshot(&cid)
                .is_some_and(|s| s.phase() == CasePhase::Open)
                .then_some(cid)
        })
        .collect()
}

fn find_escalation_case(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    role: &RoleName,
    open_cases: &[CaseId],
) -> Option<CaseId> {
    if let Some(cid) = open_cases
        .iter()
        .find(|cid| has_active_seat_for_case(engine, role, cid))
    {
        return Some(cid.clone());
    }
    if let Some(cid) = open_cases
        .iter()
        .find(|cid| engine.seat_key_for(role, cid).is_ok())
    {
        return Some(cid.clone());
    }
    for cid in open_cases {
        let mut cur = cid.clone();
        while let Some(parent) = engine.snapshot(&cur).and_then(|s| s.parent().cloned()) {
            if engine
                .snapshot(&parent)
                .is_some_and(|s| s.phase() == CasePhase::Open)
                && (has_active_seat_for_case(engine, role, &parent)
                    || engine.seat_key_for(role, &parent).is_ok())
            {
                return Some(parent);
            }
            cur = parent;
        }
    }
    None
}

fn has_unread_stuck_notice(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat: &str,
    open_cases: &[CaseId],
) -> bool {
    let Ok(seat_id) = SeatId::new(seat) else {
        return false;
    };
    engine.seat_messages(&seat_id).iter().any(|msg| {
        msg.message_kind.as_str() == "stuck-notice"
            && msg.is_actionable_unread()
            && open_cases.contains(&msg.case_id)
    })
}

fn migrate_legacy_stuck_notices(
    config: &HostConfig,
    home: &InstallationHome,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
) -> Result<(), String> {
    let legacy = home.read_legacy_stuck_notices()?;
    if legacy.is_empty() {
        return Ok(());
    }
    trail.sync_from_store(slice::from_ref(config.spec.cases()))?;
    for (key, row) in legacy {
        let still_stuck = SeatId::new(&row.seat).is_ok_and(|sid| {
            trail
                .engine
                .seats()
                .get(&sid)
                .and_then(SeatRecord::as_active)
                .is_some()
        }) && home.read_turn(&row.seat)?.is_some_and(|rec| {
            rec.phase == TurnPhase::Stuck
                && rec.notified_episode.as_deref() == Some(row.episode.as_str())
        });
        if !still_stuck {
            home.clear_stuck_notice(&key)?;
            continue;
        }
        let pending = PendingStuckNotice::from_legacy(row);
        if let Some(notice) = deliver_stuck_notice(config, home, (trail, err), &pending)? {
            if key != notice.seat {
                home.clear_stuck_notice(&key)?;
            }
            writeln!(err, "{}", format_stuck_notice_line(&notice)).map_err(|e| e.to_string())?;
        } else {
            home.clear_stuck_notice(&key)?;
        }
    }
    Ok(())
}

fn gate_fault_episode(case_id: &CaseId, state: &str, check: &str, fault: &GateFault) -> String {
    let material = format!("{state}|{}", fault.fingerprint_input());
    let hash = sha256_hex(&material);
    format!("gate:{case_id}:{check}:{}", short_digest(&hash))
}

fn active_gate_notices(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    faults: &GateFaultMap,
) -> BTreeMap<String, PendingStuckNotice> {
    let mut out = BTreeMap::new();
    if faults.is_empty() {
        return out;
    }
    let stuck = stranded_cases(engine, |c| {
        !c.advisory() && faults.contains_key(&awaited_check_key(c))
    });
    for (case, _) in stuck {
        for item in engine
            .case_awaited_checks(case.id())
            .into_iter()
            .filter(|c| !c.advisory())
        {
            let Some(fault) = faults.get(&awaited_check_key(&item)) else {
                continue;
            };
            let check = item.check().as_str();
            let key = format!("gate:{}:{check}", case.id());
            let episode = gate_fault_episode(case.id(), case.state().as_str(), check, fault);
            out.entry(key.clone())
                .or_insert_with(|| PendingStuckNotice {
                    storage_key: key.clone(),
                    episode,
                    seat: key,
                    seat_role: String::from("gate"),
                    cases: vec![case.id().as_str().to_owned()],
                    reason: StuckReason::GateBroken {
                        check: check.to_owned(),
                        detail: fault.scoped_reason().to_owned(),
                    },
                    last_reply: None,
                    runner_episode: None,
                });
        }
    }
    out
}

pub(super) fn reconcile_gate_stuck_notices(
    config: &HostConfig,
    home: &InstallationHome,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    faults: &GateFaultMap,
) -> Result<(), String> {
    let active = active_gate_notices(&trail.engine, faults);
    let existing = home.read_stuck_notices()?;
    let stale: Vec<String> = existing
        .iter()
        .filter(|(k, notice)| {
            k.starts_with("gate:")
                && active
                    .get(*k)
                    .is_none_or(|cur| cur.episode != notice.episode)
        })
        .map(|(k, _)| k.clone())
        .collect();
    home.clear_stuck_notices(&stale)?;
    update_existing_gate_reasons(home, &active, &existing)?;
    let pending: Vec<PendingStuckNotice> = active
        .into_iter()
        .filter(|(k, item)| {
            existing
                .get(k)
                .is_none_or(|prev| prev.episode != item.episode)
        })
        .map(|(_, item)| item)
        .collect();
    flush_pending_stuck_notices(config, home, (trail, err), &pending)
}

fn update_existing_gate_reasons(
    home: &InstallationHome,
    active: &BTreeMap<String, PendingStuckNotice>,
    existing: &BTreeMap<String, StuckNotice>,
) -> Result<(), String> {
    for (key, item) in active {
        if let Some(prev) = existing.get(key)
            && prev.episode == item.episode
            && prev.reason != item.reason
        {
            home.record_stuck_notice(&item.to_notice(prev.target.clone()))?;
        }
    }
    Ok(())
}

fn flush_pending_stuck_notices(
    config: &HostConfig,
    home: &InstallationHome,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    pending: &[PendingStuckNotice],
) -> Result<(), String> {
    if pending.is_empty() {
        return Ok(());
    }
    trail.sync_from_store(slice::from_ref(config.spec.cases()))?;
    for item in pending {
        if let Some(notice) = deliver_stuck_notice(config, home, (trail, err), item)? {
            if let Some(ep) = &item.runner_episode {
                mark_runner_episode_notified(home, &item.seat, ep)?;
            }
            writeln!(err, "{}", format_stuck_notice_line(&notice)).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn try_deliver_notice_to_role(
    (config, home): (&HostConfig, &InstallationHome),
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    item: &PendingStuckNotice,
    open_cases: &[CaseId],
    role: String,
) -> Result<Option<StuckNotice>, String> {
    let Ok(role_name) = RoleName::new(&role) else {
        return Ok(None);
    };
    let Some(case_id) = find_escalation_case(&trail.engine, &role_name, open_cases) else {
        return Ok(None);
    };
    let notice = item.to_notice(StuckTarget::Role { role });
    if deliver_notice_message(
        (config, home),
        (trail, err),
        item,
        (&case_id, &role_name),
        &notice,
    )? {
        home.record_stuck_notice_at(&item.storage_key, &notice)?;
        return Ok(Some(notice));
    }
    Ok(None)
}

fn deliver_stuck_notice(
    config: &HostConfig,
    home: &InstallationHome,
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    item: &PendingStuckNotice,
) -> Result<Option<StuckNotice>, String> {
    let open_cases = open_stuck_cases(&trail.engine, &item.cases);
    if open_cases.is_empty() {
        return Ok(None);
    }
    let is_gate = item.seat.starts_with("gate:");
    let skip_role = if is_gate { "" } else { item.seat_role.as_str() };
    for role in stuck_candidate_roles(home, config, &trail.engine, skip_role) {
        if let Some(notice) =
            try_deliver_notice_to_role((config, home), (trail, err), item, &open_cases, role)?
        {
            return Ok(Some(notice));
        }
    }
    if is_gate || has_unread_stuck_notice(&trail.engine, &item.seat, &open_cases) {
        return Ok(None);
    }
    let Some(notice) = try_deliver_notice_to_role(
        (config, home),
        (trail, err),
        item,
        &open_cases,
        item.seat_role.clone(),
    )?
    else {
        return Ok(None);
    };
    writeln!(
        err,
        "NOTE: no other eligible role for stuck seat {}; delivered stuck notice to its own role {}",
        item.seat, item.seat_role
    )
    .map_err(|e| e.to_string())?;
    Ok(Some(notice))
}

fn stuck_notice_payload(item: &PendingStuckNotice, notice: &StuckNotice) -> DataMap {
    let mut payload = DataMap::new();
    payload.insert(
        String::from("episode"),
        ExactJson::String(item.episode.clone()),
    );
    payload.insert(String::from("seat"), ExactJson::String(notice.seat.clone()));
    payload.insert(String::from("role"), ExactJson::String(notice.role.clone()));
    payload.insert(
        String::from("cases"),
        ExactJson::Array(
            notice
                .cases
                .iter()
                .cloned()
                .map(ExactJson::String)
                .collect(),
        ),
    );
    payload.insert(
        String::from("reason"),
        ExactJson::String(notice.reason.summary()),
    );
    payload
}

fn stuck_notice_binding(entry: &Entry) -> Option<String> {
    let Fact::MessageRecorded {
        case_id,
        to_role,
        message_kind,
        payload,
        ..
    } = entry.fact()
    else {
        return None;
    };
    if message_kind.as_str() != "stuck-notice" {
        return None;
    }
    let val = json!({
        "at": entry.at().as_i64(),
        "case": case_id.as_str(),
        "toRole": to_role.as_str(),
        "payload": data_map_to_value(payload),
    });
    let canon = canonicalize_json(&val).unwrap_or_else(|_| val.to_string());
    Some(sha256_hex(&canon))
}

fn delivered_notice(entries: &[Entry]) -> Option<(FactId, String)> {
    let delivered = entries
        .iter()
        .any(|e| matches!(e.fact(), Fact::MessageDelivered(_)));
    if !delivered {
        return None;
    }
    let entry = entries
        .iter()
        .find(|e| matches!(e.fact(), Fact::MessageRecorded { .. }))?;
    Some((entry.id().clone(), stuck_notice_binding(entry)?))
}

fn sync_stuck_notice_reply(
    home: &InstallationHome,
    (id, binding): (&FactId, &str),
    last_reply: Option<&str>,
    err: &mut impl Write,
) {
    let res = last_reply.map_or_else(
        || home.remove_stuck_notice_reply(id.as_str()),
        |reply| home.record_stuck_notice_reply(id.as_str(), binding, reply),
    );
    if let Err(reply_err) = res {
        drop(writeln!(
            err,
            "NOTE: stuck-notice-replies.sqlite update skipped for {id} ({reply_err})"
        ));
    }
}

fn deliver_notice_in_tx(
    config: &HostConfig,
    trail: &mut OpenedTrail,
    (case_id, to_role): (&CaseId, &RoleName),
    req: RecordNoticeRequest,
) -> Result<Vec<Entry>, String> {
    trail.sync_from_store(slice::from_ref(config.spec.cases()))?;
    if !trail
        .engine
        .snapshot(case_id)
        .is_some_and(|s| s.phase() == CasePhase::Open)
    {
        return Err(String::from("stuck case is no longer open"));
    }
    if !has_active_seat_for_case(&trail.engine, to_role, case_id) {
        let binding = trail
            .engine
            .seat_key_for(to_role, case_id)
            .map_err(|e| engine_err(&e))?;
        drop(
            bind_configured_seat(
                &mut trail.engine,
                config,
                (to_role.clone(), binding, SeatLabels::new()),
            )
            .map_err(|e| engine_err(&e))?,
        );
    }
    trail.engine.record_notice(req).map_err(|e| engine_err(&e))
}

fn deliver_notice_message(
    (config, home): (&HostConfig, &InstallationHome),
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    item: &PendingStuckNotice,
    (case_id, to_role): (&CaseId, &RoleName),
    notice: &StuckNotice,
) -> Result<bool, String> {
    let message_kind =
        MessageKindName::new("stuck-notice").map_err(|e| format!("HOST_ERROR: {e}"))?;
    let req = RecordNoticeRequest {
        case_id: case_id.clone(),
        to_role: to_role.clone(),
        message_kind,
        payload: stuck_notice_payload(item, notice),
        rendered: stuck_notice_rendered(notice),
    };
    trail.begin_write()?;
    let delivered = deliver_notice_in_tx(config, trail, (case_id, to_role), req)
        .ok()
        .and_then(|entries| delivered_notice(&entries));
    if let Some((id, binding)) = &delivered {
        sync_stuck_notice_reply(home, (id, binding), notice.last_reply.as_deref(), err);
    }
    if let Err(commit_err) = trail.commit() {
        if let (Some((id, _)), Some(_)) = (&delivered, notice.last_reply.as_deref()) {
            drop(home.remove_stuck_notice_reply(id.as_str()));
        }
        return Err(commit_err);
    }
    Ok(delivered.is_some())
}

fn format_stuck_notice_line(notice: &StuckNotice) -> String {
    let StuckTarget::Role { role } = &notice.target;
    let cases = if notice.cases.is_empty() {
        String::from("-")
    } else {
        notice.cases.join(",")
    };
    let reason = notice.reason.summary().replace(['\n', '\r'], " ");
    let base = format!(
        "STUCK_NOTICE target=role:{role} seat={} role={} cases={cases} reason={reason}",
        notice.seat, notice.role
    );
    match &notice.last_reply {
        Some(reply) => {
            let clean = reply.replace(['\n', '\r'], " ");
            format!("{base} lastReply={clean}")
        }
        None => base,
    }
}

fn committed_notice_bindings(
    store: &SqliteTrailStore,
    targets: &[(CaseId, String)],
) -> BTreeMap<String, String> {
    let cases: BTreeSet<&CaseId> = targets.iter().map(|(cid, _)| cid).collect();
    let wanted: BTreeSet<&str> = targets.iter().map(|(_, mid)| mid.as_str()).collect();
    let mut bindings = BTreeMap::new();
    for case_id in cases {
        let Ok(entries) = store.read_case(case_id) else {
            continue;
        };
        let found = entries.into_iter().filter_map(|stored| {
            let stored = wanted.contains(stored.id.as_str()).then_some(stored)?;
            let entry = stored.check().ok()?;
            Some((
                entry.id().as_str().to_owned(),
                stuck_notice_binding(&entry)?,
            ))
        });
        bindings.extend(found);
    }
    bindings
}

pub(super) fn verified_stuck_notice_replies(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    targets: &[(CaseId, String)],
    notes: &mut Vec<String>,
) -> BTreeMap<String, String> {
    if targets.is_empty() {
        return BTreeMap::new();
    }
    let replies = home.read_stuck_notice_replies().unwrap_or_else(|e| {
        notes.push(format!(
            "NOTE: stuck-notice-replies.sqlite is unreadable and read as empty ({e})"
        ));
        BTreeMap::new()
    });
    if replies.is_empty() {
        return BTreeMap::new();
    }
    let bindings = committed_notice_bindings(store, targets);
    let mut matched = BTreeMap::new();
    for (_, msg_id) in targets {
        let Some(stored) = replies.get(msg_id.as_str()) else {
            continue;
        };
        let Some(expected) = bindings.get(msg_id.as_str()) else {
            continue;
        };
        if stored.binding == *expected {
            matched.insert(msg_id.clone(), stored.reply.clone());
        } else {
            drop(home.remove_stuck_notice_reply(msg_id.as_str()));
        }
    }
    matched
}

fn attach_local_stuck_replies(
    home: &InstallationHome,
    store: &SqliteTrailStore,
    unread_lines: &[UnreadLine],
    notes: &mut Vec<String>,
) -> Vec<String> {
    let targets: Vec<(CaseId, String)> = unread_lines
        .iter()
        .filter(|l| l.kind == "stuck-notice")
        .map(|l| (l.case_id.clone(), l.message.as_str().to_owned()))
        .collect();
    let matched = verified_stuck_notice_replies(home, store, &targets, notes);
    unread_lines
        .iter()
        .map(|line| {
            let reply = (line.kind == "stuck-notice")
                .then(|| matched.get(line.message.as_str()))
                .flatten();
            reply.map_or_else(
                || line.text.clone(),
                |reply| format!("{}\n  Last reply: {reply}", line.text),
            )
        })
        .collect()
}

fn build_initial_prompt(ctx: &mut SeatPassCtx<'_>, digest: &str) -> Result<String, String> {
    let addr = SeatAddress {
        installation: ctx.config.name.clone(),
        seat: ctx.seat.id.clone(),
    };
    let telar_bin = current_telar_bin()?;
    let cli = SeatCli {
        addr: &addr,
        telar_bin: &telar_bin,
    };
    let kind = initial_wake_kind(&ctx.seat.work);
    let unread = attach_local_stuck_replies(
        ctx.home,
        ctx.trail.engine.store(),
        &ctx.seat.unread_lines,
        &mut ctx.notes,
    );
    Ok(format!(
        "{}\n\n{}",
        start_prompt(cli),
        turn_prompt(cli, kind, digest, &ctx.seat.debt_lines, &unread)
    ))
}

fn build_followup_prompt(
    ctx: &mut SeatPassCtx<'_>,
    kind: WakeKind,
    digest: &str,
) -> Result<String, String> {
    let addr = SeatAddress {
        installation: ctx.config.name.clone(),
        seat: ctx.seat.id.clone(),
    };
    let telar_bin = current_telar_bin()?;
    let cli = SeatCli {
        addr: &addr,
        telar_bin: &telar_bin,
    };
    let unread = attach_local_stuck_replies(
        ctx.home,
        ctx.trail.engine.store(),
        &ctx.seat.unread_lines,
        &mut ctx.notes,
    );
    Ok(turn_prompt(
        cli,
        kind,
        digest,
        &ctx.seat.debt_lines,
        &unread,
    ))
}

pub(super) fn current_telar_bin() -> Result<String, String> {
    let exe = env::current_exe()
        .map_err(|e| format!("HOST_ERROR: cannot resolve current telar binary: {e}"))?;
    exe.to_str()
        .map(ToOwned::to_owned)
        .ok_or_else(|| String::from("HOST_ERROR: non-UTF-8 current telar binary path"))
}

fn legacy_seat_ref(home: &InstallationHome, seat: &str) -> Result<Option<String>, String> {
    Ok(read_seat_state(home, seat)?.legacy_ref)
}

fn read_seat_state(home: &InstallationHome, seat: &str) -> Result<SeatRunnerState, String> {
    home.read_seat_state(seat)
}

fn is_self_stuck_notice(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    msg: &SeatMessage,
    seat: &str,
) -> bool {
    if msg.message_kind.as_str() != "stuck-notice" {
        return false;
    }
    let Ok(entries) = engine.store().read_case(&msg.case_id) else {
        return false;
    };
    entries.into_iter().any(|stored| {
        stored.id.as_str() == msg.message.as_str()
            && stored.check().is_ok_and(|entry| {
                matches!(
                    entry.fact(),
                    Fact::MessageRecorded { payload, .. }
                        if matches!(
                            payload.get("seat"),
                            Some(ExactJson::String(target_seat)) if target_seat == seat
                        )
                )
            })
    })
}

fn collect_unread_work(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat: &str,
    messages: &[SeatMessage],
    (cases, active_cases): (&mut BTreeSet<CaseId>, &mut BTreeSet<CaseId>),
) -> (Vec<ExactJson>, Vec<UnreadLine>) {
    let mut unread_items = Vec::new();
    let mut unread_lines = Vec::new();
    for msg in messages {
        if !msg.is_actionable_unread() {
            continue;
        }
        if let SeatDelivery::Delivered { rendered, .. } = &msg.delivery {
            unread_lines.push(format_unread_line(msg, rendered));
            if !is_self_stuck_notice(engine, msg, seat) {
                cases.insert(msg.case_id.clone());
                active_cases.insert(msg.case_id.clone());
                unread_items.push(unread_exact_json(msg, rendered));
            }
        }
    }
    (unread_items, unread_lines)
}

pub(super) fn build_seat_work(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat: &str,
    debts: &[OpenDebt],
    messages: &[SeatMessage],
) -> BuiltSeatWork {
    let (mut debt_items, mut debt_lines) = (Vec::new(), Vec::new());
    let (mut standing_debts, mut wake_debts) = (Vec::new(), Vec::new());
    let (mut cases, mut active_cases) = (BTreeSet::new(), BTreeSet::new());
    for debt in debts {
        if !debt.is_waiting() {
            continue;
        }
        cases.insert(debt.case_id().clone());
        let item = debt_exact_json(engine, debt);
        if debt.is_standing() {
            standing_debts.push(item.clone());
        } else {
            active_cases.insert(debt.case_id().clone());
        }
        debt_items.push(item);
        debt_lines.push(describe_debt(debt));
        wake_debts.push(wake_debt_json(debt));
    }
    let (unread_items, unread_lines) =
        collect_unread_work(engine, seat, messages, (&mut cases, &mut active_cases));
    let standing_only = !debt_items.is_empty()
        && unread_items.is_empty()
        && standing_debts.len() == debt_items.len();
    let work_cases = if active_cases.is_empty() {
        cases.iter().cloned().collect()
    } else {
        active_cases.into_iter().collect()
    };
    BuiltSeatWork {
        work: SeatWork {
            seat: seat.to_owned(),
            debts: debt_items,
            unread: unread_items,
            standing_only,
            standing_debts,
        },
        cases: cases.into_iter().collect(),
        work_cases,
        debt_lines,
        unread_lines,
        wake_debts,
    }
}

fn wake_debt_json(debt: &OpenDebt) -> ExactJson {
    let text = |value: &str| ExactJson::String(value.to_owned());
    let mut map = BTreeMap::from([
        (String::from("case"), text(debt.case_id().as_str())),
        (String::from("role"), text(debt.role().as_str())),
        (String::from("shape"), text(debt.shape().as_str())),
    ]);
    if let DebtSubject::Message(id) = debt.subject() {
        map.insert(String::from("message"), text(id.as_str()));
    }
    ExactJson::Object(map)
}

fn debt_exact_json(engine: &Engine<SqliteTrailStore, ManualClock>, debt: &OpenDebt) -> ExactJson {
    let mut map = BTreeMap::new();
    map.insert(
        String::from("case"),
        ExactJson::String(debt.case_id().as_str().to_owned()),
    );
    if let Some(snap) = engine.snapshot(debt.case_id()) {
        map.insert(
            String::from("state"),
            ExactJson::String(snap.state().as_str().to_owned()),
        );
    }
    map.insert(
        String::from("role"),
        ExactJson::String(debt.role().as_str().to_owned()),
    );
    map.insert(
        String::from("shape"),
        ExactJson::String(debt.shape().as_str().to_owned()),
    );
    let variants = debt.variants().map_or(ExactJson::Null, |vs| {
        ExactJson::Array(vs.iter().cloned().map(ExactJson::String).collect())
    });
    map.insert(String::from("variants"), variants);
    map.insert(String::from("waiting"), ExactJson::Bool(debt.is_waiting()));
    if let DebtSubject::Message(id) = debt.subject() {
        map.insert(
            String::from("message"),
            ExactJson::String(id.as_str().to_owned()),
        );
    }
    if let Some(label) = debt.seat_label() {
        let mut lmap = BTreeMap::new();
        lmap.insert(
            String::from("key"),
            ExactJson::String(label.key().as_str().to_owned()),
        );
        let vals = label
            .values()
            .iter()
            .map(|v| ExactJson::String(v.as_str().to_owned()))
            .collect();
        lmap.insert(String::from("values"), ExactJson::Array(vals));
        map.insert(String::from("seatLabel"), ExactJson::Object(lmap));
    }
    ExactJson::Object(map)
}

fn unread_exact_json(msg: &SeatMessage, rendered: &str) -> ExactJson {
    let mut map = BTreeMap::new();
    map.insert(
        String::from("case"),
        ExactJson::String(msg.case_id.as_str().to_owned()),
    );
    map.insert(
        String::from("kind"),
        ExactJson::String(msg.message_kind.as_str().to_owned()),
    );
    map.insert(
        String::from("message"),
        ExactJson::String(msg.message.as_str().to_owned()),
    );
    map.insert(String::from("text"), ExactJson::String(rendered.to_owned()));
    ExactJson::Object(map)
}

fn format_unread_line(msg: &SeatMessage, rendered: &str) -> UnreadLine {
    let text = if msg.message_kind.as_str() == "stuck-notice" {
        format!(
            "- unread {} {} on case {}: {}",
            msg.message_kind, msg.message, msg.case_id, rendered
        )
    } else {
        format!(
            "- unread {} {} on case {}",
            msg.message_kind, msg.message, msg.case_id
        )
    };
    UnreadLine {
        case_id: msg.case_id.clone(),
        message: msg.message.clone(),
        kind: msg.message_kind.as_str().to_owned(),
        text,
    }
}

fn describe_debt(debt: &OpenDebt) -> String {
    let msg = match debt.subject() {
        DebtSubject::Message(id) => format!(" (message {id})"),
        DebtSubject::State => String::new(),
    };
    format!(
        "- {} owes `{}` on case {}{}",
        debt.role(),
        debt.shape().as_str(),
        debt.case_id(),
        msg
    )
}
