use super::super::super::conversation_echo::close_interval;
use super::super::super::conversation_requests::ConversationRequests;
use super::super::super::turn_completion::{
    Charge, Effects, Failure, InterruptLocator, Launch, Ready, StagedNotice, SubmitEffects,
    SubmitLocator, completion_conflict, create, promote,
};
use super::super::super::turn_pool::TurnOrigin;
use super::super::{
    AcpRunOut, AcpTurnOutcome, BTreeMap, CancelReason, CaseId, PendingStuckNotice, RUNNER_ERRORS,
    RunnerErrorRecord, RunnerFailureInput, RunnerOp, RunnerReport, SeatId, SeatPassCtx,
    SeatPassError, SeatRunnerState, SpillDelta, TurnIdentity, TurnMeta, TurnPhase, TurnRecord,
    Value, WakeFailure, adopt_collected_turn, attribute_report_work, existing_spilled_from_holder,
    finish_acp_turn, fit_trail_seat, is_outage_notice_delivered, next_runner_failure,
    normalize_runner_failure, record_turn_wake_failure, runner_failure_episode, seat_case_strings,
    served_runtime_turn_cases, write_seat_state,
};
use super::turn_settle::hit;

pub(in super::super) type Paid = (Box<Ready>, AcpTurnOutcome);

fn kept(ctx: &SeatPassCtx<'_>, state: &mut SeatRunnerState, detail: &str) -> SeatPassError {
    let e = completion_conflict(&ctx.seat.id, detail);
    state.completion_conflict = Some(e.clone());
    match write_seat_state(ctx.home, &ctx.seat.id, state) {
        Ok(()) => SeatPassError::Runner(e),
        Err(w) => SeatPassError::Host(format!("HOST_ERROR: {e}; {w}")),
    }
}

fn interrupt_locator(
    ctx: &SeatPassCtx<'_>,
    meta: &TurnMeta,
    cancelled: Option<CancelReason>,
) -> Result<Option<InterruptLocator>, SeatPassError> {
    if meta.attempt.is_empty() {
        return Ok(None);
    }
    let blocked = |e: String| SeatPassError::Runner(completion_conflict(&ctx.seat.id, &e));
    let journal = ConversationRequests::for_home(ctx.home);
    let mut found = None;
    for (binding, id, attempt) in journal.open_controls(&ctx.seat.id).map_err(blocked)? {
        if attempt != meta.attempt {
            continue;
        }
        if cancelled == Some(CancelReason::Interrupt) {
            found = Some(InterruptLocator {
                surface: binding.surface,
                generation: binding.generation,
                request_id: id,
                attempt,
            });
        } else {
            journal.refuse_control((&binding, &id)).map_err(blocked)?;
        }
    }
    Ok(found)
}

fn launched(
    ctx: &SeatPassCtx<'_>,
    meta: &TurnMeta,
    state: &SeatRunnerState,
    (out, interrupt): (&AcpRunOut, Option<InterruptLocator>),
) -> Launch {
    let session = out.2.get("session").and_then(Value::as_str);
    let (woken, submit) = match &meta.origin {
        TurnOrigin::Wake { rec, .. } => (Some((**rec).clone()), None),
        TurnOrigin::Submit(s) => (
            None,
            Some(SubmitLocator {
                surface: s.binding.surface.clone(),
                generation: s.binding.generation.clone(),
                request_id: s.request_id.clone(),
                launch: s.launch.clone(),
                session: s.session.clone(),
            }),
        ),
    };
    Launch {
        instance: ctx.home.name.clone(),
        seat: ctx.seat.id.clone(),
        ordinal: meta.turns_before.saturating_add(1),
        start_seq: meta.start_seq,
        profile: meta.profile.key(),
        session: session.filter(|s| !s.is_empty()).map(str::to_owned),
        grant: state.lease.clone(),
        prior: meta.prev.clone(),
        woken,
        submit,
        interrupt,
    }
}

pub(in super::super) fn stage_collected(
    ctx: &mut SeatPassCtx<'_>,
    meta: &TurnMeta,
    (state, cancelled): (&mut SeatRunnerState, Option<CancelReason>),
    (mut out, deferred): (AcpRunOut, bool),
) -> Result<Paid, SeatPassError> {
    let interrupt = interrupt_locator(ctx, meta, cancelled)?;
    let launch = launched(ctx, meta, state, (&out, interrupt));
    let own = create(ctx.home, &ctx.seat.id, &launch).map_err(|e| kept(ctx, state, &e))?;
    hit(&ctx.seat.id, "resolving")?;
    let resolved = resolve(ctx, meta, (state, cancelled), (launch, &mut out, deferred))
        .and_then(|paid| promote(ctx.home, &ctx.seat.id, &own, &paid.0).map(|()| paid));
    let still = |e: String| format!("its paid result is still resolving: {e}");
    let paid = resolved.map_err(|e| kept(ctx, state, &still(e)))?;
    hit(&ctx.seat.id, "ready")?;
    Ok(paid)
}

