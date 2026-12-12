use super::super::config::ProfileConfig;
#[cfg(test)]
use super::super::crash_seam_test::crash_seam::{CompletionStop, completion_stop};
use super::super::home::state_err;
use super::super::seat_state::write_seat_state;
use super::turn_pass::{PassEnv, with_seat_ctx};
use super::{
    AcpTurnOutcome, ActiveSeatInfo, BTreeMap, CaseId, Clock, Engine, Fact, HostConfig,
    InstallationHome, ManualClock, NonEmptyString, OpenedTrail, ProfileTurnStep, RUNNER_ERRORS,
    RunnerErrorRecord, RunnerRegistry, RunnerReport, RunnerState, SeatId, SeatPassCtx,
    SeatPassError, SeatRecord, SeatRunnerState, Seq, SpillDelta, SqliteTrailStore, StuckReason,
    TrailStore, TurnPhase, TurnPool, TurnRecord, WorkOutcome, Write, build_seat_work,
    fit_trail_seat, flush_pending_stuck_notices, handle_wake_failure, host_lease,
    invalid_runner_budget_err, next_profile_after_exhaustion, parse_case_id_set, parse_exact_json,
    read_seat_state, record_on_trail, record_turn_wake_failure, report_seat_failure,
    seat_case_strings, seat_runner_id,
};
use core::slice;
use serde::{Deserialize, Serialize};
use telar_core::trail::{Work, WorkEvidence};
use telar_powers::files::FilesError;
use telar_std::host::{HostStdError, cap_last_reply, only_read_inbox};

const DIR: &str = "completions";

