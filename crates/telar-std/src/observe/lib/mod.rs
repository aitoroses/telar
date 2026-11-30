mod github_checks;
mod http_status;

use crate::effects::HttpExecutor;
use core::fmt;
use serde_json::Value;
use std::collections::BTreeMap;
use telar_core::case::CheckOutcome;
use telar_core::protocol::{CheckObserveDecl, DataMap, ExactJson, parse_exact_json};
use telar_core::trail::CheckEvidence;
use telar_core::world::NetworkScheme;
use thiserror::Error;

pub const GITHUB_CHECKS_OBSERVER: &str = "telar.std/observe/github-checks/1";
pub const HTTP_STATUS_OBSERVER: &str = "telar.std/observe/http-status/1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObserverAnswer {
    pub ok: Option<bool>,
    pub evidence: Option<CheckEvidence>,
}

impl ObserverAnswer {
    #[must_use]
    pub const fn pending() -> Self {
        Self {
            ok: None,
            evidence: None,
        }
    }

    #[must_use]
    pub fn decided(outcome: CheckOutcome, evidence: CheckEvidence) -> Self {
        Self {
            ok: Some(outcome.is_ok()),
            evidence: evidence.into_non_empty(),
        }
    }
}

pub fn parse_observer_answer(reply: &Value) -> Result<ObserverAnswer, String> {
    let exact = parse_exact_json(&reply.to_string()).map_err(|e| e.to_string())?;
    let evidence = exact
        .get("evidence")
        .map(CheckEvidence::from_exact_json)
        .transpose()
        .map_err(|e| e.to_string())?;
    match (exact.get("ok"), evidence) {
        (Some(ExactJson::Bool(ok)), evidence) => Ok(ObserverAnswer {
            ok: Some(*ok),
            evidence: evidence.and_then(CheckEvidence::into_non_empty),
        }),
        (Some(ExactJson::Null), None) => Ok(ObserverAnswer::pending()),
        (Some(ExactJson::Null), Some(_)) => Err(String::from(
            "a pending answer (ok: null) carries no evidence",
        )),
        (Some(_) | None, _) => Err(String::from("ok must be true, false or null")),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ObserverError {
    #[error("unsupported observer {observer}")]
    UnsupportedObserver { observer: String },
    #[error("grant refused: {detail}")]
    GrantRefused { detail: String },
    #[error("secret {secret_ref:?} not found")]
    MissingSecret { secret_ref: String },
    #[error("secret resolution failed: {detail}")]
    SecretError { detail: String },
    #[error("invalid observer params: {detail}")]
    InvalidParams { detail: String },
    #[error("invalid observer response: {detail}")]
    InvalidResponse { detail: String },
    #[error("{code}: {detail}")]
    Transport { code: &'static str, detail: String },
}

impl ObserverError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnsupportedObserver { .. } => "UNSUPPORTED_OBSERVER",
            Self::GrantRefused { .. } => "GRANT_REFUSED",
            Self::MissingSecret { .. } => "SECRET_NOT_FOUND",
            Self::SecretError { .. } => "SECRET_ERROR",
            Self::InvalidParams { .. } => "INVALID_OBSERVER_PARAMS",
            Self::InvalidResponse { .. } => "INVALID_OBSERVER_RESPONSE",
            Self::Transport { code, .. } => code,
        }
    }

    #[must_use]
    pub fn fix(&self) -> String {
        match self {
            Self::GrantRefused { .. } => String::from(
                "Grant the required network origin or process executable to telar.std in the roster grants.",
            ),
            Self::MissingSecret { secret_ref } => format!(
                "Add secret {secret_ref:?} to secrets.json in the installation config home."
            ),
            Self::SecretError { .. } => String::from(
                "Fix secrets.json in the installation config home so it contains valid JSON string values.",
            ),
            Self::UnsupportedObserver { observer } => {
                format!("Use a supported std observer instead of {observer:?}.")
            }
            Self::InvalidParams { .. } => String::from(
                "Fix the check's observe.params in the installation spec and run telar check.",
            ),
            Self::InvalidResponse { .. } => String::from(
                "Return valid JSON matching the observer contract from the configured endpoint.",
            ),
            Self::Transport { .. } => {
                String::from("Check network or process availability and observer settings.")
            }
        }
    }
}

pub trait SecretResolver {
    fn resolve(&self, secret_ref: &str) -> Result<Option<String>, String>;
}

pub struct ObserverContext<'a> {
    pub http: Option<&'a dyn HttpExecutor>,
    pub secrets: Option<&'a dyn SecretResolver>,
}

impl fmt::Debug for ObserverContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObserverContext")
            .field("has_http", &self.http.is_some())
            .field("has_secrets", &self.secrets.is_some())
            .finish()
    }
}