fn text(e: SeatPassError) -> String {
    match e {
        SeatPassError::Runner(e) | SeatPassError::Host(e) => e,
        SeatPassError::StuckWake => String::from("its seat is stuck"),
    }
}

fn resolve(
    ctx: &mut SeatPassCtx<'_>,
    meta: &TurnMeta,
    (state, cancelled): (&mut SeatRunnerState, Option<CancelReason>),
    (launch, out, deferred): (Launch, &mut AcpRunOut, bool),
) -> Result<Paid, String> {
    adopt_collected_turn(ctx, meta, (state, cancelled), out)?;
    let served = served_runtime_turn_cases(ctx, meta.start_seq, &meta.woken)?;
    let next = (served.as_slice(), launch.ordinal);
    let pair = (ctx.registry, &ctx.trail.engine);
    let (rep, outcome) = finish_acp_turn(pair, (&ctx.seat.id, &meta.profile), next, out)?;
    let rep = attribute_report_work(&ctx.trail.engine, &rep, &ctx.seat.binding, &served);
    let work = rep.work.first().ok_or("its result carries no charge")?;
    let observed_ms = ctx.clock.now_utc_ms().as_i64();
    let applied = applied(ctx, state, &rep, &served).map_err(text)?;
    let effects = effects(
        ctx,
        meta,
        &launch,
        (&applied, &rep),
        (&outcome, observed_ms),
    )
    .map_err(text)?;
    let ready = Ready {
        launch,
        work: Charge::from_work(work)?,
        served: seat_case_strings(&served),
        observed_ms,
        holder: rep.holder.clone(),
        runtime: applied.runtime_state,
        reply: rep.last_reply.clone(),
        effects,
        deferred,
    };
    Ok((Box::new(ready), outcome))
}

fn applied(
    ctx: &SeatPassCtx<'_>,
    state: &SeatRunnerState,
    rep: &RunnerReport,
    served: &[CaseId],
) -> Result<SeatRunnerState, SeatPassError> {
    let mut next = state.clone();
    let sid = SeatId::new(ctx.seat.id.as_str()).map_err(|e| format!("HOST_ERROR: {e}"))?;
    let delta = match ctx.trail.engine.seats().get(&sid) {
        Some(seat) => {
            let fitted = fit_trail_seat(seat, rep, None).map_err(|e| format!("HOST_ERROR: {e}"))?;
            let displaced = existing_spilled_from_holder(seat.holder(), &fitted.delta.spilled);
            next.seed_displaced_runtime(seat.holder(), &displaced);
            next.seed_displaced_runtime(seat.holder(), &fitted.delta.spilled);
            fitted.delta
        }
        None => SpillDelta::default(),
    };
    next.apply_wake_for_cases_with_delta(rep, seat_case_strings(served), &delta);
    Ok(next)
}

fn limited_deadline(ctx: &SeatPassCtx<'_>, retry_after_ms: Option<i64>, now_ms: i64) -> i64 {
    let fallback = i64::try_from(ctx.config.poll_interval_ms)
        .unwrap_or(5_000)
        .max(1_000);
    retry_after_ms
        .filter(|&ts| ts > now_ms)
        .unwrap_or_else(|| now_ms.saturating_add(fallback))
}

fn submit_effects(
    ctx: &SeatPassCtx<'_>,
    meta: &TurnMeta,
    launch: &Launch,
    submit: &super::super::super::turn_pool::SubmitMeta,
    (outcome, now_ms): (&AcpTurnOutcome, i64),
) -> Effects {
    let prev_marker = format!("turn:{}", launch.ordinal.saturating_sub(1));
    let next_marker = format!("turn:{}", launch.ordinal);
    let record = launch.prior.as_ref().map(|prior| {
        let mut rec = prior.clone();
        if submit.interrupted_wake {
            rec.phase = TurnPhase::Clear;
            rec.told_turn = next_marker;
        } else if rec.told_turn == prev_marker {
            rec.told_turn = next_marker;
        }
        Box::new(rec)
    });
    let limited_until = match outcome {
        AcpTurnOutcome::Limited { retry_after_ms, .. } => {
            Some(limited_deadline(ctx, *retry_after_ms, now_ms))
        }
        AcpTurnOutcome::Done
        | AcpTurnOutcome::Asked
        | AcpTurnOutcome::Cancelled
        | AcpTurnOutcome::Failed { .. } => None,
    };
    let witness = submit.witness.clone().or_else(|| {
        ConversationRequests::for_home(ctx.home)
            .executing_witness(&submit.binding, &submit.request_id, &submit.launch)
            .ok()
            .flatten()
    });
    let echo = witness.and_then(|w| {
        close_interval(
            (ctx.config, ctx.home, ctx.trail),
            &ctx.seat.id,
            (&meta.profile, &submit.session),
            &w,
        )
    });
    Effects::Submit(Box::new(SubmitEffects {
        record,
        limited_until,
        echo,
    }))
}

