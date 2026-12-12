use super::home::{HOST_LOCK, InstallationHome};
use super::status_view::seat_covers_case;
use serde::Deserialize;
use std::collections::BTreeMap;
use telar_core::case::{CaseProgress, Engine};
use telar_core::protocol::{CaseId, DataMap, ExactJson};
use telar_core::world::{Clock, ManualClock};
use telar_powers::files::HeldLock;
use telar_std::host::{TurnPhase, TurnRecord};
use telar_store::sqlite::SqliteTrailStore;

type Trail = Engine<SqliteTrailStore, ManualClock>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReviewPolicy {
    protocol: String,
    state: String,
    role: String,
    suspend_tag: String,
    warn_after_ms: i64,
    review_after_ms: i64,
}

fn policy(engine: &Trail, cid: &CaseId) -> Result<Option<ReviewPolicy>, String> {
    let Some(value) = engine.rules().data().get("turnReview") else {
        return Ok(None);
    };
    let rule: ReviewPolicy =
        serde_json::from_value(value.to_value()).map_err(|e| format!("Invalid turnReview: {e}"))?;
    if rule.warn_after_ms <= 0 || rule.review_after_ms <= rule.warn_after_ms {
        return Err(String::from(
            "turnReview requires 0 < warnAfterMs < reviewAfterMs",
        ));
    }
    Ok(engine
        .snapshot(cid)
        .filter(|s| s.protocol().as_str() == rule.protocol && s.state().as_str() == rule.state)
        .map(|_| rule))
}

fn inactivity(engine: &Trail, cid: &CaseId, turn: &TurnRecord) -> Option<i64> {
    if turn.phase == TurnPhase::Asked || !turn.cases.iter().any(|id| id == cid.as_str()) {
        return None;
    }
    let started = turn.started_at_ms?;
    let progress = engine.case_last_step_at(cid)?.as_i64();
    Some(
        engine
            .clock()
            .now_utc_ms()
            .as_i64()
            .saturating_sub(progress.max(started)),
    )
}

pub(super) fn warning(
    engine: &Trail,
    cid: &CaseId,
    turns: &BTreeMap<String, TurnRecord>,
) -> Option<(String, String)> {
    let review = policy(engine, cid).ok()??;
    for (sid, seat) in engine.seats() {
        if seat.role().as_str() != review.role
            || seat.as_active().is_none()
            || !seat_covers_case(engine, sid, cid)
        {
            continue;
        }
        let Some(turn) = turns.get(sid.as_str()) else {
            continue;
        };
        if let Some(age) = inactivity(engine, cid, turn)
            && age >= review.warn_after_ms
        {
            let action = if age >= review.review_after_ms {
                "review before suspension"
            } else {
                "check progress"
            };
            return Some((
                review.role,
                format!(
                    "No recorded case progress for {age} ms, {action}. Check the turn and lease before acting."
                ),
            ));
        }
    }
    None
}

pub(super) fn guard(
    home: &InstallationHome,
    engine: &Trail,
    cid: &CaseId,
    payload: &DataMap,
) -> Result<Option<HeldLock>, String> {
    let Some(review) = policy(engine, cid)? else {
        return Ok(None);
    };
    if payload.get("_tag").and_then(ExactJson::as_str) != Some(review.suspend_tag.as_str()) {
        return Ok(None);
    }
    let lock = home
        .state_files()?
        .try_lock(HOST_LOCK)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            String::from("SUSPEND_BUSY: wait for the instance host to stop before suspension")
        })?;
    if !matches!(engine.case_progress(cid), Some(CaseProgress::Actionable { roles, .. }) if roles.iter().any(|r| r.as_str() == review.role))
    {
        return Err(String::from(
            "SUSPEND_WAITING: the case has no actionable turn",
        ));
    }
    confirm_exit(home, engine, cid, &review)?;
    Ok(Some(lock))
}
fn confirm_exit(
    home: &InstallationHome,
    engine: &Trail,
    cid: &CaseId,
    review: &ReviewPolicy,
) -> Result<(), String> {
    let mut matched = false;
    for (sid, seat) in engine.seats() {
        if seat.role().as_str() != review.role
            || seat.as_active().is_none()
            || !seat_covers_case(engine, sid, cid)
        {
            continue;
        }
        let state = home.read_seat_state(sid.as_str())?;
        if state.lease_attempt == 0
            || state.launch_unresolved
            || state.active_pgid.is_some()
            || state.lease.is_some()
        {
            return Err(String::from(
                "SUSPEND_UNCONFIRMED: reconcile the running turn and its lease first",
            ));
        }
        let age = home
            .read_turn(sid.as_str())?
            .and_then(|turn| inactivity(engine, cid, &turn));
        if age.is_none_or(|ms| ms < review.review_after_ms) {
            return Err(String::from(
                "SUSPEND_NOT_DUE: no inactive turn due for review",
            ));
        }
        matched = true;
    }
    if !matched {
        return Err(String::from("SUSPEND_UNCONFIRMED: no matching seat"));
    }
    Ok(())
}
