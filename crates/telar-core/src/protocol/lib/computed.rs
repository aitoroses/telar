use super::ids::{IdError, LabelKey, LabelValue, PluginEvaluatorId, ValidatorId};
use core::fmt;
use serde::{Deserialize, Deserializer, de::Error as _};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EvaluatorId {
    Std(ValidatorId),
    Plugin(PluginEvaluatorId),
}

impl EvaluatorId {
    pub fn new(value: &str) -> Result<Self, IdError> {
        PluginEvaluatorId::new(value)
            .map(Self::Plugin)
            .or_else(|_| ValidatorId::new(value).map(Self::Std))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Std(id) => id.as_str(),
            Self::Plugin(id) => id.as_str(),
        }
    }
}

impl fmt::Display for EvaluatorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for EvaluatorId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::new(&String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckKind {
    Observed,
    Computed(EvaluatorId),
}

impl CheckKind {
    #[must_use]
    pub fn from_evaluator(evaluator: Option<EvaluatorId>) -> Self {
        evaluator.map_or(Self::Observed, Self::Computed)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeatLabel {
    key: LabelKey,
    values: BTreeSet<LabelValue>,
}

impl SeatLabel {
    #[must_use]
    pub fn new(key: LabelKey, values: BTreeSet<LabelValue>) -> Option<Self> {
        (!values.is_empty()).then_some(Self { key, values })
    }

    #[must_use]
    pub const fn key(&self) -> &LabelKey {
        &self.key
    }

    #[must_use]
    pub const fn values(&self) -> &BTreeSet<LabelValue> {
        &self.values
    }

    #[must_use]
    pub fn is_held_by(&self, labels: &BTreeMap<LabelKey, LabelValue>) -> bool {
        labels
            .get(&self.key)
            .is_some_and(|value| self.values.contains(value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoleSeatLabels(BTreeMap<LabelKey, BTreeSet<LabelValue>>);

impl RoleSeatLabels {
    #[must_use]
    pub const fn new(labels: BTreeMap<LabelKey, BTreeSet<LabelValue>>) -> Self {
        Self(labels)
    }

    #[must_use]
    pub fn values(&self, key: &LabelKey) -> Option<&BTreeSet<LabelValue>> {
        self.0.get(key)
    }

    #[must_use]
    pub fn admits(&self, label: &SeatLabel) -> bool {
        self.values(label.key())
            .is_some_and(|admitted| label.values().is_subset(admitted))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatField {
    Id,
    Role,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CauseField {
    Fact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CaseField {
    Id,
}
