use super::config::HostConfig;
use super::home::{CliEnv, InstallationHome};
use super::refusal::cli_refusal;
use super::runner_impl::now_utc_ms;
use core::time::Duration;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Mutex;
use telar_core::case::Refusal;
use telar_core::protocol::RosterSpec;
use telar_core::world::{AllowedOrigin, GrantIssuer, HttpMethod, NetworkScheme, PowerKind};
use telar_js::JsNetworkBridge;
use telar_powers::network::{DEFAULT_NETWORK_TIMEOUT, HttpRequest, NetworkError, NetworkPower};
use telar_std::host::format_utc_iso;

const MAX_TIMEOUT_MS: u64 = 15_000;
type HeaderList = Vec<(String, String)>;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct JsNetworkReq {
    url: String,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    bearer_secret: Option<String>,
    #[serde(default)]
    timeout_ms: Option<u64>,
}

struct ParsedTarget {
    scheme: NetworkScheme,
    authority: String,
    path: String,
    method: HttpMethod,
    timeout: Duration,
}

pub(super) struct GrantedJsNetworkBridge {
    roster: RosterSpec,
    grantee: Mutex<String>,
    home: Option<InstallationHome>,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedJsNetworkBridge {
    pub(super) fn new(config: &HostConfig, default_grantee: String) -> Self {
        Self {
            roster: config.spec.roster().clone(),
            grantee: Mutex::new(default_grantee),
            home: InstallationHome::resolve(&config.name, &CliEnv::from_process()).ok(),
            last_refusal: Mutex::new(None),
        }
    }

    pub(super) fn set_grantee(&self, grantee: &str) {
        if let Ok(mut guard) = self.grantee.lock() {
            grantee.clone_into(&mut guard);
        }
    }

    pub(super) fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }

    fn record(&self, refusal: Refusal) -> String {
        let reply = json!({ "ok": false, "code": refusal.code(), "message": refusal.message() })
            .to_string();
        if let Ok(mut guard) = self.last_refusal.lock() {
            *guard = Some(refusal);
        }
        reply
    }

    fn resolve_headers(&self, req: &JsNetworkReq) -> Result<HeaderList, Refusal> {
        let mut headers: HeaderList = req
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let Some(secret_ref) = req.bearer_secret.as_deref() else {
            return Ok(headers);
        };
        let Some(home) = &self.home else {
            return Err(secret_not_found(secret_ref));
        };
        match home.read_secret(secret_ref) {
            Ok(Some(val)) => {
                headers.push((String::from("Authorization"), format!("Bearer {val}")));
                Ok(headers)
            }
            Ok(None) => Err(secret_not_found(secret_ref)),
            Err(detail) => Err(cli_refusal(
                "SECRET_ERROR",
                format!("secret resolution failed: {detail}"),
                "Fix secrets.json in the installation config home so it maps string keys to string values.",
            )),
        }
    }

    fn issue_power(
        &self,
        target: &ParsedTarget,
        prefix: &str,
    ) -> Result<(String, NetworkPower), Refusal> {
        let origin = AllowedOrigin::new(
            target.scheme,
            target.authority.clone(),
            vec![target.method],
            vec![prefix.to_owned()],
        )
        .map_err(|e| invalid_req(&e.to_string()))?;
        let grantee = self
            .grantee
            .lock()
            .map_or_else(|_| String::new(), |g| g.clone());
        let grant = GrantIssuer::from_roster(&self.roster, &grantee)
            .issue(PowerKind::Network {
                allowed_origins: vec![origin],
            })
            .map_err(|_err| grant_refused(&grantee, target, prefix))?;
        let power = NetworkPower::from_grant(grant)
            .map_err(|_err| grant_refused(&grantee, target, prefix))?;
        Ok((grantee, power))
    }

    fn execute(&self, req: &JsNetworkReq) -> Result<String, Refusal> {
        let target = parse_target(req)?;
        let prefix = target
            .path
            .split_once('?')
            .map_or(target.path.as_str(), |(p, _)| p)
            .to_owned();
        let (grantee, power) = self.issue_power(&target, &prefix)?;
        let headers = self.resolve_headers(req)?;
        let mut http_req = HttpRequest::new(
            target.scheme,
            &target.authority,
            target.method,
            &target.path,
        )
        .with_headers(headers)
        .with_timeout(target.timeout);
        if let Some(body) = &req.body {
            http_req = http_req.with_body(body.clone());
        }
        let (Ok(started), result, Ok(ended)) =
            (now_utc_ms(), power.request(&http_req), now_utc_ms())
        else {
            return Err(net_err("failed to read clock"));
        };
        let resp = result.map_err(|err| match err {
            NetworkError::OriginNotGranted { .. } => grant_refused(&grantee, &target, &prefix),
            NetworkError::InvalidRequest { message } => invalid_req(&message),
            NetworkError::Connect { .. }
            | NetworkError::Io { .. }
            | NetworkError::InvalidResponse { .. }
            | NetworkError::ResponseTooLarge { .. } => net_err(&err.to_string()),
        })?;
        let resp_headers: BTreeMap<String, String> = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect();
        Ok(json!({
            "ok": true,
            "status": resp.status(),
            "headers": resp_headers,
            "body": resp.body(),
            "startedAt": format_utc_iso(started),
            "endedAt": format_utc_iso(ended),
        })
        .to_string())
    }
}

