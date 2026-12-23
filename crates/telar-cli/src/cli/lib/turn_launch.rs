use super::super::acp_client::{PreparedTurn, turn_work_id};
use super::super::conversation_admit::{ApprovedSubmit, RequestDecision, inspect_locked};
use super::super::conversation_auth::nonce_hex;
use super::super::conversation_echo::capture_witness;
use super::super::conversation_requests::{ConversationRequests, Reason, SubmitLink, bounded};
use super::super::seat_hold::{mark_working_unless_held, with_trail};
use super::super::seat_state::guard_seat;
use super::super::turn_completion::load as load_completion;
use super::super::turn_pool::{SubmitMeta, TurnMeta, TurnOrigin, WorkerTurn};
use super::turn_identity::{check_submit_ordinal, checked_slot, hit_seam, launch_guard};
use super::turn_pass::{
    guard_launch, launch_runtime_turn, mark_turn_exit_unproven, pin_lease_account,
    prepare_fresh_turn,
};
use super::{
    Admission, BTreeMap, BTreeSet, CaseId, ProfileConfig, RunnerState, SeatPassCtx, SeatPassError,
    SeatRunnerState, StuckReason, TurnPhase, TurnRecord, WakeKind, build_followup_prompt,
    build_initial_prompt, build_seat_turn, current_unproven_launch, data_map_to_value,
    handle_wake_failure, host_lease, initial_turn_record, json, normalize_case_ids,
    prepare_runtime_seat_dirs, profile_session_ref, read_seat_state, seat_case_strings,
    seat_context, trail_head_seq, write_seat_state,
};

pub(super) type RuntimeWakeMeta<'a> = (Option<&'a TurnRecord>, WakeKind, &'a str);
pub(super) type Attempts = (BTreeSet<String>, Option<(String, String)>);
type RoutedProfiles<'a> = Vec<(usize, &'a ProfileConfig)>;
type PreparedPlan = Option<(Option<String>, Result<PreparedTurn, String>)>;
type ClaimedSubmit = Option<(SubmitMeta, Option<TurnRecord>)>;
type SubmitIds = Option<SubmitLink>;
type WakeFailMeta<'a> = (Option<&'a TurnRecord>, Option<&'a str>, &'a str);

pub(super) struct WakePlan<'a> {
    pub(super) prev: Option<&'a TurnRecord>,
    pub(super) kind: WakeKind,
    pub(super) digest: &'a str,
    pub(super) attempted: BTreeSet<String>,
    pub(super) rec_opt: Option<TurnRecord>,
}

pub(super) enum Intent<'a> {
    Wake(Box<WakePlan<'a>>),
    Submit(Box<ApprovedSubmit>),
}

pub(super) fn is_profile_cooled_down(
    state: &SeatRunnerState,
    profile: &ProfileConfig,
    now_ms: i64,
) -> bool {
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
    match sref {
        Some(_) => build_followup_prompt(ctx, kind, digest),
        None => build_initial_prompt(ctx, digest, kind),
    }
}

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
    acquire_machine_lease(ctx, state, machine, now, profiles)
}

fn select_submit_profile(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    profile_key: &str,
) -> Result<Option<usize>, String> {
    let Some((idx, profile)) = ctx
        .profiles
        .iter()
        .enumerate()
        .find(|(_, p)| p.key() == profile_key)
    else {
        return Ok(None);
    };
    let now = ctx.clock.now_utc_ms().as_i64();
    if is_profile_cooled_down(state, profile, now) {
        return Ok(None);
    }
    let Some(machine) = ctx
        .config
        .seating
        .roles
        .get(&ctx.seat.role)
        .and_then(|r| r.machine.as_deref())
    else {
        return Ok(Some(idx));
    };
    let profiles: RoutedProfiles<'_> = routed_profiles(ctx, state, now)?
        .into_iter()
        .filter(|(i, _)| *i == idx)
        .collect();
    if profiles.is_empty() {
        return Ok(None);
    }
    acquire_machine_lease(ctx, state, machine, now, profiles)
}

fn acquire_machine_lease(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    machine: &str,
    now: i64,
    profiles: RoutedProfiles<'_>,
) -> Result<Option<usize>, String> {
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

pub(super) fn run_runtime_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, kind, digest): RuntimeWakeMeta<'_>,
    rec_opt: Option<TurnRecord>,
) -> Result<(), SeatPassError> {
    if build_seat_turn(ctx, digest.to_owned())?.is_none() || ctx.profiles.is_empty() {
        return Ok(());
    }
    let wake = (prev, kind, digest);
    start_next_profile(ctx, state, wake, (BTreeSet::new(), None), rec_opt)
}

