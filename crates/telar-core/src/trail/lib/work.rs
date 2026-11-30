use super::evidence::{Readings, parse_readings, readings_json};
use super::{Fact, TrailError, check_allowed_fields, malformed, req_str};
use crate::protocol::{ExactJson, NonEmptyString};
use crate::seat::SeatId;
use std::collections::BTreeMap;

const KIND: &str = "work-recorded";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub id: NonEmptyString,
    pub started_at: NonEmptyString,
    pub ended_at: NonEmptyString,
    pub readings: Readings,
}

pub(super) fn parse_work_recorded(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    check_allowed_fields(
        obj,
        &["seat_id", "work_id", "started_at", "ended_at", "readings"],
        KIND,
    )?;
    let text = |key: &str| {
        NonEmptyString::new(req_str(obj, key, KIND)?).map_err(|e| malformed(KIND, e.to_string()))
    };
    if !obj.contains_key("readings") {
        return Err(malformed(KIND, "missing object field readings"));
    }
    Ok(Fact::WorkRecorded {
        seat_id: SeatId::new(req_str(obj, "seat_id", KIND)?)
            .map_err(|e| malformed(KIND, e.to_string()))?,
        work: Work {
            id: text("work_id")?,
            started_at: text("started_at")?,
            ended_at: text("ended_at")?,
            readings: parse_readings(obj, (KIND, ""))?,
        },
    })
}

pub(super) fn write_work_recorded(
    seat_id: &SeatId,
    work: &Work,
    map: &mut BTreeMap<String, ExactJson>,
) {
    let text = |v: &str| ExactJson::String(v.to_owned());
    map.insert(String::from("seat_id"), text(seat_id.as_str()));
    map.insert(String::from("work_id"), text(work.id.as_str()));
    map.insert(String::from("started_at"), text(work.started_at.as_str()));
    map.insert(String::from("ended_at"), text(work.ended_at.as_str()));
    map.insert(String::from("readings"), readings_json(&work.readings));
}
