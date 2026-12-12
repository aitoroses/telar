use super::{
    InstallationHome, PendingStuckNotice, SeatRunnerState, SeatWork, StuckReason, TurnPhase,
    TurnRecord, has_delivered_stuck_notice, host_lease, is_pgid_gone, write_seat_state,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActiveLaunchGuard {
    Unresolved,
    LivePgid(u32),
}

impl ActiveLaunchGuard {
    pub(super) const fn pgid(self) -> Option<u32> {
        match self {
            Self::Unresolved => None,
            Self::LivePgid(pgid) => Some(pgid),
        }
    }
}

pub(super) fn current_unproven_launch(
    state: &SeatRunnerState,
    owned: Option<u32>,
) -> Option<ActiveLaunchGuard> {
    if state.launch_unresolved {
        Some(ActiveLaunchGuard::Unresolved)
    } else {
        state
            .active_pgid
            .filter(|pgid| owned != Some(*pgid))
            .map(ActiveLaunchGuard::LivePgid)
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

pub(super) fn reconcile_active_launch(
    home: &InstallationHome,
    (seat, owned): (&str, Option<u32>),
    state: &mut SeatRunnerState,
) -> Result<Option<ActiveLaunchGuard>, String> {
    if state.launch_unresolved {
        return Ok(Some(ActiveLaunchGuard::Unresolved));
    }
    let Some(pgid) = state.active_pgid.filter(|pgid| owned != Some(*pgid)) else {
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

type UnprovenWork<'a> = (
    Vec<String>,
    Option<String>,
    Option<&'a SeatWork>,
    Option<String>,
);

pub(super) fn record_unproven_exit_stuck(
    home: &InstallationHome,
    (seat, role, state, guard): (&str, &str, &SeatRunnerState, ActiveLaunchGuard),
    (cases, digest, work, session): UnprovenWork<'_>,
) -> Result<Option<PendingStuckNotice>, String> {
    let episode = unproven_exit_episode(seat, guard);
    let prev = home.read_turn(seat)?;
    let already = prev.as_ref().is_some_and(|p| {
        p.phase == TurnPhase::Stuck && p.notified_episode.as_deref() == Some(episode.as_str())
    }) || has_delivered_stuck_notice(home, seat, &episode)?;
    let reason = StuckReason::TurnExitUnproven { pgid: guard.pgid() };
    let record = TurnRecord {
        seat: seat.to_owned(),
        thread: session.unwrap_or_else(|| prev.as_ref().map_or_default(|p| p.thread.clone())),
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
