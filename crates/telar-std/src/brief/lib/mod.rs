use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeSet;
use telar_core::protocol::{NonEmptyString, ValidatorRegistry, ValueValidator};
use thiserror::Error;

pub const BRIEF_VALIDATOR_ID: &str = "telar.std/brief/1";

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BriefError {
    #[error("invalid brief payload: {message}")]
    InvalidPayload { message: String },
    #[error("brief options must not be empty")]
    EmptyOptions,
    #[error("duplicate brief option id {id:?}")]
    DuplicateOptionId { id: String },
    #[error("brief recommendation optionId {option_id:?} not found in options")]
    UnknownRecommendationOption { option_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    Low,
    Normal,
    Blocking,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StdTypedRef {
    kind: NonEmptyString,
    id: NonEmptyString,
    title: NonEmptyString,
}

impl StdTypedRef {
    #[must_use]
    pub const fn new(kind: NonEmptyString, id: NonEmptyString, title: NonEmptyString) -> Self {
        Self { kind, id, title }
    }

    #[must_use]
    pub const fn kind(&self) -> &NonEmptyString {
        &self.kind
    }

    #[must_use]
    pub const fn id(&self) -> &NonEmptyString {
        &self.id
    }

    #[must_use]
    pub const fn title(&self) -> &NonEmptyString {
        &self.title
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BriefOption {
    id: NonEmptyString,
    label: NonEmptyString,
    consequence: NonEmptyString,
}

impl BriefOption {
    #[must_use]
    pub const fn new(
        id: NonEmptyString,
        label: NonEmptyString,
        consequence: NonEmptyString,
    ) -> Self {
        Self {
            id,
            label,
            consequence,
        }
    }

    #[must_use]
    pub const fn id(&self) -> &NonEmptyString {
        &self.id
    }

    #[must_use]
    pub const fn label(&self) -> &NonEmptyString {
        &self.label
    }

    #[must_use]
    pub const fn consequence(&self) -> &NonEmptyString {
        &self.consequence
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BriefRecommendation {
    option_id: NonEmptyString,
    reason: NonEmptyString,
}

impl BriefRecommendation {
    #[must_use]
    pub const fn new(option_id: NonEmptyString, reason: NonEmptyString) -> Self {
        Self { option_id, reason }
    }

    #[must_use]
    pub const fn option_id(&self) -> &NonEmptyString {
        &self.option_id
    }

    #[must_use]
    pub const fn reason(&self) -> &NonEmptyString {
        &self.reason
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Brief {
    headline: NonEmptyString,
    context: NonEmptyString,
    ask: NonEmptyString,
    options: Vec<BriefOption>,
    recommendation: BriefRecommendation,
    evidence: Vec<StdTypedRef>,
    urgency: Urgency,
}

impl Brief {
    pub fn new(
        text: (NonEmptyString, NonEmptyString, NonEmptyString),
        options: Vec<BriefOption>,
        recommendation: BriefRecommendation,
        evidence: Vec<StdTypedRef>,
        urgency: Urgency,
    ) -> Result<Self, BriefError> {
        if options.is_empty() {
            return Err(BriefError::EmptyOptions);
        }
        let mut seen = BTreeSet::new();
        for opt in &options {
            if !seen.insert(opt.id().as_str()) {
                return Err(BriefError::DuplicateOptionId {
                    id: opt.id().as_str().to_owned(),
                });
            }
        }
        if !seen.contains(recommendation.option_id().as_str()) {
            return Err(BriefError::UnknownRecommendationOption {
                option_id: recommendation.option_id().as_str().to_owned(),
            });
        }
        Ok(Self {
            headline: text.0,
            context: text.1,
            ask: text.2,
            options,
            recommendation,
            evidence,
            urgency,
        })
    }

    pub fn from_value(value: &Value) -> Result<Self, BriefError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            headline: NonEmptyString,
            context: NonEmptyString,
            ask: NonEmptyString,
            options: Vec<BriefOption>,
            recommendation: BriefRecommendation,
            evidence: Vec<StdTypedRef>,
            urgency: Urgency,
        }
        let wire: Wire =
            serde_json::from_value(value.clone()).map_err(|err| BriefError::InvalidPayload {
                message: err.to_string(),
            })?;
        Self::new(
            (wire.headline, wire.context, wire.ask),
            wire.options,
            wire.recommendation,
            wire.evidence,
            wire.urgency,
        )
    }

    #[must_use]
    pub const fn headline(&self) -> &NonEmptyString {
        &self.headline
    }

    #[must_use]
    pub const fn context(&self) -> &NonEmptyString {
        &self.context
    }

    #[must_use]
    pub const fn ask(&self) -> &NonEmptyString {
        &self.ask
    }

    #[must_use]
    pub fn options(&self) -> &[BriefOption] {
        &self.options
    }

    #[must_use]
    pub const fn recommendation(&self) -> &BriefRecommendation {
        &self.recommendation
    }

    #[must_use]
    pub fn evidence(&self) -> &[StdTypedRef] {
        &self.evidence
    }

    #[must_use]
    pub const fn urgency(&self) -> Urgency {
        self.urgency
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BriefValidator;

impl ValueValidator for BriefValidator {
    fn validate(&self, value: &Value) -> Result<(), String> {
        Brief::from_value(value)
            .map(|_| ())
            .map_err(|err| err.to_string())
    }
}

pub fn register_validators(registry: &mut ValidatorRegistry) {
    registry.register(BRIEF_VALIDATOR_ID, Box::new(BriefValidator));
}
