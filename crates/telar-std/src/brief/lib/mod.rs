use crate::prose::check_prose_str;
use serde::Deserialize;
use std::collections::BTreeSet;
use telar_core::protocol::{
    ExactJson, FieldProblem, JsonPointer, NonEmptyString, ProblemCode, ValidatorId,
    ValidatorRegistry, ValueValidator,
};
use thiserror::Error;

pub const BRIEF_VALIDATOR_ID: &str = "telar.std/brief/1";
pub const BRIEF_V2_VALIDATOR_ID: &str = "telar.std/brief/2";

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

impl Urgency {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::Blocking => "blocking",
        }
    }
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

    pub fn from_exact(value: &ExactJson) -> Result<Self, BriefError> {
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
            serde_json::from_value(value.to_value()).map_err(|err| BriefError::InvalidPayload {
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

    #[must_use]
    pub fn render_markdown(&self) -> String {
        let mut lines = vec![
            format!("# {}", self.headline.as_str()),
            String::new(),
            self.context.as_str().to_owned(),
            String::new(),
            String::from("## Ask"),
            self.ask.as_str().to_owned(),
            String::new(),
            String::from("## Options"),
        ];
        for (idx, opt) in self.options.iter().enumerate() {
            lines.push(format!(
                "{}. **{}** - {}",
                idx.saturating_add(1),
                opt.label().as_str(),
                opt.consequence().as_str()
            ));
        }
        let rec_label = self
            .options
            .iter()
            .find(|opt| opt.id() == self.recommendation.option_id())
            .map_or_else(
                || self.recommendation.option_id().as_str(),
                |opt| opt.label().as_str(),
            );
        lines.push(String::new());
        lines.push(String::from("## Recommendation"));
        lines.push(format!(
            "**{rec_label}** - {}",
            self.recommendation.reason().as_str()
        ));
        if !self.evidence.is_empty() {
            lines.push(String::new());
            lines.push(String::from("## Evidence"));
            for ev in &self.evidence {
                lines.push(format!(
                    "- [{}](telar:{}/{})",
                    escape_link_label(ev.title().as_str()),
                    encode_link_segment(ev.kind().as_str()),
                    encode_link_segment(ev.id().as_str())
                ));
            }
        }
        lines.push(String::new());
        lines.push(format!("Urgency: {}", self.urgency.as_str()));
        lines.join("\n")
    }
}

fn escape_link_label(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn encode_link_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            for nibble in [byte >> 4, byte & 0x0f] {
                out.extend(char::from_digit(u32::from(nibble), 16).map(|c| c.to_ascii_uppercase()));
            }
        }
    }
    out
}

fn check_brief_structure(
    value: &ExactJson,
    at: &JsonPointer,
    validator_id: &str,
) -> Result<Brief, Vec<FieldProblem>> {
    let err = match Brief::from_exact(value) {
        Ok(brief) => return Ok(brief),
        Err(err) => err,
    };
    let Ok(vid) = ValidatorId::new(validator_id) else {
        return Err(Vec::new());
    };
    let (path, fix) = match &err {
        BriefError::InvalidPayload { .. } => {
            (at.clone(), String::from("provide a valid Brief object"))
        }
        BriefError::EmptyOptions => (
            at.child("options"),
            String::from("provide at least one option"),
        ),
        BriefError::DuplicateOptionId { id } => (
            at.child("options"),
            format!("give option {id:?} a unique id"),
        ),
        BriefError::UnknownRecommendationOption { option_id } => (
            at.child("recommendation").child("optionId"),
            format!("set optionId to one of the declared option ids instead of {option_id:?}"),
        ),
    };
    let Ok(message) = NonEmptyString::new(err.to_string()) else {
        return Err(Vec::new());
    };
    let Ok(fix_text) = NonEmptyString::new(fix) else {
        return Err(Vec::new());
    };
    Err(vec![FieldProblem::new(
        path,
        ProblemCode::Validator(vid),
        message,
        fix_text,
    )])
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BriefValidator;

impl ValueValidator for BriefValidator {
    fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
        check_brief_structure(value, at, BRIEF_VALIDATOR_ID)
            .err()
            .unwrap_or_default()
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct BriefV2Validator;

fn check_brief_prose(brief: &Brief, at: &JsonPointer) -> Vec<FieldProblem> {
    let mut problems = Vec::new();
    problems.extend(check_prose_str(
        brief.headline().as_str(),
        &at.child("headline"),
    ));
    problems.extend(check_prose_str(
        brief.context().as_str(),
        &at.child("context"),
    ));
    problems.extend(check_prose_str(brief.ask().as_str(), &at.child("ask")));
    for (idx, opt) in brief.options().iter().enumerate() {
        let base = at.child("options").index(idx);
        problems.extend(check_prose_str(opt.label().as_str(), &base.child("label")));
        problems.extend(check_prose_str(
            opt.consequence().as_str(),
            &base.child("consequence"),
        ));
    }
    problems.extend(check_prose_str(
        brief.recommendation().reason().as_str(),
        &at.child("recommendation").child("reason"),
    ));
    for (idx, ev) in brief.evidence().iter().enumerate() {
        let path = at.child("evidence").index(idx).child("title");
        problems.extend(check_inline_title(ev.title().as_str(), &path));
        problems.extend(check_prose_str(ev.title().as_str(), &path));
    }
    problems
}

fn check_inline_title(title: &str, at: &JsonPointer) -> Option<FieldProblem> {
    let breaks_line = |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}');
    if !title.chars().any(breaks_line) {
        return None;
    }
    Some(FieldProblem::new(
        at.clone(),
        ProblemCode::Validator(ValidatorId::new(BRIEF_V2_VALIDATOR_ID).ok()?),
        NonEmptyString::new("an evidence title must render as one link label").ok()?,
        NonEmptyString::new(
            "write the evidence title on one line, with no line breaks or control characters",
        )
        .ok()?,
    ))
}

impl ValueValidator for BriefV2Validator {
    fn check(&self, value: &ExactJson, at: &JsonPointer) -> Vec<FieldProblem> {
        match check_brief_structure(value, at, BRIEF_V2_VALIDATOR_ID) {
            Err(problems) => problems,
            Ok(brief) => check_brief_prose(&brief, at),
        }
    }

    fn render_text(&self, value: &ExactJson) -> Option<String> {
        let brief = Brief::from_exact(value).ok()?;
        if !check_brief_prose(&brief, &JsonPointer::root()).is_empty() {
            return None;
        }
        Some(brief.render_markdown())
    }
}

pub fn register_validators(registry: &mut ValidatorRegistry) {
    registry.register(BRIEF_VALIDATOR_ID, Box::new(BriefValidator));
    registry.register(BRIEF_V2_VALIDATOR_ID, Box::new(BriefV2Validator));
}
