use super::idle_retry::{IdleRetry, retried_on};
use super::{HostStdError, RunnerOp, RunnerState, format_utc_iso, normalize_runner_failure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{CaseProgress, DebtSubject, MissingNeed, OpenDebt, UnreadCaseMessage};
use telar_core::protocol::{
    CaseId, ExactJson, FactId, MessageKindName, RoleName, canonicalize_json, sha256_bytes_hex,
};
use telar_core::world::TimestampMs;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    seat: String,
    cases: Vec<CaseId>,
    digest: String,
}

impl Turn {
    #[must_use]
    pub fn from_replies(work: &SeatWork, digest: String) -> Option<Self> {
        if !work.debts.is_empty()
            || work.unread.is_empty()
            || !work.unread.iter().all(|item| {
                item.get("reply")
                    .and_then(ExactJson::as_str)
                    .is_some_and(|id| !id.is_empty())
            })
        {
            return None;
        }
        Some(Self {
            seat: work.seat.clone(),
            cases: Vec::new(),
            digest,
        })
    }

    #[must_use]
    pub fn from_actionable(
        seat: String,
        role: &RoleName,
        progress: &[(&CaseId, &CaseProgress)],
        digest: String,
    ) -> Option<Self> {
        let mut cases = Vec::new();
        for (case_id, state) in progress {
            if let CaseProgress::Actionable { roles, .. } = state
                && roles.contains(role)
            {
                cases.push((*case_id).clone());
            }
        }
        cases.sort();
        cases.dedup();
        if cases.is_empty() {
            return None;
        }
        Some(Self {
            seat,
            cases,
            digest,
        })
    }

    #[must_use]
    pub fn seat(&self) -> &str {
        &self.seat
    }

    #[must_use]
    pub fn cases(&self) -> &[CaseId] {
        &self.cases
    }

    #[must_use]
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "error", rename_all = "kebab-case")]
pub enum StuckReason {
    EndedIdleWithoutActing,
    WakeFailed(String),
    GateBroken {
        check: String,
        detail: String,
    },
    RunnerFailed {
        operation: String,
        detail: String,
    },
    TurnExitUnproven {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pgid: Option<u32>,
    },
}

