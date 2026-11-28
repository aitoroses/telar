mod generate;
mod ladder;
mod spec;

pub use self::generate::JudgmentProtocol;
pub use self::ladder::{LADDER_EVALUATOR_ID, LadderEvaluator};
pub use self::spec::{
    ChoiceKind, CustomKind, ENGINE_FIELDS, JudgmentError, JudgmentKind, JudgmentSpec, Policy, Rung,
};

use core::cmp::Ordering;
use telar_core::protocol::{DataMap, EvaluatorId, ExactJson, cmp_exact_json};
use telar_core::world::{CheckEvaluator, Evaluation, EvaluatorError, EvaluatorRegistry};

pub const COMPARE_EVALUATOR_ID: &str = "telar.std/compare/1";

#[derive(Debug, Default, Clone, Copy)]
pub struct CompareEvaluator;

impl CheckEvaluator for CompareEvaluator {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError> {
        compare(args)
            .map(|holds| {
                if holds {
                    Evaluation::pass(None)
                } else {
                    Evaluation::fail(None)
                }
            })
            .map_err(|reason| EvaluatorError {
                evaluator: id.clone(),
                reason,
            })
    }
}

fn compare(args: &DataMap) -> Result<bool, String> {
    let field = |name: &str| {
        args.get(name)
            .ok_or_else(|| format!("missing argument {name}"))
    };
    let (left, right) = (field("left")?, field("right")?);
    let op = field("op")?
        .as_str()
        .ok_or_else(|| String::from("op must be a string"))?;
    let ord = cmp_exact_json(left, right);
    match op {
        "eq" => Ok(ord == Ordering::Equal),
        "ne" => Ok(ord != Ordering::Equal),
        "lt" | "le" | "gt" | "ge" if !same_ordered_kind(left, right) => {
            Err(format!("{op} compares two numbers or two strings"))
        }
        "lt" => Ok(ord == Ordering::Less),
        "le" => Ok(ord != Ordering::Greater),
        "gt" => Ok(ord == Ordering::Greater),
        "ge" => Ok(ord != Ordering::Less),
        other => Err(format!("unknown op {other:?}")),
    }
}

const fn same_ordered_kind(left: &ExactJson, right: &ExactJson) -> bool {
    matches!(
        (left, right),
        (ExactJson::Number(_), ExactJson::Number(_)) | (ExactJson::String(_), ExactJson::String(_))
    )
}

pub fn register_evaluators(registry: &mut EvaluatorRegistry) {
    if let Ok(id) = EvaluatorId::new(COMPARE_EVALUATOR_ID) {
        registry.register(id, Box::new(CompareEvaluator));
    }
    if let Ok(id) = EvaluatorId::new(LADDER_EVALUATOR_ID) {
        registry.register(id, Box::new(LadderEvaluator));
    }
}
