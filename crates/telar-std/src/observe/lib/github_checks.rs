use super::{
    ObserverContext, ObserverError, opt_str, parse_scheme, req_str, resolve_optional_secret,
    select_table_entry,
};
use crate::effects::{CheckState, GithubApiTarget, GithubEffectError, github_check_runs};
use std::collections::BTreeMap;
use telar_core::protocol::{DataMap, ExactJson};

pub(super) fn observe(
    params: &DataMap,
    check_args: &DataMap,
    ctx: &ObserverContext<'_>,
) -> Result<Option<bool>, ObserverError> {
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
    let checks = github_check_runs(http, &target, &repo_slug, head).map_err(map_github_err)?;
    Ok(evaluate_required(&required, &checks))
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
