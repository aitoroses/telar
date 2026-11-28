use crate::loader::{LoadedScenario, ScenarioInput, ScenarioStep, StepExpect};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::protocol::{
    ArgValue, CasesSpec, EffectSpec, Namespace, NeedSpec, ProtocolName, ProtocolSpec, TypeSchema,
    ValidatorRegistry,
};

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
    validators: &ValidatorRegistry,
    plugin_namespaces: &BTreeSet<Namespace>,
) -> Vec<UnsupportedFeature> {
    let mut out = Vec::new();
    preflight_spec(scenario.spec.cases(), validators, &mut out);
    if scenario.config.is_some() && plugin_namespaces.is_empty() {
        out.push(UnsupportedFeature::new(
            "config",
            "scenario.config",
            "installation config requires at least one configured --plugin",
        ));
    }
    if !scenario.world.seats.is_empty() {
        out.push(UnsupportedFeature::new(
            "world.seats",
            "world.seats",
            "scripted world.seats execution is wired in the next PR",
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

fn preflight_spec(
    cases: &CasesSpec,
    validators: &ValidatorRegistry,
    out: &mut Vec<UnsupportedFeature>,
) {
    for (name, schema) in cases.schemas() {
        collect_unregistered_validators(schema, &format!("spec.schemas.{name}"), validators, out);
    }
    for action_id in cases.actions().keys() {
        out.push(UnsupportedFeature::new(
            format!("spec.actions.{action_id}"),
            "spec.actions",
            "action execution, class, revert, and release are outside T2",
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
    preflight_protocol_fields(pname, proto, out);
    for (idx, step) in proto.steps.iter().enumerate() {
        let base = format!("spec.protocols.{pname}.steps[{idx}]");
        if step.bound.is_some() {
            out.push(UnsupportedFeature::new(
                format!("{base}.bound"),
                "step.bound",
                "bound limit handling is outside T2 (belongs to T5a)",
            ));
        }
        preflight_needs(&step.needs, &format!("{base}.needs"), out);
        preflight_effects(&step.then, &format!("{base}.then"), out);
    }
}

fn preflight_protocol_fields(
    pname: &ProtocolName,
    proto: &ProtocolSpec,
    out: &mut Vec<UnsupportedFeature>,
) {
    let flags = [
        (proto.open_data.is_some(), "openData", "protocol.openData"),
        (
            !proto.engine_managed_fields.is_empty(),
            "engineManagedFields",
            "protocol.engineManagedFields",
        ),
        (
            !proto.role_views.is_empty(),
            "roleViews",
            "protocol.roleViews",
        ),
        (
            proto.predecessor_field.is_some(),
            "predecessorField",
            "protocol.predecessorField",
        ),
        (!proto.children.is_empty(), "children", "protocol.children"),
        (!proto.bounds.is_empty(), "bounds", "protocol.bounds"),
    ];
    for (present, field, feature) in flags {
        if present {
            out.push(UnsupportedFeature::new(
                format!("spec.protocols.{pname}.{field}"),
                feature,
                format!("{feature} is outside T2 (belongs to T5a)"),
            ));
        }
    }
}

fn preflight_needs(needs: &[NeedSpec], base: &str, out: &mut Vec<UnsupportedFeature>) {
    for (idx, need) in needs.iter().enumerate() {
        let npath = format!("{base}[{idx}]");
        match need {
            NeedSpec::Check { args, .. } => preflight_check_args(args, &npath, out),
            NeedSpec::Any { of } => preflight_needs(of, &format!("{npath}.of"), out),
            NeedSpec::Answer { .. } => out.push(UnsupportedFeature::new(
                npath,
                "need.answer",
                "answer needs are outside T2 (belongs to T5a)",
            )),
            NeedSpec::Authorization(_) => out.push(UnsupportedFeature::new(
                npath,
                "need.authorization",
                "authorization needs are outside T2 (belongs to T5a)",
            )),
            NeedSpec::Children { .. } => out.push(UnsupportedFeature::new(
                npath,
                "need.children",
                "children needs are outside T2 (belongs to T5a)",
            )),
            NeedSpec::Message { .. } => out.push(UnsupportedFeature::new(
                npath,
                "need.message",
                "message needs are outside T2 (belongs to T5a)",
            )),
            NeedSpec::BoundReached { .. } => out.push(UnsupportedFeature::new(
                npath,
                "need.bound-reached",
                "bound-reached needs are outside T2 (belongs to T5a)",
            )),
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
                "answer-derived check arguments ($answer) are outside T2 (belongs to T5a)",
            ));
        }
    }
}

fn preflight_effects(effects: &[EffectSpec], base: &str, out: &mut Vec<UnsupportedFeature>) {
    for (idx, effect) in effects.iter().enumerate() {
        let epath = format!("{base}[{idx}]");
        let feature = match effect {
            EffectSpec::RecordData { .. } => "effect.record-data",
            EffectSpec::OpenChild { .. } => "effect.open-child",
            EffectSpec::EmitMessage { .. } => "effect.emit-message",
            EffectSpec::CallAction { .. } => "effect.call-action",
        };
        out.push(UnsupportedFeature::new(
            epath,
            feature,
            format!("{feature} is outside T2"),
        ));
    }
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
                    format!("validator {id} is not registered in T2"),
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
    preflight_step_input(&base, &step.input, plugin_namespaces, out);
    if !step.binds.is_empty() {
        out.push(UnsupportedFeature::new(
            format!("{base}.bind"),
            "step.bind",
            "step.bind is outside T2 (belongs to T5a)",
        ));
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
    for (present, field) in [
        (!expect.debts.is_empty(), "debts"),
        (!expect.seat_debts.is_empty(), "seatDebts"),
        (!expect.views.is_empty(), "views"),
    ] {
        if present {
            out.push(UnsupportedFeature::new(
                format!("{base}.expect.{field}"),
                format!("expect.{field}"),
                format!("expect.{field} is outside T2"),
            ));
        }
    }
    for field in &expect.unsupported_fields {
        out.push(UnsupportedFeature::new(
            format!("{base}.expect.{field}"),
            format!("expect.{field}"),
            format!("expect.{field} is outside T2"),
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
            "world action calls are outside T2",
        ));
    }
}

const fn unsupported_input_kind(input: &ScenarioInput) -> Option<&str> {
    match input {
        ScenarioInput::BindSeat { .. } => Some("bind-seat"),
        ScenarioInput::CloseSeat { .. } => Some("close-seat"),
        ScenarioInput::RoleAvailability { .. } => Some("role-availability"),
        ScenarioInput::Answer { .. } => Some("answer"),
        ScenarioInput::Message { .. } => Some("message"),
        ScenarioInput::Unsupported { kind } => Some(kind.as_str()),
        ScenarioInput::Open { .. }
        | ScenarioInput::CheckEvent { .. }
        | ScenarioInput::ClockAt(_)
        | ScenarioInput::ClockAdvanceMs(_)
        | ScenarioInput::Cancel { .. }
        | ScenarioInput::Extension { .. } => None,
    }
}

fn preflight_step_input(
    base: &str,
    input: &ScenarioInput,
    plugin_namespaces: &BTreeSet<Namespace>,
    out: &mut Vec<UnsupportedFeature>,
) {
    if let ScenarioInput::Open {
        parent,
        for_role,
        scope,
        ..
    } = input
    {
        for (present, field) in [
            (parent.is_some(), "parent"),
            (for_role.is_some(), "forRole"),
            (scope.is_some(), "scope"),
        ] {
            if present {
                out.push(UnsupportedFeature::new(
                    format!("{base}.input.{field}"),
                    format!("input.open.{field}"),
                    format!("open.{field} is outside T2 (belongs to T5a)"),
                ));
            }
        }
    } else if let ScenarioInput::Extension { kind, .. } = input {
        if !plugin_namespaces.contains(kind.namespace()) {
            out.push(UnsupportedFeature::new(
                format!("{base}.input.kind"),
                format!("input.{kind}"),
                format!("input kind {kind:?} requires --plugin {}", kind.namespace()),
            ));
        }
    } else if let Some(kind) = unsupported_input_kind(input) {
        out.push(UnsupportedFeature::new(
            format!("{base}.input.kind"),
            format!("input.{kind}"),
            format!("input kind {kind:?} is outside T2"),
        ));
    }
}
