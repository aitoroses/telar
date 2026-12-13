use super::HostStdError;
use super::turn::{
    SeatWork, StuckReason, TurnOutcome, TurnPhase, TurnRecord, WakeKind, initial_wake_kind,
};
use serde::{Deserialize, Serialize};
use telar_core::world::TimestampMs;

pub type Relaunch = (WakeKind, Option<TurnRecord>);

pub const IDLE_RETRY_DELAY_MS: i64 = 300_000;

pub const IDLE_RETRY_LINE: &str = "Your last turn ended without acting, and the debt below is still open. Pay it with telar answer, or record why with telar wait.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum IdleRetry {
    Pending { at_ms: i64 },
    Sent,
}

impl IdleRetry {
    #[must_use]
    pub const fn pending_at(self) -> Option<TimestampMs> {
        match self {
            Self::Pending { at_ms } => Some(TimestampMs::new(at_ms)),
            Self::Sent => None,
        }
    }
}

const fn owes_debt(work: &SeatWork) -> bool {
    work.debts.len() > work.standing_debts.len()
}

#[must_use]
pub fn idle_retry(
    outcome: TurnOutcome,
    prev: Option<&TurnRecord>,
    work: &SeatWork,
    now_ms: TimestampMs,
) -> TurnOutcome {
    let spent = prev.is_some_and(|p| p.idle_retry == Some(IdleRetry::Sent));
    match outcome {
        TurnOutcome::MarkStuck { mut record, notice } => {
            let idle = record.reason == Some(StuckReason::EndedIdleWithoutActing);
            if !idle || spent || !owes_debt(work) {
                return TurnOutcome::MarkStuck { record, notice };
            }
            let at_ms = now_ms.as_i64().saturating_add(IDLE_RETRY_DELAY_MS);
            record.idle_retry = Some(IdleRetry::Pending { at_ms });
            record.notified_episode = None;
            TurnOutcome::RecordOnly { record }
        }
        TurnOutcome::NoOp => prev
            .filter(|p| p.phase == TurnPhase::Stuck)
            .filter(|p| {
                p.idle_retry
                    .and_then(IdleRetry::pending_at)
                    .is_some_and(|at| at.as_i64() <= now_ms.as_i64())
            })
            .map_or(TurnOutcome::NoOp, |p| send_retry(p, now_ms)),
        TurnOutcome::Wake { record, digest, .. } if retried_on(prev, &digest).is_some() => {
            TurnOutcome::Wake {
                kind: WakeKind::IdleRetry,
                record: TurnRecord {
                    idle_retry: Some(IdleRetry::Sent),
                    ..record
                },
                digest,
            }
        }
        other @ (TurnOutcome::SkipBusy
        | TurnOutcome::RecordOnly { .. }
        | TurnOutcome::Wake { .. }) => other,
    }
}

#[must_use]
pub(super) fn retried_on(prev: Option<&TurnRecord>, digest: &str) -> Option<IdleRetry> {
    let retry = prev.filter(|p| p.digest == digest)?.idle_retry?;
    match retry {
        IdleRetry::Pending { .. } | IdleRetry::Sent => Some(IdleRetry::Sent),
    }
}

fn send_retry(stuck: &TurnRecord, now_ms: TimestampMs) -> TurnOutcome {
    let record = TurnRecord {
        phase: TurnPhase::Woken,
        reason: None,
        notified_episode: None,
        started_at_ms: Some(now_ms.as_i64()),
        prior: None,
        idle_retry: Some(IdleRetry::Sent),
        ..stuck.clone()
    };
    TurnOutcome::Wake {
        kind: WakeKind::IdleRetry,
        digest: record.digest.clone(),
        record,
    }
}

pub fn relaunch_wake(
    launch: Option<&TurnRecord>,
    work: &SeatWork,
    (told_turn, now_ms): (String, TimestampMs),
) -> Result<Relaunch, HostStdError> {
    let digest = work.digest()?;
    let sent = launch.and_then(|p| {
        [Some(p), p.prior.as_deref()]
            .into_iter()
            .flatten()
            .find(|r| {
                r.phase == TurnPhase::Woken
                    && r.idle_retry == Some(IdleRetry::Sent)
                    && r.digest == digest
            })
    });
    let Some(sent) = sent else {
        return Ok((initial_wake_kind(work), None));
    };
    let record = TurnRecord {
        told_turn,
        started_at_ms: Some(now_ms.as_i64()),
        prior: None,
        ..sent.clone()
    };
    Ok((WakeKind::IdleRetry, Some(record)))
}

#[must_use]
pub const fn fresh_session_kind(kind: WakeKind, work: &SeatWork) -> WakeKind {
    match kind {
        WakeKind::IdleRetry => kind,
        WakeKind::Work | WakeKind::Standby => initial_wake_kind(work),
    }
}
