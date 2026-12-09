use super::engine_errors::EngineError;
use super::needs::{ComputedOverlay, PeerEval, PossibleComputed, step_blocked, step_needs_hold};
use super::table_apply::{join_display, resolve_args};
use super::{CasePhase, CaseRecord, CaseTable, ComputedHolds, ExactCheckArgs, ReplayError, Seams};
use crate::protocol::{
    ArgValue, CaseId, CasesHash, CasesSpec, CheckId, CheckKind, DataMap, EvaluatorId, NeedSpec,
    NonEmptyString, ProtocolSpec, SchemaName, StateName, StepName, StepSpec, ValidatorRegistry,
    validate_data_map,
};
use crate::trail::{CheckMethod, Entry, Fact};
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
    pub missing_plugins: bool,
}

pub(super) struct Candidate<'a> {
    pub step: &'a StepSpec,
    pub facts: Vec<Fact>,
}

pub(super) struct Decision<'a> {
    pub step: Option<&'a StepSpec>,
    pub facts: Vec<Fact>,
}

impl<'a> Decision<'a> {
    fn take(c: Candidate<'a>) -> Self {
        Self {
            step: Some(c.step),
            facts: c.facts,
        }
    }

    const fn stay(facts: Vec<Fact>) -> Self {
        Self { step: None, facts }
    }
}

pub(super) type Memo = BTreeMap<(EvaluatorId, ExactCheckArgs), Evaluation>;

pub(super) type CaseSeams<'a> = (&'a ValidatorRegistry, &'a mut dyn CaseEvaluator);

pub(super) trait CaseEvaluator {
    fn evaluate_case(
        &mut self,
        id: &EvaluatorId,
        args: &DataMap,
    ) -> Result<Option<Evaluation>, EvaluatorError>;
}

pub(super) struct LiveEvaluator<'e>(pub &'e mut dyn CheckEvaluator);

impl CaseEvaluator for LiveEvaluator<'_> {
    fn evaluate_case(
        &mut self,
        id: &EvaluatorId,
        args: &DataMap,
    ) -> Result<Option<Evaluation>, EvaluatorError> {
        self.0.evaluate(id, args).map(Some)
    }
}

pub(super) struct BatchEvaluator<'e> {
    inner: &'e mut dyn CaseEvaluator,
    memo: &'e mut Memo,
}

impl<'e> BatchEvaluator<'e> {
    pub(super) fn new(inner: &'e mut dyn CaseEvaluator, memo: &'e mut Memo) -> Self {
        Self { inner, memo }
    }
}

impl CaseEvaluator for BatchEvaluator<'_> {
    fn evaluate_case(
        &mut self,
        id: &EvaluatorId,
        args: &DataMap,
    ) -> Result<Option<Evaluation>, EvaluatorError> {
        let key = (id.clone(), ExactCheckArgs(args.clone()));
        if let Some(found) = self.memo.get(&key) {
            return Ok(Some(found.clone()));
        }
        let Some(found) = self.inner.evaluate_case(id, args)? else {
            return Ok(None);
        };
        self.memo.insert(key, found.clone());
        Ok(Some(found))
    }
}

pub(super) struct RecordedPlugins<'e>(pub &'e mut dyn CheckEvaluator);

impl CaseEvaluator for RecordedPlugins<'_> {
    fn evaluate_case(
        &mut self,
        id: &EvaluatorId,
        args: &DataMap,
    ) -> Result<Option<Evaluation>, EvaluatorError> {
        match id {
            EvaluatorId::Std(_) => self.0.evaluate(id, args).map(Some),
            EvaluatorId::Plugin(_) => Ok(None),
        }
    }
}

pub(super) fn recorded_answers(batch: &[Entry]) -> Result<Memo, ReplayError> {
    let mut memo = Memo::new();
    for entry in batch {
        let Fact::CheckObserved {
            case_id,
            check,
            args,
            ok,
            hint,
            method:
                CheckMethod::Computed {
                    evaluator: evaluator @ EvaluatorId::Plugin(_),
                },
            ..
        } = entry.fact()
        else {
            continue;
        };
        let evidence = hint.clone().and_then(|h| NonEmptyString::new(h).ok());
        let answer = if *ok {
            Evaluation::pass(evidence)
        } else {
            Evaluation::fail(evidence)
        };
        let key = (evaluator.clone(), ExactCheckArgs(args.clone()));
        if memo.get(&key).is_some_and(|known| known != &answer) {
            return Err(ReplayError::ConflictingCheckAnswer {
                case_id: case_id.as_str().to_owned(),
                check: check.as_str().to_owned(),
            });
        }
        memo.insert(key, answer);
    }
    Ok(memo)
}

