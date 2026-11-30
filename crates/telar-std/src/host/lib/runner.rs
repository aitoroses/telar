use super::HostStdError;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeMap;
use telar_core::case::{Engine, EngineError};
use telar_core::protocol::{ExactJson, JsonNumber, NonEmptyString, parse_exact_json};
use telar_core::seat::{SeatId, SeatKey};
use telar_core::trail::{Entry, TrailStore, Work};
use telar_core::world::Clock;

pub const CLAUDE_CODE_RUNNER_ID: &str = "telar.std/runner/claude-code/1";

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
    readings: BTreeMap<String, serde_json::Number>,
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
    fn into_work(self) -> Option<Work> {
        let text = |v: &str| NonEmptyString::new(v).ok();
        let readings = self
            .readings
            .iter()
            .map(|(k, v)| Some((text(k)?, JsonNumber::parse(&v.to_string()).ok()?)))
            .collect::<Option<_>>()?;
        Some(Work {
            id: text(&self.id)?,
            started_at: text(&self.started_at)?,
            ended_at: text(&self.ended_at)?,
            readings,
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
        .collect::<Option<_>>()
        .ok_or_else(|| {
            invalid(String::from(
                "report.work requires non-empty id, startedAt, endedAt and reading names",
            ))
        })?;
    Ok(RunnerReport {
        runner_ref: wire.runner_ref,
        state: wire.state,
        holder: wire.holder,
        work,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClaudeOptions {
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub fn parse_claude_options(
    path_prefix: &str,
    raw: &BTreeMap<String, ExactJson>,
) -> Result<ClaudeOptions, (String, String)> {
    let mut opts = ClaudeOptions::default();
    for (key, value) in raw {
        let field_path = format!("{path_prefix}.{key}");
        let text = || {
            value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    (
                        field_path.clone(),
                        String::from("must be a non-empty string"),
                    )
                })
        };
        match key.as_str() {
            "model" => opts.model = Some(text()?),
            "effort" => opts.effort = Some(text()?),
            _ => {
                return Err((
                    field_path,
                    format!("unknown option {key:?}; allowed options are \"model\" and \"effort\""),
                ));
            }
        }
    }
    Ok(opts)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClaudeTurnTiming<'a> {
    pub started_at: &'a str,
    pub ended_at: &'a str,
    pub turn_seq: u64,
}

pub fn parse_claude_report(
    json: &str,
    fallback_ref: &str,
    options: &ClaudeOptions,
    timing: ClaudeTurnTiming<'_>,
) -> Result<RunnerReport, HostStdError> {
    let trimmed = json.trim();
    let parsed = if trimmed.is_empty() {
        ExactJson::Object(BTreeMap::new())
    } else {
        parse_exact_json(trimmed).map_err(|err| HostStdError::InvalidRunnerOutput {
            message: err.to_string(),
        })?
    };
    let runner_ref = opt_non_empty(&parsed, "session_id")
        .unwrap_or(fallback_ref)
        .to_owned();
    let mut holder = BTreeMap::from([
        (String::from("runner"), String::from("claude-code")),
        (String::from("runtime"), String::from("claude-code")),
    ]);
    if let Some(m) = opt_non_empty(&parsed, "model").or(options.model.as_deref()) {
        holder.insert(String::from("model"), m.to_owned());
    }
    if let Some(e) = &options.effort {
        holder.insert(String::from("effort"), e.clone());
    }
    let work_id = opt_non_empty(&parsed, "uuid").map_or_else(
        || format!("{runner_ref}:turn:{}", timing.turn_seq),
        ToOwned::to_owned,
    );
    let text = |v: &str| {
        NonEmptyString::new(v).map_err(|err| HostStdError::InvalidRunnerOutput {
            message: err.to_string(),
        })
    };
    let work = vec![Work {
        id: text(&work_id)?,
        started_at: text(timing.started_at)?,
        ended_at: text(timing.ended_at)?,
        readings: extract_claude_readings(&parsed),
    }];
    Ok(RunnerReport {
        runner_ref,
        state: RunnerState::Idle,
        holder,
        work,
    })
}

fn opt_non_empty<'a>(parsed: &'a ExactJson, key: &str) -> Option<&'a str> {
    parsed
        .get(key)
        .and_then(ExactJson::as_str)
        .filter(|s| !s.is_empty())
}

fn extract_claude_readings(parsed: &ExactJson) -> BTreeMap<NonEmptyString, JsonNumber> {
    let mut readings = BTreeMap::new();
    let num = |raw: Option<&ExactJson>| raw.and_then(ExactJson::as_number).cloned();
    let mut put = |name: &str, value: Option<JsonNumber>| {
        if let (Ok(key), Some(v)) = (NonEmptyString::new(name), value) {
            readings.insert(key, v);
        }
    };
    put("usd", num(parsed.get("total_cost_usd")));
    put("durationMs", num(parsed.get("duration_ms")));
    if let Some(usage) = parsed.get("usage") {
        for (src, dst) in [
            ("input_tokens", "tokens.input"),
            ("output_tokens", "tokens.output"),
            ("cache_read_input_tokens", "tokens.cacheRead"),
            ("cache_creation_input_tokens", "tokens.cacheWrite"),
        ] {
            put(dst, num(usage.get(src)));
        }
    }
    readings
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
    if rem_ms == 0 {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}Z")
    } else {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}.{rem_ms:03}Z")
    }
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
            work: Vec::new(),
        });
        assert_eq!(state.completed_turns, 0);
        let text = |v: &str| NonEmptyString::new(v).unwrap();
        let w = Work {
            id: text("w-1"),
            started_at: text("2026-11-30T10:00:00Z"),
            ended_at: text("2026-11-30T10:00:05Z"),
            readings: BTreeMap::new(),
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
    fn parse_claude_report_maps_readings_and_formats_iso() {
        let raw = r#"{"session_id":"sess_7","uuid":"u1","model":"sonnet","total_cost_usd":0.42,"usage":{"input_tokens":100,"output_tokens":50}}"#;
        let timing = ClaudeTurnTiming {
            started_at: "2026-11-30T10:00:00Z",
            ended_at: "2026-11-30T10:00:01Z",
            turn_seq: 0,
        };
        let rep = parse_claude_report(
            raw,
            "claude:s-1",
            &ClaudeOptions {
                model: None,
                effort: Some(String::from("high")),
            },
            timing,
        )
        .unwrap();
        assert_eq!(rep.runner_ref, "sess_7");
        let reading = |k: &str| {
            rep.work[0]
                .readings
                .get(&NonEmptyString::new(k).unwrap())
                .map(JsonNumber::as_f64)
        };
        assert_eq!(reading("usd"), Some(0.42));
        assert_eq!(reading("tokens.cacheWrite"), None);
        assert_eq!(
            format_utc_iso(1_767_225_600_250),
            "2026-01-01T00:00:00.250Z"
        );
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
