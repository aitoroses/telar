use super::HostStdError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use telar_core::case::{Engine, EngineError};
use telar_core::protocol::{ExactJson, JsonNumber, NonEmptyString, parse_exact_json};
use telar_core::seat::SeatId;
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeatRef {
    pub installation: String,
    pub seat: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunnerWork {
    pub id: String,
    pub started_at: String,
    pub ended_at: String,
    #[serde(default)]
    pub readings: BTreeMap<String, f64>,
}

impl RunnerWork {
    #[must_use]
    pub fn to_work(&self) -> Option<Work> {
        let text = |v: &str| NonEmptyString::new(v).ok();
        let readings = self
            .readings
            .iter()
            .map(|(k, v)| {
                let number = serde_json::Number::from_f64(*v)?;
                Some((text(k)?, JsonNumber::parse(&number.to_string()).ok()?))
            })
            .collect::<Option<_>>()?;
        Some(Work {
            id: text(&self.id)?,
            started_at: text(&self.started_at)?,
            ended_at: text(&self.ended_at)?,
            readings,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunnerReport {
    #[serde(rename = "ref")]
    pub runner_ref: String,
    pub state: RunnerState,
    #[serde(default)]
    pub holder: BTreeMap<String, String>,
    #[serde(default)]
    pub work: Vec<RunnerWork>,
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
    for work in report.work.iter().filter_map(RunnerWork::to_work) {
        entries.extend(engine.record_work(seat_id, work)?);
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
    let report: RunnerReport =
        serde_json::from_str(json).map_err(|err| HostStdError::InvalidRunnerOutput {
            message: err.to_string(),
        })?;
    if report.runner_ref.is_empty() {
        return Err(HostStdError::InvalidRunnerOutput {
            message: String::from("report.ref must be a non-empty string"),
        });
    }
    for work in &report.work {
        if work.id.is_empty() || work.started_at.is_empty() || work.ended_at.is_empty() {
            return Err(HostStdError::InvalidRunnerOutput {
                message: String::from("report.work requires non-empty id, startedAt, and endedAt"),
            });
        }
        if work.to_work().is_none() {
            return Err(HostStdError::InvalidRunnerOutput {
                message: String::from(
                    "report.work.readings must have non-empty keys and finite numbers",
                ),
            });
        }
    }
    Ok(report)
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
    let work = vec![RunnerWork {
        id: work_id,
        started_at: timing.started_at.to_owned(),
        ended_at: timing.ended_at.to_owned(),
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

fn extract_claude_readings(parsed: &ExactJson) -> BTreeMap<String, f64> {
    let mut readings = BTreeMap::new();
    let num = |raw: Option<&ExactJson>| {
        raw.and_then(ExactJson::as_number)
            .map(JsonNumber::as_f64)
            .filter(|n| n.is_finite())
    };
    if let Some(usd) = num(parsed.get("total_cost_usd")) {
        readings.insert(String::from("usd"), usd);
    }
    if let Some(ms) = num(parsed.get("duration_ms")) {
        readings.insert(String::from("durationMs"), ms);
    }
    if let Some(usage) = parsed.get("usage") {
        for (src, dst) in [
            ("input_tokens", "tokens.input"),
            ("output_tokens", "tokens.output"),
            ("cache_read_input_tokens", "tokens.cacheRead"),
            ("cache_creation_input_tokens", "tokens.cacheWrite"),
        ] {
            if let Some(val) = num(usage.get(src)) {
                readings.insert(String::from(dst), val);
            }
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
        let w = RunnerWork {
            id: String::from("w-1"),
            started_at: String::from("2026-11-30T10:00:00Z"),
            ended_at: String::from("2026-11-30T10:00:05Z"),
            readings: BTreeMap::from([(String::from("usd"), 0.25)]),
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
        assert_eq!(rep.work[0].readings.get("usd"), Some(&0.42));
        assert_eq!(rep.work[0].readings.get("tokens.cacheWrite"), None);
        assert_eq!(
            format_utc_iso(1_767_225_600_250),
            "2026-01-01T00:00:00.250Z"
        );
    }
}
