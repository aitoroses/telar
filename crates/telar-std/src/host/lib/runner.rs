use super::HostStdError;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeMap;
use telar_core::case::{Engine, EngineError};
use telar_core::protocol::{NonEmptyString, parse_exact_json};
use telar_core::seat::{SeatId, SeatKey};
use telar_core::trail::{Entry, Evidence, TrailStore, Work};
use telar_core::world::{Clock, TimestampMs};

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
    work: Vec<WireWork>,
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
                Evidence::from_exact_json_in(&exact, "work-recorded")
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunnerReport {
    pub runner_ref: String,
    pub state: RunnerState,
    pub holder: BTreeMap<String, String>,
    pub work: Vec<Work>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeatRunnerState {
    #[serde(default)]
    pub runner_ref: Option<String>,
    #[serde(default)]
    pub completed_turns: u64,
    #[serde(default)]
    pub last_state: RunnerState,
}

impl SeatRunnerState {
    pub fn apply_wake(&mut self, report: &RunnerReport) {
        self.runner_ref = Some(report.runner_ref.clone());
        if report.state == RunnerState::Idle && !report.work.is_empty() {
            self.completed_turns = self.completed_turns.saturating_add(1);
        }
        self.last_state = report.state;
    }

    pub fn apply_poll(&mut self, report: &RunnerReport) -> bool {
        self.runner_ref = Some(report.runner_ref.clone());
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

    pub fn mark_ended(&mut self) {
        self.runner_ref = None;
        self.last_state = RunnerState::Ended;
    }
}

pub fn record_report<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    report: &RunnerReport,
) -> Result<Vec<Entry>, EngineError> {
    let mut entries = hold_reported(engine, seat_id, report)?;
    for work in &report.work {
        entries.extend(engine.record_work(seat_id, work.clone())?);
    }
    Ok(entries)
}

fn hold_reported<S: TrailStore, C: Clock>(
    engine: &mut Engine<S, C>,
    seat_id: &SeatId,
    report: &RunnerReport,
) -> Result<Vec<Entry>, EngineError> {
    if report.holder.is_empty() {
        return Ok(Vec::new());
    }
    let mut holder = engine
        .seats()
        .get(seat_id)
        .map_or_default(|seat| seat.holder().clone());
    for (key, value) in &report.holder {
        if let (Ok(k), Ok(v)) = (
            NonEmptyString::new(key.as_str()),
            NonEmptyString::new(value.as_str()),
        ) {
            holder.insert(k, v);
        }
    }
    engine.hold_seat(seat_id, holder)
}

pub fn parse_runner_report(json: &str) -> Result<RunnerReport, HostStdError> {
    let invalid = |message: String| HostStdError::InvalidRunnerOutput { message };
    let wire: WireReport = serde_json::from_str(json).map_err(|err| invalid(err.to_string()))?;
    if wire.runner_ref.is_empty() {
        return Err(invalid(String::from(
            "report.ref must be a non-empty string",
        )));
    }
    let work = wire
        .work
        .into_iter()
        .map(WireWork::into_work)
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    Ok(RunnerReport {
        runner_ref: wire.runner_ref,
        state: wire.state,
        holder: wire.holder,
        work,
    })
}

#[must_use]
pub fn format_utc_iso(ms: i64) -> String {
    TimestampMs::new(ms).format_iso_utc()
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
            work: Vec::new(),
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
            work: vec![w.clone()],
        }));
        assert!(!state.apply_poll(&RunnerReport {
            runner_ref: String::from("thread-1"),
            state: RunnerState::Idle,
            holder: BTreeMap::new(),
            work: vec![w],
        }));
        assert_eq!(state.completed_turns, 1);
        let stored = serde_json::to_string(&state).unwrap();
        assert!(!stored.contains("holder") && !stored.contains("work"));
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
    fn parse_runner_report_enforces_canonical_evidence_at() {
        let make = |at: &str| {
            format!(
                r#"{{"ref":"t-1","state":"idle","work":[{{"id":"w-1","startedAt":"2026-11-30T10:00:00.000Z","endedAt":"2026-11-30T10:00:05.000Z","evidence":{{"at":"{at}"}}}}]}}"#
            )
        };
        assert!(parse_runner_report(&make("2026-11-30T10:00:05.000Z")).is_ok());
        for bad in ["2026-11-30T10:00:05Z", "2026-11-30T10:00:05.00Z"] {
            let err = parse_runner_report(&make(bad)).unwrap_err().to_string();
            assert!(err.contains("YYYY-MM-DDTHH:MM:SS.sssZ"), "{bad}: {err}");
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