pub(super) fn start_next_profile(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, kind, digest): RuntimeWakeMeta<'_>,
    (attempted, last_limited): Attempts,
    rec_opt: Option<TurnRecord>,
) -> Result<(), SeatPassError> {
    let len = ctx.profiles.len();
    let start = state.active_profile_index.checked_rem(len).unwrap_or(0);
    launch_guard(ctx, state)?;
    for offset in 0..len {
        if let Some(guard) = current_unproven_launch(state, ctx.turns.idle_pgid(&ctx.seat.id)) {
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
        let plan = WakePlan {
            prev,
            kind,
            digest,
            attempted,
            rec_opt,
        };
        let started = execute_one_profile_turn(ctx, profile, state, Intent::Wake(Box::new(plan)));
        if !ctx.turns.contains(&ctx.seat.id) {
            host_lease::release(ctx.home, &ctx.seat.id, state)?;
        }
        return started;
    }
    fail_all_profiles_limited(ctx, state, (prev, digest), last_limited)
}

pub(super) fn launch_submit_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    approved: ApprovedSubmit,
) -> Result<(), SeatPassError> {
    if !ctx.turns.admits(&ctx.seat.id) || approved.session.is_empty() {
        return Ok(());
    }
    launch_guard(ctx, state)?;
    if let Some(guard) = current_unproven_launch(state, ctx.turns.idle_pgid(&ctx.seat.id)) {
        return mark_turn_exit_unproven(ctx, state, guard);
    }
    let Some(idx) = select_submit_profile(ctx, state, &approved.profile.key())? else {
        return Ok(());
    };
    let Some(profile) = ctx.profiles.get(idx) else {
        return Ok(());
    };
    state.profile_retry_after_ms.remove(&profile.key());
    let started = execute_one_profile_turn(ctx, profile, state, Intent::Submit(Box::new(approved)));
    if !ctx.turns.contains(&ctx.seat.id) {
        host_lease::release(ctx.home, &ctx.seat.id, state)?;
    }
    started
}

fn prepare_plan_turn(
    ctx: &mut SeatPassCtx<'_>,
    profile: &ProfileConfig,
    state: &SeatRunnerState,
    intent: &Intent<'_>,
) -> Result<PreparedPlan, SeatPassError> {
    let (sref, prompt, debts) = match intent {
        Intent::Wake(plan) => {
            let sref = profile_session_ref(ctx, state, profile);
            let prompt = runtime_turn_prompt(ctx, sref.as_deref(), plan.kind, plan.digest)?;
            (sref, prompt, ctx.seat.wake_debts.as_slice())
        }
        Intent::Submit(approved) => (
            Some(approved.session.clone()),
            approved.candidate.text.clone(),
            &[][..],
        ),
    };
    let (seat, timeout) = (seat_context(ctx), ctx.config.seating.wake_timeout_ms);
    let (root, caches) = prepare_runtime_seat_dirs(ctx.home, &ctx.seat.id, ctx.config)?;
    let inp = (sref.as_deref(), prompt.as_str(), &root, &caches, timeout);
    let Some(prepared) = prepare_fresh_turn(ctx, (&seat, profile, debts), inp)? else {
        return Ok(None);
    };
    Ok(Some((sref, prepared)))
}

fn execute_one_profile_turn(
    ctx: &mut SeatPassCtx<'_>,
    profile: &ProfileConfig,
    state: &mut SeatRunnerState,
    intent: Intent<'_>,
) -> Result<(), SeatPassError> {
    if !ctx.turns.admits(&ctx.seat.id) {
        return Ok(());
    }
    let tb = state.completed_turns;
    let Some((sref, prepared)) = prepare_plan_turn(ctx, profile, state, &intent)? else {
        return Ok(());
    };
    let (pv, mut req, dl, eff_prompt) = match prepared {
        Ok(p) => p,
        Err(e) => return fail_prepared_turn(ctx, state, intent, (sref.as_deref(), tb, &e)),
    };
    pin_lease_account(&mut req, state, profile);
    let expected_session = match &intent {
        Intent::Wake(_) => None,
        Intent::Submit(a) => Some(a.session.as_str()),
    };
    let Some(guard) = guard_launch(ctx, state, &pv, expected_session)? else {
        return Ok(());
    };
    let start_seq = trail_head_seq(&ctx.trail.engine)?;
    let launch = (pv, req, dl, sref, Some(eff_prompt));
    match intent {
        Intent::Wake(plan) => dispatch_wake_turn(
            ctx,
            (profile, state),
            (tb, start_seq, guard),
            (*plan, launch),
        ),
        Intent::Submit(approved) => dispatch_submit_turn(
            ctx,
            (profile, state),
            (tb, start_seq, guard),
            (*approved, launch),
        ),
    }
}

