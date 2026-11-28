use super::engine::EngineError;
use super::steps::{step_blocked, step_needs_hold};
use super::{
    CasePhase, CaseRecord, CaseTable, ComputedHolds, ExactCheckArgs, ReplayError, join_display,
    resolve_args,
};
use crate::protocol::{
    ArgValue, CaseId, CasesSpec, CheckId, CheckKind, DataMap, EvaluatorId, NeedSpec, ProtocolSpec,
    SchemaName, StateName, StepName, StepSpec, ValidatorRegistry, validate_data_map,
};
use crate::trail::{CheckMethod, Fact, args_digest};
use crate::world::{CheckEvaluator, Evaluation, EvaluatorError};
use std::collections::{BTreeMap, BTreeSet};
use thiserror::Error;

pub(super) struct ResolvedComputed<'a> {
    check: &'a CheckId,
    evaluator: &'a EvaluatorId,
    input: &'a SchemaName,
    args: DataMap,
}

#[derive(Default)]
pub(super) struct Evaluated {
    pub holds: ComputedHolds,
    pub facts: Vec<Fact>,
}

pub(super) struct Candidate<'a> {
    pub step: &'a StepSpec,
    pub facts: Vec<Fact>,
}

pub(super) type Memo = BTreeMap<(EvaluatorId, ExactCheckArgs), Evaluation>;

#[derive(Debug)]
pub(super) struct BatchEvaluator<'e> {
    inner: &'e mut dyn CheckEvaluator,
    memo: &'e mut Memo,
}

impl<'e> BatchEvaluator<'e> {
    pub(super) fn new(inner: &'e mut dyn CheckEvaluator, memo: &'e mut Memo) -> Self {
        Self { inner, memo }
    }
}

impl CheckEvaluator for BatchEvaluator<'_> {
    fn evaluate(&mut self, id: &EvaluatorId, args: &DataMap) -> Result<Evaluation, EvaluatorError> {
        let key = (id.clone(), ExactCheckArgs(args.clone()));
        if let Some(found) = self.memo.get(&key) {
            return Ok(found.clone());
        }
        let found = self.inner.evaluate(id, args)?;
        self.memo.insert(key, found.clone());
        Ok(found)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Plugins {
    Call,
    Recorded,
}

pub(super) struct Selector<'e> {
    pub validators: &'e ValidatorRegistry,
    pub evaluators: &'e mut dyn CheckEvaluator,
    pub plugins: Plugins,
}

#[derive(Debug, Error)]
pub(super) enum SelectError {
    #[error("no exit of deciding state {state} holds")]
    NoDecision { case_id: CaseId, state: StateName },
    #[error("steps {steps:?} hold together")]
    Ambiguous {
        case_id: CaseId,
        steps: Vec<StepName>,
    },
    #[error("invalid args for {check}: {message}")]
    InvalidCheckArgs { check: CheckId, message: String },
    #[error("evaluator for {check} failed: {reason}")]
    EvaluatorFailed { check: CheckId, reason: String },
}

impl From<SelectError> for EngineError {
    fn from(err: SelectError) -> Self {
        match err {
            SelectError::NoDecision { case_id, state } => Self::NoDecision {
                case_id: case_id.as_str().to_owned(),
                state: state.as_str().to_owned(),
            },
            SelectError::Ambiguous { case_id, steps } => Self::AmbiguousStep {
                case_id: case_id.as_str().to_owned(),
                steps: steps.iter().map(|s| s.as_str().to_owned()).collect(),
            },
            SelectError::InvalidCheckArgs { check, message } => Self::InvalidCheckArgs {
                check: check.as_str().to_owned(),
                message,
            },
            SelectError::EvaluatorFailed { check, reason } => Self::EvaluatorFailed {
                check: check.as_str().to_owned(),
                reason,
            },
        }
    }
}

type RawComputed<'a> = (&'a CheckId, &'a BTreeMap<String, ArgValue>);

fn collect_computed<'a>(needs: &'a [NeedSpec], out: &mut Vec<RawComputed<'a>>) {
    for need in needs {
        match need {
            NeedSpec::Check { check, args } => out.push((check, args)),
            NeedSpec::Any { of } => collect_computed(of, out),
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn resolve_computed<'a>(
    spec: &'a CasesSpec,
    rec: &CaseRecord,
    step: &'a StepSpec,
) -> Vec<ResolvedComputed<'a>> {
    let mut raw = Vec::new();
    collect_computed(&step.needs, &mut raw);
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for (check, args) in raw {
        let Some(decl) = spec.checks().get(check) else {
            continue;
        };
        let CheckKind::Computed(evaluator) = &decl.kind else {
            continue;
        };
        let Some(args) = resolve_args(args, &rec.snapshot.data) else {
            continue;
        };
        if seen.insert((check, ExactCheckArgs(args.clone()))) {
            out.push(ResolvedComputed {
                check,
                evaluator,
                input: &decl.input_schema,
                args,
            });
        }
    }
    out
}

fn holds_key(rc: &ResolvedComputed<'_>) -> (CheckId, ExactCheckArgs) {
    (rc.check.clone(), ExactCheckArgs(rc.args.clone()))
}

pub(super) fn evaluate_step_computed(
    (spec, table): (&CasesSpec, &CaseTable),
    case_id: &CaseId,
    step: &StepSpec,
    sel: &mut Selector<'_>,
) -> Result<Option<Evaluated>, SelectError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(None);
    };
    let resolved = resolve_computed(spec, rec, step);
    evaluate_resolved(spec, case_id, resolved, sel).map(Some)
}

