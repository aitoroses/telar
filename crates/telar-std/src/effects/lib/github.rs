use super::{
    CommandExecutor, EffectExecError, HttpExecutor, StdCommand, StdHttpRequest, StdHttpResponse,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use telar_core::world::{HttpMethod, NetworkScheme};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckState {
    Green,
    Pending,
    Failed,
}

impl CheckState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Green => "green",
            Self::Pending => "pending",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MergeMethod {
    #[default]
    Merge,
    Squash,
    Rebase,
}

impl MergeMethod {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Squash => "squash",
            Self::Rebase => "rebase",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "merge" => Some(Self::Merge),
            "squash" => Some(Self::Squash),
            "rebase" => Some(Self::Rebase),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GithubEffectError {
    #[error("merge gate refused: PR #{pr_number} in {repo} is not open (state={state})")]
    PrNotOpen {
        repo: String,
        pr_number: u64,
        state: String,
    },
    #[error("merge gate refused: expected head {expected} but PR head is {actual}")]
    HeadMismatch { expected: String, actual: String },
    #[error("merge gate refused: required check {check:?} is {state}")]
    RequiredCheckNotGreen { check: String, state: String },
    #[error(
        "merge gate refused: need {required} readings on head {expected_head}, got {matching} matching out of {total}"
    )]
    ReadingsNotOnHead {
        required: usize,
        matching: usize,
        total: usize,
        expected_head: String,
    },
    #[error("grant refused: {detail}")]
    GrantRefused { detail: String },
    #[error("GitHub API error (status {status}): {detail}")]
    ApiError { status: u16, detail: String },
    #[error("invalid GitHub response: {detail}")]
    InvalidResponse { detail: String },
    #[error("invalid GitHub input: {detail}")]
    InvalidInput { detail: String },
}