fn dispatch_wake_turn(
    ctx: &mut SeatPassCtx<'_>,
    (profile, state): (&ProfileConfig, &mut SeatRunnerState),
    (tb, start_seq, guard): (u64, u64, super::TurnGuard),
    (plan, launch): (WakePlan<'_>, super::super::turn_pool::TurnLaunch),
) -> Result<(), SeatPassError> {
    let woken = normalize_case_ids(&ctx.seat.work_cases);
    let sref = launch.3.clone();
    let begun = begin_wake_turn(
        ctx,
        state,
        (sref.as_deref(), plan.digest, tb),
        (&woken, plan.rec_opt),
    );
    let Some(rec) = begun? else {
        return Ok(());
    };
    let worker = make_worker(ctx, profile, state, guard, None);
    let meta = TurnMeta {
        seat: ctx.seat.clone(),
        profile: profile.clone(),
        attempted: plan.attempted,
        prev: plan.prev.cloned(),
        sref,
        turns_before: tb,
        start_seq,
        woken,
        lease: state.lease.clone(),
        origin: TurnOrigin::Wake {
            digest: plan.digest.to_owned(),
            rec: Box::new(rec),
        },
        attempt: String::new(),
    };
    launch_runtime_turn(
        ctx,
        state,
        (plan.prev, plan.digest, tb),
        (meta, worker, launch),
    )
}

fn dispatch_submit_turn(
    ctx: &mut SeatPassCtx<'_>,
    (profile, state): (&ProfileConfig, &mut SeatRunnerState),
    (tb, start_seq, guard): (u64, u64, super::TurnGuard),
    (approved, launch): (ApprovedSubmit, super::super::turn_pool::TurnLaunch),
) -> Result<(), SeatPassError> {
    let Some((submit, prior)) = begin_submit_turn(ctx, state, (&approved, tb))? else {
        return Ok(());
    };
    let expected = submit.session.clone();
    let sref = launch.3.clone();
    let dispatch = (
        submit.binding.clone(),
        submit.request_id.clone(),
        submit.link.clone(),
    );
    let mut worker = make_worker(ctx, profile, state, guard, Some(expected));
    worker.dispatch = Some(dispatch);
    let meta = TurnMeta {
        seat: ctx.seat.clone(),
        profile: profile.clone(),
        attempted: BTreeSet::new(),
        prev: prior,
        sref,
        turns_before: tb,
        start_seq,
        woken: Vec::new(),
        lease: state.lease.clone(),
        origin: TurnOrigin::Submit(Box::new(submit)),
        attempt: String::new(),
    };
    launch_submit_worker(ctx, state, (meta, worker, launch))
}

fn make_worker(
    ctx: &SeatPassCtx<'_>,
    profile: &ProfileConfig,
    state: &SeatRunnerState,
    guard: super::TurnGuard,
    expected_session: Option<String>,
) -> WorkerTurn {
    WorkerTurn {
        home: ctx.home.clone(),
        seat: ctx.seat.id.clone(),
        profile_key: profile.key(),
        state: state.clone(),
        live: ctx.config.seating.is_live(&ctx.seat.role),
        guard: Some(guard),
        expected_session,
        dispatch: None,
    }
}

fn fail_prepared_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    intent: Intent<'_>,
    (sref, tb, err): (Option<&str>, u64, &str),
) -> Result<(), SeatPassError> {
    match intent {
        Intent::Wake(plan) => {
            fail_runtime_turn(ctx, state, (plan.prev, sref, plan.digest), tb, err)
        }
        Intent::Submit(approved) => {
            let mut note = Vec::new();
            let _ = ConversationRequests::for_home(ctx.home).refuse_pending_launch_failed(
                &approved.candidate.binding,
                &approved.candidate.id,
                Some(&mut note),
            )?;
            let text = String::from_utf8_lossy(&note);
            ctx.best_effort_notes
                .extend(text.lines().map(str::to_owned));
            Ok(())
        }
    }
}