pub(super) struct Selector<'e> {
    pub validators: &'e ValidatorRegistry,
    pub evaluators: &'e mut dyn CaseEvaluator,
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
            NeedSpec::Check { check, args, .. } => out.push((check, args)),
            NeedSpec::Any { of } => collect_computed(of, out),
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::CasesEnded { .. }
            | NeedSpec::Parent(_)
            | NeedSpec::Slot { .. }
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
        let Some(args) = resolve_args(args, &rec.snapshot.id, &rec.snapshot.data) else {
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

fn possible_keys(resolved: &[ResolvedComputed<'_>]) -> PossibleComputed {
    resolved.iter().map(holds_key).collect()
}

pub(super) fn possible_computed(
    spec: &CasesSpec,
    rec: &CaseRecord,
    step: &StepSpec,
) -> PossibleComputed {
    possible_keys(&resolve_computed(spec, rec, step))
}

pub(super) fn eval_std_computed(
    (validators, evaluators): Seams<'_>,
    spec: &CasesSpec,
    rec: &CaseRecord,
    needs: &[NeedSpec],
) -> ComputedHolds {
    let mut raw = Vec::new();
    collect_computed(needs, &mut raw);
    let mut seen = BTreeSet::new();
    let mut holds = ComputedHolds::new();
    for (check, args) in raw {
        let Some(decl) = spec.checks().get(check) else {
            continue;
        };
        let CheckKind::Computed(evaluator @ EvaluatorId::Std(_)) = &decl.kind else {
            continue;
        };
        let Some(resolved) = resolve_args(args, &rec.snapshot.id, &rec.snapshot.data) else {
            continue;
        };
        let key = (check.clone(), ExactCheckArgs(resolved.clone()));
        if !seen.insert(key.clone()) {
            continue;
        }
        if !validate_data_map(&decl.input_schema, &resolved, spec.schemas(), validators).is_empty()
        {
            continue;
        }
        if let Ok(evaluation) = evaluators.evaluate(evaluator, &resolved) {
            holds.insert(key, evaluation.holds());
        }
    }
    holds
}

pub(super) fn std_computed_refusal(
    (validators, evaluators): Seams<'_>,
    spec: &CasesSpec,
    rec: &CaseRecord,
    step: &StepSpec,
) -> Option<EngineError> {
    let mut plugins = RecordedPlugins(evaluators);
    let mut sel = Selector {
        validators,
        evaluators: &mut plugins,
    };
    let resolved = resolve_computed(spec, rec, step);
    let evaluated = evaluate_resolved(spec, rec.snapshot.id(), resolved, &mut sel);
    evaluated.err().map(EngineError::from)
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
        let maybe_eval = sel
            .evaluators
            .evaluate_case(rc.evaluator, &rc.args)
            .map_err(|err| failed(err.to_string()))?;
        let Some(evaluation) = maybe_eval else {
            out.missing_plugins = true;
            continue;
        };
        let method = CheckMethod::Computed {
            evaluator: rc.evaluator.clone(),
        };
        out.holds.insert(holds_key(&rc), evaluation.holds());
        out.facts.push(Fact::CheckObserved {
            case_id: case_id.clone(),
            check: rc.check.clone(),
            args: rc.args,
            ok: evaluation.holds(),
            hint: evaluation.evidence().map(|e| e.as_str().to_owned()),
            evidence: None,
            method,
        });
    }
    Ok(out)
}

fn holding_steps<'a>(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (spec, proto): (&'a CasesSpec, &'a ProtocolSpec),
    (case_id, rec): (&CaseId, &CaseRecord),
    sel: &mut Selector<'_>,
) -> Result<Vec<Candidate<'a>>, SelectError> {
    let mut out = Vec::new();
    for step in proto.steps.iter().filter(|s| s.from == rec.snapshot.state) {
        let resolved = resolve_computed(spec, rec, step);
        let possible = possible_keys(&resolved);
        let preflight = (!possible.is_empty()).then_some(ComputedOverlay::Possible(&possible));
        let mut eval = PeerEval::Case(sel.validators, sel.evaluators);
        if !step_needs_hold(
            (artifacts, table),
            (proto, step),
            case_id,
            preflight,
            &mut eval,
        ) {
            continue;
        }
        let evaluated = evaluate_resolved(spec, case_id, resolved, sel)?;
        let mut eval = PeerEval::Case(sel.validators, sel.evaluators);
        if step_needs_hold(
            (artifacts, table),
            (proto, step),
            case_id,
            Some(ComputedOverlay::Evaluated(&evaluated.holds)),
            &mut eval,
        ) {
            out.push(Candidate {
                step,
                facts: evaluated.facts,
            });
        }
    }
    Ok(out)
}

