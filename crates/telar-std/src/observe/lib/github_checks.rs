use super::{
    ObserverAnswer, ObserverContext, ObserverError, opt_str, parse_scheme, req_str,
    resolve_optional_secret, select_table_entry,
};
use crate::effects::{
    CheckState, GithubApiTarget, GithubCheckRunDetail, GithubEffectError,
    github_check_runs_detailed,
};
use std::collections::{BTreeMap, BTreeSet};
use telar_core::case::CheckOutcome;
use telar_core::protocol::{DataMap, ExactJson, JsonInteger, NonEmptyString};
use telar_core::trail::{CheckEvidence, EvidenceRef};

type SeenRefKey = (Option<String>, Option<String>);

pub(super) fn observe(
    params: &DataMap,
    check_args: &DataMap,
    ctx: &ObserverContext<'_>,
) -> Result<ObserverAnswer, ObserverError> {
    let http = ctx.http.ok_or_else(|| ObserverError::Transport {
        code: "NETWORK_UNAVAILABLE",
        detail: String::from("github-checks observer requires an HTTP executor"),
    })?;
    let entry = select_table_entry(params, check_args, "byRepo", "repo")?.unwrap_or(params);
    let owner = req_str(entry, "owner")?;
    let name = req_str(entry, "name")?;
    let required = parse_required(entry)?;
    let head = opt_str(entry, "head")
        .or_else(|| opt_str(params, "head"))
        .or_else(|| opt_str(check_args, "head"))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: String::from("missing non-empty string field \"head\""),
        })?;
    let scheme_raw = opt_str(entry, "apiScheme")
        .or_else(|| opt_str(params, "apiScheme"))
        .unwrap_or("https");
    let authority = opt_str(entry, "apiAuthority")
        .or_else(|| opt_str(params, "apiAuthority"))
        .unwrap_or("api.github.com")
        .to_owned();
    let target = GithubApiTarget {
        scheme: parse_scheme(scheme_raw)?,
        authority,
        token: resolve_optional_secret(entry, params, ctx.secrets)?,
    };
    let repo_slug = format!("{owner}/{name}");
    let report =
        github_check_runs_detailed(http, &target, &repo_slug, head).map_err(map_github_err)?;
    let Some(ok) = evaluate_required(&required, &report.states) else {
        return Ok(ObserverAnswer::pending());
    };
    let outcome = if ok {
        CheckOutcome::Passed
    } else {
        CheckOutcome::Failed
    };
    let evidence = build_evidence(&required, &report.runs);
    Ok(ObserverAnswer::decided(outcome, evidence))
}

fn build_evidence(required: &[String], runs: &[GithubCheckRunDetail]) -> CheckEvidence {
    let wanted: BTreeSet<&str> = required.iter().map(String::as_str).collect();
    let mut evidence = CheckEvidence::default();
    let mut seen_refs = BTreeSet::new();
    let mut min_start: Option<i64> = None;
    let mut max_end: Option<i64> = None;
    for run in runs.iter().filter(|r| wanted.contains(r.name.as_str())) {
        push_run_ref(&mut evidence.refs, &mut seen_refs, run);
        if let (Some(start), Some(end)) = (run.started_at_ms, run.completed_at_ms)
            && end >= start
        {
            min_start = Some(min_start.map_or(start, |cur| cur.min(start)));
            max_end = Some(max_end.map_or(end, |cur| cur.max(end)));
        }
    }
    if let (Some(start), Some(end)) = (min_start, max_end)
        && let Some(span) = end.checked_sub(start)
        && let Ok(u) = u64::try_from(span)
    {
        evidence.duration_ms = JsonInteger::from_u64(u);
    }
    evidence
}

fn push_run_ref(
    out: &mut Vec<EvidenceRef>,
    seen: &mut BTreeSet<SeenRefKey>,
    run: &GithubCheckRunDetail,
) {
    let Ok(kind) = NonEmptyString::new("check-run") else {
        return;
    };
    let id_raw = run.run_id.as_deref().unwrap_or(&run.name);
    let id = NonEmptyString::new(id_raw).ok();
    let url = run.url.as_deref().and_then(|u| NonEmptyString::new(u).ok());
    let key = (
        id.as_ref().map(|s| s.as_str().to_owned()),
        url.as_ref().map(|u| u.as_str().to_owned()),
    );
    if seen.insert(key) {
        out.push(EvidenceRef::new(kind, id, url));
    }
}

fn parse_required(entry: &DataMap) -> Result<Vec<String>, ObserverError> {
    let arr = entry
        .get("required")
        .and_then(ExactJson::as_array)
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: String::from("missing array field \"required\""),
        })?;
    if arr.is_empty() {
        return Err(ObserverError::InvalidParams {
            detail: String::from("field \"required\" must not be empty"),
        });
    }
    arr.iter()
        .map(|item| {
            item.as_str()
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .ok_or_else(|| ObserverError::InvalidParams {
                    detail: String::from("field \"required\" must contain non-empty strings"),
                })
        })
        .collect()
}

fn evaluate_required(required: &[String], checks: &BTreeMap<String, CheckState>) -> Option<bool> {
    let mut all_green = true;
    for name in required {
        match checks.get(name) {
            Some(CheckState::Failed) => return Some(false),
            Some(CheckState::Green) => {}
            Some(CheckState::Pending) | None => all_green = false,
        }
    }
    all_green.then_some(true)
}

fn map_github_err(err: GithubEffectError) -> ObserverError {
    match err {
        GithubEffectError::GrantRefused { detail } => ObserverError::GrantRefused { detail },
        GithubEffectError::InvalidResponse { detail } => ObserverError::InvalidResponse { detail },
        GithubEffectError::InvalidInput { detail } => ObserverError::InvalidParams { detail },
        GithubEffectError::ApiError { detail, .. } => ObserverError::Transport {
            code: "GITHUB_API_ERROR",
            detail,
        },
        GithubEffectError::PrNotOpen { .. }
        | GithubEffectError::HeadMismatch { .. }
        | GithubEffectError::RequiredCheckNotGreen { .. }
        | GithubEffectError::ReadingsNotOnHead { .. } => ObserverError::Transport {
            code: "GITHUB_API_ERROR",
            detail: err.to_string(),
        },
    }
}
