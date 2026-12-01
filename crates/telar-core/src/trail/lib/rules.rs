use super::{Fact, TrailError, check_allowed_fields, malformed, opt_str, req_str};
use crate::protocol::{ExactJson, RulesHash, RulesSpec};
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
        let mismatch = || String::from("its content does not hash to its key");
        let rules = RulesSpec::from_canonical_json(&self.canonical_json).and_then(|rules| {
            (rules.hash().as_str() == self.rules_hash)
                .then_some(rules)
                .ok_or_else(mismatch)
        });
        rules.map_err(|message| TrailError::InvalidRulesArtifact {
            rules_hash: self.rules_hash,
            message,
        })
    }
}

pub(super) fn parse_rules_adopted(obj: &BTreeMap<String, ExactJson>) -> Result<Fact, TrailError> {
    const KIND: &str = "rules-adopted";
    check_allowed_fields(obj, &["rules", "by_seat"], KIND)?;
    let rules = RulesHash::new(req_str(obj, "rules", KIND)?)
        .map_err(|err| malformed(KIND, err.to_string()))?;
    if let Some(by_seat) = opt_str(obj, "by_seat", KIND)? {
        SeatId::new(by_seat).map_err(|err| malformed(KIND, err.to_string()))?;
    }
    Ok(Fact::RulesAdopted { rules })
}

pub(super) fn write_rules_adopted(rules: &RulesHash, map: &mut BTreeMap<String, ExactJson>) {
    map.insert(
        String::from("rules"),
        ExactJson::String(rules.as_str().to_owned()),
    );
}
