use core::cmp::Ordering;
use telar_core::protocol::{DataMap, EvaluatorId, ExactJson, cmp_exact_json};
use telar_core::world::{CheckEvaluator, Evaluation, EvaluatorError};

pub const LADDER_EVALUATOR_ID: &str = "telar.std/ladder/1";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Decision {
    Continue,
    Settle(String),
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LadderEvaluator;

impl CheckEvaluator for LadderEvaluator {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError> {
        let holds = decide(args)
            .and_then(|decision| parse_expect(args).map(|expect| decision == expect))
            .map_err(|reason| EvaluatorError {
                evaluator: id.clone(),
                reason,
            })?;
        Ok(if holds {
            Evaluation::pass(None)
        } else {
            Evaluation::fail(None)
        })
    }

    fn admit_literals(&self, _id: &EvaluatorId, literals: &DataMap) -> Result<(), String> {
        let (Some(count), Some(params)) = (literals.get("rungCount"), literals.get("params"))
        else {
            return Ok(());
        };
        let count = index(count, "rungCount")?;
        let given = params
            .get("thresholds")
            .and_then(ExactJson::as_array)
            .ok_or_else(|| String::from("params.thresholds must be an array"))?
            .len();
        let need = count.saturating_sub(1);
        if given < need {
            return Err(format!(
                "a {count}-rung ladder needs {need} thresholds in params.thresholds, got {given}"
            ));
        }
        Ok(())
    }
}

fn arg<'a>(args: &'a DataMap, name: &str) -> Result<&'a ExactJson, String> {
    args.get(name)
        .ok_or_else(|| format!("missing argument {name}"))
}

fn index(value: &ExactJson, what: &str) -> Result<usize, String> {
    value
        .as_number()
        .and_then(|n| n.as_str().parse::<usize>().ok())
        .ok_or_else(|| format!("{what} must be a non-negative integer"))
}

fn decide(args: &DataMap) -> Result<Decision, String> {
    let rung = index(arg(args, "rung")?, "rung")?;
    let rung_count = index(arg(args, "rungCount")?, "rungCount")?;
    let last = arg(args, "answers")?
        .as_array()
        .and_then(<[ExactJson]>::last)
        .ok_or_else(|| String::from("answers must hold the rung's answer"))?;
    let option = last
        .get("option")
        .and_then(ExactJson::as_str)
        .ok_or_else(|| String::from("the last answer needs a string option"))?;
    let settle = Decision::Settle(option.to_owned());
    if rung.saturating_add(1) >= rung_count {
        return Ok(settle);
    }
    let probability = last
        .get("probability")
        .ok_or_else(|| String::from("the last answer needs a probability"))?;
    let threshold = arg(args, "params")?
        .get("thresholds")
        .and_then(ExactJson::as_array)
        .and_then(|all| all.get(rung))
        .ok_or_else(|| format!("params.thresholds has no entry for rung {rung}"))?;
    if cmp_exact_json(probability, threshold) == Ordering::Less {
        Ok(Decision::Continue)
    } else {
        Ok(settle)
    }
}

fn parse_expect(args: &DataMap) -> Result<Decision, String> {
    let expect = arg(args, "expect")?;
    match expect.get("kind").and_then(ExactJson::as_str) {
        Some("continue") => Ok(Decision::Continue),
        Some("settle") => expect
            .get("outcome")
            .and_then(ExactJson::as_str)
            .map(|outcome| Decision::Settle(outcome.to_owned()))
            .ok_or_else(|| String::from("settle needs an outcome")),
        _ => Err(String::from("expect.kind must be continue or settle")),
    }
}