pub(super) fn select_step<'a>(
    artifacts: &BTreeMap<CasesHash, CasesSpec>,
    table: &CaseTable,
    (spec, proto): (&'a CasesSpec, &'a ProtocolSpec),
    case_id: &CaseId,
    sel: &mut Selector<'_>,
) -> Result<Decision<'a>, SelectError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(Decision::stay(Vec::new()));
    };
    if rec.snapshot.phase != CasePhase::Open {
        return Ok(Decision::stay(Vec::new()));
    }
    let state = &rec.snapshot.state;
    let holding = holding_steps(artifacts, table, (spec, proto), (case_id, rec), sel)?;
    let ambiguous = |cs: &[Candidate<'_>]| SelectError::Ambiguous {
        case_id: case_id.clone(),
        steps: cs.iter().map(|c| c.step.name.clone()).collect(),
    };
    let deciding = table.batch_entered.contains(case_id) && proto.deciding_states.contains(state);
    if deciding && holding.len() > 1 {
        return Err(ambiguous(&holding));
    }
    let (blocked, mut enabled): (Vec<_>, Vec<_>) = holding
        .into_iter()
        .partition(|c| step_blocked(proto, c.step, table, case_id));
    if deciding {
        return match (enabled.pop(), blocked.into_iter().next()) {
            (Some(taken), _) => Ok(Decision::take(taken)),
            (None, Some(held)) => Ok(Decision::stay(held.facts)),
            (None, None) => Err(SelectError::NoDecision {
                case_id: case_id.clone(),
                state: state.clone(),
            }),
        };
    }
    if enabled.len() > 1 && enabled.iter().any(|c| !c.facts.is_empty()) {
        return Err(ambiguous(&enabled));
    }
    Ok(enabled
        .into_iter()
        .next()
        .map_or_else(|| Decision::stay(Vec::new()), Decision::take))
}

pub(super) fn verify_check_method(
    spec: &CasesSpec,
    (case_id, check, args, ok): (&CaseId, &CheckId, &DataMap, bool),
    method: &CheckMethod,
    evaluators: &mut dyn CaseEvaluator,
) -> Result<(), ReplayError> {
    let bad = |reason: &str| ReplayError::InvalidCheckMethod {
        case_id: case_id.as_str().to_owned(),
        check: check.as_str().to_owned(),
        reason: reason.to_owned(),
    };
    let declared = spec.checks().get(check).map(|decl| &decl.kind);
    let (Some(CheckKind::Computed(declared)), CheckMethod::Computed { evaluator }) =
        (declared, method)
    else {
        return match (declared, method) {
            (Some(CheckKind::Observed), CheckMethod::Observed) => Ok(()),
            _ => Err(bad("method disagrees with the declared check kind")),
        };
    };
    if declared != evaluator {
        return Err(bad("evaluator disagrees with the check"));
    }
    if let EvaluatorId::Std(_) = evaluator {
        let Some(again) = evaluators
            .evaluate_case(evaluator, args)
            .map_err(|err| bad(&err.to_string()))?
        else {
            return Err(bad("std evaluator returned no answer"));
        };
        if again.holds() != ok {
            return Err(bad(&format!(
                "recorded ok={ok}, {evaluator} gives {}",
                again.holds()
            )));
        }
    }
    Ok(())
}
