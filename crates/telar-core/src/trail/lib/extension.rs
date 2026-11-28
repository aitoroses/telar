use super::{Fact, TrailError, check_allowed_fields, malformed, req_str};
use crate::protocol::{
    CanonicalError, ExactJson, JsonInteger, JsonNumber, Namespace, NamespacedName, Sha256Hex,
    canonicalize_json, parse_exact_json, sha256_hex,
};
use core::fmt;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

const KIND: &str = "extension-observed";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct StepIndex(JsonInteger);

impl StepIndex {
    #[must_use]
    pub fn new(value: u64) -> Option<Self> {
        JsonInteger::from_u64(value).and_then(Self::from_json_integer)
    }

    #[must_use]
    pub fn from_usize(value: usize) -> Option<Self> {
        JsonInteger::from_usize(value).and_then(Self::from_json_integer)
    }

    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Option<Self> {
        value.is_non_negative().then_some(Self(value))
    }

    #[must_use]
    pub fn from_exact(value: &ExactJson) -> Option<Self> {
        JsonInteger::from_exact(value).and_then(Self::from_json_integer)
    }

    #[must_use]
    pub const fn as_json_integer(self) -> JsonInteger {
        self.0
    }

    #[must_use]
    pub const fn as_u64(self) -> u64 {
        self.0.as_i64().unsigned_abs()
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
    Hook(NamespacedName),
}

impl ExtensionPoint {
    pub fn parse(raw: &str) -> Result<Self, TrailError> {
        if let Some(rest) = raw.strip_prefix("input:") {
            let name = NamespacedName::new(rest).map_err(|err| malformed(KIND, err.to_string()))?;
            return Ok(Self::Input(name));
        }
        if let Some(rest) = raw.strip_prefix("hook:") {
            let name = NamespacedName::new(rest).map_err(|err| malformed(KIND, err.to_string()))?;
            return Ok(Self::Hook(name));
        }
        Err(malformed(
            KIND,
            format!("extension point {raw:?} must start with `input:` or `hook:`"),
        ))
    }

    #[must_use]
    pub const fn namespace(&self) -> &Namespace {
        match self {
            Self::Input(name) | Self::Hook(name) => name.namespace(),
        }
    }

    #[must_use]
    pub const fn namespaced_name(&self) -> &NamespacedName {
        match self {
            Self::Input(name) | Self::Hook(name) => name,
        }
    }
}

impl fmt::Display for ExtensionPoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Input(name) => write!(f, "input:{name}"),
            Self::Hook(name) => write!(f, "hook:{name}"),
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

