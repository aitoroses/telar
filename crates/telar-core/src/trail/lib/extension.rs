use super::{Fact, TrailError, malformed};
use crate::protocol::{
    CanonicalError, Namespace, NamespacedName, Sha256Hex, canonicalize_json, json_integer_u64,
    sha256_hex,
};
use core::fmt;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const KIND: &str = "extension-observed";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StepIndex(u64);

impl StepIndex {
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

impl fmt::Display for StepIndex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ExtensionPoint {
    Input(NamespacedName),
}

impl ExtensionPoint {
    pub fn parse(raw: &str) -> Result<Self, TrailError> {
        let rest = raw.strip_prefix("input:").ok_or_else(|| {
            malformed(
                KIND,
                format!("extension point {raw:?} must start with `input:`"),
            )
        })?;
        let name = NamespacedName::new(rest).map_err(|err| malformed(KIND, err.to_string()))?;
        Ok(Self::Input(name))
    }

    #[must_use]
    pub const fn namespace(&self) -> &Namespace {
        match self {
            Self::Input(name) => name.namespace(),
        }
    }

    #[must_use]
    pub const fn namespaced_name(&self) -> &NamespacedName {
        match self {
            Self::Input(name) => name,
        }
    }
}

impl fmt::Display for ExtensionPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(name) => write!(f, "input:{name}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct InputDigest(Sha256Hex);

impl InputDigest {
    pub fn parse(raw: &str) -> Result<Self, TrailError> {
        Sha256Hex::new(raw)
            .map(Self)
            .map_err(|err| malformed(KIND, err.to_string()))
    }

    pub fn from_call(
        input: &Value,
        scenario_config: Option<&Value>,
    ) -> Result<Self, CanonicalError> {
        let mut envelope = Map::new();
        envelope.insert(String::from("input"), input.clone());
        envelope.insert(
            String::from("scenarioConfig"),
            scenario_config.cloned().unwrap_or(Value::Null),
        );
        let canonical = canonicalize_json(&Value::Object(envelope))?;
        let hash =
            Sha256Hex::new(sha256_hex(&canonical)).map_err(|err| CanonicalError::Serialize {
                message: err.to_string(),
            })?;
        Ok(Self(hash))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for InputDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionOutput {
    namespace: Namespace,
    entries: BTreeMap<NamespacedName, Value>,
}

impl ExtensionOutput {
    pub fn new(
        expected_namespace: &Namespace,
        entries: BTreeMap<NamespacedName, Value>,
    ) -> Result<Self, TrailError> {
        for key in entries.keys() {
            if key.namespace() != expected_namespace {
                return Err(malformed(
                    KIND,
                    format!(
                        "extension key {key} belongs to namespace {}, expected {expected_namespace}",
                        key.namespace()
                    ),
                ));
            }
        }
        Ok(Self {
            namespace: expected_namespace.clone(),
            entries,
        })
    }

    #[must_use]
    pub const fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    #[must_use]
    pub const fn entries(&self) -> &BTreeMap<NamespacedName, Value> {
        &self.entries
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionObservation {
    step_index: StepIndex,
    point: ExtensionPoint,
    input_digest: InputDigest,
    extensions: ExtensionOutput,
}

impl ExtensionObservation {
    pub fn new(
        step_index: StepIndex,
        point: ExtensionPoint,
        input_digest: InputDigest,
        entries: BTreeMap<NamespacedName, Value>,
    ) -> Result<Self, TrailError> {
        let extensions = ExtensionOutput::new(point.namespace(), entries)?;
        Ok(Self {
            step_index,
            point,
            input_digest,
            extensions,
        })
    }

    #[must_use]
    pub const fn step_index(&self) -> StepIndex {
        self.step_index
    }

    #[must_use]
    pub const fn point(&self) -> &ExtensionPoint {
        &self.point
    }

    #[must_use]
    pub const fn input_digest(&self) -> &InputDigest {
        &self.input_digest
    }

    #[must_use]
    pub const fn extensions(&self) -> &ExtensionOutput {
        &self.extensions
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredExtensionObservedPayload {
    step_index: Value,
    point: String,
    input_digest: String,
    extensions: BTreeMap<String, Value>,
}

pub(super) fn payload_extension_observed(obs: &ExtensionObservation) -> Value {
    let ext_obj: Map<String, Value> = obs
        .extensions()
        .entries()
        .iter()
        .map(|(k, v)| (k.as_str().to_owned(), v.clone()))
        .collect();
    let mut map = Map::new();
    map.insert(
        String::from("step_index"),
        Value::Number(obs.step_index().as_u64().into()),
    );
    map.insert(
        String::from("point"),
        Value::String(obs.point().to_string()),
    );
    map.insert(
        String::from("input_digest"),
        Value::String(obs.input_digest().as_str().to_owned()),
    );
    map.insert(String::from("extensions"), Value::Object(ext_obj));
    Value::Object(map)
}

pub(super) fn parse_extension_observed(payload: &Value) -> Result<Fact, TrailError> {
    let raw: StoredExtensionObservedPayload =
        serde_json::from_value(payload.clone()).map_err(|err| malformed(KIND, err.to_string()))?;
    let step_u64 = json_integer_u64(&raw.step_index)
        .ok_or_else(|| malformed(KIND, "step_index must be a non-negative safe integer"))?;
    let point = ExtensionPoint::parse(&raw.point)?;
    let input_digest = InputDigest::parse(&raw.input_digest)?;
    let mut entries = BTreeMap::new();
    for (k, v) in raw.extensions {
        let name = NamespacedName::new(k).map_err(|err| malformed(KIND, err.to_string()))?;
        entries.insert(name, v);
    }
    let obs = ExtensionObservation::new(StepIndex::new(step_u64), point, input_digest, entries)?;
    Ok(Fact::ExtensionObserved(obs))
}