impl JsNetworkBridge for GrantedJsNetworkBridge {
    fn run_network(&self, request_json: &str) -> String {
        let req = match serde_json::from_str::<JsNetworkReq>(request_json) {
            Ok(r) => r,
            Err(e) => return self.record(invalid_req(&format!("invalid network request: {e}"))),
        };
        match self.execute(&req) {
            Ok(reply) => reply,
            Err(refusal) => self.record(refusal),
        }
    }
}

fn validate_secret_headers(req: &JsNetworkReq) -> Result<(), Refusal> {
    let Some(secret_ref) = req.bearer_secret.as_deref() else {
        return Ok(());
    };
    if secret_ref.trim().is_empty() {
        return Err(invalid_req("bearerSecret must be a non-empty string"));
    }
    if req
        .headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"))
    {
        return Err(invalid_req(
            "do not pass both Authorization header and bearerSecret",
        ));
    }
    Ok(())
}

fn parse_target(req: &JsNetworkReq) -> Result<ParsedTarget, Refusal> {
    if req.url.contains('#') {
        return Err(invalid_req("URL must not contain a '#' fragment"));
    }
    let (scheme, rest) = if let Some(after) = req.url.strip_prefix("https://") {
        (NetworkScheme::Https, after)
    } else if let Some(after) = req.url.strip_prefix("http://") {
        (NetworkScheme::Http, after)
    } else {
        return Err(invalid_req(&format!(
            "url {:?} must start with http:// or https://",
            req.url
        )));
    };
    let (authority, path) = split_authority_and_path(rest);
    if authority.is_empty() || authority.contains('@') {
        return Err(invalid_req(&format!(
            "invalid authority {authority:?} in URL"
        )));
    }
    let method_raw = req.method.as_deref().unwrap_or("GET");
    let method = HttpMethod::parse(method_raw)
        .ok_or_else(|| invalid_req(&format!("unsupported HTTP method {method_raw:?}")))?;
    let timeout = match req.timeout_ms {
        None => DEFAULT_NETWORK_TIMEOUT,
        Some(ms) if (1..=MAX_TIMEOUT_MS).contains(&ms) => Duration::from_millis(ms),
        Some(ms) => {
            return Err(invalid_req(&format!(
                "timeoutMs {ms} must be between 1 and {MAX_TIMEOUT_MS}"
            )));
        }
    };
    validate_secret_headers(req)?;
    Ok(ParsedTarget {
        scheme,
        authority: authority.to_owned(),
        path,
        method,
        timeout,
    })
}

fn split_authority_and_path(rest: &str) -> (&str, String) {
    let split = |sep, pfx| {
        rest.split_once(sep).map_or_else(
            || (rest, String::from("/")),
            |(a, t)| (a, format!("{pfx}{t}")),
        )
    };
    match (rest.find('/'), rest.find('?')) {
        (Some(s), Some(q)) if q < s => split('?', "/?"),
        (Some(_), _) => split('/', "/"),
        (None, Some(_)) => split('?', "/?"),
        (None, None) => (rest, String::from("/")),
    }
}

fn grant_refused(grantee: &str, t: &ParsedTarget, prefix: &str) -> Refusal {
    cli_refusal(
        "GRANT_REFUSED",
        format!(
            "grantee {grantee:?} is not granted network access for {} {}://{}{prefix}",
            t.method, t.scheme, t.authority
        ),
        format!(
            "Declare capabilities: [\"network\"] and add {{ scheme: {:?}, authority: {:?}, methods: [{:?}], pathPrefixes: [{prefix:?}] }} to roster.grants[{grantee:?}].network.",
            t.scheme.as_str(),
            t.authority,
            t.method.as_str()
        ),
    )
}

fn secret_not_found(secret_ref: &str) -> Refusal {
    cli_refusal(
        "SECRET_NOT_FOUND",
        format!("secret {secret_ref:?} not found"),
        format!("Add secret {secret_ref:?} to secrets.json in the installation config home."),
    )
}

fn invalid_req(detail: &str) -> Refusal {
    cli_refusal(
        "INVALID_NETWORK_REQUEST",
        format!("invalid network request: {detail}"),
        "Fix the URL, method, headers, or timeoutMs passed to powers.network.",
    )
}

fn net_err(detail: &str) -> Refusal {
    cli_refusal(
        "NETWORK_ERROR",
        format!("network request failed: {detail}"),
        "Check endpoint availability, TLS configuration, and timeoutMs.",
    )
}
