use super::jcs::{ExactJson, JsonInteger, JsonNumber, sha256_hex};
use core::fmt;
use core::num::NonZeroU32;
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IdError {
    #[error("invalid identifier {value:?}: {reason}")]
    Invalid { value: String, reason: &'static str },
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HashError {
    #[error("invalid 64-hex SHA-256 hash: {value:?}")]
    Invalid { value: String },
}

#[must_use]
const fn is_non_empty_text(value: &str) -> bool {
    !value.is_empty()
}

#[must_use]
fn is_non_empty_id(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

#[must_use]
pub fn is_identifier(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() {
        return false;
    }
    bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[must_use]
pub(super) fn is_namespaced_or_id(value: &str) -> bool {
    match value.split_once('.') {
        Some((ns, rest)) => is_identifier(ns) && is_identifier(rest),
        None => is_identifier(value),
    }
}

#[must_use]
pub(super) fn is_namespaced(value: &str) -> bool {
    value
        .split_once('.')
        .is_some_and(|(ns, rest)| is_identifier(ns) && is_identifier(rest))
}

#[must_use]
pub(super) fn is_validator_id(value: &str) -> bool {
    let mut parts = value.split('/');
    let Some(namespace) = parts.next() else {
        return false;
    };
    let Some(name) = parts.next() else {
        return false;
    };
    let Some(version) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    is_versioned_name(namespace, name, version)
}

fn is_versioned_name(namespace: &str, name: &str, version: &str) -> bool {
    let ns_ok = !namespace.is_empty() && namespace.split('.').all(is_identifier);
    let version_ok = version
        .bytes()
        .next()
        .is_some_and(|b| matches!(b, b'1'..=b'9'))
        && version.bytes().all(|b| b.is_ascii_digit());
    ns_ok && is_identifier(name) && version_ok
}

#[must_use]
pub fn is_action_id(value: &str) -> bool {
    let parts: Vec<&str> = value.split('/').collect();
    let [namespace, "action", name, version] = parts.as_slice() else {
        return false;
    };
    is_versioned_name(namespace, name, version)
}

#[must_use]
pub(super) fn is_action_or_retired_id(value: &str) -> bool {
    is_action_id(value) || is_namespaced_or_id(value)
}

#[must_use]
pub(super) fn is_observer_id(value: &str) -> bool {
    let parts: Vec<&str> = value.split('/').collect();
    let Some((namespace, rest)) = parts.split_first() else {
        return false;
    };
    let Some((version, middle)) = rest.split_last() else {
        return false;
    };
    if middle.is_empty() {
        return false;
    }
    let ns_ok = !namespace.is_empty() && namespace.split('.').all(is_identifier);
    let mid_ok = middle.iter().all(|seg| is_identifier(seg));
    let version_ok = version
        .bytes()
        .next()
        .is_some_and(|b| matches!(b, b'1'..=b'9'))
        && version.bytes().all(|b| b.is_ascii_digit());
    ns_ok && mid_ok && version_ok
}

#[must_use]
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

macro_rules! branded_id {
    ($name:ident, $check:path, $reason:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
                let raw = value.into();
                if !$check(&raw) {
                    return Err(IdError::Invalid {
                        value: raw,
                        reason: $reason,
                    });
                }
                Ok(Self(raw))
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(deserializer)?).map_err(D::Error::custom)
            }
        }
    };
}

macro_rules! branded_hash {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
        pub struct $name(String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, HashError> {
                let raw = value.into();
                if !is_sha256_hex(&raw) {
                    return Err(HashError::Invalid { value: raw });
                }
                Ok(Self(raw))
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                Self::new(String::deserialize(deserializer)?).map_err(D::Error::custom)
            }
        }
    };
}

branded_id!(
    CaseId,
    is_non_empty_id,
    "must be non-empty, trimmed, and free of control characters"
);

impl CaseId {
    #[must_use]
    pub fn from_counter(counter: u64) -> Self {
        Self(format!("c-{counter:06}"))
    }

    pub(crate) fn is_valid_non_empty(value: &str) -> bool {
        is_non_empty_id(value)
    }
}

branded_id!(
    FactId,
    is_non_empty_id,
    "must be non-empty, trimmed, and free of control characters"
);

