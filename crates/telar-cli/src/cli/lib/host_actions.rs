use super::config::HostConfig;
use super::draft::{OpenedTrail, engine_err};
use super::effect_adapters::{GrantedHttpExecutor, GrantedProcessExecutor};
use super::home::InstallationHome;
use super::runner_impl::InstallationWorld;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use telar_core::case::{ActionOutcome, PendingAction};
use telar_core::protocol::{
    DataMap, ExactJson, GranteeGrants, JsonInteger, NonEmptyString, TypeSchema, TypeSchemaKind,
    data_map_to_value, parse_exact_json, validate_value,
};
use telar_core::world::{GrantIssuer, HttpMethod, NetworkScheme};
use telar_std::action::StdAction;
use telar_std::effects::{
    EffectExecError, GitPushPolicy, GitPushRequest, GithubApiTarget, HttpExecutor, MergeGate,
    MergeMethod, MergeRequest, StdHttpRequest, git_push, github_check_runs, github_merge_pr,
};

const STD_GRANTEE: &str = "telar.std";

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
        let outcome = StdAction::from_id(item.action().as_str()).map_or_else(
            || run_in_installation(&mut world, config, home, &item),
            |action| run_std(action, item.args(), config, home),
        );
        let outcome = outcome.and_then(|output| checked_output(opened, &item, &output));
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

fn run_std(
    action: StdAction,
    args: &DataMap,
    config: &HostConfig,
    home: &InstallationHome,
) -> Result<Value, ActionFailure> {
    let issuer = GrantIssuer::from_roster(config.spec.roster(), STD_GRANTEE);
    let grants = config.spec.roster().grants_for(STD_GRANTEE);
    match action {
        StdAction::Network => exec_network(args, issuer, home),
        StdAction::GitPush => exec_git_push(args, issuer, grants),
        StdAction::GithubChecks => exec_github_checks(args, issuer, home),
        StdAction::GithubMerge => exec_github_merge(args, issuer, home),
    }
}

fn exec_network(
    args: &DataMap,
    issuer: GrantIssuer,
    home: &InstallationHome,
) -> Result<Value, ActionFailure> {
    let scheme = parse_scheme(opt_str(args, "scheme").unwrap_or("https"))?;
    let method = parse_method(opt_str(args, "method").unwrap_or("GET"))?;
    let mut headers = Vec::new();
    if let Some(token) = resolve_secret(args, home)? {
        headers.push((String::from("Authorization"), format!("Bearer {token}")));
    }
    let req = StdHttpRequest {
        scheme,
        authority: req_str(args, "authority")?.to_owned(),
        method,
        path: req_str(args, "path")?.to_owned(),
        headers,
        body: opt_str(args, "body").map(str::to_owned),
    };
    let http = GrantedHttpExecutor::new(issuer);
    let resp = http.request(&req).map_err(|err| match err {
        EffectExecError::NotGranted { detail } => ActionFailure::new("GRANT_REFUSED", detail),
        EffectExecError::Transport { detail } => ActionFailure::new("NETWORK_ERROR", detail),
    })?;
    Ok(json!({ "status": resp.status, "body": resp.body }))
}

fn exec_git_push(
    args: &DataMap,
    issuer: GrantIssuer,
    grants: Option<&GranteeGrants>,
) -> Result<Value, ActionFailure> {
    let branch = req_str(args, "branch")?.to_owned();
    let refspec = opt_str(args, "refspec").map(str::to_owned);
    let force = opt_bool(args, "force")?.unwrap_or(false);
    let open_reading_heads = parse_open_reading_heads(args)?;
    let policy = GitPushPolicy::from_grant(grants.and_then(|g| g.git.as_ref()), open_reading_heads);
    let req = GitPushRequest {
        repo_dir: req_str(args, "repoDir")?.to_owned(),
        repo: req_str(args, "repo")?.to_owned(),
        remote: opt_str(args, "remote").unwrap_or("origin").to_owned(),
        branch,
        refspec,
        force,
        extra_flags: Vec::new(),
    };
    let exec = GrantedProcessExecutor::new(issuer);
    let out = git_push(&exec, &req, &policy)
        .map_err(|err| ActionFailure::new(err.code(), err.to_string()))?;
    to_json(out)
}