impl GithubEffectError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::PrNotOpen { .. }
            | Self::HeadMismatch { .. }
            | Self::RequiredCheckNotGreen { .. }
            | Self::ReadingsNotOnHead { .. } => "MERGE_GATE_REFUSED",
            Self::GrantRefused { .. } => "GRANT_REFUSED",
            Self::ApiError { .. } => "GITHUB_API_ERROR",
            Self::InvalidResponse { .. } => "GITHUB_INVALID_RESPONSE",
            Self::InvalidInput { .. } => "INVALID_INPUT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeGate {
    pub required_checks: Vec<String>,
    pub required_readings: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeEvidence {
    pub repo: String,
    pub pr_number: u64,
    pub expected_head: String,
    pub pr_head: String,
    pub pr_state: String,
    pub checks: BTreeMap<String, CheckState>,
    pub reading_heads: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubApiTarget {
    pub scheme: NetworkScheme,
    pub authority: String,
    pub token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestInfo {
    pub number: u64,
    pub state: String,
    pub head_sha: String,
    pub head_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeRequest {
    pub repo: String,
    pub pr_number: u64,
    pub expected_head: String,
    pub method: MergeMethod,
    pub reading_heads: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeOutcome {
    pub merged: bool,
    pub sha: String,
    pub message: String,
}

pub fn verify_merge_gate(
    gate: &MergeGate,
    evidence: &MergeEvidence,
) -> Result<(), GithubEffectError> {
    if !evidence.pr_state.eq_ignore_ascii_case("open") {
        return Err(GithubEffectError::PrNotOpen {
            repo: evidence.repo.clone(),
            pr_number: evidence.pr_number,
            state: evidence.pr_state.clone(),
        });
    }
    if evidence.pr_head != evidence.expected_head {
        return Err(GithubEffectError::HeadMismatch {
            expected: evidence.expected_head.clone(),
            actual: evidence.pr_head.clone(),
        });
    }
    for check_name in &gate.required_checks {
        match evidence.checks.get(check_name) {
            Some(CheckState::Green) => {}
            Some(state) => {
                return Err(GithubEffectError::RequiredCheckNotGreen {
                    check: check_name.clone(),
                    state: state.as_str().to_owned(),
                });
            }
            None => {
                return Err(GithubEffectError::RequiredCheckNotGreen {
                    check: check_name.clone(),
                    state: String::from("missing"),
                });
            }
        }
    }
    let matching = evidence
        .reading_heads
        .iter()
        .filter(|h| h.as_str() == evidence.expected_head)
        .count();
    let total = evidence.reading_heads.len();
    if total < gate.required_readings || matching < gate.required_readings || matching != total {
        return Err(GithubEffectError::ReadingsNotOnHead {
            required: gate.required_readings,
            matching,
            total,
            expected_head: evidence.expected_head.clone(),
        });
    }
    Ok(())
}

pub fn github_get_pull(
    http: &dyn HttpExecutor,
    target: &GithubApiTarget,
    repo: &str,
    pr_number: u64,
) -> Result<PullRequestInfo, GithubEffectError> {
    validate_repo(repo)?;
    let path = format!("/repos/{repo}/pulls/{pr_number}");
    let resp = send_api(http, target, HttpMethod::Get, &path, None)?;
    parse_pull_info(pr_number, &resp.body)
}

pub fn github_check_runs(
    http: &dyn HttpExecutor,
    target: &GithubApiTarget,
    repo: &str,
    head_sha: &str,
) -> Result<BTreeMap<String, CheckState>, GithubEffectError> {
    validate_repo(repo)?;
    validate_sha(head_sha)?;
    let runs_path = format!("/repos/{repo}/commits/{head_sha}/check-runs");
    let runs_resp = send_api(http, target, HttpMethod::Get, &runs_path, None)?;
    let mut checks = parse_check_runs(&runs_resp.body)?;
    let status_path = format!("/repos/{repo}/commits/{head_sha}/status");
    let status_resp = send_api(http, target, HttpMethod::Get, &status_path, None)?;
    merge_commit_statuses(&status_resp.body, &mut checks)?;
    Ok(checks)
}

pub fn github_merge_pr(
    http: &dyn HttpExecutor,
    target: &GithubApiTarget,
    req: &MergeRequest,
    gate: &MergeGate,
) -> Result<MergeOutcome, GithubEffectError> {
    validate_repo(&req.repo)?;
    validate_sha(&req.expected_head)?;
    let pr = github_get_pull(http, target, &req.repo, req.pr_number)?;
    let checks = github_check_runs(http, target, &req.repo, &req.expected_head)?;
    let evidence = MergeEvidence {
        repo: req.repo.clone(),
        pr_number: req.pr_number,
        expected_head: req.expected_head.clone(),
        pr_head: pr.head_sha,
        pr_state: pr.state,
        checks,
        reading_heads: req.reading_heads.clone(),
    };
    verify_merge_gate(gate, &evidence)?;
    let merge_path = format!("/repos/{}/pulls/{}/merge", req.repo, req.pr_number);
    let payload = json!({
        "sha": req.expected_head,
        "merge_method": req.method.as_str(),
    })
    .to_string();
    let resp = send_api(http, target, HttpMethod::Put, &merge_path, Some(payload))?;
    parse_merge_outcome(&resp.body)
}

pub fn github_check_runs_via_gh(
    exec: &dyn CommandExecutor,
    repo: &str,
    head_sha: &str,
) -> Result<BTreeMap<String, CheckState>, GithubEffectError> {
    validate_repo(repo)?;
    validate_sha(head_sha)?;
    let runs_out = run_gh_api(exec, &format!("repos/{repo}/commits/{head_sha}/check-runs"))?;
    let mut checks = parse_check_runs(&runs_out)?;
    let status_out = run_gh_api(exec, &format!("repos/{repo}/commits/{head_sha}/status"))?;
    merge_commit_statuses(&status_out, &mut checks)?;
    Ok(checks)
}

pub fn github_merge_pr_via_gh(
    exec: &dyn CommandExecutor,
    req: &MergeRequest,
    gate: &MergeGate,
) -> Result<MergeOutcome, GithubEffectError> {
    validate_repo(&req.repo)?;
    validate_sha(&req.expected_head)?;
    let pr_raw = run_gh_api(exec, &format!("repos/{}/pulls/{}", req.repo, req.pr_number))?;
    let pr = parse_pull_info(req.pr_number, &pr_raw)?;
    let checks = github_check_runs_via_gh(exec, &req.repo, &req.expected_head)?;
    let evidence = MergeEvidence {
        repo: req.repo.clone(),
        pr_number: req.pr_number,
        expected_head: req.expected_head.clone(),
        pr_head: pr.head_sha,
        pr_state: pr.state,
        checks,
        reading_heads: req.reading_heads.clone(),
    };
    verify_merge_gate(gate, &evidence)?;
    let method_flag = match req.method {
        MergeMethod::Merge => "--merge",
        MergeMethod::Squash => "--squash",
        MergeMethod::Rebase => "--rebase",
    };
    let out = run_gh_cmd(
        exec,
        vec![
            String::from("pr"),
            String::from("merge"),
            req.pr_number.to_string(),
            String::from("--repo"),
            req.repo.clone(),
            String::from("--match-head-commit"),
            req.expected_head.clone(),
            String::from(method_flag),
        ],
    )?;
    Ok(MergeOutcome {
        merged: true,
        sha: req.expected_head.clone(),
        message: out.trim().to_owned(),
    })
}

fn send_api(
    http: &dyn HttpExecutor,
    target: &GithubApiTarget,
    method: HttpMethod,
    path: &str,
    body: Option<String>,
) -> Result<StdHttpResponse, GithubEffectError> {
    let mut headers = vec![
        (
            String::from("Accept"),
            String::from("application/vnd.github+json"),
        ),
        (String::from("User-Agent"), String::from("telar-std")),
    ];
    if body.is_some() {
        headers.push((
            String::from("Content-Type"),
            String::from("application/json"),
        ));
    }
    if let Some(tok) = &target.token {
        headers.push((String::from("Authorization"), format!("Bearer {tok}")));
    }
    let req = StdHttpRequest {
        scheme: target.scheme,
        authority: target.authority.clone(),
        method,
        path: path.to_owned(),
        headers,
        body,
    };
    let resp = http.request(&req).map_err(|err| match err {
        EffectExecError::NotGranted { detail } => GithubEffectError::GrantRefused { detail },
        EffectExecError::Transport { detail } => GithubEffectError::ApiError { status: 0, detail },
    })?;
    if resp.status < 200 || resp.status >= 300 {
        return Err(GithubEffectError::ApiError {
            status: resp.status,
            detail: resp.body,
        });
    }
    Ok(resp)
}

fn run_gh_api(exec: &dyn CommandExecutor, endpoint: &str) -> Result<String, GithubEffectError> {
    run_gh_cmd(exec, vec![String::from("api"), endpoint.to_owned()])
}

fn run_gh_cmd(exec: &dyn CommandExecutor, args: Vec<String>) -> Result<String, GithubEffectError> {
    let cmd = StdCommand {
        executable: String::from("gh"),
        args,
        cwd: None,
        stdin: None,
    };
    let out = exec.run(&cmd).map_err(|err| match err {
        EffectExecError::NotGranted { detail } => GithubEffectError::GrantRefused { detail },
        EffectExecError::Transport { detail } => GithubEffectError::ApiError { status: 0, detail },
    })?;
    if out.exit_code != 0 {
        return Err(GithubEffectError::ApiError {
            status: 0,
            detail: out.stderr.trim().to_owned(),
        });
    }
    Ok(out.stdout)
}

#[derive(Deserialize)]
struct RawPullHead {
    sha: String,
    #[serde(rename = "ref", default)]
    git_ref: String,
}

#[derive(Deserialize)]
struct RawPullInfo {
    number: Option<u64>,
    state: String,
    head: RawPullHead,
}

fn parse_pull_info(fallback_num: u64, raw: &str) -> Result<PullRequestInfo, GithubEffectError> {
    let parsed: RawPullInfo =
        serde_json::from_str(raw).map_err(|err| GithubEffectError::InvalidResponse {
            detail: err.to_string(),
        })?;
    Ok(PullRequestInfo {
        number: parsed.number.unwrap_or(fallback_num),
        state: parsed.state,
        head_sha: parsed.head.sha,
        head_ref: parsed.head.git_ref,
    })
}

fn parse_check_runs(raw: &str) -> Result<BTreeMap<String, CheckState>, GithubEffectError> {
    let doc: Value =
        serde_json::from_str(raw).map_err(|err| GithubEffectError::InvalidResponse {
            detail: err.to_string(),
        })?;
    let mut out = BTreeMap::new();
    let Some(runs) = doc.get("check_runs").and_then(Value::as_array) else {
        return Ok(out);
    };
    for run in runs {
        let Some(name) = run.get("name").and_then(Value::as_str) else {
            continue;
        };
        let status = run.get("status").and_then(Value::as_str).unwrap_or("");
        let conclusion = run.get("conclusion").and_then(Value::as_str);
        let state = classify_check_run(status, conclusion);
        merge_check_state(&mut out, name, state);
    }
    Ok(out)
}

fn classify_check_run(status: &str, conclusion: Option<&str>) -> CheckState {
    if status != "completed" {
        return CheckState::Pending;
    }
    match conclusion {
        Some("success" | "neutral" | "skipped") => CheckState::Green,
        Some(_) | None => CheckState::Failed,
    }
}

fn merge_commit_statuses(
    raw: &str,
    out: &mut BTreeMap<String, CheckState>,
) -> Result<(), GithubEffectError> {
    let doc: Value =
        serde_json::from_str(raw).map_err(|err| GithubEffectError::InvalidResponse {
            detail: err.to_string(),
        })?;
    let Some(statuses) = doc.get("statuses").and_then(Value::as_array) else {
        return Ok(());
    };
    for st in statuses {
        let Some(ctx) = st.get("context").and_then(Value::as_str) else {
            continue;
        };
        let state = match st.get("state").and_then(Value::as_str) {
            Some("success") => CheckState::Green,
            Some("pending") => CheckState::Pending,
            Some(_) | None => CheckState::Failed,
        };
        merge_check_state(out, ctx, state);
    }
    Ok(())
}

fn merge_check_state(out: &mut BTreeMap<String, CheckState>, name: &str, next: CheckState) {
    let combined = match (out.get(name).copied(), next) {
        (Some(CheckState::Failed), _) | (_, CheckState::Failed) => CheckState::Failed,
        (Some(CheckState::Pending), _) | (_, CheckState::Pending) => CheckState::Pending,
        (Some(CheckState::Green) | None, CheckState::Green) => CheckState::Green,
    };
    out.insert(name.to_owned(), combined);
}

fn parse_merge_outcome(raw: &str) -> Result<MergeOutcome, GithubEffectError> {
    let doc: Value =
        serde_json::from_str(raw).map_err(|err| GithubEffectError::InvalidResponse {
            detail: err.to_string(),
        })?;
    let merged = doc.get("merged").and_then(Value::as_bool).unwrap_or(false);
    let sha = doc
        .get("sha")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let message = doc
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Ok(MergeOutcome {
        merged,
        sha,
        message,
    })
}

fn validate_repo(repo: &str) -> Result<(), GithubEffectError> {
    let Some((owner, name)) = repo.split_once('/') else {
        return Err(GithubEffectError::InvalidInput {
            detail: format!("repo {repo:?} must have owner/name form"),
        });
    };
    if owner.is_empty()
        || name.is_empty()
        || name.contains('/')
        || !repo
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'?' && b != b'#')
    {
        return Err(GithubEffectError::InvalidInput {
            detail: format!("invalid repo {repo:?}"),
        });
    }
    Ok(())
}

fn validate_sha(sha: &str) -> Result<(), GithubEffectError> {
    if sha.is_empty() || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GithubEffectError::InvalidInput {
            detail: format!("invalid commit sha {sha:?}"),
        });
    }
    Ok(())
}