impl FactId {
    #[must_use]
    pub fn from_counter(counter: u64) -> Self {
        Self(format!("f-{counter:06}"))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Attempt(NonZeroU32);

impl Attempt {
    pub const FIRST: Self = Self(NonZeroU32::MIN);

    #[must_use]
    pub const fn new(value: u32) -> Option<Self> {
        match NonZeroU32::new(value) {
            Some(nz) => Some(Self(nz)),
            None => None,
        }
    }

    #[must_use]
    pub fn from_exact(value: &ExactJson) -> Option<Self> {
        let int = JsonInteger::from_exact(value)?;
        let raw = u32::try_from(int.as_i64()).ok()?;
        Self::new(raw)
    }

    #[must_use]
    pub const fn get(self) -> u32 {
        self.0.get()
    }

    #[must_use]
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

impl fmt::Display for Attempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

branded_id!(ProtocolName, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(StateName, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(StepName, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(RoleName, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(SchemaName, is_identifier, "must match ^[a-z][a-z0-9-]*$");

impl SchemaName {
    #[must_use]
    pub(crate) fn bound_resolution() -> Self {
        Self(String::from("bound-resolution"))
    }
}
branded_id!(
    CheckId,
    is_namespaced_or_id,
    "must match ^[a-z][a-z0-9-]*(\\.[a-z][a-z0-9-]*)?$"
);
branded_id!(
    ActionId,
    is_action_or_retired_id,
    "must match <installation>/action/<name>/<version>"
);
branded_id!(
    MessageKindName,
    is_identifier,
    "must match ^[a-z][a-z0-9-]*$"
);
branded_id!(ClassName, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(BoundName, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(SlotName, is_identifier, "must match ^[a-z][a-z0-9-]*$");

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(into = "SlotWire")]
pub struct SlotLimit(JsonInteger, Option<JsonInteger>);

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum SlotWire {
    Total(JsonInteger),
    Reserved {
        limit: JsonInteger,
        reserved: JsonInteger,
    },
}

impl From<SlotLimit> for SlotWire {
    fn from(value: SlotLimit) -> Self {
        value
            .1
            .map_or(Self::Total(value.0), |reserved| Self::Reserved {
                limit: value.0,
                reserved,
            })
    }
}

impl SlotLimit {
    #[must_use]
    pub fn new(value: u64) -> Option<Self> {
        JsonInteger::from_u64(value).and_then(Self::from_json_integer)
    }

    #[must_use]
    pub fn from_json_integer(value: JsonInteger) -> Option<Self> {
        value.is_positive().then_some(Self(value, None))
    }

    #[must_use]
    pub fn from_exact(value: &ExactJson) -> Option<Self> {
        if let Some(fields) = value.as_object() {
            if fields.len() != 2 {
                return None;
            }
            return Self::with_reserve(
                JsonInteger::from_exact(fields.get("limit")?)?,
                JsonInteger::from_exact(fields.get("reserved")?)?,
            );
        }
        JsonInteger::from_exact(value).and_then(Self::from_json_integer)
    }

    fn with_reserve(limit: JsonInteger, reserved: JsonInteger) -> Option<Self> {
        (limit.is_positive() && reserved.as_i64() >= 0 && reserved <= limit)
            .then_some(Self(limit, Some(reserved)))
    }

    #[must_use]
    pub fn reserved(self) -> u64 {
        self.1.and_then(JsonInteger::to_u64).unwrap_or_default()
    }

    #[must_use]
    pub fn to_exact(self) -> ExactJson {
        let total = ExactJson::Number(JsonNumber::from_json_integer(self.0));
        self.1.map_or_else(
            || total.clone(),
            |reserved| {
                ExactJson::Object(BTreeMap::from([
                    ("limit".to_owned(), total.clone()),
                    (
                        "reserved".to_owned(),
                        ExactJson::Number(JsonNumber::from_json_integer(reserved)),
                    ),
                ]))
            },
        )
    }

    #[must_use]
    pub const fn as_json_integer(self) -> JsonInteger {
        self.0
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0.as_i64().unsigned_abs()
    }
}

impl<'de> Deserialize<'de> for SlotLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match SlotWire::deserialize(deserializer)? {
            SlotWire::Total(value) => Self::from_json_integer(value),
            SlotWire::Reserved { limit, reserved } => Self::with_reserve(limit, reserved),
        }
        .ok_or_else(|| D::Error::custom("invalid slot capacity or reserve"))
    }
}

impl fmt::Display for SlotLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.get())
    }
}
branded_id!(FieldName, is_non_empty_text, "must not be empty");
branded_id!(NonEmptyString, is_non_empty_text, "must not be empty");

impl NonEmptyString {
    #[must_use]
    pub(crate) fn fallback_non_empty(value: &str, default: &'static str) -> Self {
        if value.is_empty() {
            Self(if default.is_empty() {
                String::from("invalid")
            } else {
                default.to_owned()
            })
        } else {
            Self(value.to_owned())
        }
    }
}
branded_id!(Namespace, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(LabelKey, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(LabelValue, is_identifier, "must match ^[a-z][a-z0-9-]*$");
branded_id!(
    ValidatorId,
    is_validator_id,
    "must match ^<namespace>/<name>/<version>$"
);
branded_id!(
    ObserverId,
    is_observer_id,
    "must match ^<namespace>/<name...>/<version>$"
);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PluginEvaluatorId {
    full: String,
    namespace: Namespace,
}

impl PluginEvaluatorId {
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let raw = value.into();
        if let Some(namespace) = evaluator_namespace(&raw) {
            let namespace = Namespace(namespace.to_owned());
            return Ok(Self {
                full: raw,
                namespace,
            });
        }
        let retired = NamespacedName::new(raw)?;
        Ok(Self {
            namespace: retired.namespace().clone(),
            full: retired.full,
        })
    }

    #[must_use]
    pub const fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.full
    }

    #[must_use]
    pub fn is_retired(&self) -> bool {
        evaluator_namespace(&self.full).is_none()
    }

    #[must_use]
    pub fn current(&self) -> Self {
        if !self.is_retired() {
            return self.clone();
        }
        self.full
            .split_once('.')
            .and_then(|(namespace, name)| Self::new(format!("{namespace}/evaluator/{name}/1")).ok())
            .unwrap_or_else(|| self.clone())
    }
}

impl fmt::Display for PluginEvaluatorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.full)
    }
}