fn evaluate_resolved(
    spec: &CasesSpec,
    case_id: &CaseId,
    resolved: Vec<ResolvedComputed<'_>>,
    sel: &mut Selector<'_>,
) -> Result<Evaluated, SelectError> {
    let mut out = Evaluated::default();
    for rc in resolved {
        if sel.plugins == Plugins::Recorded && matches!(rc.evaluator, EvaluatorId::Plugin(_)) {
            continue;
        }
        let errs = validate_data_map(rc.input, &rc.args, spec.schemas(), sel.validators);
        if !errs.is_empty() {
            return Err(SelectError::InvalidCheckArgs {
                check: rc.check.clone(),
                message: join_display(errs),
            });
        }
        let failed = |reason: String| SelectError::EvaluatorFailed {
            check: rc.check.clone(),
            reason,
        };
        let evaluation = sel
            .evaluators
            .evaluate(rc.evaluator, &rc.args)
            .map_err(|err| failed(err.to_string()))?;
        let method = CheckMethod::Computed {
            evaluator: rc.evaluator.clone(),
            args_digest: args_digest(&rc.args).map_err(|err| failed(err.to_string()))?,
        };
        out.holds.insert(holds_key(&rc), evaluation.holds());
        out.facts.push(Fact::CheckObserved {
            case_id: case_id.clone(),
            check: rc.check.clone(),
            args: rc.args,
            ok: evaluation.holds(),
            hint: evaluation.evidence().map(|e| e.as_str().to_owned()),
            method,
        });
    }
    Ok(out)
}

fn holding_steps<'a>(
    table: &CaseTable,
    (spec, proto): (&'a CasesSpec, &'a ProtocolSpec),
    (case_id, rec): (&CaseId, &CaseRecord),
    sel: &mut Selector<'_>,
) -> Result<Vec<Candidate<'a>>, SelectError> {
    let mut out = Vec::new();
    for step in proto.steps.iter().filter(|s| s.from == rec.snapshot.state) {
        let resolved = resolve_computed(spec, rec, step);
        let holds = |overlay| step_needs_hold((proto, step), table, case_id, overlay);
        let assumed: ComputedHolds = resolved.iter().map(|rc| (holds_key(rc), true)).collect();
        if !holds((!assumed.is_empty()).then_some(&assumed)) {
            continue;
        }
        let evaluated = evaluate_resolved(spec, case_id, resolved, sel)?;
        if holds(Some(&evaluated.holds)) {
            out.push(Candidate {
                step,
                facts: evaluated.facts,
            });
        }
    }
    Ok(out)
}

pub(super) fn select_step<'a>(
    table: &CaseTable,
    (spec, proto): (&'a CasesSpec, &'a ProtocolSpec),
    case_id: &CaseId,
    sel: &mut Selector<'_>,
) -> Result<Option<Candidate<'a>>, SelectError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(None);
    };
    if rec.snapshot.phase != CasePhase::Open {
        return Ok(None);
    }
    let state = &rec.snapshot.state;
    let holding = holding_steps(table, (spec, proto), (case_id, rec), sel)?;
    let blocked = |step: &StepSpec| step_blocked(proto, step, table, case_id);
    let ambiguous = |cs: &[Candidate<'_>]| SelectError::Ambiguous {
        case_id: case_id.clone(),
        steps: cs.iter().map(|c| c.step.name.clone()).collect(),
    };
    let deciding = table.batch_entered.contains(case_id) && proto.deciding_states.contains(state);
    if deciding {
        let exit_blocked = sel.plugins == Plugins::Recorded
            && proto.steps.iter().any(|s| &s.from == state && blocked(s));
        match holding.len() {
            0 if !exit_blocked => {
                return Err(SelectError::NoDecision {
                    case_id: case_id.clone(),
                    state: state.clone(),
                });
            }
            0 | 1 => {}
            _ => return Err(ambiguous(&holding)),
        }
    }
    let enabled: Vec<Candidate<'a>> = holding.into_iter().filter(|c| !blocked(c.step)).collect();
    if !deciding && enabled.len() > 1 && enabled.iter().any(|c| !c.facts.is_empty()) {
        return Err(ambiguous(&enabled));
    }
    Ok(enabled.into_iter().next())
}

pub(super) fn verify_check_method(
    spec: &CasesSpec,
    (case_id, check, args, ok): (&CaseId, &CheckId, &DataMap, bool),
    method: &CheckMethod,
    evaluators: &mut dyn CheckEvaluator,
) -> Result<(), ReplayError> {
    let bad = |reason: &str| ReplayError::InvalidCheckMethod {
        case_id: case_id.as_str().to_owned(),
        check: check.as_str().to_owned(),
        reason: reason.to_owned(),
    };
    let declared = spec.checks().get(check).map(|decl| &decl.kind);
    let (
        Some(CheckKind::Computed(declared)),
        CheckMethod::Computed {
            evaluator,
            args_digest: digest,
        },
    ) = (declared, method)
    else {
        return match (declared, method) {
            (Some(CheckKind::Observed), CheckMethod::Observed) => Ok(()),
            _ => Err(bad("method disagrees with the declared check kind")),
        };
    };
    let expected = args_digest(args).map_err(|err| bad(&err.to_string()))?;
    if declared != evaluator || &expected != digest {
        return Err(bad("evaluator or args_digest disagrees with the check"));
    }
    if let EvaluatorId::Std(_) = evaluator {
        let again = evaluators
            .evaluate(evaluator, args)
            .map_err(|err| bad(&err.to_string()))?;
        if again.holds() != ok {
            return Err(bad(&format!(
                "recorded ok={ok}, {evaluator} gives {}",
                again.holds()
            )));
        }
    }
    Ok(())
}
