use super::evidence::{WorkEvidence, drop_legacy_duration_ms, parse_readings, write_work_evidence};
use super::{Fact, TrailError, check_allowed_fields, malformed, req_str};
use crate::protocol::{CaseId, ExactJson, NonEmptyString};
use crate::seat::SeatId;
use std::collections::BTreeMap;

const KIND: &str = "work-recorded";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Work {
    pub id: NonEmptyString,
    pub started_at: NonEmptyString,
    pub ended_at: NonEmptyString,
    pub evidence: Option<WorkEvidence>,
    pub cases: Vec<CaseId>,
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
            "cases",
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
    let evidence = parse_work_evidence(obj)?;
    let cases = parse_work_cases(obj)?;
    Ok(Fact::WorkRecorded {
        seat_id: SeatId::new(req_str(obj, "seat_id", KIND)?)
            .map_err(|e| malformed(KIND, e.to_string()))?,
        work: Work {
            id: text("work_id")?,
            started_at: text("started_at")?,
            ended_at: text("ended_at")?,
            evidence,
            cases,
        },
    })
}

fn parse_work_cases(obj: &BTreeMap<String, ExactJson>) -> Result<Vec<CaseId>, TrailError> {
    match obj.get("cases") {
        None | Some(ExactJson::Null) => Ok(Vec::new()),
        Some(ExactJson::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let raw = item
                    .as_str()
                    .ok_or_else(|| malformed(KIND, "cases entries must be case id strings"))?;
                let cid = CaseId::new(raw).map_err(|e| malformed(KIND, e.to_string()))?;
                out.push(cid);
            }
            Ok(out)
        }
        Some(_) => Err(malformed(KIND, "cases must be an array of case ids")),
    }
}

fn parse_work_evidence(
    obj: &BTreeMap<String, ExactJson>,
) -> Result<Option<WorkEvidence>, TrailError> {
    if obj.contains_key("readings") {
        let mut readings = parse_readings(obj, (KIND, ""))?;
        drop_legacy_duration_ms(&mut readings);
        return Ok(WorkEvidence {
            readings,
            ..WorkEvidence::default()
        }
        .into_non_empty());
    }
    match obj.get("evidence") {
        None | Some(ExactJson::Null) => Ok(None),
        Some(raw) => Ok(WorkEvidence::from_replay_json(raw, KIND)?.into_non_empty()),
    }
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
    write_work_evidence(map, work.evidence.as_ref());
    if !work.cases.is_empty() {
        let items = work.cases.iter().map(|c| text(c.as_str())).collect();
        map.insert(String::from("cases"), ExactJson::Array(items));
    }
}
