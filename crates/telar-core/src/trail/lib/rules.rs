use super::{Fact, TrailError, check_allowed_fields, malformed, opt_str, req_str};
use crate::protocol::{ExactJson, RulesHash, RulesSpec, sha256_hex};
use crate::seat::SeatId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredRulesArtifact {
    pub rules_hash: String,
    pub canonical_json: String,
    pub stored_at_ms: i64,
}

impl StoredRulesArtifact {
    pub fn check(self) -> Result<RulesSpec, TrailError> {
        let computed = sha256_hex(&self.canonical_json);
        if computed != self.rules_hash {
            return Err(TrailError::ArtifactHashMismatch {
                expected: self.rules_hash,
                actual: computed,
            });
        }
        RulesSpec::from_canonical_json(&self.canonical_json).map_err(|message| {
            TrailError::InvalidRulesArtifact {
                rules_hash: self.rules_hash,
                message,
            }
        })
    }
}

pub(super) fn parse_rules_adopted(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "rules-adopted";
    check_allowed_fields(obj, &["rules", "by_seat"], KIND)?;
    let rules = RulesHash::new(req_str(obj, "rules", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let by_seat = opt_str(obj, "by_seat", KIND)?
        .map(SeatId::new)
        .transpose()
        .map_err(|err| malformed(KIND, err.to_string()))?;
    Ok(Fact::RulesAdopted { rules, by_seat })
}

pub(super) fn write_rules_adopted(
    (rules, by_seat): (&RulesHash, Option<&SeatId>),
    map: &mut BTreeMap<String, ExactJson>,
) {
    map.insert(
        String::from("rules"),
        ExactJson::String(rules.as_str().to_owned()),
    );
    if let Some(seat) = by_seat {
        map.insert(
            String::from("by_seat"),
            ExactJson::String(seat.as_str().to_owned()),
        );
    }
}
