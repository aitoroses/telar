use super::engine::{Engine, EngineError};
use super::steps::step_needs_hold;
use super::{
    CaseRecord, CaseTable, ComputedHolds, ExactCheckArgs, ReplayError, join_display, resolve_args,
};
use crate::protocol::{
    ArgValue, CaseId, CasesSpec, CheckId, CheckKind, DataMap, EvaluatorId, NeedSpec, ProtocolSpec,
    SchemaName, StepSpec, validate_data_map,
};
use crate::trail::{CheckMethod, Fact, TrailStore, args_digest};
use crate::world::{CheckEvaluator, Clock};
use std::collections::BTreeMap;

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
) -> Option<Vec<ResolvedComputed<'a>>> {
    let mut raw = Vec::new();
    collect_computed(&step.needs, &mut raw);
    let mut out = Vec::new();
    for (check, args) in raw {
        let decl = spec.checks().get(check)?;
        let CheckKind::Computed(evaluator) = &decl.kind else {
            continue;
        };
        out.push(ResolvedComputed {
            check,
            evaluator,
            input: &decl.input_schema,
            args: resolve_args(args, &rec.snapshot.data)?,
        });
    }
    Some(out)
}

fn holds_key(rc: &ResolvedComputed<'_>) -> (CheckId, ExactCheckArgs) {
    (rc.check.clone(), ExactCheckArgs(rc.args.clone()))
}

pub(super) fn evaluate_step_computed<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    case_id: &CaseId,
    step: &StepSpec,
) -> Result<Option<Evaluated>, EngineError> {
    let spec = engine.spec_cases();
    let Some(rec) = engine.reducer().table().cases.get(case_id) else {
        return Ok(None);
    };
    let Some(resolved) = resolve_computed(spec, rec, step) else {
        return Ok(None);
    };
    evaluate_resolved(engine, spec, case_id, resolved).map(Some)
}

fn evaluate_resolved<S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    spec: &CasesSpec,
    case_id: &CaseId,
    resolved: Vec<ResolvedComputed<'_>>,
) -> Result<Evaluated, EngineError> {
    let mut out = Evaluated::default();
    for rc in resolved {
        let errs = validate_data_map(rc.input, &rc.args, spec.schemas(), engine.validators());
        if !errs.is_empty() {
            return Err(EngineError::InvalidCheckArgs {
                check: rc.check.as_str().to_owned(),
                message: join_display(errs),
            });
        }
        let failed = |reason: String| EngineError::EvaluatorFailed {
            check: rc.check.as_str().to_owned(),
            reason,
        };
        let evaluation = (engine.evaluators().borrow_mut())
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

pub(super) fn holding_steps<'a, S: TrailStore, C: Clock>(
    engine: &Engine<S, C>,
    table: &CaseTable,
    (spec, proto): (&'a CasesSpec, &'a ProtocolSpec),
    case_id: &CaseId,
) -> Result<Vec<Candidate<'a>>, EngineError> {
    let Some(rec) = table.cases.get(case_id) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for step in proto.steps.iter().filter(|s| s.from == rec.snapshot.state) {
        let Some(resolved) = resolve_computed(spec, rec, step) else {
            continue;
        };
        let holds = |overlay| step_needs_hold((proto, step), table, case_id, overlay);
        let assumed: ComputedHolds = resolved.iter().map(|rc| (holds_key(rc), true)).collect();
        if !holds((!assumed.is_empty()).then_some(&assumed)) {
            continue;
        }
        let evaluated = evaluate_resolved(engine, spec, case_id, resolved)?;
        if holds(Some(&evaluated.holds)) {
            out.push(Candidate {
                step,
                facts: evaluated.facts,
            });
        }
    }
    Ok(out)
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