#[derive(Clone, Copy)]
pub(super) struct FixedFailure<'a> {
    pub(super) prior: Option<&'a RunnerErrorRecord>,
    pub(super) now_ms: i64,
    pub(super) first_seq: u64,
    pub(super) poll_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PendingCompletion {
    profile: String,
    turns_before: u64,
    start_seq: u64,
    observed_at_ms: i64,
    poll_interval_ms: u64,
    digest: String,
    launch: TurnRecord,
    prev: Option<TurnRecord>,
    prior_failure: Option<RunnerErrorRecord>,
    runner_ref: String,
    holder: BTreeMap<String, String>,
    last_reply: Option<String>,
    served: Vec<String>,
    work: StagedWork,
    outcome: AcpTurnOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StagedWork {
    started_at: String,
    ended_at: String,
    evidence: Option<String>,
    cases: Vec<String>,
    session: Option<String>,
}

fn next_turn(completed: u64) -> Result<u64, String> {
    completed
        .checked_add(1)
        .ok_or_else(|| String::from("HOST_ERROR: the seat's turn count overflowed"))
}

fn conflict(seat: &str, detail: &str) -> String {
    format!("COMPLETION_CONFLICT: seat {seat}: {detail}")
}

fn pending_path(seat: &str) -> String {
    format!("{DIR}/{seat}.json")
}

impl AcpTurnOutcome {
    const fn retry_after(&self) -> Option<i64> {
        if let Self::Limited { retry_after_ms, .. } = self {
            return *retry_after_ms;
        }
        None
    }

    const fn work(&self) -> WorkOutcome {
        match self {
            Self::Done => WorkOutcome::Done,
            Self::Asked => WorkOutcome::Asked,
            Self::Cancelled => WorkOutcome::Cancelled,
            Self::Limited { .. } => WorkOutcome::Limited,
            Self::Failed { .. } => WorkOutcome::Failed,
        }
    }
}

impl StagedWork {
    fn from_work(work: &Work) -> Self {
        Self {
            started_at: work.started_at.as_str().to_owned(),
            ended_at: work.ended_at.as_str().to_owned(),
            evidence: work
                .evidence
                .as_ref()
                .map(|e| e.to_exact_json().to_json_string()),
            cases: seat_case_strings(&work.cases),
            session: work.session.as_ref().map(|s| s.as_str().to_owned()),
        }
    }

    fn to_work(&self, id: &str, profile: &str, outcome: WorkOutcome) -> Result<Work, String> {
        let invalid = |e: String| format!("COMPLETION_CONFLICT: pending work {id}: {e}");
        let text = |v: &str| NonEmptyString::new(v).map_err(|e| invalid(e.to_string()));
        let evidence = match &self.evidence {
            None => None,
            Some(raw) => {
                let exact = parse_exact_json(raw).map_err(|e| invalid(e.to_string()))?;
                WorkEvidence::from_wire_json(&exact, "work-recorded")
                    .map_err(|e| invalid(e.to_string()))?
                    .into_non_empty()
            }
        };
        let cases = self.cases.iter().map(|c| CaseId::new(c.as_str()));
        Ok(Work {
            id: text(id)?,
            started_at: text(&self.started_at)?,
            ended_at: text(&self.ended_at)?,
            evidence,
            cases: cases
                .collect::<Result<_, _>>()
                .map_err(|e| invalid(e.to_string()))?,
            outcome: Some(outcome),
            profile: Some(text(profile)?),
            session: self.session.as_deref().map(text).transpose()?,
        })
    }
}

impl PendingCompletion {
    fn turn(&self) -> Result<u64, String> {
        next_turn(self.turns_before)
    }

    fn report(&self, seat: &str) -> Result<RunnerReport, String> {
        let owner = self.work.session.as_deref().unwrap_or(seat);
        let id = format!("{owner}:turn-{}", self.turn()?);
        Ok(RunnerReport {
            runner_ref: self.runner_ref.clone(),
            state: RunnerState::Idle,
            holder: self.holder.clone(),
            identity: None,
            work: vec![self.work.to_work(&id, &self.profile, self.outcome.work())?],
            answers: Vec::new(),
            last_reply: self.last_reply.clone(),
        })
    }
}

fn read_pending(home: &InstallationHome, seat: &str) -> Result<Option<PendingCompletion>, String> {
    match home.state_files()?.read_to_string(&pending_path(seat)) {
        Ok(raw) => serde_json::from_str(&raw)
            .map(Some)
            .map_err(|e| conflict(seat, &format!("its pending completion is unreadable: {e}"))),
        Err(FilesError::NotFound { .. }) => Ok(None),
        Err(err) => Err(state_err(err)),
    }
}

fn write_pending(
    home: &InstallationHome,
    seat: &str,
    pending: &PendingCompletion,
) -> Result<(), String> {
    let files = home.state_files()?;
    if files.probe_exists(&pending_path(seat)).map_err(state_err)? {
        return Err(conflict(seat, "a pending completion is unresolved"));
    }
    #[cfg(test)]
    completion_stop(home, CompletionStop::Stage)?;
    files.ensure_root().map_err(state_err)?;
    let text = serde_json::to_string_pretty(pending).map_err(state_err)?;
    files
        .replace_string(&pending_path(seat), &format!("{text}\n"))
        .map_err(state_err)
}

pub(in super::super) fn has_pending_completion(
    home: &InstallationHome,
    seat: &str,
) -> Result<bool, String> {
    home.state_files()?
        .probe_exists(&pending_path(seat))
        .map_err(state_err)
}

fn staged_outcome(ctx: &SeatPassCtx<'_>, mut outcome: AcpTurnOutcome, now: i64) -> AcpTurnOutcome {
    if let AcpTurnOutcome::Limited { retry_after_ms, .. } = &mut outcome {
        let fallback = i64::try_from(ctx.config.poll_interval_ms)
            .unwrap_or(5_000)
            .max(1_000);
        let until = retry_after_ms.filter(|&ts| ts > now);
        *retry_after_ms = Some(until.unwrap_or_else(|| now.saturating_add(fallback)));
    }
    outcome
}

pub(super) fn stage_completion(
    (ctx, state): (&SeatPassCtx<'_>, &mut SeatRunnerState),
    (profile, prev, digest): (&ProfileConfig, Option<&TurnRecord>, &str),
    (turns_before, start_seq, served): (u64, u64, &[CaseId]),
    (launch, rep, outcome): (TurnRecord, RunnerReport, AcpTurnOutcome),
) -> Result<PendingCompletion, String> {
    let (seat, observed_at_ms) = (ctx.seat.id.as_str(), ctx.clock.now_utc_ms().as_i64());
    let outcome = staged_outcome(ctx, outcome, observed_at_ms);
    let staged = (|| {
        let [work] = rep.work.as_slice() else {
            return Err(conflict(seat, "a runtime turn reports exactly one work"));
        };
        let mut failures: BTreeMap<String, RunnerErrorRecord> =
            ctx.home.read_state_map(RUNNER_ERRORS)?;
        let pending = PendingCompletion {
            profile: profile.key(),
            turns_before,
            start_seq,
            observed_at_ms,
            poll_interval_ms: ctx.config.poll_interval_ms,
            digest: digest.to_owned(),
            launch,
            prev: prev.cloned(),
            prior_failure: failures.remove(seat),
            work: StagedWork::from_work(work),
            runner_ref: rep.runner_ref.clone(),
            holder: rep.holder.clone(),
            last_reply: cap_last_reply(rep.last_reply.clone()),
            served: seat_case_strings(served),
            outcome: outcome.clone(),
        };
        write_pending(ctx.home, seat, &pending).map(|()| pending)
    })();
    staged.or_else(|err| {
        state.launch_unresolved = true;
        hold_limit(state, &profile.key(), &outcome);
        write_seat_state(ctx.home, seat, state)?;
        Err(err)
    })
}

fn hold_limit(state: &mut SeatRunnerState, profile: &str, outcome: &AcpTurnOutcome) -> Option<i64> {
    let until = outcome.retry_after()?;
    let limits = &mut state.profile_retry_after_ms;
    limits.insert(profile.to_owned(), until);
    if let Some(lease) = &mut state.lease {
        lease.limited_until = Some(until);
    }
    Some(until)
}
pub(super) fn finish_completion(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    pending: &PendingCompletion,
) -> Result<ProfileTurnStep, SeatPassError> {
    let report = pending.report(&ctx.seat.id)?;
    check_pending(&ctx.seat.id, state, pending)?;
    #[cfg(test)]
    completion_stop(ctx.home, CompletionStop::BeforeCommit)?;
    let delta = commit_or_verify(ctx, pending, &report, state)?;
    #[cfg(test)]
    completion_stop(ctx.home, CompletionStop::AfterCommit)?;
    let exhausted = settle_state(ctx, state, (pending, &report), &delta)?;
    #[cfg(test)]
    completion_stop(ctx.home, CompletionStop::AfterState)?;
    let step = apply_outcome(ctx, pending, exhausted);
    if matches!(step, Err(SeatPassError::Host(_))) {
        return step;
    }
    #[cfg(test)]
    completion_stop(ctx.home, CompletionStop::BeforeRemove)?;
    ctx.home
        .state_files()?
        .remove_file(&pending_path(&ctx.seat.id))
        .map_err(state_err)?;
    step
}

fn check_pending(seat: &str, state: &SeatRunnerState, p: &PendingCompletion) -> Result<(), String> {
    let turn = p.turn()?;
    let holder = |key: &str| p.holder.get(key).map_or("", String::as_str);
    let fits = p.work.session.as_deref().unwrap_or_default() == p.runner_ref
        && p.profile == format!("{}@{}", holder("runtime"), holder("account"))
        && (p.outcome.work() != WorkOutcome::Limited
            || p.outcome.retry_after() > Some(p.observed_at_ms))
        && p.launch.seat == seat
        && p.launch.told_turn == format!("turn:{}", p.turns_before)
        && [p.turns_before, turn].contains(&state.completed_turns);
    if fits {
        return Ok(());
    }
    let detail = format!("its pending completion is not turn {turn} of this seat");
    Err(conflict(seat, &detail))
}

fn commit_or_verify(
    ctx: &mut SeatPassCtx<'_>,
    pending: &PendingCompletion,
    report: &RunnerReport,
    state: &mut SeatRunnerState,
) -> Result<SpillDelta, SeatPassError> {
    ctx.trail
        .sync_from_store(slice::from_ref(ctx.config.spec.cases()))?;
    let seat_id = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let uncased = |w: &Work| Work {
        cases: Vec::new(),
        ..w.clone()
    };
    let turn = pending.turn()?;
    let found = turn_works(ctx, (pending.start_seq, turn))?;
    let committed: Vec<Work> = found.iter().map(uncased).collect();
    if committed.is_empty() && state.completed_turns == pending.turns_before {
        let served = parse_case_id_set(&pending.served);
        return record_on_trail(ctx, report, &served, state);
    }
    let seats = ctx.trail.engine.seats();
    let staged: Vec<Work> = report.work.iter().map(uncased).collect();
    let detail = format!("the trail holds other work for turn {turn}");
    let seat = seats
        .get(&seat_id)
        .filter(|_| committed == staged)
        .ok_or_else(|| conflict(&ctx.seat.id, &detail))?;
    let fitted = fit_trail_seat(seat, report, None).map_err(invalid_runner_budget_err)?;
    Ok(fitted.delta)
}

fn turn_works(ctx: &SeatPassCtx<'_>, (after, turn): (u64, u64)) -> Result<Vec<Work>, String> {
    let store = ctx.trail.engine.store();
    let stored = Seq::new(after)
        .map_or_else(|| store.read_all(), |seq| store.read_since(seq))
        .map_err(|e| format!("TRAIL_ERROR: {e}"))?;
    let suffix = format!(":turn-{turn}");
    Ok(stored
        .into_iter()
        .filter_map(|raw| raw.check().ok())
        .filter_map(|entry| {
            if let Fact::WorkRecorded { seat_id, work } = entry.fact()
                && seat_id.as_str() == ctx.seat.id
                && work.id.as_str().ends_with(&suffix)
            {
                return Some(work.clone());
            }
            None
        })
        .collect())
}

fn settle_state(
    ctx: &SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (pending, report): (&PendingCompletion, &RunnerReport),
    delta: &SpillDelta,
) -> Result<Option<i64>, String> {
    state.apply_wake_for_cases_with_delta(report, Vec::new(), delta);
    state.completed_turns = pending.turn()?;
    let mut exhausted = None;
    if !pending.runner_ref.is_empty() {
        state
            .profile_sessions
            .insert(pending.profile.clone(), pending.runner_ref.clone());
    }
    if hold_limit(state, &pending.profile, &pending.outcome).is_some() {
        let len = ctx.profiles.len();
        let at = ctx.profiles.iter().position(|p| p.key() == pending.profile);
        let after = at.map(|idx| idx.saturating_add(1).checked_rem(len).unwrap_or(0));
        let (first, retry_at) =
            next_profile_after_exhaustion(ctx.profiles, state, pending.observed_at_ms);
        let next = if retry_at.is_some() { first } else { after };
        state.active_profile_index = next.unwrap_or(state.active_profile_index);
        exhausted = retry_at;
    }
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    Ok(exhausted)
}

fn apply_outcome(
    ctx: &mut SeatPassCtx<'_>,
    pending: &PendingCompletion,
    exhausted: Option<i64>,
) -> Result<ProfileTurnStep, SeatPassError> {
    let (turn, runner_ref) = (pending.turn()?, pending.runner_ref.as_str());
    let at = (pending.observed_at_ms, turn);
    let outcome = match &pending.outcome {
        AcpTurnOutcome::Done | AcpTurnOutcome::Cancelled => WorkOutcome::Done,
        AcpTurnOutcome::Asked => WorkOutcome::Asked,
        AcpTurnOutcome::Failed { reason } => {
            let told = pending.turns_before;
            return replay_failure(ctx, pending, (reason, None, told))
                .map(|()| ProfileTurnStep::Done);
        }
        AcpTurnOutcome::Limited { reason, .. } if exhausted.is_some() => {
            return match replay_failure(ctx, pending, (reason, exhausted, turn)) {
                Err(err @ SeatPassError::Host(_)) => Err(err),
                Err(err) => Ok(ProfileTurnStep::Exhausted(err)),
                Ok(()) => Ok(ProfileTurnStep::Done),
            };
        }
        AcpTurnOutcome::Limited { reason, .. } => {
            ctx.home.clear_runner_failure(&ctx.seat.id)?;
            write_retryable_turn(ctx, (runner_ref, pending.turns_before), reason)?;
            let (reason, runner_ref) = (reason.clone(), runner_ref.to_owned());
            return Ok(ProfileTurnStep::Limited { reason, runner_ref });
        }
    };
    save_completed(ctx, pending.launch.clone(), runner_ref, (outcome, at))?;
    Ok(ProfileTurnStep::Done)
}

fn replay_failure(
    ctx: &mut SeatPassCtx<'_>,
    pending: &PendingCompletion,
    (reason, retry_at, told): (&str, Option<i64>, u64),
) -> Result<(), SeatPassError> {
    let fixed = FixedFailure {
        prior: pending.prior_failure.as_ref(),
        now_ms: pending.observed_at_ms,
        first_seq: pending.start_seq,
        poll_ms: pending.poll_interval_ms,
    };
    let mark = (pending.runner_ref.clone(), format!("turn:{told}"));
    let failure = (pending.digest.as_str(), reason, retry_at);
    let prior = (pending.prev.as_ref(), Some(fixed));
    handle_wake_failure(ctx, prior, mark, pending.last_reply.clone(), failure)
}

fn write_retryable_turn(
    ctx: &SeatPassCtx<'_>,
    (runner_ref, turns_before): (&str, u64),
    reason: &str,
) -> Result<(), String> {
    let mark = (runner_ref.to_owned(), format!("turn:{turns_before}"));
    let cases = seat_case_strings(&ctx.seat.cases);
    let failed = record_turn_wake_failure(None, &ctx.seat.work, cases, mark, reason)
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    ctx.home.write_turn(&failed.record)
}

fn save_completed(
    ctx: &SeatPassCtx<'_>,
    mut rec: TurnRecord,
    runner_ref: &str,
    (outcome, (at_ms, turn)): (WorkOutcome, (i64, u64)),
) -> Result<(), String> {
    ctx.home.clear_runner_failure(&ctx.seat.id)?;
    ctx.home.clear_stuck_notice(&ctx.seat.id)?;
    runner_ref.clone_into(&mut rec.thread);
    if outcome == WorkOutcome::Asked {
        rec.phase = TurnPhase::Asked;
        rec.told_turn = format!("turn:{turn}");
        rec.started_at_ms = None;
    } else {
        rec.started_at_ms = Some(at_ms);
    }
    ctx.home.write_turn(&rec)
}

pub(super) fn refuse_used_turn_id(
    ctx: &SeatPassCtx<'_>,
    session: Option<String>,
    turns_before: u64,
) -> Result<Option<String>, SeatPassError> {
    let next = turns_before.saturating_add(1);
    let id = session.as_ref().map(|s| format!("{s}:turn-{next}"));
    let key = id.as_deref().and_then(|id| NonEmptyString::new(id).ok());
    let seat = SeatId::new(ctx.seat.id.as_str()).ok();
    let seat = seat.and_then(|s| ctx.trail.engine.seats().get(&s));
    if !seat.zip(key).is_some_and(|(seat, key)| seat.has_work(&key)) {
        return Ok(session);
    }
    let detail = format!("work {} is already on the trail", id.unwrap_or_default());
    Err(SeatPassError::Runner(conflict(&ctx.seat.id, &detail)))
}

pub(super) fn backoff_holds(ctx: &SeatPassCtx<'_>, r: &RunnerErrorRecord) -> Result<bool, String> {
    let (work, err) = (&ctx.seat.work, |e: HostStdError| format!("HOST_ERROR: {e}"));
    let read = match ctx.home.read_turn(&ctx.seat.id)? {
        Some(failed) if failed.is_wake_failure() => only_read_inbox(&failed, work).map_err(err)?,
        Some(_) | None => false,
    };
    Ok(read || r.work_digest == Some(work.digest().map_err(err)?))
}

pub(super) fn settle_orphan_working(
    ctx: &SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    prev: Option<&TurnRecord>,
) -> Result<bool, String> {
    if state.last_state != RunnerState::Working {
        return Ok(false);
    }
    let launched = format!("turn:{}", state.completed_turns);
    let launch = prev.filter(|p| p.phase == TurnPhase::Woken && p.told_turn == launched);
    let turn = next_turn(state.completed_turns)?;
    let mut works = turn_works(ctx, (0, turn))?.into_iter();
    let (found, more) = (works.next(), works.next());
    if more.is_some() {
        let detail = format!("several committed works claim turn {turn}");
        return Err(conflict(&ctx.seat.id, &detail));
    }
    (state.last_state, state.in_flight_cases) = (RunnerState::Idle, Vec::new());
    let Some(work) = found else {
        let unproven =
            prev.is_some_and(|p| matches!(p.reason, Some(StuckReason::TurnExitUnproven { .. })));
        let retry = unproven || launch.is_some();
        if !retry || !ctx.seat.work.has_work() {
            write_seat_state(ctx.home, &ctx.seat.id, state)?;
        }
        #[cfg(test)]
        completion_stop(ctx.home, CompletionStop::Orphan)?;
        return Ok(retry);
    };
    let session = work.session.as_ref().map_or("", NonEmptyString::as_str);
    let at = (
        launch.and_then(|l| l.started_at_ms).unwrap_or_default(),
        turn,
    );
    match (launch, work.outcome) {
        (Some(rec), Some(WorkOutcome::Asked)) => {
            save_completed(ctx, rec.clone(), session, (WorkOutcome::Asked, at))?;
        }
        (Some(_), Some(outcome @ (WorkOutcome::Limited | WorkOutcome::Failed))) => {
            let reason = format!("ACP turn {}", outcome.as_str());
            write_retryable_turn(ctx, (session, state.completed_turns), &reason)?;
        }
        (Some(_), Some(WorkOutcome::Done | WorkOutcome::Cancelled) | None) | (None, _) => {}
    }
    #[cfg(test)]
    completion_stop(ctx.home, CompletionStop::Orphan)?;
    state.completed_turns = turn;
    let saved = work.profile.zip(work.session);
    let saved = saved.map(|(p, s)| (p.as_str().to_owned(), s.as_str().to_owned()));
    state.profile_sessions.extend(saved);
    write_seat_state(ctx.home, &ctx.seat.id, state)?;
    Ok(false)
}

pub(in super::super) fn seat_info(
    engine: &Engine<SqliteTrailStore, ManualClock>,
    seat_id: &SeatId,
    record: &SeatRecord,
) -> ActiveSeatInfo {
    let debts = engine.seat_debts(seat_id);
    let messages = engine.seat_messages(seat_id);
    let built = build_seat_work(engine, seat_id.as_str(), &debts, &messages);
    ActiveSeatInfo {
        id: seat_id.as_str().to_owned(),
        role: record.role().as_str().to_owned(),
        binding: record.binding().clone(),
        work: built.work,
        cases: built.cases,
        work_cases: built.work_cases,
        debt_lines: built.debt_lines,
        unread_lines: built.unread_lines,
        wake_debts: built.wake_debts,
    }
}

fn finish_pending_seat(ctx: &mut SeatPassCtx<'_>) -> Result<(), SeatPassError> {
    let Some(pending) = read_pending(ctx.home, &ctx.seat.id)? else {
        return Ok(());
    };
    let mut state = read_seat_state(ctx.home, &ctx.seat.id)?;
    let step = finish_completion(ctx, &mut state, &pending);
    if has_pending_completion(ctx.home, &ctx.seat.id)? {
        return step.map(drop);
    }
    host_lease::release(ctx.home, &ctx.seat.id, &mut state)?;
    match step {
        Ok(ProfileTurnStep::Exhausted(err)) | Err(err) => Err(err),
        Ok(_) => Ok(()),
    }
}

pub(in super::super) fn recover_pending_completions(
    (config, home, clock): (&HostConfig, &InstallationHome, &dyn Clock),
    (trail, err): (&mut OpenedTrail, &mut impl Write),
    (turns, current): (&mut TurnPool, &dyn Fn() -> bool),
) -> Result<(), String> {
    let files = home.state_files()?;
    if !files.probe_exists(DIR).map_err(state_err)? {
        return Ok(());
    }
    let listed = files.list_files(DIR).map_err(state_err)?;
    let registry = RunnerRegistry::new(config, home);
    let env = PassEnv {
        config,
        home,
        clock,
        registry: &registry,
        current,
    };
    let mut notices = Vec::new();
    for seat in listed.iter().filter_map(|n| n.strip_suffix(".json")) {
        let found = SeatId::new(seat).ok().and_then(|sid| {
            let record = trail.engine.seats().get(&sid)?;
            Some(seat_info(&trail.engine, &sid, record))
        });
        let Some(info) = found.filter(|_| !turns.contains(seat)) else {
            continue;
        };
        let runner = seat_runner_id(config, &info.role).unwrap_or_default();
        let io = (&mut *trail, &mut *err, &mut notices);
        if let Some(failed) = with_seat_ctx(&env, io, turns, (info, runner), finish_pending_seat)? {
            report_seat_failure(err, seat, &failed)?;
        }
    }
    flush_pending_stuck_notices(config, home, (trail, err), &notices)
}