fn launch_submit_worker(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (meta, worker, launch): (TurnMeta, WorkerTurn, super::super::turn_pool::TurnLaunch),
) -> Result<(), SeatPassError> {
    let submit = match &meta.origin {
        TurnOrigin::Submit(s) => Some(SubmitMeta {
            binding: s.binding.clone(),
            request_id: s.request_id.clone(),
            launch: s.launch.clone(),
            link: s.link.clone(),
            session: s.session.clone(),
            witness: s.witness.clone(),
            interrupted_wake: s.interrupted_wake,
        }),
        TurnOrigin::Wake { .. } => None,
    };
    if let Err(err) = ctx.turns.start(meta, worker, launch) {
        if let Some(submit) = &submit {
            refuse_nosend_submit(ctx, state, submit, Reason::LaunchFailed)?;
        }
        return Err(SeatPassError::Runner(err));
    }
    ctx.registry.record_spawn();
    Ok(())
}

pub(super) fn refuse_nosend_submit(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    submit: &SubmitMeta,
    reason: Reason,
) -> Result<(), SeatPassError> {
    let _guard = guard_seat(ctx.home, &ctx.seat.id)?;
    let mut note = Vec::new();
    let ids = (
        &submit.binding,
        submit.request_id.as_str(),
        submit.launch.as_str(),
    );
    let _ =
        ConversationRequests::for_home(ctx.home).refuse_executing(ids, reason, Some(&mut note))?;
    let text = String::from_utf8_lossy(&note);
    ctx.best_effort_notes
        .extend(text.lines().map(str::to_owned));
    if !submit.interrupted_wake && state.last_state == RunnerState::Working {
        state.last_state = RunnerState::Idle;
        state.in_flight_cases.clear();
        write_seat_state(ctx.home, &ctx.seat.id, state)?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkingKind {
    Idle,
    StaleWorking,
    InterruptedWake,
}

fn classify_working_state(
    home: &super::InstallationHome,
    turns: &super::TurnPool,
    seat: &str,
    durable: &SeatRunnerState,
    prior: Option<&TurnRecord>,
) -> Result<Option<WorkingKind>, String> {
    if durable.launch_unresolved
        || turns.contains(seat)
        || current_unproven_launch(durable, turns.idle_pgid(seat)).is_some()
        || load_completion(home, seat)?.is_some()
        || ConversationRequests::for_home(home).has_unresolved_send(seat)?
    {
        return Ok(None);
    }
    if prior.is_some_and(|p| matches!(p.reason, Some(StuckReason::TurnExitUnproven { .. }))) {
        return Ok(None);
    }
    let launch = format!("turn:{}", durable.completed_turns);
    if prior.is_some_and(|p| p.phase == TurnPhase::Woken && p.told_turn == launch) {
        return Ok(Some(WorkingKind::InterruptedWake));
    }
    Ok(Some(WorkingKind::StaleWorking))
}

type ClaimCtx<'a> = (
    &'a super::HostConfig,
    &'a super::InstallationHome,
    (
        &'a super::super::conversation_host::Keys,
        super::super::conversation_host::Dispatch,
    ),
    &'a dyn Fn() -> bool,
    &'a super::TurnPool,
);

fn begin_submit_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (approved, tb): (&ApprovedSubmit, u64),
) -> Result<ClaimedSubmit, SeatPassError> {
    let seat = ctx.seat.id.clone();
    let _guard = guard_seat(ctx.home, &seat)?;
    let mut notes = Vec::new();
    let claim_ctx: ClaimCtx<'_> = (
        ctx.config,
        ctx.home,
        ctx.conversation,
        ctx.current,
        ctx.turns,
    );
    let res = with_trail(ctx.trail, ctx.config.spec.cases(), |tr| {
        claim_submit_locked(claim_ctx, tr, (&seat, state), (approved, tb), &mut notes)
    });
    let text = String::from_utf8_lossy(&notes);
    ctx.best_effort_notes
        .extend(text.lines().map(str::to_owned));
    res.map_err(|e| {
        if e.starts_with("COMPLETION_CONFLICT") || e.starts_with("REQUESTS_BLOCKED") {
            SeatPassError::Runner(e)
        } else {
            SeatPassError::Host(e)
        }
    })
}

