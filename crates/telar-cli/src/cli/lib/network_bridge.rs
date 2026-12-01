use super::config::HostConfig;
use super::home::InstallationHome;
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
use telar_scenario::loader::NetworkStub;
use telar_std::host::{GrantedBridge, format_utc_iso};

const MAX_TIMEOUT_MS: u64 = 15_000;
pub(super) const STUB_ISO_UTC: &str = "1970-01-01T00:00:00.000Z";
type HeaderList = Vec<(String, String)>;
type GrantedNetwork = (String, AllowedOrigin, NetworkPower);

enum NetworkBackend {
    Live(InstallationHome),
    Stub(Vec<NetworkStub>),
}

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
    grantee: Mutex<Option<String>>,
    backend: NetworkBackend,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedBridge for GrantedJsNetworkBridge {
    fn call_as(&self, grantee: Option<String>) {
        if let Ok(mut guard) = self.grantee.lock() {
            *guard = grantee;
        }
    }

    fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }
}

impl GrantedJsNetworkBridge {
    pub(super) fn new(config: &HostConfig, home: InstallationHome) -> Self {
        Self {
            roster: config.spec.roster().clone(),
            grantee: Mutex::new(None),
            backend: NetworkBackend::Live(home),
            last_refusal: Mutex::new(None),
        }
    }

    pub(super) const fn new_stub(roster: RosterSpec, stubs: Vec<NetworkStub>) -> Self {
        Self {
            roster,
            grantee: Mutex::new(None),
            backend: NetworkBackend::Stub(stubs),
            last_refusal: Mutex::new(None),
        }
    }

    fn record(&self, refusal: Refusal) -> String {
        let reply = json!({ "ok": false, "code": refusal.code(), "message": refusal.message() })
            .to_string();
        if let Ok(mut guard) = self.last_refusal.lock() {
            *guard = Some(refusal);
        }
        reply
    }

    fn issue_power(&self, target: &ParsedTarget, prefix: &str) -> Result<GrantedNetwork, Refusal> {
        let origin = AllowedOrigin::new(
            target.scheme,
            target.authority.clone(),
            vec![target.method],
            vec![prefix.to_owned()],
        )
        .map_err(|e| invalid_req(&e.to_string()))?;
        let Some(grantee) = self.grantee.lock().ok().and_then(|g| g.clone()) else {
            return Err(cli_refusal(
                "GRANT_REFUSED",
                "a network call outside a piece operation is not granted",
                "Call powers.network only from a piece's operation.",
            ));
        };
        let grant = GrantIssuer::from_roster(&self.roster, &grantee)
            .issue(PowerKind::Network {
                allowed_origins: vec![origin.clone()],
            })
            .map_err(|_err| grant_refused(&grantee, target, prefix))?;
        let power = NetworkPower::from_grant(grant)
            .map_err(|_err| grant_refused(&grantee, target, prefix))?;
        Ok((grantee, origin, power))
    }

    fn resolve_headers(
        &self,
        grantee: &str,
        origin: &AllowedOrigin,
        target: &ParsedTarget,
        req: &JsNetworkReq,
    ) -> Result<HeaderList, Refusal> {
        let mut headers: HeaderList = req
            .headers
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let Some(secret_ref) = req.bearer_secret.as_deref() else {
            return Ok(headers);
        };
        if !GrantIssuer::allows_network_secret(&self.roster, grantee, secret_ref, origin) {
            let prefix = origin.path_prefixes().first().map_or("/", String::as_str);
            return Err(secret_not_granted(grantee, secret_ref, target, prefix));
        }
        let NetworkBackend::Live(home) = &self.backend else {
            return Ok(headers);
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

    fn execute(&self, req: &JsNetworkReq) -> Result<String, Refusal> {
        let target = parse_target(req)?;
        let prefix = target
            .path
            .split_once('?')
            .map_or(target.path.as_str(), |(p, _)| p)
            .to_owned();
        let (grantee, origin, power) = self.issue_power(&target, &prefix)?;
        let headers = self.resolve_headers(&grantee, &origin, &target, req)?;
        if let NetworkBackend::Stub(stubs) = &self.backend {
            return execute_stub(stubs, &target);
        }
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
        let resp_headers = collapse_headers(resp.headers());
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

fn execute_stub(stubs: &[NetworkStub], target: &ParsedTarget) -> Result<String, Refusal> {
    let matched = stubs.iter().find(|stub| {
        stub.method == target.method
            && stub.path == target.path
            && stub.scheme.is_none_or(|s| s == target.scheme)
            && stub
                .authority
                .as_deref()
                .is_none_or(|a| a.eq_ignore_ascii_case(&target.authority))
    });
    let Some(stub) = matched else {
        return Err(net_err(&format!(
            "world.network: no stub answers {} {}",
            target.method, target.path
        )));
    };
    Ok(json!({
        "ok": true,
        "status": stub.status,
        "headers": {},
        "body": stub.body,
        "startedAt": STUB_ISO_UTC,
        "endedAt": STUB_ISO_UTC,
    })
    .to_string())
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

fn collapse_headers(raw: &[(String, String)]) -> BTreeMap<String, String> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    for (k, v) in raw {
        let key = k.to_ascii_lowercase();
        if key == "set-cookie" || !out.contains_key(&key) {
            out.insert(key, v.clone());
        } else if let Some(prev) = out.get_mut(&key) {
            prev.push_str(", ");
            prev.push_str(v);
        }
    }
    out
}

fn is_loopback_authority(authority: &str) -> bool {
    if let Some(rest) = authority.strip_prefix("[::1]") {
        return rest.is_empty() || rest.starts_with(':');
    }
    let host = authority.split_once(':').map_or(authority, |(h, _)| h);
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

fn validate_secret_request(
    req: &JsNetworkReq,
    scheme: NetworkScheme,
    authority: &str,
) -> Result<(), Refusal> {
    let Some(secret_ref) = req.bearer_secret.as_deref() else {
        return Ok(());
    };
    if secret_ref.trim().is_empty() || secret_ref.trim() != secret_ref {
        return Err(invalid_req(
            "bearerSecret must be a non-empty trimmed string",
        ));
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
    if scheme != NetworkScheme::Https && !is_loopback_authority(authority) {
        return Err(invalid_req(
            "bearerSecret requires https:// (plain http:// is allowed only for loopback 127.0.0.1, [::1], or localhost)",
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
    validate_secret_request(req, scheme, authority)?;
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

fn secret_not_granted(grantee: &str, secret_ref: &str, t: &ParsedTarget, prefix: &str) -> Refusal {
    cli_refusal(
        "SECRET_NOT_GRANTED",
        format!(
            "secret {secret_ref:?} is not granted for {} {}://{}{prefix}",
            t.method, t.scheme, t.authority
        ),
        format!(
            "Add secrets: [{secret_ref:?}] to the matching {}://{}{prefix} entry in roster.grants[{grantee:?}].network.",
            t.scheme.as_str(),
            t.authority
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
