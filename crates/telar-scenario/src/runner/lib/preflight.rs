use crate::loader::{LoadedScenario, ScenarioInput, ScenarioStep, StepExpect, ValidationIssue};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::protocol::DataMap;
use telar_core::protocol::{
    ArgValue, CasesSpec, CheckKind, EffectSpec, ManagedFieldSource, Namespace, NeedSpec,
    ProtocolName, ProtocolSpec, RecordDataSource, TypeSchema, ValidatorRegistry,
};
use telar_core::world::{CheckEvaluator, EvaluatorRegistry};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedFeature {
    pub path: String,
    pub feature: String,
    pub reason: String,
}

impl UnsupportedFeature {
    #[must_use]
    pub fn new(
        path: impl Into<String>,
        feature: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            feature: feature.into(),
            reason: reason.into(),
        }
    }
}

#[must_use]
pub fn preflight(
    scenario: &LoadedScenario,
    (validators, evaluators): (&ValidatorRegistry, &EvaluatorRegistry),
    plugin_namespaces: &BTreeSet<Namespace>,
) -> Vec<UnsupportedFeature> {
    let mut out = Vec::new();
    preflight_spec(scenario.spec.cases(), (validators, evaluators), &mut out);
    if scenario.config.is_some() && plugin_namespaces.is_empty() {
        out.push(UnsupportedFeature::new(
            "config",
            "scenario.config",
            "installation config requires at least one configured --plugin",
        ));
    }
    for notice in &scenario.world.unsupported_fields {
        out.push(UnsupportedFeature::new(
            notice.path.clone(),
            notice.feature.clone(),
            notice.reason.clone(),
        ));
    }
    for (idx, step) in scenario.steps.iter().enumerate() {
        preflight_step(idx, step, plugin_namespaces, &mut out);
    }
    out
}

#[must_use]
pub fn admit_check_literals(
    cases: &CasesSpec,
    evaluators: &EvaluatorRegistry,
) -> Vec<ValidationIssue> {
    let mut out = Vec::new();
    for (pname, proto) in cases.protocols() {
        for (idx, step) in proto.steps.iter().enumerate() {
            let base = format!("spec.protocols.{pname}.steps[{idx}].needs");
            admit_need_literals((cases, evaluators), &step.needs, &base, &mut out);
        }
    }
    out
}