fn claim_origin_state(
    home: &super::InstallationHome,
    turns: &super::TurnPool,
    (seat, state): (&str, &mut SeatRunnerState),
    tb: u64,
    prior: Option<&TurnRecord>,
) -> Result<Option<bool>, String> {
    let durable = read_seat_state(home, seat)?;
    if durable.completed_turns != tb || durable.completion_conflict.is_some() {
        return Ok(None);
    }
    let kind = if durable.last_state == RunnerState::Working {
        let Some(kind) = classify_working_state(home, turns, seat, &durable, prior)? else {
            return Ok(None);
        };
        kind
    } else {
        WorkingKind::Idle
    };
    if kind == WorkingKind::StaleWorking {
        state.last_state = RunnerState::Idle;
        state.in_flight_cases.clear();
        write_seat_state(home, seat, state)?;
    }
    Ok(Some(kind == WorkingKind::InterruptedWake))
}

fn canonical_submit_ids(
    home: &super::InstallationHome,
    tr: &super::super::draft::OpenedTrail,
    fresh: &ApprovedSubmit,
    (seat, tb): (&str, u64),
    notes: &mut Vec<u8>,
) -> Result<SubmitIds, String> {
    let next = check_submit_ordinal(tr, seat, &fresh.session, tb)?;
    let work_id = turn_work_id(&fresh.session, next);
    let launch_id = format!("submit-{next}-{}", nonce_hex()?);
    if !bounded(&work_id) || !bounded(&launch_id) {
        let _ = ConversationRequests::for_home(home).refuse_pending_launch_failed(
            &fresh.candidate.binding,
            &fresh.candidate.id,
            Some(notes),
        )?;
        return Ok(None);
    }
    let profile = fresh.profile.key();
    let link = SubmitLink::new((&launch_id, &work_id, next), (&profile, &fresh.session));
    Ok(Some(link))
}

fn claim_submit_locked(
    (config, home, conversation, current, turns): ClaimCtx<'_>,
    tr: &mut super::super::draft::OpenedTrail,
    (seat, state): (&str, &mut SeatRunnerState),
    (approved, tb): (&ApprovedSubmit, u64),
    notes: &mut Vec<u8>,
) -> Result<ClaimedSubmit, String> {
    if !current() || !turns.admits(seat) {
        return Ok(None);
    }
    let prior = checked_slot(home, seat)?;
    let Some(interrupted_wake) =
        claim_origin_state(home, turns, (seat, state), tb, prior.as_ref())?
    else {
        return Ok(None);
    };
    let host = (config, home, conversation.0);
    let RequestDecision::Approved(fresh) = inspect_locked((host, conversation.1), tr, seat, notes)?
    else {
        return Ok(None);
    };
    if fresh.candidate != approved.candidate
        || fresh.profile.key() != approved.profile.key()
        || fresh.session != approved.session
    {
        return Ok(None);
    }
    let Some(link) = canonical_submit_ids(home, tr, &fresh, (seat, tb), notes)? else {
        return Ok(None);
    };
    let witness = capture_witness((config, home, tr), seat, (&fresh.profile, &fresh.session));
    hit_seam(seat, "claim")?;
    let Some(claim) = ConversationRequests::for_home(home).claim_pending(
        &fresh.candidate,
        link,
        witness.clone(),
    )?
    else {
        return Ok(None);
    };
    state.last_state = RunnerState::Working;
    state.in_flight_cases.clear();
    write_seat_state(home, seat, state)?;
    Ok(Some((
        SubmitMeta {
            binding: fresh.candidate.binding,
            request_id: fresh.candidate.id,
            launch: claim.launch,
            link: claim.link,
            session: fresh.session,
            witness,
            interrupted_wake,
        },
        prior,
    )))
}

fn begin_wake_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (sref, digest, tb): (Option<&str>, &str, u64),
    (woken, rec_opt): (&[CaseId], Option<TurnRecord>),
) -> Result<Option<TurnRecord>, SeatPassError> {
    let mk = || {
        let pair = (sref.unwrap_or_default().to_owned(), format!("turn:{tb}"));
        let (cs, now) = (seat_case_strings(&ctx.seat.cases), ctx.clock.now_utc_ms());
        initial_turn_record(&ctx.seat.work, cs, pair, digest.to_owned(), now)
    };
    let rec = rec_opt
        .map_or_else(mk, Ok)
        .map_err(|e| format!("HOST_ERROR: {e}"))?;
    let hold = (ctx.config.spec.cases(), ctx.home, ctx.seat.id.as_str());
    let free = mark_working_unless_held(ctx.trail, hold, (state, seat_case_strings(woken), &rec))?;
    Ok(free.then_some(rec))
}

pub(super) fn fail_all_profiles_limited(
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

pub(super) fn fail_runtime_turn(
    ctx: &mut SeatPassCtx<'_>,
    state: &mut SeatRunnerState,
    (prev, sref, digest): WakeFailMeta<'_>,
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
