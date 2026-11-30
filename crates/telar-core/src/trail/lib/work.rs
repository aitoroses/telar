use super::evidence::{Evidence, parse_evidence_field_in, parse_readings, write_evidence};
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
    pub evidence: Option<Evidence>,
}

pub(super) fn parse_work_recorded(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    check_allowed_fields(
        obj,
        &[
            "seat_id",
            "work_id",
            "started_at",
            "ended_at",
            "evidence",
            "readings",
        ],
        KIND,
    )?;
    if obj.contains_key("evidence") && obj.contains_key("readings") {
        return Err(malformed(
            KIND,
            "work-recorded cannot carry both evidence and legacy readings",
        ));
    }
    let text = |key: &str| {
        NonEmptyString::new(req_str(obj, key, KIND)?).map_err(|e| malformed(KIND, e.to_string()))
    };
    let evidence = if obj.contains_key("readings") {
        let readings = parse_readings(obj, (KIND, ""))?;
        Evidence {
            readings,
            ..Evidence::default()
        }
        .into_non_empty()
    } else {
        parse_evidence_field_in(obj, KIND)?
    };
    Ok(Fact::WorkRecorded {
        seat_id: SeatId::new(req_str(obj, "seat_id", KIND)?)
            .map_err(|e| malformed(KIND, e.to_string()))?,
        work: Work {
            id: text("work_id")?,
            started_at: text("started_at")?,
            ended_at: text("ended_at")?,
            evidence,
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
    write_evidence(map, work.evidence.as_ref());
}
