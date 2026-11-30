use super::HostStdError;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use telar_core::case::{Engine, EngineError};
use telar_core::protocol::NonEmptyString;
use telar_core::seat::SeatId;
use telar_core::trail::{Entry, TrailStore};
use telar_core::world::Clock;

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
        if work.readings.values().any(|v| !v.is_finite()) {
            return Err(HostStdError::InvalidRunnerOutput {
                message: String::from("report.work.readings values must be finite numbers"),
            });
        }
    }
    Ok(report)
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
    fn format_utc_iso_formats_millis() {
        assert_eq!(
            format_utc_iso(1_767_225_600_250),
            "2026-01-01T00:00:00.250Z"
        );
    }
}