fn exec_github_checks(
    args: &DataMap,
    issuer: GrantIssuer,
    home: &InstallationHome,
) -> Result<Value, ActionFailure> {
    let target = build_github_target(args, home)?;
    let repo = req_str(args, "repo")?;
    let head = req_str(args, "head")?;
    let http = GrantedHttpExecutor::new(issuer);
    let checks = github_check_runs(&http, &target, repo, head)
        .map_err(|err| ActionFailure::new(err.code(), err.to_string()))?;
    Ok(checks
        .into_iter()
        .map(|(name, state)| json!({ "name": name, "state": state.as_str() }))
        .collect())
}

fn exec_github_merge(
    args: &DataMap,
    issuer: GrantIssuer,
    home: &InstallationHome,
) -> Result<Value, ActionFailure> {
    let target = build_github_target(args, home)?;
    let pr_number = req_u64(args, "pr")?;
    let required_readings_u64 = opt_u64(args, "requiredReadings")?.unwrap_or(0);
    let required_readings = usize::try_from(required_readings_u64)
        .map_err(|_err| ActionFailure::new("INVALID_ARGS", "requiredReadings out of range"))?;
    let req = MergeRequest {
        repo: req_str(args, "repo")?.to_owned(),
        pr_number,
        expected_head: req_str(args, "head")?.to_owned(),
        method: parse_merge_method(opt_str(args, "method").unwrap_or("merge"))?,
        reading_heads: opt_str_list(args, "readingHeads")?,
    };
    let gate = MergeGate {
        required_checks: opt_str_list(args, "requiredChecks")?,
        required_readings,
    };
    let http = GrantedHttpExecutor::new(issuer);
    let outcome = github_merge_pr(&http, &target, &req, &gate)
        .map_err(|err| ActionFailure::new(err.code(), err.to_string()))?;
    to_json(outcome)
}

fn build_github_target(
    args: &DataMap,
    home: &InstallationHome,
) -> Result<GithubApiTarget, ActionFailure> {
    Ok(GithubApiTarget {
        scheme: parse_scheme(opt_str(args, "apiScheme").unwrap_or("https"))?,
        authority: opt_str(args, "apiAuthority")
            .unwrap_or("api.github.com")
            .to_owned(),
        token: resolve_secret(args, home)?,
    })
}

fn resolve_secret(
    args: &DataMap,
    home: &InstallationHome,
) -> Result<Option<String>, ActionFailure> {
    let Some(secret_ref) = opt_str(args, "secretRef") else {
        return Ok(None);
    };
    let secret = home
        .read_secret(secret_ref)
        .map_err(|msg| ActionFailure::new("SECRET_ERROR", msg))?;
    secret.map_or_else(
        || {
            Err(ActionFailure::new(
                "SECRET_NOT_FOUND",
                format!("secret {secret_ref:?} not found in installation home"),
            ))
        },
        |value| Ok(Some(value)),
    )
}

fn parse_open_reading_heads(args: &DataMap) -> Result<BTreeMap<String, String>, ActionFailure> {
    let mut out = BTreeMap::new();
    let Some(raw) = args.get("openReadingHeads") else {
        return Ok(out);
    };
    match raw {
        ExactJson::Array(items) => {
            for item in items {
                let obj = item.as_object().ok_or_else(|| {
                    ActionFailure::new("INVALID_ARGS", "openReadingHeads item must be an object")
                })?;
                let branch = req_str(obj, "branch")?.to_owned();
                let head = req_str(obj, "head")?.to_owned();
                out.insert(branch, head);
            }
            Ok(out)
        }
        ExactJson::Object(map) => {
            for (k, v) in map {
                let head = v.as_str().ok_or_else(|| {
                    ActionFailure::new("INVALID_ARGS", "openReadingHeads values must be strings")
                })?;
                out.insert(k.clone(), head.to_owned());
            }
            Ok(out)
        }
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => {
            Err(ActionFailure::new(
                "INVALID_ARGS",
                "openReadingHeads must be an array or object",
            ))
        }
    }
}

