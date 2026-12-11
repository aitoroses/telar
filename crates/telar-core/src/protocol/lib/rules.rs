use super::ids::RulesHash;
use super::jcs::{CanonicalError, ExactJson, canonicalize_exact, parse_exact_json};
use super::schema::DataMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RulesSpec {
    data: DataMap,
    canonical_json: String,
    hash: RulesHash,
}

impl Default for RulesSpec {
    fn default() -> Self {
        let canonical_json = String::from("{}");
        Self {
            data: DataMap::new(),
            hash: RulesHash::of_canonical(&canonical_json),
            canonical_json,
        }
    }
}

impl RulesSpec {
    pub fn from_data(data: DataMap) -> Result<Self, CanonicalError> {
        let exact = ExactJson::Object(data);
        let canonical_json = canonicalize_exact(&exact)?;
        let ExactJson::Object(data) = exact else {
            return Ok(Self::default());
        };
        Ok(Self {
            data,
            hash: RulesHash::of_canonical(&canonical_json),
            canonical_json,
        })
    }

    pub fn from_canonical_json(raw: &str) -> Result<Self, String> {
        let parsed = parse_exact_json(raw).map_err(|err| err.to_string())?;
        let data = parsed
            .as_object()
            .cloned()
            .ok_or_else(|| String::from("rules must be a JSON object"))?;
        let rules = Self::from_data(data).map_err(|err| err.to_string())?;
        if rules.canonical_json != raw {
            return Err(String::from("rules are not in canonical JSON form"));
        }
        Ok(rules)
    }

    #[must_use]
    pub const fn data(&self) -> &DataMap {
        &self.data
    }

    #[must_use]
    pub fn canonical_json(&self) -> &str {
        &self.canonical_json
    }

    #[must_use]
    pub const fn hash(&self) -> &RulesHash {
        &self.hash
    }
}
