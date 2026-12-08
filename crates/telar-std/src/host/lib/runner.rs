use super::HostStdError;
use super::answer::{SeatAnswerError, admit_as_seat};
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeMap;
use telar_core::case::{Engine, EngineError};
use telar_core::protocol::{DataMap, NonEmptyString, parse_exact_json};
use telar_core::seat::{SeatHolder, SeatId, SeatIdentity, SeatKey};
use telar_core::trail::{Entry, TrailStore, Work, WorkEvidence};
use telar_core::world::Clock;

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
        Ok(Work {
            id: text("id", &self.id)?,
            started_at: text("startedAt", &self.started_at)?,
            ended_at: text("endedAt", &self.ended_at)?,
            evidence,
        })
    }
}

const LAST_REPLY_MAX_CHARS: usize = 2_000;

fn truncate_last_reply(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.chars().count() <= LAST_REPLY_MAX_CHARS {
        return Some(s.to_owned());
    }
    let mut out: String = s
        .chars()
        .take(LAST_REPLY_MAX_CHARS.saturating_sub(1))
        .collect();
    out.push('…');
    Some(out)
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

#[derive(Debug, Default)]
pub struct RecordedReport {
    pub entries: Vec<Entry>,
    pub refused: Vec<RelayRefusal>,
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
}

impl SeatRunnerState {
    pub fn apply_wake(&mut self, report: &RunnerReport) {
        if report.state == RunnerState::Idle && !report.work.is_empty() {
            self.completed_turns = self.completed_turns.saturating_add(1);
        }
        if let Some(reply) = report.last_reply.as_deref().and_then(truncate_last_reply) {
            self.last_reply = Some(reply);
        }
        self.last_state = report.state;
        self.lost_ref = None;
    }

    pub fn apply_poll(&mut self, report: &RunnerReport) -> bool {
        if report.state == RunnerState::Ended {
            self.last_state = RunnerState::Ended;
            return true;
        }
        if let Some(reply) = report.last_reply.as_deref().and_then(truncate_last_reply) {
            self.last_reply = Some(reply);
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
        self.last_reply = None;
    }
}

const RUNNER_REF_KEY: &str = "ref";
const RELAY_REFUSED_KEY: &str = "relayRefused";
const ROTATIONS_KEY: &str = "rotations";

fn parse_rotations(value: &str) -> Option<u64> {
    value.parse::<u64>().ok().filter(|n| n.to_string() == value)
}

#[must_use]
pub fn holder_rotations(holder: &SeatHolder) -> Option<u64> {
    let key = NonEmptyString::new(ROTATIONS_KEY).ok()?;
    holder
        .get(&key)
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

pub fn hold_ref<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    runner_ref: Option<&str>,
) -> Result<Vec<Entry>, EngineError> {
    let seat = engine.seats().get(seat_id);
    let mut holder = seat.map_or_default(|seat| seat.holder().clone());
    let identity = seat.and_then(|seat| seat.identity().cloned());
    let Ok(key) = NonEmptyString::new(RUNNER_REF_KEY) else {
        return Ok(Vec::new());
    };
    match runner_ref.and_then(|r| NonEmptyString::new(r).ok()) {
        Some(value) => holder.insert(key, value),
        None => holder.remove(&key),
    };
    engine.hold_seat(seat_id, holder, identity)
}

pub fn record_report<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    report: &RunnerReport,
) -> Result<RecordedReport, EngineError> {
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
    recorded
        .entries
        .extend(hold_reported(engine, seat_id, report, refused.as_deref())?);
    for work in &report.work {
        recorded
            .entries
            .extend(engine.record_work(seat_id, work.clone())?);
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

fn hold_reported<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    report: &RunnerReport,
    relay_refused: Option<&str>,
) -> Result<Vec<Entry>, EngineError> {
    let seat = engine.seats().get(seat_id);
    let mut holder = seat.map_or_default(|seat| seat.holder().clone());
    let identity = report
        .identity
        .clone()
        .or_else(|| seat.and_then(|seat| seat.identity().cloned()));
    let reported = report
        .holder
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
    engine.hold_seat(seat_id, holder, identity)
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
    let last_reply = wire.last_reply.as_deref().and_then(truncate_last_reply);
    Ok(RunnerReport {
        runner_ref: wire.runner_ref,
        state: wire.state,
        holder: wire.holder,
        identity,
        work,
        answers,
        last_reply,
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
        use telar_core::protocol::{CaseId, FieldName, ProtocolName};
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
}
