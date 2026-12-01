use super::config::HostConfig;
use super::draft::{OpenedTrail, engine_err};
use super::home::InstallationHome;
use super::runner_impl::InstallationWorld;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use telar_core::case::{ActionOutcome, PendingAction};
use telar_core::protocol::{
    ExactJson, NonEmptyString, TypeSchema, TypeSchemaKind, data_map_to_value, parse_exact_json,
    validate_value,
};

struct ActionFailure {
    code: String,
    message: String,
}

impl ActionFailure {
    fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    fn from_world(message: &str) -> Self {
        let refusal = serde_json::from_str::<Value>(message).ok();
        let field = |key: &str| {
            refusal
                .as_ref()
                .and_then(|r| r.get(key))
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let (code, rest) = message
            .split_once(": ")
            .unwrap_or(("ACTION_ERROR", message));
        Self::new(
            field("code").unwrap_or_else(|| code.to_owned()),
            field("message").unwrap_or_else(|| rest.to_owned()),
        )
    }
}

pub(super) fn execute_pending_actions(
    opened: &mut OpenedTrail,
    config: &HostConfig,
    home: &InstallationHome,
) -> Result<bool, String> {
    let pending = opened.engine.pending_actions();
    if pending.is_empty() {
        return Ok(false);
    }
    let mut world: Option<Result<InstallationWorld, String>> = None;
    for item in pending {
        let outcome = run_in_installation(&mut world, config, home, &item)
            .and_then(|output| checked_output(opened, &item, &output));
        record_outcome(opened, &item, outcome)?;
    }
    Ok(true)
}

fn run_in_installation(
    world: &mut Option<Result<InstallationWorld, String>>,
    config: &HostConfig,
    home: &InstallationHome,
    item: &PendingAction,
) -> Result<Value, ActionFailure> {
    let world = world
        .get_or_insert_with(|| InstallationWorld::open(config, home))
        .as_mut()
        .map_err(|e| ActionFailure::from_world(e))?;
    let request = json!({
        "action": item.action().as_str(),
        "input": data_map_to_value(item.args()),
    });
    world
        .exchange("action:run", request)
        .map_err(|e| ActionFailure::from_world(&e))
}

fn checked_output(
    opened: &OpenedTrail,
    item: &PendingAction,
    output: &Value,
) -> Result<ExactJson, ActionFailure> {
    let invalid = |message: String| ActionFailure::new("INVALID_OUTPUT", message);
    let exact = parse_exact_json(&output.to_string()).map_err(|e| invalid(e.to_string()))?;
    let id = item.action();
    let spec = opened.engine.spec_for_case(item.case_id());
    let Some((spec, decl)) = spec.and_then(|s| s.actions().get(id).map(|d| (s, d))) else {
        return Err(invalid(format!("no declared output for {}", id.as_str())));
    };
    let schema = TypeSchema::new(TypeSchemaKind::Ref(decl.output_schema.clone()));
    let errors = validate_value(&schema, &exact, spec.schemas(), opened.engine.validators());
    if errors.is_empty() {
        return Ok(exact);
    }
    let detail: Vec<String> = errors.iter().map(ToString::to_string).collect();
    Err(invalid(format!(
        "{} returned output that does not match {}: {}",
        id.as_str(),
        decl.output_schema.as_str(),
        detail.join("; ")
    )))
}

fn record_outcome(
    opened: &mut OpenedTrail,
    item: &PendingAction,
    outcome: Result<ExactJson, ActionFailure>,
) -> Result<(), String> {
    let recorded = match outcome {
        Ok(output) => ActionOutcome::Succeeded {
            output,
            evidence: None,
        },
        Err(fail) => ActionOutcome::Failed {
            code: NonEmptyString::new(fail.code).map_err(|e| format!("ACTION_CODE_ERROR: {e}"))?,
            output: ExactJson::Object(BTreeMap::from([(
                String::from("message"),
                ExactJson::String(fail.message),
            )])),
            evidence: None,
        },
    };
    drop(
        opened
            .engine
            .record_action_result(item.case_id(), item.request(), recorded)
            .map_err(|e| engine_err(&e))?,
    );
    Ok(())
}