impl StuckReason {
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::EndedIdleWithoutActing => String::from("ended idle without acting"),
            Self::WakeFailed(err) => format!("wake failed: {err}"),
            Self::GateBroken { check, detail } => format!("gate broken ({check}): {detail}"),
            Self::RunnerFailed { operation, detail } => {
                format!("runner failed ({operation}): {detail}")
            }
            Self::TurnExitUnproven { pgid: Some(pgid) } => format!(
                "previous turn exit unproven (pgid {pgid} still present); stop any leftover process before resuming"
            ),
            Self::TurnExitUnproven { pgid: None } => String::from(
                "previous turn exit unproven (launch interrupted before process group id was recorded); verify no leftover process is running before resuming",
            ),
        }
    }

    #[must_use]
    pub fn status_text(&self, retry_at_ms: Option<TimestampMs>) -> String {
        match (self, retry_at_ms) {
            (Self::WakeFailed(_), _) => {
                String::from("wake failed (inspect host.log or telar case <id>)")
            }
            (Self::RunnerFailed { operation, .. }, _) => {
                format!("runner failed ({operation}): inspect host.log or telar case <id>")
            }
            (Self::EndedIdleWithoutActing, Some(at)) => format!(
                "{}; host retries at {}",
                self.summary(),
                format_utc_iso(at.as_i64())
            ),
            (
                Self::EndedIdleWithoutActing
                | Self::GateBroken { .. }
                | Self::TurnExitUnproven { .. },
                _,
            ) => self.summary(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TurnPhase {
    Clear,
    Woken,
    Asked,
    WakeFailed,
    Stuck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnRecord {
    pub seat: String,
    pub thread: String,
    pub digest: String,
    pub told_turn: String,
    pub phase: TurnPhase,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub debt_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub standing_only: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub standing_digests: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<StuckReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notified_episode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior: Option<Box<Self>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_retry: Option<IdleRetry>,
}

impl TurnRecord {
    #[must_use]
    pub const fn is_wake_failure(&self) -> bool {
        matches!(
            (self.phase, &self.reason),
            (TurnPhase::WakeFailed, _) | (TurnPhase::Stuck, Some(StuckReason::WakeFailed(_)))
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum StuckTarget {
    Role { role: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StuckNotice {
    pub episode: String,
    pub seat: String,
    pub role: String,
    pub cases: Vec<String>,
    pub reason: StuckReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    pub target: StuckTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StuckNoticeToken {
    episode: String,
    seat: String,
    cases: Vec<String>,
    reason: StuckReason,
}

impl StuckNoticeToken {
    #[must_use]
    pub fn episode(&self) -> &str {
        &self.episode
    }

    #[must_use]
    pub fn seat(&self) -> &str {
        &self.seat
    }

    #[must_use]
    pub fn cases(&self) -> &[String] {
        &self.cases
    }

    #[must_use]
    pub const fn reason(&self) -> &StuckReason {
        &self.reason
    }

    #[must_use]
    pub fn into_notice(
        self,
        role: String,
        last_reply: Option<String>,
        target: StuckTarget,
    ) -> StuckNotice {
        StuckNotice {
            episode: self.episode,
            seat: self.seat,
            role,
            cases: self.cases,
            reason: self.reason,
            last_reply,
            target,
        }
    }
}

#[must_use]
pub fn resolve_stuck_role(
    on_stuck_role: Option<&str>,
    stuck_role: &str,
    fallback_roles: &[String],
) -> Option<String> {
    if let Some(role) = on_stuck_role.filter(|r| *r != stuck_role) {
        return Some(role.to_owned());
    }
    fallback_roles
        .iter()
        .find(|r| r.as_str() != stuck_role)
        .cloned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WakeKind {
    Work,
    Standby,
    IdleRetry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TurnOutcome {
    SkipBusy,
    NoOp,
    RecordOnly {
        record: TurnRecord,
    },
    Wake {
        kind: WakeKind,
        digest: String,
        record: TurnRecord,
    },
    MarkStuck {
        record: TurnRecord,
        notice: Option<StuckNoticeToken>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionableRoles {
    pub roles: BTreeSet<RoleName>,
    pub since_ms: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct PendingRead {
    pub role: RoleName,
    pub message: FactId,
    pub kind: Option<MessageKindName>,
}

impl PendingRead {
    #[must_use]
    pub fn summary(&self) -> String {
        self.kind.as_ref().map_or_else(
            || format!("{} to ack {}", self.role, self.message),
            |kind| format!("{} to read {kind}", self.role),
        )
    }
}

#[must_use]
pub fn pending_reads_summary(reads: &[PendingRead]) -> String {
    let parts: BTreeSet<String> = reads.iter().map(PendingRead::summary).collect();
    parts.into_iter().collect::<Vec<_>>().join(", ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaseStatus {
    YourTurn(ActionableRoles),
    Running(ActionableRoles),
    Unread {
        reads: Vec<PendingRead>,
        since_ms: TimestampMs,
    },
    Waiting {
        missing: MissingNeed,
        since_ms: TimestampMs,
    },
    Idle {
        since_ms: TimestampMs,
    },
    Stuck {
        role: RoleName,
        seat: String,
        reason: StuckReason,
        last_reply: Option<String>,
        since_ms: TimestampMs,
        retry_at_ms: Option<TimestampMs>,
    },
}

impl CaseStatus {
    #[must_use]
    pub const fn since_ms(&self) -> TimestampMs {
        match self {
            Self::YourTurn(a) | Self::Running(a) => a.since_ms,
            Self::Unread { since_ms, .. }
            | Self::Waiting { since_ms, .. }
            | Self::Idle { since_ms }
            | Self::Stuck { since_ms, .. } => *since_ms,
        }
    }

    #[must_use]
    pub const fn running_since(&self) -> Option<TimestampMs> {
        match self {
            Self::Running(a) => Some(a.since_ms),
            Self::YourTurn(_)
            | Self::Unread { .. }
            | Self::Waiting { .. }
            | Self::Idle { .. }
            | Self::Stuck { .. } => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CaseSeatStatus<'a> {
    pub role: RoleName,
    pub seat: &'a str,
    pub runner_state: RunnerState,
    pub turn: Option<&'a TurnRecord>,
    pub last_reply: Option<&'a str>,
}

fn is_standing_only(debts: &[OpenDebt], unread_messages: &[UnreadCaseMessage]) -> bool {
    unread_messages.is_empty() && !debts.is_empty() && debts.iter().all(OpenDebt::is_standing)
}

fn find_stuck_status(
    roles: &BTreeSet<RoleName>,
    seats: &[CaseSeatStatus<'_>],
    since_ms: TimestampMs,
) -> Option<CaseStatus> {
    for info in seats {
        if !roles.contains(&info.role) {
            continue;
        }
        if let Some(record) = info.turn
            && record.phase == TurnPhase::Stuck
        {
            let reason = record
                .reason
                .clone()
                .unwrap_or(StuckReason::EndedIdleWithoutActing);
            return Some(CaseStatus::Stuck {
                role: info.role.clone(),
                seat: info.seat.to_owned(),
                reason,
                last_reply: info.last_reply.map(ToOwned::to_owned),
                since_ms,
                retry_at_ms: record.idle_retry.and_then(IdleRetry::pending_at),
            });
        }
    }
    None
}

fn earliest_woken_start(
    roles: &BTreeSet<RoleName>,
    seats: &[CaseSeatStatus<'_>],
) -> Option<TimestampMs> {
    seats
        .iter()
        .filter(|info| roles.contains(&info.role))
        .filter_map(|info| {
            let rec = info.turn?;
            (rec.phase == TurnPhase::Woken)
                .then_some(rec.started_at_ms)
                .flatten()
        })
        .min()
        .map(TimestampMs::new)
}

#[must_use]
pub fn classify_case_status(
    progress: &CaseProgress,
    is_manual: impl Fn(&RoleName) -> bool,
    seats: &[CaseSeatStatus<'_>],
) -> CaseStatus {
    match progress {
        CaseProgress::Waiting { missing, since_ms } => CaseStatus::Waiting {
            missing: missing.clone(),
            since_ms: *since_ms,
        },
        CaseProgress::Idle { since_ms } => CaseStatus::Idle {
            since_ms: *since_ms,
        },
        CaseProgress::Actionable {
            roles,
            debts,
            unread_messages,
            since_ms,
        } => {
            if let Some(stuck) = find_stuck_status(roles, seats, *since_ms) {
                return stuck;
            }
            if is_standing_only(debts, unread_messages) {
                return CaseStatus::Idle {
                    since_ms: *since_ms,
                };
            }
            classify_actionable(roles, (debts, unread_messages), is_manual, seats, *since_ms)
        }
    }
}

const fn owes_answer(debt: &OpenDebt) -> bool {
    debt.is_waiting()
        && !debt.is_standing()
        && match debt.subject() {
            DebtSubject::State => true,
            DebtSubject::Message(_) => !debt.shape().is_ack(),
        }
}

fn pending_reads(
    debts: &[OpenDebt],
    unread_messages: &[UnreadCaseMessage],
    is_manual: &impl Fn(&RoleName) -> bool,
) -> Vec<PendingRead> {
    let mut reads: BTreeSet<PendingRead> = unread_messages
        .iter()
        .filter(|m| is_manual(&m.to_role))
        .map(|m| PendingRead {
            role: m.to_role.clone(),
            message: m.message.clone(),
            kind: Some(m.message_kind.clone()),
        })
        .collect();
    for debt in debts
        .iter()
        .filter(|d| is_manual(d.role()) && !owes_answer(d))
    {
        let DebtSubject::Message(message) = debt.subject() else {
            continue;
        };
        if !reads
            .iter()
            .any(|r| &r.message == message && &r.role == debt.role())
        {
            reads.insert(PendingRead {
                role: debt.role().clone(),
                message: message.clone(),
                kind: None,
            });
        }
    }
    reads.into_iter().collect()
}

fn classify_actionable(
    roles: &BTreeSet<RoleName>,
    (debts, unread_messages): (&[OpenDebt], &[UnreadCaseMessage]),
    is_manual: impl Fn(&RoleName) -> bool,
    seats: &[CaseSeatStatus<'_>],
    since_ms: TimestampMs,
) -> CaseStatus {
    let answering: BTreeSet<RoleName> = debts
        .iter()
        .filter(|d| is_manual(d.role()) && owes_answer(d))
        .map(|d| d.role().clone())
        .collect();
    if !answering.is_empty() {
        return CaseStatus::YourTurn(ActionableRoles {
            roles: answering,
            since_ms,
        });
    }
    let running: BTreeSet<RoleName> = roles.iter().filter(|r| !is_manual(r)).cloned().collect();
    if !running.is_empty() {
        let since_ms = earliest_woken_start(&running, seats).unwrap_or(since_ms);
        return CaseStatus::Running(ActionableRoles {
            roles: running,
            since_ms,
        });
    }
    let reads = pending_reads(debts, unread_messages, &is_manual);
    if reads.is_empty() {
        CaseStatus::Idle { since_ms }
    } else {
        CaseStatus::Unread { reads, since_ms }
    }
}

#[must_use]
pub const fn initial_wake_kind(work: &SeatWork) -> WakeKind {
    if work.standing_only && work.unread.is_empty() {
        WakeKind::Standby
    } else {
        WakeKind::Work
    }
}

pub fn initial_turn_record(
    work: &SeatWork,
    cases: Vec<String>,
    (thread, told_turn): (String, String),
    digest: String,
    now_ms: TimestampMs,
) -> Result<TurnRecord, HostStdError> {
    Ok(TurnRecord {
        seat: work.seat.clone(),
        thread,
        digest,
        told_turn,
        phase: TurnPhase::Woken,
        cases,
        debt_digests: work.debt_digests()?,
        standing_only: work.standing_only,
        standing_digests: work.standing_digests()?,
        reason: None,
        notified_episode: None,
        started_at_ms: Some(now_ms.as_i64()),
        prior: None,
        idle_retry: None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeFailure {
    pub record: TurnRecord,
    pub notice: Option<StuckNoticeToken>,
}

#[must_use]
pub fn runner_failure_episode(seat: &str, fingerprint: &str) -> String {
    format!("runner:{seat}:{}", short_digest(fingerprint))
}

fn is_same_wake_error(prev: &TurnRecord, digest: &str, fingerprint: &str) -> bool {
    prev.digest == digest
        && prev.reason.as_ref().is_some_and(|prev_reason| {
            matches!(
                prev_reason,
                StuckReason::WakeFailed(prev_err)
                    if normalize_runner_failure(RunnerOp::Wake, prev_err).fingerprint
                        == fingerprint
            )
        })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnIdentity {
    pub seat: String,
    pub digest: String,
    pub cases: Vec<String>,
    pub debt_digests: Vec<String>,
    pub standing_only: bool,
    pub standing_digests: Vec<String>,
}

impl TurnIdentity {
    pub fn of_work(work: &SeatWork, cases: Vec<String>) -> Result<Self, HostStdError> {
        Ok(Self {
            seat: work.seat.clone(),
            digest: work.digest()?,
            cases,
            debt_digests: work.debt_digests()?,
            standing_only: work.standing_only,
            standing_digests: work.standing_digests()?,
        })
    }

    #[must_use]
    pub fn of_record(record: &TurnRecord) -> Self {
        Self {
            seat: record.seat.clone(),
            digest: record.digest.clone(),
            cases: record.cases.clone(),
            debt_digests: record.debt_digests.clone(),
            standing_only: record.standing_only,
            standing_digests: record.standing_digests.clone(),
        }
    }
}

#[must_use]
pub fn record_turn_wake_failure(
    prev: Option<&TurnRecord>,
    id: TurnIdentity,
    (thread, told_turn): (String, String),
    error: &str,
) -> WakeFailure {
    let reason = StuckReason::WakeFailed(error.to_owned());
    let fingerprint = normalize_runner_failure(RunnerOp::Wake, error).fingerprint;
    let episode = runner_failure_episode(&id.seat, &fingerprint);
    let idle_retry = retried_on(prev, &id.digest);
    let same_error = prev.is_some_and(|p| is_same_wake_error(p, &id.digest, &fingerprint));
    let already_stuck = same_error && prev.is_some_and(|p| p.phase == TurnPhase::Stuck);
    let repeated_failure = same_error && prev.is_some_and(|p| p.phase == TurnPhase::WakeFailed);
    let (phase, notice, notified_episode) = if already_stuck {
        (
            TurnPhase::Stuck,
            None,
            prev.and_then(|p| p.notified_episode.clone())
                .or(Some(episode)),
        )
    } else if repeated_failure {
        let token = StuckNoticeToken {
            episode: episode.clone(),
            seat: id.seat.clone(),
            cases: id.cases.clone(),
            reason: reason.clone(),
        };
        (TurnPhase::Stuck, Some(token), Some(episode))
    } else {
        (TurnPhase::WakeFailed, None, None)
    };
    let record = TurnRecord {
        seat: id.seat,
        thread,
        digest: id.digest,
        told_turn,
        phase,
        cases: id.cases,
        debt_digests: id.debt_digests,
        standing_only: id.standing_only,
        standing_digests: id.standing_digests,
        reason: Some(reason),
        notified_episode,
        started_at_ms: None,
        prior: None,
        idle_retry,
    };
    WakeFailure { record, notice }
}

fn decide_clear(
    prev: Option<&TurnRecord>,
    work: &SeatWork,
    thread: &ThreadSnapshot,
    digest: String,
) -> TurnOutcome {
    let record = make_record(
        (work, Vec::new()),
        thread,
        digest,
        TurnPhase::Clear,
        (DebtDigests::default(), None),
    );
    if prev.is_some_and(|p| p == &record) {
        TurnOutcome::NoOp
    } else {
        TurnOutcome::RecordOnly { record }
    }
}

pub fn decide_turn(
    prev: Option<&TurnRecord>,
    work: &SeatWork,
    cases: Vec<String>,
    thread: &ThreadSnapshot,
    now_ms: TimestampMs,
) -> Result<TurnOutcome, HostStdError> {
    if thread.status == ThreadStatus::Busy {
        return decide_busy(prev, work, thread);
    }
    let digest = work.digest()?;
    if !work.has_work() {
        return Ok(decide_clear(prev, work, thread, digest));
    }
    let digests = DebtDigests {
        all: work.debt_digests()?,
        standing: work.standing_digests()?,
    };
    if let Some(prior) = prev.filter(|p| p.digest == digest) {
        return Ok(decide_same_digest(
            prior,
            (work, cases),
            thread,
            (digest, digests),
            now_ms,
        ));
    }
    if let Some(prior) = prev.filter(|prior| is_known_standing_shrink(prior, work, &digests.all)) {
        let record = make_record(
            (work, cases),
            thread,
            digest,
            TurnPhase::Woken,
            (digests, prior.started_at_ms),
        );
        return Ok(TurnOutcome::RecordOnly { record });
    }
    let kind = if prev.is_none() {
        initial_wake_kind(work)
    } else {
        WakeKind::Work
    };
    let record = make_record(
        (work, cases),
        thread,
        digest.clone(),
        TurnPhase::Woken,
        (digests, Some(now_ms.as_i64())),
    );
    Ok(TurnOutcome::Wake {
        kind,
        digest,
        record,
    })
}

#[derive(Default)]
struct DebtDigests {
    all: Vec<String>,
    standing: Vec<String>,
}

fn episode_id(digest: &str, told_turn: &str) -> String {
    format!("{}:{told_turn}", short_digest(digest))
}

fn is_known_standing_shrink(prior: &TurnRecord, work: &SeatWork, current_debts: &[String]) -> bool {
    work.standing_only
        && work.unread.is_empty()
        && prior.phase == TurnPhase::Woken
        && !current_debts.is_empty()
        && current_debts.len() < prior.debt_digests.len()
        && current_debts.iter().all(|d| {
            prior.debt_digests.binary_search(d).is_ok()
                && prior.standing_digests.binary_search(d).is_ok()
        })
}

fn decide_busy(
    prev: Option<&TurnRecord>,
    work: &SeatWork,
    thread: &ThreadSnapshot,
) -> Result<TurnOutcome, HostStdError> {
    if (!work.has_work() && prev.is_some_and(|p| p.phase != TurnPhase::Clear))
        || prev.is_some_and(TurnRecord::is_wake_failure)
    {
        let record = make_record(
            (work, Vec::new()),
            thread,
            work.digest()?,
            TurnPhase::Clear,
            (DebtDigests::default(), None),
        );
        return Ok(TurnOutcome::RecordOnly { record });
    }
    Ok(TurnOutcome::SkipBusy)
}

fn mark_ended_idle_stuck(
    (work, cases): (&SeatWork, Vec<String>),
    thread: &ThreadSnapshot,
    digest: String,
    digests: DebtDigests,
) -> TurnOutcome {
    let reason = StuckReason::EndedIdleWithoutActing;
    let episode = episode_id(&digest, &thread.turn_marker);
    let notice = StuckNoticeToken {
        episode: episode.clone(),
        seat: work.seat.clone(),
        cases: cases.clone(),
        reason: reason.clone(),
    };
    let mut record = make_record(
        (work, cases),
        thread,
        digest,
        TurnPhase::Stuck,
        (digests, None),
    );
    record.reason = Some(reason);
    record.notified_episode = Some(episode);
    TurnOutcome::MarkStuck {
        record,
        notice: Some(notice),
    }
}

fn decide_same_digest(
    prior: &TurnRecord,
    (work, cases): (&SeatWork, Vec<String>),
    thread: &ThreadSnapshot,
    (digest, digests): (String, DebtDigests),
    now_ms: TimestampMs,
) -> TurnOutcome {
    match prior.phase {
        TurnPhase::Asked => TurnOutcome::NoOp,
        TurnPhase::Stuck if !prior.is_wake_failure() => TurnOutcome::NoOp,
        TurnPhase::Clear | TurnPhase::WakeFailed | TurnPhase::Stuck => {
            let record = make_record(
                (work, cases),
                thread,
                digest.clone(),
                TurnPhase::Woken,
                (digests, Some(now_ms.as_i64())),
            );
            TurnOutcome::Wake {
                kind: WakeKind::Work,
                digest,
                record,
            }
        }
        TurnPhase::Woken => {
            if thread.turn_marker == prior.told_turn {
                return TurnOutcome::NoOp;
            }
            if work.standing_only {
                let record = make_record(
                    (work, cases),
                    thread,
                    digest,
                    TurnPhase::Woken,
                    (digests, prior.started_at_ms),
                );
                return TurnOutcome::RecordOnly { record };
            }
            mark_ended_idle_stuck((work, cases), thread, digest, digests)
        }
    }
}

fn make_record(
    (work, cases): (&SeatWork, Vec<String>),
    thread: &ThreadSnapshot,
    digest: String,
    phase: TurnPhase,
    (digests, started_at_ms): (DebtDigests, Option<i64>),
) -> TurnRecord {
    TurnRecord {
        seat: work.seat.clone(),
        thread: thread.id.clone(),
        digest,
        told_turn: thread.turn_marker.clone(),
        phase,
        cases,
        debt_digests: digests.all,
        standing_only: work.standing_only,
        standing_digests: digests.standing,
        reason: None,
        notified_episode: None,
        started_at_ms,
        prior: None,
        idle_retry: None,
    }
}
