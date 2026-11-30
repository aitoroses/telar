use super::{
    ObserverAnswer, ObserverContext, ObserverError, opt_str, req_str, resolve_optional_secret,
    select_table_entry,
};
use crate::effects::{EffectExecError, StdHttpRequest};
use serde_json::Value;
use telar_core::case::CheckOutcome;
use telar_core::protocol::{DataMap, JsonInteger, NonEmptyString};
use telar_core::trail::{CheckEvidence, EvidenceRef};
use telar_core::world::{HttpMethod, NetworkScheme};

struct ParsedUrl {
    scheme: NetworkScheme,
    authority: String,
    path: String,
}

pub(super) fn observe(
    params: &DataMap,
    check_args: &DataMap,
    ctx: &ObserverContext<'_>,
) -> Result<ObserverAnswer, ObserverError> {
    let http = ctx.http.ok_or_else(|| ObserverError::Transport {
        code: "NETWORK_UNAVAILABLE",
        detail: String::from("http-status observer requires an HTTP executor"),
    })?;
    let entry = select_entry(params, check_args)?;
    let raw_url = req_str(entry, "url")?;
    let parsed = parse_url(raw_url)?;
    let expect_status = parse_expect_status(entry)?;
    let version_field = opt_str(entry, "versionField").filter(|s| !s.is_empty());
    let expected_head = match version_field {
        Some(_) => Some(resolve_head(entry, params, check_args)?),
        None => None,
    };
    let mut headers = vec![(String::from("User-Agent"), String::from("telar-std"))];
    if let Some(token) = resolve_optional_secret(entry, params, ctx.secrets)? {
        headers.push((String::from("Authorization"), format!("Bearer {token}")));
    }
    let req = StdHttpRequest {
        scheme: parsed.scheme,
        authority: parsed.authority,
        method: HttpMethod::Get,
        path: parsed.path,
        headers,
        body: None,
    };
    let resp = http.request(&req).map_err(|err| match err {
        EffectExecError::NotGranted { detail } => ObserverError::GrantRefused { detail },
        EffectExecError::Transport { detail } => ObserverError::Transport {
            code: "NETWORK_ERROR",
            detail,
        },
    })?;
    let evidence = build_http_evidence(raw_url, resp.status);
    if resp.status != expect_status {
        return Ok(ObserverAnswer::decided(CheckOutcome::Failed, evidence));
    }
    let ok = match (version_field, expected_head) {
        (Some(field), Some(head)) => check_version_field(&resp.body, field, head)?,
        (None, _) | (Some(_), None) => Some(true),
    };
    Ok(ok.map_or_else(ObserverAnswer::pending, |v| {
        let outcome = if v {
            CheckOutcome::Passed
        } else {
            CheckOutcome::Failed
        };
        ObserverAnswer::decided(outcome, evidence)
    }))
}

fn build_http_evidence(raw_url: &str, status: u16) -> CheckEvidence {
    let mut evidence = CheckEvidence {
        status: (100..=599).contains(&status).then_some(status),
        ..CheckEvidence::default()
    };
    if let (Ok(kind), Ok(url)) = (NonEmptyString::new("http"), NonEmptyString::new(raw_url)) {
        evidence.refs.push(EvidenceRef::new(kind, None, Some(url)));
    }
    evidence
}

fn select_entry<'a>(
    params: &'a DataMap,
    check_args: &DataMap,
) -> Result<&'a DataMap, ObserverError> {
    if let Some(entry) = select_table_entry(params, check_args, "byProject", "project")? {
        return Ok(entry);
    }
    if let Some(entry) = select_table_entry(params, check_args, "byRepo", "repo")? {
        return Ok(entry);
    }
    Ok(params)
}

fn resolve_head<'a>(
    entry: &'a DataMap,
    params: &'a DataMap,
    check_args: &'a DataMap,
) -> Result<&'a str, ObserverError> {
    opt_str(entry, "head")
        .or_else(|| opt_str(params, "head"))
        .or_else(|| opt_str(check_args, "head"))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: String::from("versionField requires a non-empty \"head\" value"),
        })
}

fn parse_expect_status(entry: &DataMap) -> Result<u16, ObserverError> {
    let raw = entry
        .get("expectStatus")
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: String::from("missing integer field \"expectStatus\""),
        })?;
    let int = JsonInteger::from_exact(raw).ok_or_else(|| ObserverError::InvalidParams {
        detail: String::from("field \"expectStatus\" must be an integer"),
    })?;
    let code = u16::try_from(int.as_i64()).map_err(|_err| ObserverError::InvalidParams {
        detail: String::from("field \"expectStatus\" out of HTTP status range"),
    })?;
    if !(100..=599).contains(&code) {
        return Err(ObserverError::InvalidParams {
            detail: String::from("field \"expectStatus\" must be between 100 and 599"),
        });
    }
    Ok(code)
}

fn parse_url(raw: &str) -> Result<ParsedUrl, ObserverError> {
    let (scheme, rest) = if let Some(after) = raw.strip_prefix("https://") {
        (NetworkScheme::Https, after)
    } else if let Some(after) = raw.strip_prefix("http://") {
        (NetworkScheme::Http, after)
    } else {
        return Err(ObserverError::InvalidParams {
            detail: format!("url {raw:?} must start with http:// or https://"),
        });
    };
    let (authority, path) = match (rest.find('/'), rest.find('?')) {
        (Some(slash), Some(query)) if query < slash => {
            let Some((auth, tail)) = rest.split_once('?') else {
                return Err(ObserverError::InvalidParams {
                    detail: format!("invalid url {raw:?}"),
                });
            };
            (auth, format!("/?{tail}"))
        }
        (Some(_), _) => {
            let Some((auth, tail)) = rest.split_once('/') else {
                return Err(ObserverError::InvalidParams {
                    detail: format!("invalid url {raw:?}"),
                });
            };
            (auth, format!("/{tail}"))
        }
        (None, Some(_)) => {
            let Some((auth, tail)) = rest.split_once('?') else {
                return Err(ObserverError::InvalidParams {
                    detail: format!("invalid url {raw:?}"),
                });
            };
            (auth, format!("/?{tail}"))
        }
        (None, None) => (rest, String::from("/")),
    };
    if authority.is_empty() {
        return Err(ObserverError::InvalidParams {
            detail: format!("url {raw:?} is missing an authority"),
        });
    }
    Ok(ParsedUrl {
        scheme,
        authority: authority.to_owned(),
        path,
    })
}

fn check_version_field(
    body: &str,
    field: &str,
    expected_head: &str,
) -> Result<Option<bool>, ObserverError> {
    let doc: Value = serde_json::from_str(body).map_err(|err| ObserverError::InvalidResponse {
        detail: format!("expected JSON body for versionField {field:?}: {err}"),
    })?;
    let mut cur = &doc;
    for segment in field.split('.') {
        let Some(next) = cur.get(segment) else {
            return Ok(None);
        };
        cur = next;
    }
    Ok(cur
        .as_str()
        .is_some_and(|v| v == expected_head)
        .then_some(true))
}
