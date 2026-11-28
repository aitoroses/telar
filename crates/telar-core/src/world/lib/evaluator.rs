use crate::protocol::{DataMap, EvaluatorId, NonEmptyString};
use core::fmt::Debug;
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evaluation {
    holds: bool,
    evidence: Option<NonEmptyString>,
}

impl Evaluation {
    #[must_use]
    pub const fn pass(evidence: Option<NonEmptyString>) -> Self {
        Self {
            holds: true,
            evidence,
        }
    }

    #[must_use]
    pub const fn fail(evidence: Option<NonEmptyString>) -> Self {
        Self {
            holds: false,
            evidence,
        }
    }

    #[must_use]
    pub const fn holds(&self) -> bool {
        self.holds
    }

    #[must_use]
    pub const fn evidence(&self) -> Option<&NonEmptyString> {
        self.evidence.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("evaluator {evaluator} failed: {reason}")]
pub struct EvaluatorError {
    pub evaluator: EvaluatorId,
    pub reason: String,
}

pub trait CheckEvaluator: Debug {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError>;

    fn admit_literals(&self, _id: &EvaluatorId, _literals: &DataMap) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoEvaluators;

impl CheckEvaluator for NoEvaluators {
    fn evaluate(
        &mut self,
        id: &EvaluatorId,
        _args: &DataMap,
    ) -> Result<Evaluation, EvaluatorError> {
        Err(EvaluatorError {
            evaluator: id.clone(),
            reason: String::from("not registered"),
        })
    }
}

#[derive(Debug, Default)]
pub struct EvaluatorRegistry {
    entries: BTreeMap<EvaluatorId, Box<dyn CheckEvaluator>>,
}

impl EvaluatorRegistry {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    pub fn register(&mut self, id: EvaluatorId, evaluator: Box<dyn CheckEvaluator>) {
        self.entries.insert(id, evaluator);
    }

    #[must_use]
    pub fn contains(&self, id: &EvaluatorId) -> bool {
        self.entries.contains_key(id)
    }
}

impl CheckEvaluator for EvaluatorRegistry {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError> {
        self.entries
            .get_mut(id)
            .ok_or_else(|| EvaluatorError {
                evaluator: id.clone(),
                reason: String::from("not registered"),
            })?
            .evaluate(id, args)
    }

    fn admit_literals(&self, id: &EvaluatorId, literals: &DataMap) -> Result<(), String> {
        self.entries
            .get(id)
            .map_or(Ok(()), |entry| entry.admit_literals(id, literals))
    }
}