#[must_use]
pub(super) fn is_evaluator_id(value: &str) -> bool {
    evaluator_namespace(value).is_some()
}

fn evaluator_namespace(value: &str) -> Option<&str> {
    plugin_fn_namespace(value, "evaluator")
}

#[must_use]
pub(super) fn is_upcaster_id(value: &str) -> bool {
    plugin_fn_namespace(value, "upcaster").is_some()
}

fn plugin_fn_namespace<'a>(value: &'a str, kind: &str) -> Option<&'a str> {
    let parts: Vec<&str> = value.split('/').collect();
    let [namespace, segment, name, version] = parts.as_slice() else {
        return None;
    };
    (*segment == kind && is_identifier(namespace) && is_versioned_name(namespace, name, version))
        .then_some(namespace)
}

branded_id!(
    UpcasterId,
    is_upcaster_id,
    "must match ^<namespace>/upcaster/<name>/<version>$"
);

impl UpcasterId {
    #[must_use]
    pub fn namespace(&self) -> Namespace {
        Namespace(
            plugin_fn_namespace(&self.0, "upcaster")
                .unwrap_or_default()
                .to_owned(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NamespacedName {
    full: String,
    namespace: Namespace,
    name: String,
}

impl NamespacedName {
    pub fn new(value: impl Into<String>) -> Result<Self, IdError> {
        let raw = value.into();
        let Some((ns_raw, name_raw)) = raw.split_once('.') else {
            return Err(IdError::Invalid {
                value: raw,
                reason: "must match ^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$",
            });
        };
        if !is_identifier(ns_raw) || !is_identifier(name_raw) {
            return Err(IdError::Invalid {
                value: raw,
                reason: "must match ^[a-z][a-z0-9-]*\\.[a-z][a-z0-9-]*$",
            });
        }
        Ok(Self {
            namespace: Namespace(ns_raw.to_owned()),
            name: name_raw.to_owned(),
            full: raw,
        })
    }

    #[must_use]
    pub const fn namespace(&self) -> &Namespace {
        &self.namespace
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.full
    }
}

impl fmt::Display for NamespacedName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.full)
    }
}

impl<'de> Deserialize<'de> for NamespacedName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

branded_hash!(CasesHash);
branded_hash!(RosterHash);
branded_hash!(RulesHash);
branded_hash!(SpecHash);
branded_hash!(Sha256Hex);

impl RulesHash {
    pub(super) fn of_canonical(canonical_json: &str) -> Self {
        Self(sha256_hex(canonical_json))
    }
}
