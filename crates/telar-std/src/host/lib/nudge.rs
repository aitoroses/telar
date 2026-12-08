use super::HostStdError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use telar_core::protocol::{ExactJson, canonicalize_json, sha256_bytes_hex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThreadStatus {
    Idle,
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadSnapshot {
    pub id: String,
    pub title: String,
    pub status: ThreadStatus,
    pub turn_marker: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatWork {
    pub seat: String,
    pub debts: Vec<ExactJson>,
    pub unread: Vec<ExactJson>,
    pub standing_only: bool,
    pub standing_debts: Vec<ExactJson>,
}

impl SeatWork {
    #[must_use]
    pub const fn has_work(&self) -> bool {
        !self.debts.is_empty() || !self.unread.is_empty()
    }

    pub fn digest(&self) -> Result<String, HostStdError> {
        let mut map = BTreeMap::new();
        map.insert(String::from("debts"), ExactJson::Array(self.debts.clone()));
        map.insert(String::from("seat"), ExactJson::String(self.seat.clone()));
        if self.standing_only {
            map.insert(String::from("standingOnly"), ExactJson::Bool(true));
        }
        map.insert(
            String::from("unread"),
            ExactJson::Array(self.unread.clone()),
        );
        let value = ExactJson::Object(map).to_value();
        let canonical = canonicalize_json(&value).map_err(|err| HostStdError::Digest {
            message: err.to_string(),
        })?;
        Ok(sha256_bytes_hex(canonical.as_bytes()))
    }

    pub fn debt_digests(&self) -> Result<Vec<String>, HostStdError> {
        sorted_digests(&self.debts)
    }

    pub fn standing_digests(&self) -> Result<Vec<String>, HostStdError> {
        if self.standing_only {
            return self.debt_digests();
        }
        sorted_digests(&self.standing_debts)
    }
}

fn sorted_digests(items: &[ExactJson]) -> Result<Vec<String>, HostStdError> {
    let mut digests = Vec::with_capacity(items.len());
    for item in items {
        let value = item.to_value();
        let canonical = canonicalize_json(&value).map_err(|err| HostStdError::Digest {
            message: err.to_string(),
        })?;
        digests.push(sha256_bytes_hex(canonical.as_bytes()));
    }
    digests.sort();
    digests.dedup();
    Ok(digests)
}

#[must_use]
pub fn short_digest(digest: &str) -> &str {
    digest.get(..12).unwrap_or(digest)
}

pub const WAKE_FAILURE_LIMIT: u32 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackoffClock<'a> {
    pub origin: &'a str,
    pub now_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StuckBackoff(Vec<i64>);

impl Default for StuckBackoff {
    fn default() -> Self {
        Self(vec![600_000, 1_200_000, 2_400_000])
    }
}

impl StuckBackoff {
    #[must_use]
    pub fn new(s: Vec<i64>) -> Option<Self> {
        let ok = !s.is_empty()
            && s.iter().all(|&m| m > 0)
            && s.windows(2).all(|w| matches!(w, [a, b] if a <= b));
        ok.then_some(Self(s))
    }

    #[must_use]
    pub fn delay_ms(&self, attempt: u32) -> i64 {
        usize::try_from(attempt)
            .ok()
            .and_then(|i| self.0.get(i))
            .or_else(|| self.0.last())
            .copied()
            .unwrap_or(600_000)
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a reference"
)]
const fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NudgePhase {
    #[default]
    Clear,
    WokenOnce,
    Rewoken,
    WakeFailed,
    Stuck,
}

#[expect(clippy::struct_excessive_bools, reason = "flat told JSON state")]
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToldRecord {
    pub seat: String,
    pub thread: String,
    pub digest: String,
    pub told_turn: String,
    pub phase: NudgePhase,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub debt_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub standing_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub standing_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub consecutive_wake_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_kind: Option<TellKind>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub stuck_rewakes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_wake_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_clock_origin: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stuck_in_flight: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub notified: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub notify_failures: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TellKind {
    Work,
    Standby,
    Rewake,
    StuckRewake,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassOutcome {
    SkipBusy,
    NoOp,
    RecordOnly {
        record: ToldRecord,
    },
    Tell {
        kind: TellKind,
        digest: String,
        record: ToldRecord,
    },
    MarkStuck {
        record: ToldRecord,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InitialWakeOutcome {
    Clear,
    NoOp,
    RecordOnly { record: Box<ToldRecord> },
    Wake { kind: TellKind, digest: String },
}

pub fn initial_told_record(
    work: &SeatWork,
    thread: String,
    digest: String,
    told_turn: String,
) -> Result<ToldRecord, HostStdError> {
    Ok(ToldRecord {
        seat: work.seat.clone(),
        thread,
        digest,
        told_turn,
        phase: NudgePhase::WokenOnce,
        debt_digests: work.debt_digests()?,
        standing_only: work.standing_only,
        standing_digests: work.standing_digests()?,
        error: None,
        consecutive_wake_failures: 0,
        retry_kind: None,
        ..ToldRecord::default()
    })
}

fn arm_deadline(rec: &mut ToldRecord, clock: BackoffClock<'_>, delay_ms: i64) {
    rec.wake_clock_origin = Some(clock.origin.to_owned());
    rec.next_wake_at_ms = Some(clock.now_ms.saturating_add(delay_ms));
}

pub fn decide_initial_wake(
    prev: Option<&ToldRecord>,
    work: &SeatWork,
    clock: BackoffClock<'_>,
    backoff: &StuckBackoff,
) -> Result<InitialWakeOutcome, HostStdError> {
    if !work.has_work() {
        return Ok(prev.map_or(InitialWakeOutcome::NoOp, |_| InitialWakeOutcome::Clear));
    }
    let digest = work.digest()?;
    let kind = if work.standing_only && work.unread.is_empty() {
        TellKind::Standby
    } else {
        TellKind::Work
    };
    let Some(p) = prev.filter(|p| p.phase == NudgePhase::Stuck && p.digest == digest) else {
        return Ok(InitialWakeOutcome::Wake { kind, digest });
    };
    let same = p.wake_clock_origin.as_deref() == Some(clock.origin);
    let Some(due) = p.next_wake_at_ms.filter(|_| same) else {
        let mut rec = p.clone();
        arm_deadline(&mut rec, clock, backoff.delay_ms(p.stuck_rewakes));
        return Ok(InitialWakeOutcome::RecordOnly {
            record: Box::new(rec),
        });
    };
    if clock.now_ms < due {
        return Ok(InitialWakeOutcome::NoOp);
    }
    Ok(InitialWakeOutcome::Wake {
        kind: p.retry_kind.unwrap_or(kind),
        digest,
    })
}

pub fn record_wake_failure(
    prev: Option<&ToldRecord>,
    work: &SeatWork,
    (thread, told_turn): (String, String),
    (kind, error): (TellKind, &str),
    (clock, backoff): (BackoffClock<'_>, &StuckBackoff),
) -> Result<ToldRecord, HostStdError> {
    let digest = work.digest()?;
    let mut rec = ToldRecord {
        seat: work.seat.clone(),
        thread,
        digest: digest.clone(),
        told_turn,
        debt_digests: work.debt_digests()?,
        standing_only: work.standing_only,
        standing_digests: work.standing_digests()?,
        error: Some(error.to_owned()),
        ..ToldRecord::default()
    };
    if let Some(p) = prev.filter(|p| p.phase == NudgePhase::Stuck && p.digest == digest) {
        let next = p.stuck_rewakes.saturating_add(1);
        rec.phase = NudgePhase::Stuck;
        rec.stuck_rewakes = next;
        arm_deadline(&mut rec, clock, backoff.delay_ms(next));
        rec.notified = p.notified;
        rec.notify_failures = p.notify_failures;
        if kind != TellKind::StuckRewake {
            rec.consecutive_wake_failures = p.consecutive_wake_failures.saturating_add(1);
            rec.retry_kind = Some(kind);
        }
        return Ok(rec);
    }
    let count = prev
        .filter(|p| p.digest == digest && p.error.as_deref() == Some(error))
        .map_or(0, |p| p.consecutive_wake_failures)
        .saturating_add(1);
    rec.consecutive_wake_failures = count;
    rec.retry_kind = Some(kind);
    if count >= WAKE_FAILURE_LIMIT {
        rec.phase = NudgePhase::Stuck;
        arm_deadline(&mut rec, clock, backoff.delay_ms(0));
    } else {
        rec.phase = NudgePhase::WakeFailed;
    }
    Ok(rec)
}

#[must_use]
pub fn clear_wake_failure_streak(prev: &ToldRecord) -> Option<ToldRecord> {
    (prev.phase == NudgePhase::WakeFailed
        && (prev.consecutive_wake_failures > 0 || prev.error.is_some()))
    .then(|| ToldRecord {
        error: None,
        consecutive_wake_failures: 0,
        ..prev.clone()
    })
}

pub fn decide_pass(
    prev: Option<&ToldRecord>,
    work: &SeatWork,
    thread: &ThreadSnapshot,
    clock: BackoffClock<'_>,
    backoff: &StuckBackoff,
) -> Result<PassOutcome, HostStdError> {
    if thread.status == ThreadStatus::Busy {
        return decide_busy(prev, work, thread);
    }
    let digest = work.digest()?;
    if !work.has_work() {
        let record = make_record(
            work,
            thread,
            digest,
            NudgePhase::Clear,
            DebtDigests::default(),
        );
        if prev.is_some_and(|p| p == &record) {
            return Ok(PassOutcome::NoOp);
        }
        return Ok(PassOutcome::RecordOnly { record });
    }
    let digests = DebtDigests {
        all: work.debt_digests()?,
        standing: work.standing_digests()?,
    };
    if let Some(prior) = prev.filter(|p| p.digest == digest) {
        return Ok(decide_same_digest(
            prior,
            work,
            thread,
            (digest, digests),
            (clock, backoff),
        ));
    }
    if prev.is_some_and(|prior| is_known_standing_shrink(prior, work, &digests.all)) {
        let record = make_record(work, thread, digest, NudgePhase::WokenOnce, digests);
        return Ok(PassOutcome::RecordOnly { record });
    }
    let record = make_record(work, thread, digest.clone(), NudgePhase::WokenOnce, digests);
    Ok(PassOutcome::Tell {
        kind: TellKind::Work,
        digest,
        record,
    })
}

#[derive(Default)]
struct DebtDigests {
    all: Vec<String>,
    standing: Vec<String>,
}

fn is_known_standing_shrink(prior: &ToldRecord, work: &SeatWork, current_debts: &[String]) -> bool {
    work.standing_only
        && work.unread.is_empty()
        && matches!(prior.phase, NudgePhase::WokenOnce | NudgePhase::Rewoken)
        && !current_debts.is_empty()
        && current_debts.len() < prior.debt_digests.len()
        && current_debts.iter().all(|d| {
            prior.debt_digests.binary_search(d).is_ok()
                && prior.standing_digests.binary_search(d).is_ok()
        })
}

fn decide_busy(
    prev: Option<&ToldRecord>,
    work: &SeatWork,
    thread: &ThreadSnapshot,
) -> Result<PassOutcome, HostStdError> {
    if !work.has_work() {
        if prev.is_some_and(|p| p.phase != NudgePhase::Clear) {
            let record = make_record(
                work,
                thread,
                work.digest()?,
                NudgePhase::Clear,
                DebtDigests::default(),
            );
            return Ok(PassOutcome::RecordOnly { record });
        }
        return Ok(PassOutcome::SkipBusy);
    }
    if let Some(p) = prev.filter(|p| p.phase == NudgePhase::Stuck) {
        let digest = work.digest()?;
        if p.digest != digest {
            let record = make_record(
                work,
                thread,
                digest,
                NudgePhase::Clear,
                DebtDigests::default(),
            );
            return Ok(PassOutcome::RecordOnly { record });
        }
    }
    if let Some(record) = prev.and_then(clear_wake_failure_streak) {
        return Ok(PassOutcome::RecordOnly { record });
    }
    Ok(PassOutcome::SkipBusy)
}

fn retry_wake_failed(
    prior: &ToldRecord,
    work: &SeatWork,
    thread: &ThreadSnapshot,
    digest: String,
    digests: DebtDigests,
) -> PassOutcome {
    let default_kind = if work.standing_only && work.unread.is_empty() {
        TellKind::Standby
    } else {
        TellKind::Work
    };
    let kind = prior.retry_kind.unwrap_or(default_kind);
    let phase = match kind {
        TellKind::Rewake => NudgePhase::Rewoken,
        TellKind::Work | TellKind::Standby | TellKind::StuckRewake => NudgePhase::WokenOnce,
    };
    let record = make_record(work, thread, digest.clone(), phase, digests);
    PassOutcome::Tell {
        kind,
        digest,
        record,
    }
}

fn decide_stuck(
    prior: &ToldRecord,
    work: &SeatWork,
    thread: &ThreadSnapshot,
    (digest, digests): (String, DebtDigests),
    (clock, backoff): (BackoffClock<'_>, &StuckBackoff),
) -> PassOutcome {
    if prior.stuck_in_flight && thread.turn_marker == prior.told_turn {
        return PassOutcome::NoOp;
    }
    let same = prior.wake_clock_origin.as_deref() == Some(clock.origin);
    if prior.stuck_in_flight || prior.next_wake_at_ms.is_none() || !same {
        let mut record = prior.clone();
        record.thread.clone_from(&thread.id);
        record.told_turn.clone_from(&thread.turn_marker);
        record.stuck_in_flight = false;
        arm_deadline(&mut record, clock, backoff.delay_ms(prior.stuck_rewakes));
        return PassOutcome::RecordOnly { record };
    }
    if prior.next_wake_at_ms.is_some_and(|due| clock.now_ms < due) {
        return PassOutcome::NoOp;
    }
    if prior.retry_kind.is_some_and(|k| k != TellKind::StuckRewake)
        || (prior.error.is_some() && prior.consecutive_wake_failures >= WAKE_FAILURE_LIMIT)
    {
        return retry_wake_failed(prior, work, thread, digest, digests);
    }
    let mut record = make_record(work, thread, digest.clone(), NudgePhase::Stuck, digests);
    record.stuck_rewakes = prior.stuck_rewakes.saturating_add(1);
    record.stuck_in_flight = true;
    record.notified = prior.notified;
    record.notify_failures = prior.notify_failures;
    PassOutcome::Tell {
        kind: TellKind::StuckRewake,
        record,
        digest,
    }
}

fn decide_same_digest(
    prior: &ToldRecord,
    work: &SeatWork,
    thread: &ThreadSnapshot,
    (digest, digests): (String, DebtDigests),
    (clock, backoff): (BackoffClock<'_>, &StuckBackoff),
) -> PassOutcome {
    if prior.phase == NudgePhase::Stuck {
        return decide_stuck(prior, work, thread, (digest, digests), (clock, backoff));
    }
    if prior.phase == NudgePhase::WakeFailed {
        return retry_wake_failed(prior, work, thread, digest, digests);
    }
    if prior.phase == NudgePhase::Clear {
        let record = make_record(work, thread, digest.clone(), NudgePhase::WokenOnce, digests);
        return PassOutcome::Tell {
            kind: TellKind::Work,
            digest,
            record,
        };
    }
    if thread.turn_marker == prior.told_turn {
        return PassOutcome::NoOp;
    }
    if work.standing_only {
        let record = make_record(work, thread, digest, NudgePhase::WokenOnce, digests);
        return PassOutcome::RecordOnly { record };
    }
    match prior.phase {
        NudgePhase::WokenOnce => {
            let record = make_record(work, thread, digest.clone(), NudgePhase::Rewoken, digests);
            PassOutcome::Tell {
                kind: TellKind::Rewake,
                digest,
                record,
            }
        }
        NudgePhase::Rewoken => {
            let mut record = make_record(work, thread, digest, NudgePhase::Stuck, digests);
            arm_deadline(&mut record, clock, backoff.delay_ms(0));
            PassOutcome::MarkStuck { record }
        }
        NudgePhase::Clear | NudgePhase::WakeFailed | NudgePhase::Stuck => PassOutcome::NoOp,
    }
}

fn make_record(
    work: &SeatWork,
    thread: &ThreadSnapshot,
    digest: String,
    phase: NudgePhase,
    digests: DebtDigests,
) -> ToldRecord {
    ToldRecord {
        seat: work.seat.clone(),
        thread: thread.id.clone(),
        digest,
        told_turn: thread.turn_marker.clone(),
        phase,
        debt_digests: digests.all,
        standing_only: work.standing_only,
        standing_digests: digests.standing,
        error: None,
        consecutive_wake_failures: 0,
        retry_kind: None,
        ..ToldRecord::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use telar_core::protocol::parse_exact_json;

    type R<T> = Result<T, HostStdError>;
    const TC: BackoffClock<'static> = BackoffClock {
        origin: "t",
        now_ms: 0,
    };

    fn decide_pass(p: Option<&ToldRecord>, w: &SeatWork, t: &ThreadSnapshot) -> R<PassOutcome> {
        super::decide_pass(p, w, t, TC, &StuckBackoff::default())
    }

    fn record_wake_failure(
        prev: Option<&ToldRecord>,
        work: &SeatWork,
        loc: (String, String),
        kind: TellKind,
        err: &str,
    ) -> R<ToldRecord> {
        super::record_wake_failure(prev, work, loc, (kind, err), (TC, &StuckBackoff::default()))
    }

    fn idle(turn: &str) -> ThreadSnapshot {
        ThreadSnapshot {
            id: String::from("thread-1"),
            title: String::from("telar acme s-000001 · lead"),
            status: ThreadStatus::Idle,
            turn_marker: turn.to_owned(),
        }
    }

    fn busy(turn: &str) -> ThreadSnapshot {
        ThreadSnapshot {
            status: ThreadStatus::Busy,
            ..idle(turn)
        }
    }

    fn work_with_debt(tag: &str) -> SeatWork {
        SeatWork {
            seat: String::from("s-000001"),
            debts: vec![parse_exact_json(&format!(r#"{{"case":"c-1","shape":"{tag}"}}"#)).unwrap()],
            unread: Vec::new(),
            standing_only: false,
            standing_debts: Vec::new(),
        }
    }

    fn standing_work(tag: &str) -> SeatWork {
        SeatWork {
            standing_only: true,
            ..work_with_debt(tag)
        }
    }

    fn empty_work() -> SeatWork {
        SeatWork {
            seat: String::from("s-000001"),
            debts: Vec::new(),
            unread: Vec::new(),
            standing_only: false,
            standing_debts: Vec::new(),
        }
    }

    #[test]
    fn busy_thread_is_skipped_without_writing_digest() {
        let out = decide_pass(None, &work_with_debt("go"), &busy("0")).unwrap();
        assert_eq!(out, PassOutcome::SkipBusy);
    }

    #[test]
    fn no_repeat_while_turn_in_flight() {
        let work = work_with_debt("go");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record,
            ..
        } = decide_pass(None, &work, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let second = decide_pass(Some(&record), &work, &idle("0")).unwrap();
        assert_eq!(second, PassOutcome::NoOp);
    }

    #[test]
    fn incident_4_rewakes_once_then_marks_stuck_with_no_further_tells() {
        let work = work_with_debt("go");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: first,
            ..
        } = decide_pass(None, &work, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        assert_eq!(first.phase, NudgePhase::WokenOnce);

        let PassOutcome::Tell {
            kind: TellKind::Rewake,
            record: second,
            ..
        } = decide_pass(Some(&first), &work, &idle("1")).unwrap()
        else {
            panic!("expected single re-wake");
        };
        assert_eq!(second.phase, NudgePhase::Rewoken);

        assert_eq!(
            decide_pass(Some(&second), &work, &idle("1")).unwrap(),
            PassOutcome::NoOp
        );

        let PassOutcome::MarkStuck { record: stuck } =
            decide_pass(Some(&second), &work, &idle("2")).unwrap()
        else {
            panic!("expected stuck");
        };
        assert_eq!(stuck.phase, NudgePhase::Stuck);

        assert_eq!(
            decide_pass(Some(&stuck), &work, &idle("2")).unwrap(),
            PassOutcome::NoOp
        );
        assert_eq!(
            decide_pass(Some(&stuck), &work, &idle("3")).unwrap(),
            PassOutcome::NoOp
        );
    }

    #[test]
    fn recurring_identical_work_after_empty_pass_wakes_again_and_clears_stuck() {
        let work = work_with_debt("go");
        let PassOutcome::Tell { record: first, .. } = decide_pass(None, &work, &idle("0")).unwrap()
        else {
            panic!("expected wake");
        };
        let PassOutcome::Tell { record: second, .. } =
            decide_pass(Some(&first), &work, &idle("1")).unwrap()
        else {
            panic!("expected rewake");
        };
        let PassOutcome::MarkStuck { record: stuck } =
            decide_pass(Some(&second), &work, &idle("2")).unwrap()
        else {
            panic!("expected stuck");
        };

        let PassOutcome::RecordOnly { record: cleared } =
            decide_pass(Some(&stuck), &empty_work(), &idle("2")).unwrap()
        else {
            panic!("expected empty digest write");
        };
        assert_eq!(cleared.phase, NudgePhase::Clear);

        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: recurred,
            ..
        } = decide_pass(Some(&cleared), &work, &idle("2")).unwrap()
        else {
            panic!("expected recurrence wake");
        };
        assert_eq!(recurred.phase, NudgePhase::WokenOnce);
    }

    #[test]
    fn standing_only_wakes_once_then_records_without_rewake_or_stuck() {
        let standing = standing_work("open");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: first,
            ..
        } = decide_pass(None, &standing, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        assert_eq!(first.phase, NudgePhase::WokenOnce);

        assert_eq!(
            decide_pass(Some(&first), &standing, &idle("0")).unwrap(),
            PassOutcome::NoOp
        );

        let PassOutcome::RecordOnly { record: second } =
            decide_pass(Some(&first), &standing, &idle("1")).unwrap()
        else {
            panic!("expected RecordOnly without Rewake");
        };
        assert_eq!(second.phase, NudgePhase::WokenOnce);
        assert_eq!(second.told_turn, "1");

        assert_eq!(
            decide_pass(Some(&second), &standing, &idle("1")).unwrap(),
            PassOutcome::NoOp
        );

        let PassOutcome::RecordOnly { record: third } =
            decide_pass(Some(&second), &standing, &idle("2")).unwrap()
        else {
            panic!("expected RecordOnly without MarkStuck");
        };
        assert_eq!(third.phase, NudgePhase::WokenOnce);
        assert_eq!(third.told_turn, "2");
    }

    fn assert_rewakes_then_marks_stuck(prev: &ToldRecord, work: &SeatWork) {
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: first,
            ..
        } = decide_pass(Some(prev), work, &idle("1")).unwrap()
        else {
            panic!("expected wake");
        };
        let PassOutcome::Tell {
            kind: TellKind::Rewake,
            record: second,
            ..
        } = decide_pass(Some(&first), work, &idle("2")).unwrap()
        else {
            panic!("expected rewake");
        };
        assert!(matches!(
            decide_pass(Some(&second), work, &idle("3")).unwrap(),
            PassOutcome::MarkStuck { .. }
        ));
    }

    #[test]
    fn unread_or_non_standing_debt_alongside_standing_still_rewakes_and_marks_stuck() {
        let standing = standing_work("open");
        let PassOutcome::Tell { record: first, .. } =
            decide_pass(None, &standing, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let with_unread = SeatWork {
            unread: vec![parse_exact_json(r#"{"message":"f-1"}"#).unwrap()],
            standing_only: false,
            ..standing.clone()
        };
        assert_rewakes_then_marks_stuck(&first, &with_unread);

        let with_blocking = SeatWork {
            debts: vec![
                standing.debts[0].clone(),
                parse_exact_json(r#"{"case":"c-2","shape":"go"}"#).unwrap(),
            ],
            unread: Vec::new(),
            standing_only: false,
            seat: standing.seat,
            standing_debts: Vec::new(),
        };
        assert_rewakes_then_marks_stuck(&first, &with_blocking);
    }

    #[test]
    fn blocking_stuck_to_standing_with_identical_debt_clears_stuck() {
        let blocking = work_with_debt("note");
        let PassOutcome::Tell { record: first, .. } =
            decide_pass(None, &blocking, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let PassOutcome::Tell { record: second, .. } =
            decide_pass(Some(&first), &blocking, &idle("1")).unwrap()
        else {
            panic!("expected rewake");
        };
        let PassOutcome::MarkStuck { record: stuck } =
            decide_pass(Some(&second), &blocking, &idle("2")).unwrap()
        else {
            panic!("expected stuck");
        };
        assert_eq!(stuck.phase, NudgePhase::Stuck);

        let standing = standing_work("note");
        assert_eq!(standing.debts, blocking.debts);
        assert_eq!(standing.unread, Vec::new());
        assert_eq!(blocking.unread, Vec::new());

        let outcome = decide_pass(Some(&stuck), &standing, &idle("2")).unwrap();
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: reset,
            ..
        } = outcome
        else {
            panic!("expected TellKind::Work clearing Stuck, got {outcome:?}");
        };
        assert_eq!(reset.phase, NudgePhase::WokenOnce);
        assert_ne!(reset.digest, stuck.digest);
        assert_ne!(standing.digest().unwrap(), blocking.digest().unwrap());
    }

    #[test]
    fn standing_to_blocking_with_identical_debt_and_same_turn_emits_work() {
        let standing = standing_work("note");
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: woken,
            ..
        } = decide_pass(None, &standing, &idle("0")).unwrap()
        else {
            panic!("expected initial standing wake");
        };
        assert_eq!(woken.phase, NudgePhase::WokenOnce);

        let blocking = work_with_debt("note");
        assert_eq!(blocking.debts, standing.debts);
        assert_eq!(blocking.unread, Vec::new());
        assert_eq!(standing.unread, Vec::new());

        let outcome = decide_pass(Some(&woken), &blocking, &idle("0")).unwrap();
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: transitioned,
            ..
        } = outcome
        else {
            panic!("expected TellKind::Work on blocking transition, got {outcome:?}");
        };
        assert_eq!(transitioned.phase, NudgePhase::WokenOnce);
        assert_ne!(transitioned.digest, woken.digest);
        assert_ne!(blocking.digest().unwrap(), standing.digest().unwrap());
    }

    fn standing_cases(cases: &[&str]) -> SeatWork {
        SeatWork {
            seat: String::from("s-000001"),
            debts: cases
                .iter()
                .map(|c| parse_exact_json(&format!(r#"{{"case":"{c}","shape":"open"}}"#)).unwrap())
                .collect(),
            unread: Vec::new(),
            standing_only: true,
            standing_debts: Vec::new(),
        }
    }

    #[test]
    fn standing_only_shrink_records_without_tell_and_growth_wakes() {
        let two = standing_cases(&["c-1", "c-2"]);
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: first,
            ..
        } = decide_pass(None, &two, &idle("0")).unwrap()
        else {
            panic!("expected initial standing wake");
        };

        let one = standing_cases(&["c-1"]);
        let outcome = decide_pass(Some(&first), &one, &idle("1")).unwrap();
        let PassOutcome::RecordOnly { record: shrunk } = outcome else {
            panic!("expected RecordOnly on standing shrink, got {outcome:?}");
        };
        assert_eq!(shrunk.phase, NudgePhase::WokenOnce);
        assert_eq!(shrunk.digest, one.digest().unwrap());
        assert_eq!(shrunk.debt_digests, one.debt_digests().unwrap());
        assert_ne!(shrunk.digest, first.digest);

        let grown = standing_cases(&["c-1", "c-3"]);
        let outcome = decide_pass(Some(&shrunk), &grown, &idle("2")).unwrap();
        let PassOutcome::Tell {
            kind: TellKind::Work,
            ..
        } = outcome
        else {
            panic!("expected TellKind::Work on standing growth, got {outcome:?}");
        };

        let reopened = standing_cases(&["c-1", "c-2"]);
        let outcome = decide_pass(Some(&shrunk), &reopened, &idle("2")).unwrap();
        assert!(matches!(
            outcome,
            PassOutcome::Tell {
                kind: TellKind::Work,
                ..
            }
        ));
    }

    #[test]
    fn shrunk_standing_debt_with_unread_message_wakes() {
        let two = standing_cases(&["c-1", "c-2"]);
        let PassOutcome::Tell { record: first, .. } = decide_pass(None, &two, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let with_unread = SeatWork {
            unread: vec![parse_exact_json(r#"{"message":"f-1"}"#).unwrap()],
            standing_only: true,
            ..standing_cases(&["c-1"])
        };
        let outcome = decide_pass(Some(&first), &with_unread, &idle("1")).unwrap();
        assert!(matches!(
            outcome,
            PassOutcome::Tell {
                kind: TellKind::Work,
                ..
            }
        ));
    }

    #[test]
    fn blocking_woken_or_rewoken_to_standing_emits_work() {
        let blocking = work_with_debt("note");
        let PassOutcome::Tell {
            record: woken_once, ..
        } = decide_pass(None, &blocking, &idle("0")).unwrap()
        else {
            panic!("expected initial blocking wake");
        };
        let PassOutcome::Tell {
            kind: TellKind::Rewake,
            record: rewoken,
            ..
        } = decide_pass(Some(&woken_once), &blocking, &idle("1")).unwrap()
        else {
            panic!("expected blocking rewake");
        };

        let standing = standing_work("note");
        assert_eq!(standing.debts, blocking.debts);

        for (label, prior) in [("WokenOnce", &woken_once), ("Rewoken", &rewoken)] {
            let outcome = decide_pass(Some(prior), &standing, &idle("2")).unwrap();
            let PassOutcome::Tell {
                kind: TellKind::Work,
                record,
                ..
            } = outcome
            else {
                panic!("expected TellKind::Work from blocking {label}, got {outcome:?}");
            };
            assert!(record.standing_only);
            assert_eq!(record.phase, NudgePhase::WokenOnce);
            assert_eq!(record.digest, standing.digest().unwrap());
        }

        let blocking_two = SeatWork {
            standing_only: false,
            ..standing_cases(&["c-1", "c-2"])
        };
        let PassOutcome::Tell {
            record: woken_two, ..
        } = decide_pass(None, &blocking_two, &idle("0")).unwrap()
        else {
            panic!("expected initial two-debt blocking wake");
        };
        let shrunk_standing = standing_cases(&["c-1"]);
        assert!(matches!(
            decide_pass(Some(&woken_two), &shrunk_standing, &idle("1")).unwrap(),
            PassOutcome::Tell {
                kind: TellKind::Work,
                ..
            }
        ));
    }

    #[test]
    fn legacy_told_record_without_debt_digests_deserializes_and_wakes_safely() {
        let raw = r#"{"seat":"s-000001","thread":"thread-1","digest":"legacy-digest","toldTurn":"turn:0","phase":"woken-once"}"#;
        let legacy: ToldRecord = serde_json::from_str(raw).unwrap();
        assert_eq!(legacy.debt_digests, Vec::<String>::new());
        assert!(!legacy.standing_only);
        let one = standing_cases(&["c-1"]);
        let outcome = decide_pass(Some(&legacy), &one, &idle("1")).unwrap();
        assert!(matches!(
            outcome,
            PassOutcome::Tell {
                kind: TellKind::Work,
                ..
            }
        ));
    }

    fn mixed_work(blocking: &[&str], standing: &[&str]) -> SeatWork {
        let debt =
            |c: &str| parse_exact_json(&format!(r#"{{"case":"{c}","shape":"open"}}"#)).unwrap();
        let standing_debts: Vec<ExactJson> = standing.iter().map(|c| debt(c)).collect();
        SeatWork {
            seat: String::from("s-000001"),
            debts: blocking
                .iter()
                .map(|c| debt(c))
                .chain(standing_debts.iter().cloned())
                .collect(),
            unread: Vec::new(),
            standing_only: false,
            standing_debts,
        }
    }

    #[test]
    fn paying_the_real_debt_beside_told_standing_debts_records_without_tell() {
        let told = mixed_work(&["r"], &["s1", "s2", "s3", "s4"]);
        let PassOutcome::Tell { record: first, .. } = decide_pass(None, &told, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let remaining = standing_cases(&["s1", "s2", "s3", "s4"]);
        let outcome = decide_pass(Some(&first), &remaining, &idle("1")).unwrap();
        let PassOutcome::RecordOnly { record } = outcome else {
            panic!("expected RecordOnly after paying the real debt, got {outcome:?}");
        };
        assert_eq!(record.standing_digests, remaining.debt_digests().unwrap());
        assert_eq!(record.standing_digests.len(), 4);
    }

    #[test]
    fn paying_one_of_two_real_debts_tells_the_other() {
        let told = mixed_work(&["a", "b"], &[]);
        let PassOutcome::Tell { record: first, .. } = decide_pass(None, &told, &idle("0")).unwrap()
        else {
            panic!("expected initial wake");
        };
        let outcome = decide_pass(Some(&first), &mixed_work(&["b"], &[]), &idle("1")).unwrap();
        assert!(
            matches!(
                outcome,
                PassOutcome::Tell {
                    kind: TellKind::Work,
                    ..
                }
            ),
            "expected Tell for the remaining real debt, got {outcome:?}"
        );
    }

    #[test]
    fn standing_only_told_record_from_v0_23_1_tells_once_then_follows_the_new_rule() {
        let three = standing_cases(&["c-1", "c-2", "c-3"]);
        let raw = serde_json::json!({
            "seat": "s-000001",
            "thread": "thread-1",
            "digest": three.digest().unwrap(),
            "toldTurn": "0",
            "phase": "woken-once",
            "debtDigests": three.debt_digests().unwrap(),
            "standingOnly": true,
        })
        .to_string();
        let legacy: ToldRecord = serde_json::from_str(&raw).unwrap();
        assert!(legacy.standing_only);
        assert_eq!(legacy.standing_digests, Vec::<String>::new());

        let two = standing_cases(&["c-1", "c-2"]);
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: upgraded,
            ..
        } = decide_pass(Some(&legacy), &two, &idle("1")).unwrap()
        else {
            panic!("expected one Tell from a v0.23.1 record");
        };
        assert_eq!(upgraded.standing_digests, two.debt_digests().unwrap());

        let one = standing_cases(&["c-1"]);
        assert!(matches!(
            decide_pass(Some(&upgraded), &one, &idle("2")).unwrap(),
            PassOutcome::RecordOnly { .. }
        ));
    }

    #[test]
    fn three_identical_wake_failures_mark_seat_stuck_and_stop_nudging() {
        let work = work_with_debt("go");
        let loc = || (String::from("thread-1"), String::from("0"));
        let f1 = record_wake_failure(None, &work, loc(), TellKind::Work, "boom").unwrap();
        assert_eq!(f1.phase, NudgePhase::WakeFailed);
        assert_eq!(f1.consecutive_wake_failures, 1);
        assert_eq!(f1.error.as_deref(), Some("boom"));
        assert_eq!(f1.retry_kind, Some(TellKind::Work));

        let f2 = record_wake_failure(Some(&f1), &work, loc(), TellKind::Work, "boom").unwrap();
        assert_eq!(f2.phase, NudgePhase::WakeFailed);
        assert_eq!(f2.consecutive_wake_failures, 2);

        let f3 = record_wake_failure(Some(&f2), &work, loc(), TellKind::Work, "boom").unwrap();
        assert_eq!(f3.phase, NudgePhase::Stuck);
        assert_eq!(f3.consecutive_wake_failures, WAKE_FAILURE_LIMIT);
        assert_eq!(f3.error.as_deref(), Some("boom"));
        assert_eq!(f3.retry_kind, Some(TellKind::Work));
        assert_eq!(
            decide_pass(Some(&f3), &work, &idle("0")).unwrap(),
            PassOutcome::NoOp
        );
    }

    #[test]
    fn wake_failure_error_change_resets_counter() {
        let work = work_with_debt("go");
        let loc = || (String::new(), String::from("turn:0"));
        let f1 = record_wake_failure(None, &work, loc(), TellKind::Work, "err-a").unwrap();
        let f2 = record_wake_failure(Some(&f1), &work, loc(), TellKind::Work, "err-a").unwrap();
        assert_eq!(f2.consecutive_wake_failures, 2);

        let reset = record_wake_failure(Some(&f2), &work, loc(), TellKind::Work, "err-b").unwrap();
        assert_eq!(reset.phase, NudgePhase::WakeFailed);
        assert_eq!(reset.consecutive_wake_failures, 1);
        assert_eq!(reset.error.as_deref(), Some("err-b"));
    }

    #[test]
    fn wake_failed_retries_preserving_kind_and_phase_for_work_standby_and_rewake() {
        let work = work_with_debt("go");
        let loc = |t: &str| (String::from("thread-1"), t.to_owned());
        let failed = record_wake_failure(None, &work, loc("0"), TellKind::Work, "tmp").unwrap();
        let PassOutcome::Tell {
            kind: TellKind::Work,
            record,
            ..
        } = decide_pass(Some(&failed), &work, &idle("0")).unwrap()
        else {
            panic!("expected Work retry Tell");
        };
        assert_eq!(
            (
                record.phase,
                record.error.as_deref(),
                record.consecutive_wake_failures,
                record.retry_kind,
            ),
            (NudgePhase::WokenOnce, None, 0, None)
        );

        let rewake_failed =
            record_wake_failure(Some(&record), &work, loc("1"), TellKind::Rewake, "tmp").unwrap();
        let PassOutcome::Tell {
            kind: TellKind::Rewake,
            record: rewoken,
            ..
        } = decide_pass(Some(&rewake_failed), &work, &idle("1")).unwrap()
        else {
            panic!("expected Rewake retry Tell");
        };
        assert_eq!(
            (rewoken.phase, rewoken.retry_kind),
            (NudgePhase::Rewoken, None)
        );
        assert!(matches!(
            decide_pass(Some(&rewoken), &work, &idle("2")).unwrap(),
            PassOutcome::MarkStuck { .. }
        ));

        let standing = standing_work("open");
        let standing_failed =
            record_wake_failure(None, &standing, loc("0"), TellKind::Standby, "tmp").unwrap();
        assert!(matches!(
            decide_pass(Some(&standing_failed), &standing, &idle("0")).unwrap(),
            PassOutcome::Tell {
                kind: TellKind::Standby,
                ..
            }
        ));
    }

    #[test]
    fn busy_pass_breaks_failure_streak_and_preserves_retry_kind() {
        let work = work_with_debt("go");
        let loc = || (String::from("thread-1"), String::from("1"));
        let f1 = record_wake_failure(None, &work, loc(), TellKind::Rewake, "err").unwrap();
        let PassOutcome::RecordOnly { record: after_busy } =
            decide_pass(Some(&f1), &work, &busy("1")).unwrap()
        else {
            panic!("expected RecordOnly resetting streak on busy pass");
        };
        assert_eq!(after_busy.phase, NudgePhase::WakeFailed);
        assert_eq!(after_busy.consecutive_wake_failures, 0);
        assert_eq!(after_busy.error, None);
        assert_eq!(after_busy.retry_kind, Some(TellKind::Rewake));
        assert_eq!(
            decide_pass(Some(&after_busy), &work, &busy("1")).unwrap(),
            PassOutcome::SkipBusy
        );

        let f2 =
            record_wake_failure(Some(&after_busy), &work, loc(), TellKind::Rewake, "err").unwrap();
        let f3 = record_wake_failure(Some(&f2), &work, loc(), TellKind::Rewake, "err").unwrap();
        assert_eq!(f2.consecutive_wake_failures, 1);
        assert_eq!(f3.consecutive_wake_failures, 2);
        assert_eq!(f3.phase, NudgePhase::WakeFailed);
        let stuck = record_wake_failure(Some(&f3), &work, loc(), TellKind::Rewake, "err").unwrap();
        assert_eq!(stuck.phase, NudgePhase::Stuck);
    }

    #[test]
    fn empty_work_clears_stuck_record_even_while_busy() {
        let work = work_with_debt("go");
        let loc = || (String::from("thread-1"), String::from("1"));
        let f1 = record_wake_failure(None, &work, loc(), TellKind::Work, "err").unwrap();
        let f2 = record_wake_failure(Some(&f1), &work, loc(), TellKind::Work, "err").unwrap();
        let stuck = record_wake_failure(Some(&f2), &work, loc(), TellKind::Work, "err").unwrap();
        assert_eq!(stuck.phase, NudgePhase::Stuck);
        assert_eq!(
            decide_pass(Some(&stuck), &work, &busy("1")).unwrap(),
            PassOutcome::SkipBusy
        );

        let PassOutcome::RecordOnly { record: cleared } =
            decide_pass(Some(&stuck), &empty_work(), &busy("1")).unwrap()
        else {
            panic!("expected RecordOnly clearing stuck when work clears while busy");
        };
        assert_eq!(cleared.phase, NudgePhase::Clear);
        assert_eq!(cleared.error, None);
        assert_eq!(cleared.consecutive_wake_failures, 0);
        assert_eq!(cleared.retry_kind, None);
        assert_eq!(
            decide_pass(Some(&cleared), &empty_work(), &busy("1")).unwrap(),
            PassOutcome::SkipBusy
        );
    }

    #[test]
    fn wake_failure_stuck_clears_on_digest_change_and_empty_work_and_legacy_json_loads() {
        let work = work_with_debt("go");
        let loc = || (String::from("thread-1"), String::from("0"));
        let f1 = record_wake_failure(None, &work, loc(), TellKind::Work, "e").unwrap();
        let f2 = record_wake_failure(Some(&f1), &work, loc(), TellKind::Work, "e").unwrap();
        let stuck = record_wake_failure(Some(&f2), &work, loc(), TellKind::Work, "e").unwrap();
        assert_eq!(stuck.phase, NudgePhase::Stuck);

        let PassOutcome::Tell {
            kind: TellKind::Work,
            record: changed,
            ..
        } = decide_pass(Some(&stuck), &work_with_debt("other"), &idle("0")).unwrap()
        else {
            panic!("expected Tell on new digest");
        };
        assert_eq!(changed.phase, NudgePhase::WokenOnce);
        assert_eq!(changed.error, None);
        assert_eq!(changed.consecutive_wake_failures, 0);

        let PassOutcome::RecordOnly { record: cleared } =
            decide_pass(Some(&stuck), &empty_work(), &idle("0")).unwrap()
        else {
            panic!("expected RecordOnly Clear on empty work");
        };
        assert_eq!(cleared.phase, NudgePhase::Clear);
        assert_eq!(cleared.error, None);
        assert_eq!(cleared.consecutive_wake_failures, 0);
        let serialized = serde_json::to_string(&cleared).unwrap();
        assert!(!serialized.contains("error"));
        assert!(!serialized.contains("consecutiveWakeFailures"));
        assert!(!serialized.contains("retryKind"));
    }
}