fn effects(
    ctx: &SeatPassCtx<'_>,
    meta: &TurnMeta,
    launch: &Launch,
    (applied, rep): (&SeatRunnerState, &RunnerReport),
    (outcome, now_ms): (&AcpTurnOutcome, i64),
) -> Result<Effects, SeatPassError> {
    let (digest, rec) = match &meta.origin {
        TurnOrigin::Submit(s) => {
            return Ok(submit_effects(ctx, meta, launch, s, (outcome, now_ms)));
        }
        TurnOrigin::Wake { digest, rec } => (digest.as_str(), rec.as_ref()),
    };
    match outcome {
        AcpTurnOutcome::Done | AcpTurnOutcome::Asked | AcpTurnOutcome::Cancelled => {
            let mut record = rec.clone();
            record.thread.clone_from(&rep.runner_ref);
            if *outcome == AcpTurnOutcome::Asked {
                record.phase = TurnPhase::Asked;
                record.told_turn = format!("turn:{}", applied.completed_turns);
                record.started_at_ms = None;
            } else {
                record.started_at_ms = Some(now_ms);
            }
            Ok(Effects::Settled {
                record: Box::new(record),
            })
        }
        AcpTurnOutcome::Limited { retry_after_ms, .. } => {
            let until = limited_deadline(ctx, *retry_after_ms, now_ms);
            let idx = applied.active_profile_index;
            let next = idx.saturating_add(1).checked_rem(ctx.profiles.len());
            Ok(Effects::Limited {
                until,
                next_index: next.unwrap_or(idx),
            })
        }
        AcpTurnOutcome::Failed { reason } => {
            let failed = (applied.last_reply.clone(), reason.as_str(), now_ms);
            Ok(Effects::Failed(Box::new(frozen_failure(
                ctx,
                (meta, digest, rec),
                rep,
                failed,
            )?)))
        }
    }
}

fn staged(p: PendingStuckNotice) -> StagedNotice {
    StagedNotice {
        storage_key: p.storage_key,
        episode: p.episode,
        seat: p.seat,
        role: p.seat_role,
        cases: p.cases,
        reason: p.reason,
        last_reply: p.last_reply,
        runner_episode: p.runner_episode,
    }
}

fn frozen_failure(
    ctx: &SeatPassCtx<'_>,
    (meta, digest, rec): (&TurnMeta, &str, &TurnRecord),
    rep: &RunnerReport,
    (last_reply, reason, now_ms): (Option<String>, &str, i64),
) -> Result<Failure, SeatPassError> {
    let (seat, cases) = (ctx.seat.id.as_str(), rec.cases.clone());
    let (id, told) = (TurnIdentity::of_record(rec), meta.turns_before);
    let mark = (rep.runner_ref.clone(), format!("turn:{told}"));
    let WakeFailure { record, notice } =
        record_turn_wake_failure(meta.prev.as_ref(), id, mark, reason);
    let fingerprint = normalize_runner_failure(RunnerOp::Wake, reason).fingerprint;
    let ep = runner_failure_episode(seat, &fingerprint);
    let map: BTreeMap<String, RunnerErrorRecord> = ctx.home.read_state_map(RUNNER_ERRORS)?;
    let prior = map.get(seat).cloned();
    let same = prior.as_ref().filter(|rec| rec.fingerprint == fingerprint);
    let after_seq = same.and_then(|rec| rec.first_failed_seq);
    let io = (ctx.home, &ctx.trail.engine);
    let delivered = is_outage_notice_delivered(io, (seat, &ep), same, after_seq)?;
    let mut notices = Vec::new();
    if let Some(token) = notice.filter(|_| !delivered) {
        let role = ctx.seat.role.clone();
        let mut pending = PendingStuckNotice::from_token(role, &token, last_reply.clone());
        pending.runner_episode = Some(ep.clone());
        notices.push(staged(pending));
    }
    let suppress = !notices.is_empty() || delivered;
    let input = RunnerFailureInput {
        seat,
        role: &ctx.seat.role,
        op: RunnerOp::Wake,
        work_digest: Some(digest),
        raw_err: reason,
        cases,
        last_reply,
        now_ms,
        poll_interval_ms: ctx.config.poll_interval_ms,
        min_retry_at_ms: None,
        suppress_notice: suppress,
    };
    let (mut error, (should_log, runner_notice)) = next_runner_failure(io, &input, prior.as_ref())?;
    notices.extend(runner_notice.map(staged));
    if delivered {
        error.notified_episode = Some(ep);
    }
    let logged = (record.phase == TurnPhase::WakeFailed && should_log).then(|| reason.to_owned());
    Ok(Failure {
        record,
        prior,
        clears: !error.is_stuck() && !suppress,
        error,
        notices,
        logged,
    })
}

#[cfg(test)]
#[path = "recovery_r2_matrix_test.rs"]
mod recovery_r2;