pub const STD_OBSERVERS: [&str; 2] = [GITHUB_CHECKS_OBSERVER, HTTP_STATUS_OBSERVER];

#[must_use]
pub fn is_std_observer(observer: &str) -> bool {
    STD_OBSERVERS.contains(&observer)
}

pub fn resolve_observe_params(
    params: &DataMap,
    check_args: &DataMap,
) -> Result<DataMap, ObserverError> {
    let mut out = BTreeMap::new();
    for (key, value) in params {
        out.insert(key.clone(), resolve_value(value, check_args, key)?);
    }
    Ok(out)
}

fn resolve_value(
    value: &ExactJson,
    check_args: &DataMap,
    path: &str,
) -> Result<ExactJson, ObserverError> {
    match value {
        ExactJson::Object(map) => {
            if let Some(target) = map.get("$check").and_then(ExactJson::as_str)
                && map.len() == 1
            {
                return check_args.get(target).cloned().ok_or_else(|| {
                    ObserverError::InvalidParams {
                        detail: format!("missing check arg {target:?} referenced at {path}"),
                    }
                });
            }
            let mut out = BTreeMap::new();
            for (k, v) in map {
                out.insert(
                    k.clone(),
                    resolve_value(v, check_args, &format!("{path}.{k}"))?,
                );
            }
            Ok(ExactJson::Object(out))
        }
        ExactJson::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, item)| resolve_value(item, check_args, &format!("{path}[{i}]")))
            .collect::<Result<Vec<_>, _>>()
            .map(ExactJson::Array),
        ExactJson::Null | ExactJson::Bool(_) | ExactJson::Number(_) | ExactJson::String(_) => {
            Ok(value.clone())
        }
    }
}

pub fn run_observer(
    observe: &CheckObserveDecl,
    check_args: &DataMap,
    ctx: &ObserverContext<'_>,
) -> Result<ObserverAnswer, ObserverError> {
    let resolved = resolve_observe_params(&observe.params, check_args)?;
    match observe.observer.as_str() {
        GITHUB_CHECKS_OBSERVER => github_checks::observe(&resolved, check_args, ctx),
        HTTP_STATUS_OBSERVER => http_status::observe(&resolved, check_args, ctx),
        other => Err(ObserverError::UnsupportedObserver {
            observer: other.to_owned(),
        }),
    }
}

pub(super) fn resolve_optional_secret(
    entry: &DataMap,
    top: &DataMap,
    secrets: Option<&dyn SecretResolver>,
) -> Result<Option<String>, ObserverError> {
    let secret_ref = opt_str(entry, "secretRef").or_else(|| opt_str(top, "secretRef"));
    let Some(secret_ref) = secret_ref else {
        return Ok(None);
    };
    let Some(resolver) = secrets else {
        return Err(ObserverError::MissingSecret {
            secret_ref: secret_ref.to_owned(),
        });
    };
    let found = resolver
        .resolve(secret_ref)
        .map_err(|detail| ObserverError::SecretError { detail })?;
    found.map_or_else(
        || {
            Err(ObserverError::MissingSecret {
                secret_ref: secret_ref.to_owned(),
            })
        },
        |val| Ok(Some(val)),
    )
}

pub(super) fn select_table_entry<'a>(
    params: &'a DataMap,
    check_args: &DataMap,
    table_key: &str,
    arg_key: &str,
) -> Result<Option<&'a DataMap>, ObserverError> {
    let Some(raw_table) = params.get(table_key) else {
        return Ok(None);
    };
    let table = raw_table
        .as_object()
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: format!("{table_key} must be an object"),
        })?;
    let lookup = opt_str(params, arg_key)
        .or_else(|| opt_str(check_args, arg_key))
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: format!("missing string {arg_key:?} for {table_key} lookup"),
        })?;
    let entry = table
        .get(lookup)
        .and_then(ExactJson::as_object)
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: format!("no observer entry in {table_key} for {lookup:?}"),
        })?;
    Ok(Some(entry))
}

pub(super) fn req_str<'a>(map: &'a DataMap, key: &str) -> Result<&'a str, ObserverError> {
    opt_str(map, key)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| ObserverError::InvalidParams {
            detail: format!("missing non-empty string field {key:?}"),
        })
}

pub(super) fn opt_str<'a>(map: &'a DataMap, key: &str) -> Option<&'a str> {
    map.get(key).and_then(ExactJson::as_str)
}

pub(super) fn parse_scheme(raw: &str) -> Result<NetworkScheme, ObserverError> {
    NetworkScheme::parse(raw).ok_or_else(|| ObserverError::InvalidParams {
        detail: format!("invalid network scheme {raw:?}"),
    })
}
