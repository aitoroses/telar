use super::{EffectExecError, HttpExecutor, StdHttpRequest, StdHttpResponse};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use telar_core::world::{HttpMethod, NetworkScheme, TimestampMs};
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
    #[error(
        "GitHub API returned {status} with no credential; run `gh auth login`, or set GH_TOKEN"
    )]
    AuthMissing { status: u16 },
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
            Self::AuthMissing { .. } => "GITHUB_AUTH_MISSING",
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubCheckRunDetail {
    pub name: String,
    pub state: CheckState,
    pub run_id: Option<String>,
    pub url: Option<String>,
    pub started_at_ms: Option<i64>,
    pub completed_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubCheckRunsReport {
    pub states: BTreeMap<String, CheckState>,
    pub runs: Vec<GithubCheckRunDetail>,
}

pub fn github_check_runs(
    http: &dyn HttpExecutor,
    target: &GithubApiTarget,
    repo: &str,
    head_sha: &str,
) -> Result<BTreeMap<String, CheckState>, GithubEffectError> {
    github_check_runs_detailed(http, target, repo, head_sha).map(|report| report.states)
}

pub fn github_check_runs_detailed(
    http: &dyn HttpExecutor,
    target: &GithubApiTarget,
    repo: &str,
    head_sha: &str,
) -> Result<GithubCheckRunsReport, GithubEffectError> {
    validate_repo(repo)?;
    validate_sha(head_sha)?;
    let runs_path = format!("/repos/{repo}/commits/{head_sha}/check-runs");
    let runs_resp = send_api(http, target, HttpMethod::Get, &runs_path, None)?;
    let mut report = parse_check_runs(&runs_resp.body)?;
    let status_path = format!("/repos/{repo}/commits/{head_sha}/status");
    let status_resp = send_api(http, target, HttpMethod::Get, &status_path, None)?;
    merge_commit_statuses(&status_resp.body, &mut report)?;
    Ok(report)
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
    if target.token.is_none() && matches!(resp.status, 401 | 404) {
        return Err(GithubEffectError::AuthMissing {
            status: resp.status,
        });
    }
    if resp.status < 200 || resp.status >= 300 {
        return Err(GithubEffectError::ApiError {
            status: resp.status,
            detail: resp.body,
        });
    }
    Ok(resp)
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

fn parse_check_runs(raw: &str) -> Result<GithubCheckRunsReport, GithubEffectError> {
    let doc: Value =
        serde_json::from_str(raw).map_err(|err| GithubEffectError::InvalidResponse {
            detail: err.to_string(),
        })?;
    let mut report = GithubCheckRunsReport {
        states: BTreeMap::new(),
        runs: Vec::new(),
    };
    let Some(runs) = doc.get("check_runs").and_then(Value::as_array) else {
        return Ok(report);
    };
    for run in runs {
        let Some(name) = run.get("name").and_then(Value::as_str) else {
            continue;
        };
        let status = run.get("status").and_then(Value::as_str).unwrap_or("");
        let conclusion = run.get("conclusion").and_then(Value::as_str);
        let state = classify_check_run(status, conclusion);
        merge_check_state(&mut report.states, name, state);
        report.runs.push(GithubCheckRunDetail {
            name: name.to_owned(),
            state,
            run_id: json_id_string(run.get("id")),
            url: non_empty_str(run.get("html_url"))
                .or_else(|| non_empty_str(run.get("details_url"))),
            started_at_ms: parse_iso_ms(run.get("started_at")),
            completed_at_ms: parse_iso_ms(run.get("completed_at")),
        });
    }
    Ok(report)
}

fn json_id_string(raw: Option<&Value>) -> Option<String> {
    match raw? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Null | Value::Bool(_) | Value::String(_) | Value::Array(_) | Value::Object(_) => {
            None
        }
    }
}

fn non_empty_str(raw: Option<&Value>) -> Option<String> {
    raw.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn parse_iso_ms(raw: Option<&Value>) -> Option<i64> {
    raw.and_then(Value::as_str)
        .and_then(|s| TimestampMs::parse_iso_utc(s).ok())
        .map(TimestampMs::as_i64)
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
    report: &mut GithubCheckRunsReport,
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
        merge_check_state(&mut report.states, ctx, state);
        report.runs.push(GithubCheckRunDetail {
            name: ctx.to_owned(),
            state,
            run_id: json_id_string(st.get("id")),
            url: non_empty_str(st.get("target_url")),
            started_at_ms: None,
            completed_at_ms: None,
        });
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
