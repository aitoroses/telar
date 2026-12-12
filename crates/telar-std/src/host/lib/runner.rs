use super::HostStdError;
use super::answer::{SeatAnswerError, admit_as_seat};
use serde::{Deserialize, Serialize, Serializer};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::{Engine, EngineError};
use telar_core::protocol::{CaseId, DataMap, NonEmptyString, parse_exact_json, sha256_bytes_hex};
use telar_core::seat::{SeatHolder, SeatId, SeatIdentity, SeatKey, SeatRecord};
use telar_core::trail::{Entry, Fact, TrailStore, Work, WorkEvidence};
use telar_core::world::Clock;

pub const MAX_RUNNER_BACKOFF_MS: i64 = 300_000;
const MAX_RUNNER_BACKOFF_U64: u64 = 300_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunnerOp {
    Wake,
    Poll,
    End,
}

impl RunnerOp {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Wake => "wake",
            Self::Poll => "poll",
            Self::End => "end",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedRunnerFailure {
    pub code: String,
    pub message: String,
    pub fingerprint: String,
}

#[must_use]
pub fn runner_backoff_ms(consecutive_failures: u32, poll_interval_ms: u64) -> i64 {
    if consecutive_failures == 0 || poll_interval_ms == 0 {
        return 0;
    }
    let shift = consecutive_failures.saturating_sub(1);
    let delay = 1_u64
        .checked_shl(shift)
        .map_or(MAX_RUNNER_BACKOFF_U64, |factor| {
            poll_interval_ms.saturating_mul(factor)
        })
        .min(MAX_RUNNER_BACKOFF_U64);
    i64::try_from(delay).unwrap_or(MAX_RUNNER_BACKOFF_MS)
}

#[must_use]
pub fn normalize_runner_failure(op: RunnerOp, raw_err: &str) -> NormalizedRunnerFailure {
    let (code, body) = extract_runner_error_parts(raw_err);
    let head = body.split_once("; ran:").map_or(body.as_str(), |(h, _)| h);
    let collapsed = head.split_whitespace().collect::<Vec<_>>().join(" ");
    let prefix = format!("runner:{}: ", op.as_str());
    let stripped = collapsed.strip_prefix(&prefix).unwrap_or(&collapsed).trim();
    let message = if stripped.is_empty() {
        code.clone()
    } else {
        stripped.to_owned()
    };
    let norm = message
        .split_whitespace()
        .map(replace_duration_word)
        .collect::<Vec<_>>()
        .join(" ");
    let fingerprint = sha256_bytes_hex(format!("{}|{code}|{norm}", op.as_str()).as_bytes());
    NormalizedRunnerFailure {
        code,
        message,
        fingerprint,
    }
}

fn is_error_code(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= 40
        && code
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn extract_runner_error_parts(raw_err: &str) -> (String, String) {
    let trimmed = raw_err.trim();
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
        && let (Some(code), Some(msg)) = (
            val.get("code").and_then(serde_json::Value::as_str),
            val.get("message").and_then(serde_json::Value::as_str),
        )
        && is_error_code(code)
    {
        return (code.to_owned(), msg.to_owned());
    }
    if let Some((code, rest)) = trimmed.split_once(": ")
        && is_error_code(code)
    {
        return (code.to_owned(), rest.to_owned());
    }
    (String::from("RUNNER_ERROR"), trimmed.to_owned())
}

fn replace_duration_word(word: &str) -> String {
    let core = word
        .trim_start_matches(['(', '[', '{', '\'', '"'])
        .trim_end_matches([')', ']', '}', ',', '.', ';', ':', '\'', '"']);
    if !is_duration_token(core) {
        return word.to_owned();
    }
    word.replacen(core, "<dur>", 1)
}

fn is_duration_token(token: &str) -> bool {
    let Some(num) = ["ms", "us", "µs", "ns", "s"]
        .iter()
        .find_map(|unit| token.strip_suffix(unit))
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let mut parts = num.split('.');
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    parts.next().is_some_and(digits) && parts.next().is_none_or(digits) && parts.next().is_none()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunnerState {
    Working,
    #[default]
    Idle,
    Ended,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum WireSeatKey<'a> {
    Case { case_id: &'a str },
    All,
    Field { field: &'a str, value: &'a str },
    Ancestor { protocol: &'a str, case_id: &'a str },
}

fn serialize_seat_key<S: Serializer>(key: &SeatKey, serializer: S) -> Result<S::Ok, S::Error> {
    let wire = match key {
        SeatKey::Case { case_id } => WireSeatKey::Case {
            case_id: case_id.as_str(),
        },
        SeatKey::All => WireSeatKey::All,
        SeatKey::Field { field, value } => WireSeatKey::Field {
            field: field.as_str(),
            value: value.as_str(),
        },
        SeatKey::Ancestor { protocol, case_id } => WireSeatKey::Ancestor {
            protocol: protocol.as_str(),
            case_id: case_id.as_str(),
        },
    };
    wire.serialize(serializer)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatRef {
    pub installation: String,
    pub seat: String,
    pub role: String,
    #[serde(serialize_with = "serialize_seat_key")]
    pub binding: SeatKey,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireWork {
    id: String,
    started_at: String,
    ended_at: String,
    #[serde(default)]
    evidence: Option<serde_json::Value>,
    #[serde(default)]
    cases: Option<Vec<String>>,
}

pub const LAST_REPLY_MAX_CHARS: usize = 2_000;

#[must_use]
pub fn cap_last_reply(raw: Option<String>) -> Option<String> {
    let text = raw?;
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= LAST_REPLY_MAX_CHARS {
        return Some(text);
    }
    Some(text.chars().take(LAST_REPLY_MAX_CHARS).collect())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WireReport {
    #[serde(rename = "ref")]
    runner_ref: String,
    state: RunnerState,
    #[serde(default)]
    holder: BTreeMap<String, String>,
    #[serde(default)]
    identity: Option<WireIdentity>,
    #[serde(default)]
    work: Vec<WireWork>,
    #[serde(default)]
    answers: Vec<WireAnswer>,
    #[serde(default)]
    last_reply: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireAnswer {
    case: String,
    payload: serde_json::Value,
}

impl WireAnswer {
    fn into_answer(self) -> Result<RelayedAnswer, String> {
        if self.case.is_empty() {
            return Err(String::from("answers[].case must be a non-empty string"));
        }
        let rendered = self.payload.to_string();
        let payload = parse_exact_json(&rendered)
            .ok()
            .and_then(|exact| exact.as_object().cloned())
            .ok_or_else(|| format!("answers[].payload for {} must be a JSON object", self.case))?;
        Ok(RelayedAnswer {
            target: self.case,
            payload,
            rendered,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireIdentity {
    env: String,
    value: String,
}

impl WireIdentity {
    fn into_identity(self) -> Option<SeatIdentity> {
        let mut chars = self.env.chars();
        let named = chars
            .next()
            .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
            && chars.all(|c| c == '_' || c.is_ascii_alphanumeric());
        named.then_some(())?;
        Some(SeatIdentity {
            env: NonEmptyString::new(&self.env).ok()?,
            value: NonEmptyString::new(&self.value).ok()?,
        })
    }
}

impl WireWork {
    fn into_work(self) -> Result<Work, String> {
        let text = |field: &str, v: &str| {
            NonEmptyString::new(v).map_err(|_err| format!("work.{field} must be non-empty"))
        };
        let evidence = match self.evidence {
            None | Some(serde_json::Value::Null) => None,
            Some(raw) => {
                let exact = parse_exact_json(&raw.to_string()).map_err(|e| e.to_string())?;
                WorkEvidence::from_wire_json(&exact, "work-recorded")
                    .map_err(|e| e.to_string())?
                    .into_non_empty()
            }
        };
        let mut cases = BTreeSet::new();
        if let Some(raw_cases) = self.cases {
            for raw in raw_cases {
                let cid = CaseId::new(raw.as_str())
                    .map_err(|e| format!("work.cases contains invalid case id {raw:?}: {e}"))?;
                cases.insert(cid);
            }
        }
        Ok(Work {
            id: text("id", &self.id)?,
            started_at: text("startedAt", &self.started_at)?,
            ended_at: text("endedAt", &self.ended_at)?,
            evidence,
            cases: cases.into_iter().collect(),
            outcome: None,
            profile: None,
            session: None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerReport {
    pub runner_ref: String,
    pub state: RunnerState,
    pub holder: BTreeMap<String, String>,
    pub identity: Option<SeatIdentity>,
    pub work: Vec<Work>,
    pub answers: Vec<RelayedAnswer>,
    pub last_reply: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayedAnswer {
    pub target: String,
    pub payload: DataMap,
    pub rendered: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayRefusal {
    pub target: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SpillDelta {
    pub spilled: BTreeMap<String, String>,
    pub cleared: Vec<String>,
}

#[derive(Debug, Default)]
pub struct RecordedReport {
    pub entries: Vec<Entry>,
    pub refused: Vec<RelayRefusal>,
    pub delta: SpillDelta,
}

#[derive(Debug, Default)]
pub struct HeldRef {
    pub entries: Vec<Entry>,
    pub spilled: BTreeMap<String, String>,
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if passes a field reference"
)]
const fn is_zero_usize(value: &usize) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeatRunnerState {
    #[serde(default)]
    pub completed_turns: u64,
    #[serde(default)]
    pub last_state: RunnerState,
    #[serde(default, rename = "runnerRef", skip_serializing)]
    pub legacy_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reply: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_flight_cases: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runtime_state: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub active_profile_index: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profile_sessions: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profile_retry_after_ms: BTreeMap<String, i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_pgid: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub launch_unresolved: bool,
}

impl SeatRunnerState {
    pub fn merge_holder(&mut self, holder: &BTreeMap<String, String>) {
        self.merge_holder_with_delta(holder, &SpillDelta::default());
    }

    pub fn merge_holder_with_delta(
        &mut self,
        holder: &BTreeMap<String, String>,
        delta: &SpillDelta,
    ) {
        let parts = partition_holder(holder);
        for key in parts.trail.keys() {
            if !delta.spilled.contains_key(key) {
                self.runtime_state.remove(key);
            }
        }
        for key in &delta.cleared {
            if !delta.spilled.contains_key(key) {
                self.runtime_state.remove(key);
            }
        }
        for (key, value) in parts.runtime {
            if value.is_empty() {
                self.runtime_state.remove(&key);
            } else {
                self.runtime_state.insert(key, value);
            }
        }
        for (key, value) in &delta.spilled {
            if !value.is_empty() {
                self.runtime_state.insert(key.clone(), value.clone());
            }
        }
    }

    pub fn seed_legacy_runtime(&mut self, seat_holder: &SeatHolder) {
        for (key, value) in seat_holder {
            if !is_retained_trail_entry(key.as_str(), value.as_str()) {
                self.runtime_state
                    .entry(key.as_str().to_owned())
                    .or_insert_with(|| value.as_str().to_owned());
            }
        }
    }

    pub fn seed_displaced_runtime(
        &mut self,
        seat_holder: &SeatHolder,
        spilled: &BTreeMap<String, String>,
    ) {
        self.seed_legacy_runtime(seat_holder);
        for (key, value) in spilled {
            if !value.is_empty() {
                self.runtime_state.insert(key.clone(), value.clone());
            }
        }
    }

    pub fn apply_wake(&mut self, report: &RunnerReport) {
        self.apply_wake_with_delta(report, &SpillDelta::default());
    }

    pub fn apply_wake_with_delta(&mut self, report: &RunnerReport, delta: &SpillDelta) {
        if report.state == RunnerState::Idle {
            self.completed_turns = self.completed_turns.saturating_add(1);
        }
        if report.state != RunnerState::Working {
            self.in_flight_cases.clear();
        }
        self.last_state = report.state;
        self.lost_ref = None;
        self.last_reply = cap_last_reply(report.last_reply.clone());
        self.merge_holder_with_delta(&report.holder, delta);
    }

    pub fn apply_wake_for_cases(&mut self, report: &RunnerReport, cases: Vec<String>) {
        self.apply_wake_for_cases_with_delta(report, cases, &SpillDelta::default());
    }

    pub fn apply_wake_for_cases_with_delta(
        &mut self,
        report: &RunnerReport,
        cases: Vec<String>,
        delta: &SpillDelta,
    ) {
        self.apply_wake_with_delta(report, delta);
        self.in_flight_cases = if report.state == RunnerState::Working {
            cases
        } else {
            Vec::new()
        };
    }

    pub fn apply_poll(&mut self, report: &RunnerReport) -> bool {
        self.apply_poll_with_delta(report, &SpillDelta::default())
    }

    pub fn apply_poll_with_delta(&mut self, report: &RunnerReport, delta: &SpillDelta) -> bool {
        if let Some(reply) = cap_last_reply(report.last_reply.clone()) {
            self.last_reply = Some(reply);
        }
        if report.state != RunnerState::Working {
            self.in_flight_cases.clear();
        }
        self.merge_holder_with_delta(&report.holder, delta);
        if report.state == RunnerState::Ended {
            self.last_state = RunnerState::Ended;
            return true;
        }
        if self.last_state == RunnerState::Working && report.state == RunnerState::Idle {
            self.completed_turns = self.completed_turns.saturating_add(1);
        }
        self.last_state = report.state;
        false
    }

    pub fn mark_lost(&mut self, runner_ref: &str) {
        self.last_state = RunnerState::Ended;
        self.lost_ref = Some(runner_ref.to_owned());
        self.in_flight_cases.clear();
    }
}

pub const TRAIL_HOLDER_KEYS: &[&str] = &[
    "runner",
    "ref",
    "provider",
    "model",
    "effort",
    "account",
    "runtime",
    "thread",
    "rotations",
];
pub const TRAIL_HOLDER_VALUE_MAX_BYTES: usize = 128;
pub const MAX_SEAT_BOUND_PAYLOAD_BYTES: usize = 1023;

const SPILL_ORDER: &[&str] = &[
    "relayRefused",
    "account",
    "effort",
    "runtime",
    "provider",
    "model",
    "thread",
    "rotations",
    "runner",
];

const RUNNER_REF_KEY: &str = "ref";
const RELAY_REFUSED_KEY: &str = "relayRefused";
const HELD_KEY: &str = "held";
const ROTATIONS_KEY: &str = "rotations";

#[must_use]
pub fn is_trail_holder_key(key: &str) -> bool {
    TRAIL_HOLDER_KEYS.contains(&key)
}

fn is_trail_holder_entry(key: &str, value: &str) -> bool {
    is_trail_holder_key(key) && !value.is_empty() && value.len() <= TRAIL_HOLDER_VALUE_MAX_BYTES
}

fn is_retained_trail_key(key: &str) -> bool {
    key == RUNNER_REF_KEY || key == RELAY_REFUSED_KEY || key == HELD_KEY || is_trail_holder_key(key)
}

fn is_retained_trail_entry(key: &str, value: &str) -> bool {
    matches!(key, RUNNER_REF_KEY | RELAY_REFUSED_KEY | HELD_KEY)
        || is_trail_holder_entry(key, value)
}

#[must_use]
pub fn merge_seat_holder(
    trail_holder: &SeatHolder,
    runtime_state: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged: BTreeMap<String, String> = trail_holder
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.as_str().to_owned()))
        .collect();
    for (k, v) in runtime_state {
        if !v.is_empty() && (!is_retained_trail_key(k) || !merged.contains_key(k)) {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PartitionedHolder {
    pub trail: BTreeMap<String, String>,
    pub runtime: BTreeMap<String, String>,
}

#[must_use]
pub fn partition_holder(holder: &BTreeMap<String, String>) -> PartitionedHolder {
    let mut parts = PartitionedHolder::default();
    for (key, value) in holder {
        if key.is_empty() {
            continue;
        }
        if is_trail_holder_entry(key, value) {
            parts.trail.insert(key.clone(), value.clone());
        } else {
            parts.runtime.insert(key.clone(), value.clone());
        }
    }
    parts
}

fn parse_rotations(value: &str) -> Option<u64> {
    value.parse::<u64>().ok().filter(|n| n.to_string() == value)
}

#[must_use]
pub fn holder_rotations(holder: &BTreeMap<String, String>) -> Option<u64> {
    holder
        .get(ROTATIONS_KEY)
        .and_then(|value| parse_rotations(value.as_str()))
}

#[must_use]
pub fn recorded_ref<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    seat_id: &SeatId,
) -> Option<String> {
    let key = NonEmptyString::new(RUNNER_REF_KEY).ok()?;
    engine
        .seats()
        .get(seat_id)
        .and_then(|seat| seat.holder().get(&key))
        .map(|value| value.as_str().to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FittedTrailSeat {
    pub holder: SeatHolder,
    pub identity: Option<SeatIdentity>,
    pub delta: SpillDelta,
}

fn encoded_seat_bound_len(
    seat: &SeatRecord,
    holder: &SeatHolder,
    identity: Option<&SeatIdentity>,
) -> usize {
    Fact::SeatBound {
        seat_id: seat.id().clone(),
        role: seat.role().clone(),
        binding: seat.binding().clone(),
        labels: seat.labels().clone(),
        holder: holder.clone(),
        identity: identity.cloned(),
    }
    .to_payload_exact()
    .to_json_string()
    .len()
}

fn fit_holder_to_budget(
    seat: &SeatRecord,
    mut holder: SeatHolder,
    identity: Option<SeatIdentity>,
) -> Result<FittedTrailSeat, String> {
    let mut spilled = BTreeMap::new();
    let mut size = encoded_seat_bound_len(seat, &holder, identity.as_ref());
    for key in SPILL_ORDER {
        if size <= MAX_SEAT_BOUND_PAYLOAD_BYTES {
            break;
        }
        let Ok(k) = NonEmptyString::new(*key) else {
            continue;
        };
        let Some(val) = holder.remove(&k) else {
            continue;
        };
        spilled.insert((*key).to_owned(), val.as_str().to_owned());
        size = encoded_seat_bound_len(seat, &holder, identity.as_ref());
    }
    if size > MAX_SEAT_BOUND_PAYLOAD_BYTES {
        return Err(format!(
            "seat-bound payload ({size} bytes) exceeds {MAX_SEAT_BOUND_PAYLOAD_BYTES} bytes"
        ));
    }
    Ok(FittedTrailSeat {
        holder,
        identity,
        delta: SpillDelta {
            spilled,
            cleared: Vec::new(),
        },
    })
}

pub fn fit_trail_seat(
    seat: &SeatRecord,
    report: &RunnerReport,
    relay_refused: Option<&str>,
) -> Result<FittedTrailSeat, String> {
    let holder = next_trail_holder(seat.holder(), report, relay_refused);
    let identity = report.identity.clone().or_else(|| seat.identity().cloned());
    let mut fitted = fit_holder_to_budget(seat, holder, identity)?;
    if relay_refused.is_some() && !fitted.delta.spilled.contains_key(RELAY_REFUSED_KEY) {
        fitted.delta.cleared.push(String::from(RELAY_REFUSED_KEY));
    }
    Ok(fitted)
}

pub fn hold_ref<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    runner_ref: Option<&str>,
) -> Result<HeldRef, EngineError> {
    set_reserved_key(engine, seat_id, RUNNER_REF_KEY, runner_ref)
}

#[must_use]
pub fn seat_held_surface(seat: &SeatRecord) -> Option<&str> {
    seat.holder()
        .iter()
        .find_map(|(k, v)| (k.as_str() == HELD_KEY).then_some(v.as_str()))
}

pub fn set_seat_held<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    surface: Option<&str>,
) -> Result<HeldRef, EngineError> {
    set_reserved_key(engine, seat_id, HELD_KEY, surface)
}

fn set_reserved_key<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    key_name: &str,
    val: Option<&str>,
) -> Result<HeldRef, EngineError> {
    let Some(seat) = engine.seats().get(seat_id) else {
        return Err(EngineError::UnknownSeat {
            seat_id: seat_id.as_str().to_owned(),
        });
    };
    let mut holder: SeatHolder = seat
        .holder()
        .iter()
        .filter(|(k, v)| is_retained_trail_entry(k.as_str(), v.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let Ok(key) = NonEmptyString::new(key_name) else {
        return Ok(HeldRef::default());
    };
    match val.and_then(|r| NonEmptyString::new(r).ok()) {
        Some(v) => holder.insert(key, v),
        None => holder.remove(&key),
    };
    let fitted = fit_holder_to_budget(seat, holder, seat.identity().cloned())
        .map_err(|reason| EngineError::InvalidSeatBinding { reason })?;
    let entries = engine.hold_seat(seat_id, fitted.holder, fitted.identity)?;
    Ok(HeldRef {
        entries,
        spilled: fitted.delta.spilled,
    })
}

#[must_use]
pub fn report_changes_trail_seat<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    seat_id: &SeatId,
    report: &RunnerReport,
) -> bool {
    let Some(seat) = engine.seats().get(seat_id) else {
        return true;
    };
    let Ok(fitted) = fit_trail_seat(seat, report, None) else {
        return true;
    };
    seat.holder() != &fitted.holder || seat.identity() != fitted.identity.as_ref()
}

pub fn record_report<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    report: &RunnerReport,
) -> Result<RecordedReport, EngineError> {
    if let Some(seat) = engine.seats().get(seat_id) {
        fit_trail_seat(seat, report, None)
            .map_err(|reason| EngineError::InvalidSeatBinding { reason })?;
    }
    let mut recorded = RecordedReport::default();
    for answer in &report.answers {
        match relay_answer(engine, seat_id, answer) {
            Ok(entries) => recorded.entries.extend(entries),
            Err(err) => {
                if let SeatAnswerError::Engine(engine_err) = &err
                    && let EngineError::BoundReached { entries, .. } = engine_err.as_ref()
                {
                    recorded.entries.extend(entries.iter().cloned());
                }
                recorded.refused.push(RelayRefusal {
                    target: answer.target.clone(),
                    code: err.code(),
                    message: err.message(),
                });
            }
        }
    }
    let refused = (!report.answers.is_empty()).then(|| {
        recorded
            .refused
            .iter()
            .map(|r| format!("{}:{}", r.target, r.code))
            .collect::<Vec<_>>()
            .join(" ")
    });
    let held = hold_reported(engine, seat_id, report, refused.as_deref())?;
    recorded.entries.extend(held.entries);
    recorded.delta = held.delta;
    for work in &report.work {
        let mut sanitized = work.clone();
        sanitized.cases.retain(|cid| engine.snapshot(cid).is_some());
        recorded
            .entries
            .extend(engine.record_work(seat_id, sanitized)?);
    }
    Ok(recorded)
}

fn relay_answer<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    answer: &RelayedAnswer,
) -> Result<Vec<Entry>, SeatAnswerError> {
    let (_, admitted) = admit_as_seat(
        engine,
        seat_id,
        &answer.target,
        answer.rendered.clone(),
        &answer.payload,
    )?;
    engine
        .submit_answer(seat_id, admitted)
        .map_err(SeatAnswerError::admission)
}

fn next_trail_holder(
    current: &SeatHolder,
    report: &RunnerReport,
    relay_refused: Option<&str>,
) -> SeatHolder {
    let mut holder: SeatHolder = current
        .iter()
        .filter(|(k, v)| is_retained_trail_entry(k.as_str(), v.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let parts = partition_holder(&report.holder);
    for key in parts.runtime.keys() {
        if is_trail_holder_key(key)
            && let Ok(k) = NonEmptyString::new(key)
        {
            holder.remove(&k);
        }
    }
    let reported = parts
        .trail
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .chain([(RUNNER_REF_KEY, report.runner_ref.as_str())]);
    for (key, value) in reported {
        if let (Ok(k), Ok(v)) = (NonEmptyString::new(key), NonEmptyString::new(value)) {
            holder.insert(k, v);
        }
    }
    if let (Some(refused), Ok(key)) = (relay_refused, NonEmptyString::new(RELAY_REFUSED_KEY)) {
        match NonEmptyString::new(refused) {
            Ok(value) => holder.insert(key, value),
            Err(_) => holder.remove(&key),
        };
    }
    holder
}

struct HeldReport {
    entries: Vec<Entry>,
    delta: SpillDelta,
}

fn hold_reported<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    report: &RunnerReport,
    relay_refused: Option<&str>,
) -> Result<HeldReport, EngineError> {
    let Some(seat) = engine.seats().get(seat_id) else {
        return Err(EngineError::UnknownSeat {
            seat_id: seat_id.as_str().to_owned(),
        });
    };
    let fitted = fit_trail_seat(seat, report, relay_refused)
        .map_err(|reason| EngineError::InvalidSeatBinding { reason })?;
    let entries = engine.hold_seat(seat_id, fitted.holder, fitted.identity)?;
    Ok(HeldReport {
        entries,
        delta: fitted.delta,
    })
}

fn check_holder(holder: &BTreeMap<String, String>) -> Result<(), String> {
    if holder.contains_key(RUNNER_REF_KEY) {
        return Err(format!(
            "report.holder.{RUNNER_REF_KEY} is reserved: telar records report.ref there"
        ));
    }
    if holder.contains_key(RELAY_REFUSED_KEY) {
        return Err(format!(
            "report.holder.{RELAY_REFUSED_KEY} is reserved: telar records refused report.answers there"
        ));
    }
    if holder.contains_key(HELD_KEY) {
        return Err(format!(
            "report.holder.{HELD_KEY} is reserved for surface holds"
        ));
    }
    match holder.get(ROTATIONS_KEY) {
        Some(value) if parse_rotations(value).is_none() => Err(format!(
            "report.holder.{ROTATIONS_KEY} must be a decimal count without leading zeros from 0 to {}, got {value:?}",
            u64::MAX
        )),
        _ => Ok(()),
    }
}

pub fn parse_runner_report(json: &str) -> Result<RunnerReport, HostStdError> {
    let invalid = |message: String| HostStdError::InvalidRunnerOutput { message };
    let wire: WireReport = serde_json::from_str(json).map_err(|err| invalid(err.to_string()))?;
    if wire.runner_ref.is_empty() {
        return Err(invalid(String::from(
            "report.ref must be a non-empty string",
        )));
    }
    check_holder(&wire.holder).map_err(invalid)?;
    let answers = wire
        .answers
        .into_iter()
        .map(WireAnswer::into_answer)
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    let work = wire
        .work
        .into_iter()
        .map(WireWork::into_work)
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    let identity = wire
        .identity
        .map(|wire| {
            wire.into_identity().ok_or_else(|| {
                invalid(String::from(
                    "report.identity requires an environment variable name as env and a non-empty value",
                ))
            })
        })
        .transpose()?;
    Ok(RunnerReport {
        runner_ref: wire.runner_ref,
        state: wire.state,
        holder: wire.holder,
        identity,
        work,
        answers,
        last_reply: cap_last_reply(wire.last_reply),
    })
}

#[must_use]
pub fn format_utc_iso(ms: i64) -> String {
    let (secs, rem_ms) = (ms.div_euclid(1_000), ms.rem_euclid(1_000));
    let (days, tod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    let (hour, min, sec) = (
        tod.div_euclid(3_600),
        tod.rem_euclid(3_600).div_euclid(60),
        tod.rem_euclid(60),
    );
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{rem_ms:03}Z")
}

const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days.saturating_add(719_468);
    let (era, doe) = (z.div_euclid(146_097), z.rem_euclid(146_097));
    let yoe = doe
        .saturating_sub(doe.div_euclid(1_460))
        .saturating_add(doe.div_euclid(36_524))
        .saturating_sub(doe.div_euclid(146_096))
        .div_euclid(365);
    let doy = doe.saturating_sub(
        yoe.saturating_mul(365)
            .saturating_add(yoe.div_euclid(4))
            .saturating_sub(yoe.div_euclid(100)),
    );
    let mp = doy.saturating_mul(5).saturating_add(2).div_euclid(153);
    let d = doy
        .saturating_sub(mp.saturating_mul(153).saturating_add(2).div_euclid(5))
        .saturating_add(1);
    let m = if mp < 10 {
        mp.saturating_add(3)
    } else {
        mp.saturating_sub(9)
    };
    let y = yoe.saturating_add(era.saturating_mul(400));
    (if m <= 2 { y.saturating_add(1) } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seat_runner_state_tracks_resume_fields_only() {
        let mut state = SeatRunnerState::default();
        state.apply_wake(&RunnerReport {
            runner_ref: String::from("thread-1"),
            state: RunnerState::Working,
            holder: BTreeMap::from([(String::from("runner"), String::from("fake"))]),
            identity: None,
            work: Vec::new(),
            answers: Vec::new(),
            last_reply: None,
        });
        assert_eq!(state.completed_turns, 0);
        let text = |v: &str| NonEmptyString::new(v).unwrap();
        let w = Work {
            id: text("w-1"),
            started_at: text("2026-11-30T10:00:00Z"),
            ended_at: text("2026-11-30T10:00:05Z"),
            evidence: None,
            cases: Vec::new(),
            outcome: None,
            profile: None,
            session: None,
        };
        assert!(!state.apply_poll(&RunnerReport {
            runner_ref: String::from("thread-1"),
            state: RunnerState::Idle,
            holder: BTreeMap::new(),
            identity: None,
            work: vec![w.clone()],
            answers: Vec::new(),
            last_reply: None,
        }));
        assert!(!state.apply_poll(&RunnerReport {
            runner_ref: String::from("thread-1"),
            state: RunnerState::Idle,
            holder: BTreeMap::new(),
            identity: None,
            work: vec![w],
            answers: Vec::new(),
            last_reply: None,
        }));
        assert_eq!(state.completed_turns, 1);
        let stored = serde_json::to_string(&state).unwrap();
        assert!(!stored.contains("holder") && !stored.contains("work"));
    }

    #[test]
    fn a_legacy_runner_ref_is_read_once_and_never_written() {
        let state: SeatRunnerState = serde_json::from_str(
            r#"{"runnerRef":"thread-1","completedTurns":2,"lastState":"idle"}"#,
        )
        .unwrap();
        assert_eq!(state.legacy_ref.as_deref(), Some("thread-1"));
        let stored = serde_json::to_string(&state).unwrap();
        assert!(!stored.contains("runnerRef"), "{stored}");
    }

    #[test]
    fn format_utc_iso_formats_millis() {
        assert_eq!(
            format_utc_iso(1_767_225_600_250),
            "2026-01-01T00:00:00.250Z"
        );
        assert_eq!(format_utc_iso(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn parse_runner_report_takes_only_a_canonical_decimal_rotations_count() {
        let make =
            |n: &str| format!(r#"{{"ref":"t-1","state":"idle","holder":{{"rotations":"{n}"}}}}"#);
        for good in ["0", "3", "18446744073709551615"] {
            assert!(parse_runner_report(&make(good)).is_ok(), "{good}");
        }
        for bad in ["", "03", "-1", "+3", "3.0", "x", "18446744073709551616"] {
            let err = parse_runner_report(&make(bad)).unwrap_err().to_string();
            assert!(
                err.contains(
                    "report.holder.rotations must be a decimal count without leading zeros from 0 to 18446744073709551615"
                ),
                "{bad}: {err}"
            );
        }
    }

    #[test]
    fn parse_runner_report_refuses_work_evidence_times_and_duration_reading() {
        let make = |ev: &str| {
            format!(
                r#"{{"ref":"t-1","state":"idle","work":[{{"id":"w-1","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","evidence":{ev}}}]}}"#
            )
        };
        assert!(parse_runner_report(&make(r#"{"readings":{"usd":0.1}}"#)).is_ok());
        for (bad, want) in [
            (
                r#"{"at":"2026-11-30T10:00:05.000Z"}"#,
                "work time is startedAt/endedAt; the host measures actions",
            ),
            (
                r#"{"durationMs":5000}"#,
                "work time is startedAt/endedAt; the host measures actions",
            ),
            (
                r#"{"readings":{"durationMs":5000}}"#,
                "use evidence.durationMs (observers)",
            ),
        ] {
            let err = parse_runner_report(&make(bad)).unwrap_err().to_string();
            assert!(err.contains(want), "{bad}: {err}");
        }
    }

    #[test]
    fn seat_ref_serializes_seat_key_in_trail_snake_case() {
        use telar_core::protocol::{FieldName, ProtocolName};
        let render = |binding: SeatKey| {
            serde_json::to_value(&SeatRef {
                installation: String::from("acme"),
                seat: String::from("s-000001"),
                role: String::from("worker"),
                binding,
            })
            .unwrap()["binding"]
                .clone()
        };
        assert_eq!(
            render(SeatKey::Case {
                case_id: CaseId::new("c-000001").unwrap(),
            }),
            serde_json::json!({"kind": "case", "case_id": "c-000001"})
        );
        assert_eq!(render(SeatKey::All), serde_json::json!({"kind": "all"}));
        assert_eq!(
            render(SeatKey::Field {
                field: FieldName::new("scope").unwrap(),
                value: NonEmptyString::new("api").unwrap(),
            }),
            serde_json::json!({"kind": "field", "field": "scope", "value": "api"})
        );
        assert_eq!(
            render(SeatKey::Ancestor {
                protocol: ProtocolName::new("sprint").unwrap(),
                case_id: CaseId::new("c-000001").unwrap(),
            }),
            serde_json::json!({"kind": "ancestor", "protocol": "sprint", "case_id": "c-000001"})
        );
    }

    #[test]
    fn parse_runner_report_normalizes_optional_work_cases() {
        let with_cases = parse_runner_report(
            r#"{"ref":"t-1","state":"idle","work":[{"id":"w-1","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","cases":["c-000003","c-000001","c-000003"]}]}"#,
        )
        .unwrap();
        assert_eq!(
            with_cases.work[0].cases,
            vec![
                CaseId::new("c-000001").unwrap(),
                CaseId::new("c-000003").unwrap(),
            ]
        );
        let without = parse_runner_report(
            r#"{"ref":"t-1","state":"idle","work":[{"id":"w-2","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z"}]}"#,
        )
        .unwrap();
        assert_eq!(without.work[0].cases, Vec::new());
        let bad = parse_runner_report(
            r#"{"ref":"t-1","state":"idle","work":[{"id":"w-3","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","cases":[""]}]}"#,
        );
        assert!(bad.is_err());
    }

    #[test]
    fn seat_runner_state_keeps_in_flight_cases_while_working_and_clears_on_finish() {
        let rep = |state: RunnerState| RunnerReport {
            runner_ref: String::from("t-1"),
            state,
            holder: BTreeMap::new(),
            identity: None,
            work: Vec::new(),
            answers: Vec::new(),
            last_reply: None,
        };
        let mut st = SeatRunnerState::default();
        let cases = vec![String::from("c-000001"), String::from("c-000002")];
        st.apply_wake_for_cases(&rep(RunnerState::Working), cases.clone());
        assert_eq!(st.in_flight_cases, cases);
        assert!(!st.apply_poll(&rep(RunnerState::Working)));
        assert_eq!(st.in_flight_cases, cases);
        assert!(!st.apply_poll(&rep(RunnerState::Idle)));
        assert_eq!(st.in_flight_cases, Vec::<String>::new());
        st.apply_wake_for_cases(&rep(RunnerState::Idle), cases.clone());
        assert_eq!(st.in_flight_cases, Vec::<String>::new());
        st.apply_wake_for_cases(&rep(RunnerState::Working), cases);
        st.mark_lost("t-1");
        assert_eq!(st.in_flight_cases, Vec::<String>::new());
    }

    #[test]
    fn seat_runner_state_persists_profile_failover_fields_with_backwards_compatible_defaults() {
        let legacy: SeatRunnerState =
            serde_json::from_str(r#"{"completedTurns":1,"lastState":"idle"}"#).unwrap();
        assert_eq!(legacy.active_profile_index, 0);
        assert!(legacy.profile_sessions.is_empty());
        assert!(legacy.profile_retry_after_ms.is_empty());
        let encoded_legacy = serde_json::to_string(&legacy).unwrap();
        assert!(!encoded_legacy.contains("activeProfileIndex"));
        assert!(!encoded_legacy.contains("profileSessions"));
        assert!(!encoded_legacy.contains("profileRetryAfterMs"));

        let mut st = SeatRunnerState {
            active_profile_index: 1,
            ..SeatRunnerState::default()
        };
        st.profile_sessions.insert(
            String::from("telar.std/runtime/acp/1@acct-1"),
            String::from("sess-1"),
        );
        st.profile_retry_after_ms.insert(
            String::from("telar.std/runtime/acp/1@acct-1"),
            4_070_908_800_000,
        );
        let round: SeatRunnerState =
            serde_json::from_str(&serde_json::to_string(&st).unwrap()).unwrap();
        assert_eq!(round, st);
    }
}