fn req_str<'a>(args: &'a DataMap, key: &str) -> Result<&'a str, ActionFailure> {
    args.get(key)
        .and_then(ExactJson::as_str)
        .ok_or_else(|| ActionFailure::new("INVALID_ARGS", format!("missing string field {key}")))
}

fn opt_str<'a>(args: &'a DataMap, key: &str) -> Option<&'a str> {
    args.get(key).and_then(ExactJson::as_str)
}

fn opt_bool(args: &DataMap, key: &str) -> Result<Option<bool>, ActionFailure> {
    match args.get(key) {
        None | Some(ExactJson::Null) => Ok(None),
        Some(ExactJson::Bool(v)) => Ok(Some(*v)),
        Some(_) => Err(ActionFailure::new(
            "INVALID_ARGS",
            format!("field {key} must be a boolean"),
        )),
    }
}

fn req_u64(args: &DataMap, key: &str) -> Result<u64, ActionFailure> {
    opt_u64(args, key)?
        .ok_or_else(|| ActionFailure::new("INVALID_ARGS", format!("missing integer field {key}")))
}

fn opt_u64(args: &DataMap, key: &str) -> Result<Option<u64>, ActionFailure> {
    let Some(raw) = args.get(key) else {
        return Ok(None);
    };
    if matches!(raw, ExactJson::Null) {
        return Ok(None);
    }
    let int = JsonInteger::from_exact(raw).ok_or_else(|| {
        ActionFailure::new("INVALID_ARGS", format!("field {key} must be an integer"))
    })?;
    let val = u64::try_from(int.as_i64()).map_err(|_err| {
        ActionFailure::new("INVALID_ARGS", format!("field {key} must be non-negative"))
    })?;
    Ok(Some(val))
}

fn opt_str_list(args: &DataMap, key: &str) -> Result<Vec<String>, ActionFailure> {
    let Some(raw) = args.get(key) else {
        return Ok(Vec::new());
    };
    let arr = raw.as_array().ok_or_else(|| {
        ActionFailure::new("INVALID_ARGS", format!("field {key} must be an array"))
    })?;
    arr.iter()
        .map(|item| {
            item.as_str().map(str::to_owned).ok_or_else(|| {
                ActionFailure::new("INVALID_ARGS", format!("field {key} must contain strings"))
            })
        })
        .collect()
}

fn parse_scheme(raw: &str) -> Result<NetworkScheme, ActionFailure> {
    match raw {
        "http" => Ok(NetworkScheme::Http),
        "https" => Ok(NetworkScheme::Https),
        other => Err(ActionFailure::new(
            "INVALID_ARGS",
            format!("invalid scheme {other:?}"),
        )),
    }
}

fn parse_method(raw: &str) -> Result<HttpMethod, ActionFailure> {
    match raw {
        "GET" => Ok(HttpMethod::Get),
        "HEAD" => Ok(HttpMethod::Head),
        "POST" => Ok(HttpMethod::Post),
        "PUT" => Ok(HttpMethod::Put),
        "PATCH" => Ok(HttpMethod::Patch),
        "DELETE" => Ok(HttpMethod::Delete),
        other => Err(ActionFailure::new(
            "INVALID_ARGS",
            format!("invalid HTTP method {other:?}"),
        )),
    }
}

fn parse_merge_method(raw: &str) -> Result<MergeMethod, ActionFailure> {
    match raw {
        "merge" => Ok(MergeMethod::Merge),
        "squash" => Ok(MergeMethod::Squash),
        "rebase" => Ok(MergeMethod::Rebase),
        other => Err(ActionFailure::new(
            "INVALID_ARGS",
            format!("invalid merge method {other:?}"),
        )),
    }
}

fn to_json(val: impl serde::Serialize) -> Result<Value, ActionFailure> {
    serde_json::to_value(val).map_err(|err| ActionFailure::new("SERIALIZE_ERROR", err.to_string()))
}