    pub fn from_hook_args(args: &Value) -> Result<Self, CanonicalError> {
        let canonical = canonicalize_json(args)?;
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
    exact_entries: BTreeMap<NamespacedName, ExactJson>,
}

fn check_extension_namespaces<'a>(
    expected_namespace: &Namespace,
    keys: impl IntoIterator<Item = &'a NamespacedName>,
) -> Result<(), TrailError> {
    for key in keys {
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
    Ok(())
}

fn admit_extension_values(
    entries: BTreeMap<NamespacedName, Value>,
) -> Result<BTreeMap<NamespacedName, ExactJson>, TrailError> {
    let ext_obj: Map<String, Value> = entries
        .into_iter()
        .map(|(k, v)| (k.as_str().to_owned(), v))
        .collect();
    let mut wrapper = Map::new();
    wrapper.insert(String::from("extensions"), Value::Object(ext_obj));
    let encoded = serde_json::to_string(&Value::Object(wrapper))
        .map_err(|err| malformed(KIND, err.to_string()))?;
    let exact = parse_exact_json(&encoded).map_err(|err| malformed(KIND, err.to_string()))?;
    let ext_map = exact
        .get("extensions")
        .and_then(ExactJson::as_object)
        .ok_or_else(|| malformed(KIND, "extensions must be a JSON object"))?;
    let mut exact_entries = BTreeMap::new();
    for (k, v) in ext_map {
        let name = NamespacedName::new(k).map_err(|err| malformed(KIND, err.to_string()))?;
        exact_entries.insert(name, v.clone());
    }
    Ok(exact_entries)
}

impl ExtensionOutput {
    pub fn new(
        expected_namespace: &Namespace,
        entries: BTreeMap<NamespacedName, Value>,
    ) -> Result<Self, TrailError> {
        check_extension_namespaces(expected_namespace, entries.keys())?;
        let exact_entries = admit_extension_values(entries)?;
        Self::from_exact(expected_namespace, exact_entries)
    }

    pub fn from_exact(
        expected_namespace: &Namespace,
        exact_entries: BTreeMap<NamespacedName, ExactJson>,
    ) -> Result<Self, TrailError> {
        check_extension_namespaces(expected_namespace, exact_entries.keys())?;
        let entries = exact_entries
            .iter()
            .map(|(k, v)| (k.clone(), v.to_value()))
            .collect();
        Ok(Self {
            namespace: expected_namespace.clone(),
            entries,
            exact_entries,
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

    #[must_use]
    pub const fn exact_entries(&self) -> &BTreeMap<NamespacedName, ExactJson> {
        &self.exact_entries
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionOutcome {
    Answer(ExtensionOutput),
    Error { code: String, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtensionObservation {
    step_index: StepIndex,
    point: ExtensionPoint,
    input_digest: InputDigest,
    outcome: ExtensionOutcome,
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
            outcome: ExtensionOutcome::Answer(extensions),
        })
    }

    pub fn from_exact(
        step_index: StepIndex,
        point: ExtensionPoint,
        input_digest: InputDigest,
        exact_entries: BTreeMap<NamespacedName, ExactJson>,
    ) -> Result<Self, TrailError> {
        let extensions = ExtensionOutput::from_exact(point.namespace(), exact_entries)?;
        Ok(Self {
            step_index,
            point,
            input_digest,
            outcome: ExtensionOutcome::Answer(extensions),
        })
    }

    pub fn new_error(
        step_index: StepIndex,
        point: ExtensionPoint,
        input_digest: InputDigest,
        code: String,
        message: String,
    ) -> Result<Self, TrailError> {
        if code.is_empty() || message.is_empty() {
            return Err(malformed(
                KIND,
                "extension error code and message must be non-empty",
            ));
        }
        Ok(Self {
            step_index,
            point,
            input_digest,
            outcome: ExtensionOutcome::Error { code, message },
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
    pub const fn outcome(&self) -> &ExtensionOutcome {
        &self.outcome
    }

    #[must_use]
    pub const fn extensions(&self) -> Option<&ExtensionOutput> {
        match &self.outcome {
            ExtensionOutcome::Answer(ext) => Some(ext),
            ExtensionOutcome::Error { .. } => None,
        }
    }
}

pub(super) fn write_extension_observed(
    obs: &ExtensionObservation,
    map: &mut BTreeMap<String, ExactJson>,
) {
    map.insert(
        String::from("step_index"),
        ExactJson::Number(JsonNumber::from_json_integer(
            obs.step_index().as_json_integer(),
        )),
    );
    map.insert(
        String::from("point"),
        ExactJson::String(obs.point().to_string()),
    );
    map.insert(
        String::from("input_digest"),
        ExactJson::String(obs.input_digest().as_str().to_owned()),
    );
    match obs.outcome() {
        ExtensionOutcome::Answer(ext) => {
            let ext_obj: BTreeMap<String, ExactJson> = ext
                .exact_entries()
                .iter()
                .map(|(k, v)| (k.as_str().to_owned(), v.clone()))
                .collect();
            map.insert(String::from("extensions"), ExactJson::Object(ext_obj));
        }
        ExtensionOutcome::Error { code, message } => {
            let mut err_obj = BTreeMap::new();
            err_obj.insert(String::from("code"), ExactJson::String(code.clone()));
            err_obj.insert(String::from("message"), ExactJson::String(message.clone()));
            map.insert(String::from("error"), ExactJson::Object(err_obj));
        }
    }
}

pub(super) fn parse_extension_observed(
    obj: &BTreeMap<String, ExactJson>,
) -> Result<Fact, TrailError> {
    check_allowed_fields(
        obj,
        &["step_index", "point", "input_digest", "extensions", "error"],
        KIND,
    )?;
    let step_index = obj
        .get("step_index")
        .and_then(StepIndex::from_exact)
        .ok_or_else(|| malformed(KIND, "step_index must be a non-negative safe integer"))?;
    let point = ExtensionPoint::parse(req_str(obj, "point", KIND)?)?;
    let input_digest = InputDigest::parse(req_str(obj, "input_digest", KIND)?)?;
    let obs = match (obj.get("extensions"), obj.get("error")) {
        (Some(ext_val), None) => parse_answer_outcome(step_index, point, input_digest, ext_val)?,
        (None, Some(err_val)) => parse_error_outcome(step_index, point, input_digest, err_val)?,
        _ => {
            return Err(malformed(
                KIND,
                "payload must contain exactly one of `extensions` or `error`",
            ));
        }
    };
    Ok(Fact::ExtensionObserved(obs))
}

fn parse_answer_outcome(
    step_index: StepIndex,
    point: ExtensionPoint,
    input_digest: InputDigest,
    ext_val: &ExactJson,
) -> Result<ExtensionObservation, TrailError> {
    let ext_map = ext_val
        .as_object()
        .ok_or_else(|| malformed(KIND, "extensions must be a JSON object"))?;
    let mut exact_entries = BTreeMap::new();
    for (k, v) in ext_map {
        let name = NamespacedName::new(k).map_err(|err| malformed(KIND, err.to_string()))?;
        exact_entries.insert(name, v.clone());
    }
    ExtensionObservation::from_exact(step_index, point, input_digest, exact_entries)
}

fn parse_error_outcome(
    step_index: StepIndex,
    point: ExtensionPoint,
    input_digest: InputDigest,
    err_val: &ExactJson,
) -> Result<ExtensionObservation, TrailError> {
    let err_map = err_val
        .as_object()
        .ok_or_else(|| malformed(KIND, "error must be a JSON object"))?;
    check_allowed_fields(err_map, &["code", "message"], KIND)?;
    let code = req_str(err_map, "code", KIND)?.to_owned();
    let message = req_str(err_map, "message", KIND)?.to_owned();
    ExtensionObservation::new_error(step_index, point, input_digest, code, message)
}