fn admit_need_literals(
    (cases, evaluators): (&CasesSpec, &EvaluatorRegistry),
    needs: &[NeedSpec],
    base: &str,
    out: &mut Vec<ValidationIssue>,
) {
    for (idx, need) in needs.iter().enumerate() {
        let npath = format!("{base}[{idx}]");
        match need {
            NeedSpec::Check { check, args } => {
                let Some(CheckKind::Computed(evaluator)) =
                    cases.checks().get(check).map(|d| &d.kind)
                else {
                    continue;
                };
                let literals: DataMap = args
                    .iter()
                    .filter_map(|(k, a)| match a {
                        ArgValue::Literal(v) => Some((k.clone(), v.clone())),
                        ArgValue::Field(_)
                        | ArgValue::Answer(_)
                        | ArgValue::Seat(_)
                        | ArgValue::Cause(_) => None,
                    })
                    .collect();
                if let Err(message) = evaluators.admit_literals(evaluator, &literals) {
                    out.push(ValidationIssue::new(&format!("{npath}.args"), message));
                }
            }
            NeedSpec::Any { of } => {
                admit_need_literals((cases, evaluators), of, &format!("{npath}.of"), out);
            }
            NeedSpec::Answer { .. }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn preflight_spec(
    cases: &CasesSpec,
    (validators, evaluators): (&ValidatorRegistry, &EvaluatorRegistry),
    out: &mut Vec<UnsupportedFeature>,
) {
    for (name, schema) in cases.schemas() {
        collect_unregistered_validators(schema, &format!("spec.schemas.{name}"), validators, out);
    }
    for (check_id, decl) in cases.checks() {
        if let CheckKind::Computed(evaluator) = &decl.kind
            && !evaluators.contains(evaluator)
        {
            out.push(UnsupportedFeature::new(
                format!("spec.checks.{check_id}.evaluator"),
                "check.computed",
                format!("computed check {check_id}: evaluator {evaluator} is not registered"),
            ));
        }
    }
    for action_id in cases.actions().keys() {
        out.push(UnsupportedFeature::new(
            format!("spec.actions.{action_id}"),
            "spec.actions",
            "action execution, class, revert, and release are outside T5a",
        ));
    }
    for (pname, proto) in cases.protocols() {
        preflight_protocol(pname, proto, out);
    }
}

fn preflight_protocol(
    pname: &ProtocolName,
    proto: &ProtocolSpec,
    out: &mut Vec<UnsupportedFeature>,
) {
    for (field, policy) in &proto.engine_managed_fields {
        if matches!(policy.source, ManagedFieldSource::DigestOf(_)) {
            out.push(UnsupportedFeature::new(
                format!("spec.protocols.{pname}.engineManagedFields.{field}.digestOf"),
                "engine-managed-field.digest-of",
                format!("digestOf field {field} is not yet supported"),
            ));
        }
    }
    for (idx, step) in proto.steps.iter().enumerate() {
        let base = format!("spec.protocols.{pname}.steps[{idx}]");
        preflight_needs(&step.needs, &format!("{base}.needs"), out);
        preflight_effects(&step.then, &format!("{base}.then"), out);
    }
}

fn preflight_needs(needs: &[NeedSpec], base: &str, out: &mut Vec<UnsupportedFeature>) {
    for (idx, need) in needs.iter().enumerate() {
        let npath = format!("{base}[{idx}]");
        match need {
            NeedSpec::Check { args, .. } => preflight_check_args(args, &npath, out),
            NeedSpec::Any { of } => preflight_needs(of, &format!("{npath}.of"), out),
            NeedSpec::Answer {
                seat_label: Some(_),
                ..
            } => out.push(UnsupportedFeature::new(
                format!("{npath}.seatLabel"),
                "need.answer.seat-label",
                "seatLabel is not yet supported",
            )),
            NeedSpec::Answer {
                seat_label: None, ..
            }
            | NeedSpec::Authorization(_)
            | NeedSpec::Children { .. }
            | NeedSpec::Message { .. }
            | NeedSpec::BoundReached { .. } => {}
        }
    }
}

fn preflight_check_args(
    args: &BTreeMap<String, ArgValue>,
    npath: &str,
    out: &mut Vec<UnsupportedFeature>,
) {
    for (arg_name, arg_val) in args {
        if matches!(arg_val, ArgValue::Answer(_)) {
            out.push(UnsupportedFeature::new(
                format!("{npath}.args.{arg_name}"),
                "need.check.answer-arg",
                "answer-derived check arguments ($answer) are not yet supported",
            ));
        }
    }
}

fn preflight_effects(effects: &[EffectSpec], base: &str, out: &mut Vec<UnsupportedFeature>) {
    for (idx, effect) in effects.iter().enumerate() {
        let epath = format!("{base}[{idx}]");
        if matches!(effect, EffectSpec::CallAction { .. }) {
            out.push(UnsupportedFeature::new(
                epath.clone(),
                "effect.call-action",
                "effect.call-action is outside T5a",
            ));
        }
        preflight_effect_args(effect, &epath, out);
    }
}

fn preflight_effect_args(effect: &EffectSpec, epath: &str, out: &mut Vec<UnsupportedFeature>) {
    match effect {
        EffectSpec::RecordData { source, .. } => match source {
            RecordDataSource::FromAnswerField(_) => {}
            RecordDataSource::Value(arg) => preflight_arg(arg, &format!("{epath}.value"), out),
            RecordDataSource::ValueMap(map) => {
                preflight_arg_map(map, &format!("{epath}.valueMap"), out);
            }
        },
        EffectSpec::OpenChild { data_map, .. } => {
            preflight_arg_map(data_map, &format!("{epath}.dataMap"), out);
        }
        EffectSpec::EmitMessage { payload_map, .. } => {
            preflight_arg_map(payload_map, &format!("{epath}.payloadMap"), out);
        }
        EffectSpec::CallAction { args, .. } => {
            preflight_arg_map(args, &format!("{epath}.args"), out);
        }
    }
}

fn preflight_arg_map(
    args: &BTreeMap<String, ArgValue>,
    base: &str,
    out: &mut Vec<UnsupportedFeature>,
) {
    for (name, arg) in args {
        preflight_arg(arg, &format!("{base}.{name}"), out);
    }
}

fn preflight_arg(arg: &ArgValue, path: &str, out: &mut Vec<UnsupportedFeature>) {
    let feature = match arg {
        ArgValue::Seat(_) => "effect.arg.seat",
        ArgValue::Cause(_) => "effect.arg.cause",
        ArgValue::Field(_) | ArgValue::Answer(_) | ArgValue::Literal(_) => return,
    };
    out.push(UnsupportedFeature::new(
        path,
        feature,
        "$seat and $cause are not yet supported",
    ));
}

fn collect_unregistered_validators(
    schema: &TypeSchema,
    path: &str,
    validators: &ValidatorRegistry,
    out: &mut Vec<UnsupportedFeature>,
) {
    match schema {
        TypeSchema::Struct { fields, validator } => {
            if let Some(id) = validator
                && !validators.contains(id)
            {
                out.push(UnsupportedFeature::new(
                    format!("{path}.validator"),
                    format!("validator:{id}"),
                    format!("validator {id} is not registered"),
                ));
            }
            for (fname, fschema) in fields {
                collect_unregistered_validators(
                    fschema.schema(),
                    &format!("{path}.fields.{fname}.schema"),
                    validators,
                    out,
                );
            }
        }
        TypeSchema::Array { item, .. } => {
            collect_unregistered_validators(item, &format!("{path}.item"), validators, out);
        }
        TypeSchema::Union { variants, .. } => {
            for (vname, vschema) in variants {
                collect_unregistered_validators(
                    vschema,
                    &format!("{path}.variants.{vname}"),
                    validators,
                    out,
                );
            }
        }
        TypeSchema::String { .. }
        | TypeSchema::Number { .. }
        | TypeSchema::Boolean { .. }
        | TypeSchema::Literal(_)
        | TypeSchema::Enum { .. }
        | TypeSchema::Ref(_) => {}
    }
}

fn preflight_step(
    idx: usize,
    step: &ScenarioStep,
    plugin_namespaces: &BTreeSet<Namespace>,
    out: &mut Vec<UnsupportedFeature>,
) {
    let base = format!("steps[{idx}]");
    match &step.input {
        ScenarioInput::Extension { kind, .. } => {
            if !plugin_namespaces.contains(kind.namespace()) {
                out.push(UnsupportedFeature::new(
                    format!("{base}.input.kind"),
                    format!("input.{kind}"),
                    format!("input kind {kind:?} requires --plugin {}", kind.namespace()),
                ));
            }
        }
        ScenarioInput::Unsupported { kind } => {
            out.push(UnsupportedFeature::new(
                format!("{base}.input.kind"),
                format!("input.{kind}"),
                format!("input kind {kind:?} is outside T5a"),
            ));
        }
        ScenarioInput::Open { .. }
        | ScenarioInput::BindSeat { .. }
        | ScenarioInput::CloseSeat { .. }
        | ScenarioInput::RoleAvailability { .. }
        | ScenarioInput::Answer { .. }
        | ScenarioInput::Message { .. }
        | ScenarioInput::CheckEvent { .. }
        | ScenarioInput::ClockAt(_)
        | ScenarioInput::ClockAdvanceMs(_)
        | ScenarioInput::Cancel { .. } => {}
    }
    if let Some(expect) = &step.expect {
        preflight_step_expect(&base, expect, plugin_namespaces, out);
    }
}

fn preflight_step_expect(
    base: &str,
    expect: &StepExpect,
    plugin_namespaces: &BTreeSet<Namespace>,
    out: &mut Vec<UnsupportedFeature>,
) {
    for field in &expect.unsupported_fields {
        out.push(UnsupportedFeature::new(
            format!("{base}.expect.{field}"),
            format!("expect.{field}"),
            format!("expect.{field} is outside T5a"),
        ));
    }
    for key in expect.extensions.keys() {
        if !plugin_namespaces.contains(key.namespace()) {
            out.push(UnsupportedFeature::new(
                format!("{base}.expect.extensions.{key}"),
                format!("expect.extensions.{key}"),
                format!(
                    "extension expectation {key:?} requires --plugin {}",
                    key.namespace()
                ),
            ));
        }
    }
    if expect.world.as_ref().is_some_and(|w| w.has_calls) {
        out.push(UnsupportedFeature::new(
            format!("{base}.expect.world.calls"),
            "expect.world.calls",
            "world action calls are outside T5a",
        ));
    }
}
