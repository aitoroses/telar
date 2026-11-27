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
    #[error("brief field {field} must not be empty")]
    EmptyField { field: &'static str },
    #[error("brief options must not be empty")]
    EmptyOptions,
    #[error("duplicate brief option id {id:?}")]
    DuplicateOptionId { id: String },
    #[error("brief recommendation optionId {option_id:?} not found in options")]
    UnknownRecommendationOption { option_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Low,
    Normal,
    Blocking,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
        let raw: RawBrief =
            serde_json::from_value(value.clone()).map_err(|err| BriefError::InvalidPayload {
                message: err.to_string(),
            })?;
        let headline = non_empty(raw.headline, "headline")?;
        let context = non_empty(raw.context, "context")?;
        let ask = non_empty(raw.ask, "ask")?;
        let options = raw
            .options
            .into_iter()
            .map(convert_option)
            .collect::<Result<Vec<_>, _>>()?;
        let recommendation = BriefRecommendation::new(
            non_empty(raw.recommendation.option_id, "recommendation.optionId")?,
            non_empty(raw.recommendation.reason, "recommendation.reason")?,
        );
        let evidence = raw
            .evidence
            .into_iter()
            .map(convert_ref)
            .collect::<Result<Vec<_>, _>>()?;
        let urgency = convert_urgency(raw.urgency);
        Self::new(
            (headline, context, ask),
            options,
            recommendation,
            evidence,
            urgency,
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

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RawUrgency {
    Low,
    Normal,
    Blocking,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawTypedRef {
    kind: String,
    id: String,
    title: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBriefOption {
    id: String,
    label: String,
    consequence: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RawBriefRecommendation {
    option_id: String,
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBrief {
    headline: String,
    context: String,
    ask: String,
    options: Vec<RawBriefOption>,
    recommendation: RawBriefRecommendation,
    evidence: Vec<RawTypedRef>,
    urgency: RawUrgency,
}

fn non_empty(raw: String, field: &'static str) -> Result<NonEmptyString, BriefError> {
    NonEmptyString::new(raw).map_err(|_err| BriefError::EmptyField { field })
}

fn convert_option(raw: RawBriefOption) -> Result<BriefOption, BriefError> {
    Ok(BriefOption::new(
        non_empty(raw.id, "options[].id")?,
        non_empty(raw.label, "options[].label")?,
        non_empty(raw.consequence, "options[].consequence")?,
    ))
}

fn convert_ref(raw: RawTypedRef) -> Result<StdTypedRef, BriefError> {
    Ok(StdTypedRef::new(
        non_empty(raw.kind, "evidence[].kind")?,
        non_empty(raw.id, "evidence[].id")?,
        non_empty(raw.title, "evidence[].title")?,
    ))
}

const fn convert_urgency(raw: RawUrgency) -> Urgency {
    match raw {
        RawUrgency::Low => Urgency::Low,
        RawUrgency::Normal => Urgency::Normal,
        RawUrgency::Blocking => Urgency::Blocking,
    }
}
