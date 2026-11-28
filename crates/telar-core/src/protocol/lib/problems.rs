use super::ids::{IdError, NonEmptyString, ValidatorId};
use core::fmt;
use core::iter::once;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error as _};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JsonPointer(String);

impl JsonPointer {
    #[must_use]
    pub const fn root() -> Self {
        Self(String::new())
    }

    pub fn parse(value: impl Into<String>) -> Result<Self, IdError> {
        let raw = value.into();
        if !is_valid_pointer(&raw) {
            return Err(IdError::Invalid {
                value: raw,
                reason: "must be empty or start with '/' with valid RFC 6901 escapes",
            });
        }
        Ok(Self(raw))
    }

    #[must_use]
    pub fn child(&self, segment: &str) -> Self {
        let mut out =
            String::with_capacity(self.0.len().saturating_add(segment.len()).saturating_add(1));
        out.push_str(&self.0);
        out.push('/');
        for ch in segment.chars() {
            match ch {
                '~' => out.push_str("~0"),
                '/' => out.push_str("~1"),
                c => out.push(c),
            }
        }
        Self(out)
    }

    #[must_use]
    pub fn index(&self, idx: usize) -> Self {
        Self(format!("{}/{idx}", self.0))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn is_valid_pointer(raw: &str) -> bool {
    if raw.is_empty() {
        return true;
    }
    if !raw.starts_with('/') {
        return false;
    }
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '~' && !matches!(chars.next(), Some('0' | '1')) {
            return false;
        }
    }
    true
}

impl fmt::Display for JsonPointer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("/")
        } else {
            f.write_str(&self.0)
        }
    }
}

impl Serialize for JsonPointer {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for JsonPointer {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NonEmptyVec<T> {
    head: T,
    tail: Vec<T>,
}

impl<T> NonEmptyVec<T> {
    #[must_use]
    pub const fn new(head: T, tail: Vec<T>) -> Self {
        Self { head, tail }
    }

    #[must_use]
    pub const fn single(head: T) -> Self {
        Self {
            head,
            tail: Vec::new(),
        }
    }

    #[must_use]
    pub fn from_vec(items: Vec<T>) -> Option<Self> {
        let mut iter = items.into_iter();
        let head = iter.next()?;
        Some(Self {
            head,
            tail: iter.collect(),
        })
    }

    #[must_use]
    pub const fn first(&self) -> &T {
        &self.head
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<&T> {
        index
            .checked_sub(1)
            .map_or(Some(&self.head), |tail_index| self.tail.get(tail_index))
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.tail.len().saturating_add(1)
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = &T> {
        once(&self.head).chain(self.tail.iter())
    }

    #[must_use]
    pub fn into_vec(self) -> Vec<T> {
        let mut out = Vec::with_capacity(self.tail.len().saturating_add(1));
        out.push(self.head);
        out.extend(self.tail);
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProblemCode {
    Missing,
    UnknownField,
    WrongType,
    TooShort,
    TooLong,
    OutOfRange,
    NotInEnum,
    WrongVariant,
    Validator(ValidatorId),
}

impl ProblemCode {
    pub fn parse(raw: &str) -> Result<Self, IdError> {
        match raw {
            "missing" => Ok(Self::Missing),
            "unknown-field" => Ok(Self::UnknownField),
            "wrong-type" => Ok(Self::WrongType),
            "too-short" => Ok(Self::TooShort),
            "too-long" => Ok(Self::TooLong),
            "out-of-range" => Ok(Self::OutOfRange),
            "not-in-enum" => Ok(Self::NotInEnum),
            "wrong-variant" => Ok(Self::WrongVariant),
            other => other
                .strip_prefix("validator:")
                .ok_or_else(|| IdError::Invalid {
                    value: other.to_owned(),
                    reason: "unknown problem code",
                })
                .and_then(|id| ValidatorId::new(id).map(Self::Validator)),
        }
    }
}

impl fmt::Display for ProblemCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("missing"),
            Self::UnknownField => f.write_str("unknown-field"),
            Self::WrongType => f.write_str("wrong-type"),
            Self::TooShort => f.write_str("too-short"),
            Self::TooLong => f.write_str("too-long"),
            Self::OutOfRange => f.write_str("out-of-range"),
            Self::NotInEnum => f.write_str("not-in-enum"),
            Self::WrongVariant => f.write_str("wrong-variant"),
            Self::Validator(id) => write!(f, "validator:{id}"),
        }
    }
}

impl Serialize for ProblemCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for ProblemCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldProblem {
    pub path: JsonPointer,
    pub code: ProblemCode,
    pub message: NonEmptyString,
    pub fix: NonEmptyString,
}

impl FieldProblem {
    #[must_use]
    pub const fn new(
        path: JsonPointer,
        code: ProblemCode,
        message: NonEmptyString,
        fix: NonEmptyString,
    ) -> Self {
        Self {
            path,
            code,
            message,
            fix,
        }
    }
}

impl fmt::Display for FieldProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} [{}]: {} (fix: {})",
            self.path, self.code, self.message, self.fix
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldProblems(NonEmptyVec<FieldProblem>);

impl FieldProblems {
    #[must_use]
    pub const fn new(items: NonEmptyVec<FieldProblem>) -> Self {
        Self(items)
    }

    #[must_use]
    pub fn from_vec(items: Vec<FieldProblem>) -> Option<Self> {
        NonEmptyVec::from_vec(items).map(Self)
    }

    #[must_use]
    pub const fn single(item: FieldProblem) -> Self {
        Self(NonEmptyVec::single(item))
    }

    #[must_use]
    pub const fn first(&self) -> &FieldProblem {
        self.0.first()
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &FieldProblem> {
        self.0.iter()
    }

    #[must_use]
    pub fn into_vec(self) -> Vec<FieldProblem> {
        self.0.into_vec()
    }
}

impl fmt::Display for FieldProblems {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str("; ")?;
            }
            write!(f, "{p}")?;
        }
        Ok(())
    }
}
