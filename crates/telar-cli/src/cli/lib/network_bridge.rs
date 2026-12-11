use super::config::HostConfig;
use super::refusal::cli_refusal;
use super::runner_impl::now_utc_ms;
use super::secrets::{
    gets_github_token, github_auth_missing, github_secret_not_found, github_token,
    invalid_secret_ref, resolve_env_secret,
};
use core::time::Duration;
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Mutex;
use telar_core::case::Refusal;
use telar_core::protocol::{
    GITHUB_API_AUTHORITY, GITHUB_TOKEN_SECRET_REF, RosterSpec, SecretRef, parse_secret_ref,
};
use telar_core::world::{AllowedOrigin, GrantIssuer, HttpMethod, NetworkScheme, PowerKind};
use telar_js::JsNetworkBridge;
use telar_powers::network::{DEFAULT_NETWORK_TIMEOUT, HttpRequest, NetworkError, NetworkPower};
use telar_scenario::loader::NetworkStub;
use telar_std::host::{GrantedBridge, PieceId, PieceKind, format_utc_iso};

const MAX_TIMEOUT_MS: u64 = 15_000;
pub(super) const STUB_ISO_UTC: &str = "1970-01-01T00:00:00.000Z";
type HeaderList = Vec<(String, String)>;
type GrantedNetwork = (PieceId, AllowedOrigin, NetworkPower);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GithubAuthState {
    NotApplicable,
    Authenticated,
    Anonymous,
}

#[derive(Debug)]
struct ResolvedAuth {
    headers: HeaderList,
    github_auth: GithubAuthState,
}

enum NetworkBackend {
    Live,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum NetworkAccess {
    Full,
    ReadOnly,
}

pub(super) struct GrantedJsNetworkBridge {
    roster: RosterSpec,
    piece: Mutex<Option<PieceId>>,
    backend: NetworkBackend,
    access: NetworkAccess,
    last_refusal: Mutex<Option<Refusal>>,
}

impl GrantedBridge for GrantedJsNetworkBridge {
    fn call_as(&self, piece: Option<PieceId>) {
        if let Ok(mut guard) = self.piece.lock() {
            *guard = piece;
        }
    }

    fn take_refusal(&self) -> Option<Refusal> {
        self.last_refusal.lock().ok().and_then(|mut g| g.take())
    }
}

impl GrantedJsNetworkBridge {
    pub(super) fn new(config: &HostConfig) -> Self {
        Self::live(config.spec.roster().clone(), NetworkAccess::Full)
    }

    pub(super) const fn new_read_only(roster: RosterSpec) -> Self {
        Self::live(roster, NetworkAccess::ReadOnly)
    }

    const fn live(roster: RosterSpec, access: NetworkAccess) -> Self {
        Self {
            roster,
            piece: Mutex::new(None),
            backend: NetworkBackend::Live,
            access,
            last_refusal: Mutex::new(None),
        }
    }

    pub(super) const fn new_stub(roster: RosterSpec, stubs: Vec<NetworkStub>) -> Self {
        Self {
            roster,
            piece: Mutex::new(None),
            backend: NetworkBackend::Stub(stubs),
            access: NetworkAccess::Full,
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
        if self.access == NetworkAccess::ReadOnly
            && !matches!(target.method, HttpMethod::Get | HttpMethod::Head)
        {
            return Err(read_only_refused(target, prefix));
        }
        let origin = AllowedOrigin::new(
            target.scheme,
            target.authority.clone(),
            vec![target.method],
            vec![prefix.to_owned()],
        )
        .map_err(|e| invalid_req(&e.to_string()))?;
        let Some(piece) = self.piece.lock().ok().and_then(|g| g.clone()) else {
            return Err(cli_refusal(
                "GRANT_REFUSED",
                "a network call outside a piece operation is not granted",
                "Call powers.network only from a piece's operation.",
            ));
        };
        let grantee = piece.grantee();
        let grant = GrantIssuer::from_roster(&self.roster, grantee)
            .issue(PowerKind::Network {
                allowed_origins: vec![origin.clone()],
            })
            .map_err(|_err| grant_refused(grantee, target, prefix))?;
        let power = NetworkPower::from_grant(grant)
            .map_err(|_err| grant_refused(grantee, target, prefix))?;
        Ok((piece, origin, power))
    }

    fn resolve_auth(
        &self,
        piece: &PieceId,
        origin: &AllowedOrigin,
        target: &ParsedTarget,
        req: &JsNetworkReq,
    ) -> Result<ResolvedAuth, Refusal> {
        resolve_auth_with(
            AuthContext {
                roster: &self.roster,
                backend: &self.backend,
                piece,
                origin,
                target,
                req,
            },
            resolve_env_secret,
            github_token,
        )
    }

    fn execute(&self, req: &JsNetworkReq) -> Result<String, Refusal> {
        let target = parse_target(req)?;
        let prefix = target
            .path
            .split_once('?')
            .map_or(target.path.as_str(), |(p, _)| p)
            .to_owned();
        let (piece, origin, power) = self.issue_power(&target, &prefix)?;
        let auth = self.resolve_auth(&piece, &origin, &target, req)?;
        if let NetworkBackend::Stub(stubs) = &self.backend {
            return execute_stub(stubs, &target);
        }
        let mut http_req = HttpRequest::new(
            target.scheme,
            &target.authority,
            target.method,
            &target.path,
        )
        .with_headers(auth.headers)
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
            NetworkError::OriginNotGranted { .. } => {
                grant_refused(piece.grantee(), &target, &prefix)
            }
            NetworkError::InvalidRequest { message } => invalid_req(&message),
            NetworkError::Connect { .. }
            | NetworkError::Io { .. }
            | NetworkError::InvalidResponse { .. }
            | NetworkError::ResponseTooLarge { .. } => net_err(&err.to_string()),
        })?;
        check_github_auth_status(auth.github_auth, resp.status())?;
        let body = resp.body().map_err(|err| net_err(&err.to_string()))?;
        let resp_headers = collapse_headers(resp.headers());
        Ok(json!({
            "ok": true,
            "status": resp.status(),
            "headers": resp_headers,
            "body": body,
            "startedAt": format_utc_iso(started),
            "endedAt": format_utc_iso(ended),
        })
        .to_string())
    }
}

#[derive(Clone, Copy)]
struct AuthContext<'a> {
    roster: &'a RosterSpec,
    backend: &'a NetworkBackend,
    piece: &'a PieceId,
    origin: &'a AllowedOrigin,
    target: &'a ParsedTarget,
    req: &'a JsNetworkReq,
}

fn resolve_auth_with(
    ctx: AuthContext<'_>,
    resolve_env: impl FnOnce(&str) -> Result<String, Refusal>,
    resolve_github: impl FnOnce() -> Option<String>,
) -> Result<ResolvedAuth, Refusal> {
    let mut headers: HeaderList = ctx
        .req
        .headers
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if ctx.req.bearer_secret.is_some() {
        return resolve_explicit_secret(ctx, headers, resolve_env, resolve_github);
    }
    let auto_github = matches!(ctx.backend, NetworkBackend::Live)
        && gets_github_token(ctx.piece, ctx.target.scheme, &ctx.target.authority)
        && !has_auth_header(ctx.req);
    if !auto_github {
        return Ok(ResolvedAuth {
            headers,
            github_auth: GithubAuthState::NotApplicable,
        });
    }
    let github_auth = resolve_github().map_or(GithubAuthState::Anonymous, |val| {
        headers.push((String::from("Authorization"), format!("Bearer {val}")));
        GithubAuthState::Authenticated
    });
    Ok(ResolvedAuth {
        headers,
        github_auth,
    })
}

fn resolve_explicit_secret(
    ctx: AuthContext<'_>,
    mut headers: HeaderList,
    resolve_env: impl FnOnce(&str) -> Result<String, Refusal>,
    resolve_github: impl FnOnce() -> Option<String>,
) -> Result<ResolvedAuth, Refusal> {
    let Some(secret_ref) = ctx.req.bearer_secret.as_deref() else {
        return Ok(ResolvedAuth {
            headers,
            github_auth: GithubAuthState::NotApplicable,
        });
    };
    let Some(parsed) = parse_secret_ref(secret_ref) else {
        return Err(invalid_secret_ref(secret_ref));
    };
    if matches!(parsed, SecretRef::GithubToken)
        && !matches!(
            ctx.piece.kind(),
            PieceKind::Observer | PieceKind::Action | PieceKind::InstallWarn
        )
    {
        return Err(github_secret_piece_refused(ctx.piece));
    }
    if !GrantIssuer::allows_network_secret(ctx.roster, ctx.piece.grantee(), secret_ref, ctx.origin)
    {
        let prefix = ctx
            .origin
            .path_prefixes()
            .first()
            .map_or("/", String::as_str);
        return Err(secret_not_granted(
            ctx.piece.grantee(),
            secret_ref,
            ctx.target,
            prefix,
        ));
    }
    if matches!(ctx.backend, NetworkBackend::Live) {
        let val = match parsed {
            SecretRef::Env(_) => resolve_env(secret_ref)?,
            SecretRef::GithubToken => resolve_github().ok_or_else(github_secret_not_found)?,
        };
        headers.push((String::from("Authorization"), format!("Bearer {val}")));
    }
    Ok(ResolvedAuth {
        headers,
        github_auth: GithubAuthState::NotApplicable,
    })
}

fn check_github_auth_status(state: GithubAuthState, status: u16) -> Result<(), Refusal> {
    if state == GithubAuthState::Anonymous && matches!(status, 401 | 403 | 404) {
        return Err(github_auth_missing(status));
    }
    Ok(())
}

fn has_auth_header(req: &JsNetworkReq) -> bool {
    req.headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case("authorization"))
}

fn stub_matches(stub: &NetworkStub, target: &ParsedTarget, path: &str) -> bool {
    stub.method == target.method
        && stub.path == path
        && stub.scheme.is_none_or(|s| s == target.scheme)
        && stub
            .authority
            .as_deref()
            .is_none_or(|a| a.eq_ignore_ascii_case(&target.authority))
}

fn execute_stub(stubs: &[NetworkStub], target: &ParsedTarget) -> Result<String, Refusal> {
    let base_path = target.path.split_once('?').map(|(p, _)| p);
    let matched = stubs
        .iter()
        .find(|stub| stub_matches(stub, target, &target.path))
        .or_else(|| {
            base_path.and_then(|p| {
                stubs
                    .iter()
                    .find(|stub| !stub.path.contains('?') && stub_matches(stub, target, p))
            })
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
    let Some(parsed) = parse_secret_ref(secret_ref) else {
        return Err(invalid_secret_ref(secret_ref));
    };
    if has_auth_header(req) {
        return Err(invalid_req(
            "do not pass both Authorization header and bearerSecret",
        ));
    }
    match parsed {
        SecretRef::Env(_) => {
            if scheme != NetworkScheme::Https && !is_loopback_authority(authority) {
                return Err(invalid_req(
                    "bearerSecret requires https:// (plain http:// is allowed only for loopback 127.0.0.1, [::1], or localhost)",
                ));
            }
        }
        SecretRef::GithubToken => {
            if scheme != NetworkScheme::Https
                || !authority.eq_ignore_ascii_case(GITHUB_API_AUTHORITY)
            {
                return Err(invalid_req(&format!(
                    "bearerSecret {GITHUB_TOKEN_SECRET_REF:?} is only allowed for https://{GITHUB_API_AUTHORITY}"
                )));
            }
        }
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

fn read_only_refused(t: &ParsedTarget, prefix: &str) -> Refusal {
    cli_refusal(
        "GRANT_REFUSED",
        format!(
            "read-only network access refuses {} {}://{}{prefix}",
            t.method, t.scheme, t.authority
        ),
        "Use GET or HEAD inside read-only network hooks such as install:warn.",
    )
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

fn github_secret_piece_refused(piece: &PieceId) -> Refusal {
    cli_refusal(
        "GRANT_REFUSED",
        format!(
            "secret {GITHUB_TOKEN_SECRET_REF:?} is only allowed for observers, actions, and install:warn, not {} {}",
            piece.kind().as_str(),
            piece.as_str()
        ),
        format!(
            "Use bearerSecret {GITHUB_TOKEN_SECRET_REF:?} only from a granted observer or action, or install:warn."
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
            "Add secrets: [{secret_ref:?}] to the matching {} {}://{}{prefix} entry in roster.grants[{grantee:?}].network.",
            t.method,
            t.scheme.as_str(),
            t.authority
        ),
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

#[cfg(test)]
mod tests {
    use super::{
        AuthContext, GithubAuthState, JsNetworkReq, NetworkBackend, ParsedTarget, ResolvedAuth,
        check_github_auth_status, resolve_auth_with, validate_secret_request,
    };
    use core::time::Duration;
    use std::collections::BTreeMap;
    use telar_core::case::Refusal;
    use telar_core::protocol::{RosterSpec, StoredInstallationSpec};
    use telar_core::world::{AllowedOrigin, HttpMethod, NetworkScheme};
    use telar_std::host::PieceId;

    fn roster_from_grants(grants_json: &str) -> RosterSpec {
        roster_from_checks_and_grants("{}", grants_json)
    }

    fn roster_from_checks_and_grants(checks_json: &str, grants_json: &str) -> RosterSpec {
        let raw = format!(
            r#"{{
              "format":"telar.spec/1","name":"demo",              "schemas":{{"empty":{{"kind":"struct","fields":{{}}}}}},
              "classes":{{"ops":{{"authorizedRoles":["w"],"requires":[],"admitsImpossible":false}}}},
              "roles":{{"w":{{"view":"all"}}}},
              "checks":{checks_json},"actions":{{}},"messages":{{}},"root":"p",
              "protocols":{{"p":{{"states":["open","done"],"start":"open","final":["done"],"data":"empty","children":[],"steps":[{{"name":"go","from":"open","to":"done","needs":[{{"kind":"answer","roles":["w"],"shape":"empty"}}],"then":[]}}]}}}},
              "roster":{{"seating":{{}},"caps":{{}},"grants":{grants_json}}}
            }}"#
        );
        StoredInstallationSpec::from_json_str(&raw)
            .unwrap()
            .admit()
            .unwrap()
            .roster()
            .clone()
    }

    fn req_for(url: &str, bearer: Option<&str>) -> JsNetworkReq {
        JsNetworkReq {
            url: url.to_owned(),
            method: Some(String::from("GET")),
            headers: BTreeMap::new(),
            body: None,
            bearer_secret: bearer.map(str::to_owned),
            timeout_ms: None,
        }
    }

    fn target_for(
        scheme: NetworkScheme,
        authority: &str,
        method: HttpMethod,
        path: &str,
    ) -> (ParsedTarget, AllowedOrigin) {
        let origin =
            AllowedOrigin::new(scheme, authority, vec![method], vec![path.to_owned()]).unwrap();
        let target = ParsedTarget {
            scheme,
            authority: authority.to_owned(),
            path: path.to_owned(),
            method,
            timeout: Duration::from_secs(5),
        };
        (target, origin)
    }

    fn call_auth(
        roster: &RosterSpec,
        piece: &str,
        req: &JsNetworkReq,
        target: &(ParsedTarget, AllowedOrigin),
        gh: Option<&str>,
    ) -> Result<ResolvedAuth, Refusal> {
        resolve_auth_with(
            AuthContext {
                roster,
                backend: &NetworkBackend::Live,
                piece: &PieceId::parse(piece).unwrap(),
                origin: &target.1,
                target: &target.0,
                req,
            },
            |_| Ok(String::from("read-val")),
            || gh.map(str::to_owned),
        )
    }

    fn assert_github_piece_auth(roster: &RosterSpec, piece: &str, path: &str) {
        let gh = target_for(
            NetworkScheme::Https,
            "api.github.com",
            HttpMethod::Get,
            path,
        );
        let req = req_for(&format!("https://api.github.com{path}"), None);
        let authed = call_auth(roster, piece, &req, &gh, Some("gh_fake_tok")).unwrap();
        assert_eq!(
            authed.github_auth,
            GithubAuthState::Authenticated,
            "{piece}"
        );
        assert_eq!(
            authed.headers,
            vec![(
                String::from("Authorization"),
                String::from("Bearer gh_fake_tok")
            )],
            "{piece}"
        );
        let anon = call_auth(roster, piece, &req, &gh, None).unwrap();
        assert_eq!(anon.github_auth, GithubAuthState::Anonymous, "{piece}");
        assert_eq!(anon.headers, Vec::<(String, String)>::new(), "{piece}");

        let local_t = target_for(NetworkScheme::Http, "127.0.0.1:8080", HttpMethod::Get, path);
        let local_req = req_for(&format!("http://127.0.0.1:8080{path}"), None);
        let local = call_auth(roster, piece, &local_req, &local_t, Some("gh_fake_tok")).unwrap();
        assert_eq!(local.github_auth, GithubAuthState::NotApplicable, "{piece}");
        assert_eq!(local.headers, Vec::<(String, String)>::new(), "{piece}");
    }

    #[test]
    fn github_bearer_goes_only_to_github_pieces_on_https_api_github_com() {
        let roster = roster_from_grants(
            r#"{"telar.std":{"network":[{"scheme":"https","authority":"api.github.com","methods":["GET"],"pathPrefixes":["/repos/"]},{"scheme":"http","authority":"127.0.0.1:8080","methods":["GET"],"pathPrefixes":["/repos/"]}]},"acme":{"network":[{"scheme":"https","authority":"api.github.com","methods":["GET"],"pathPrefixes":["/repos/"]}]}}"#,
        );
        for (piece, path) in [
            (
                "telar.std/observe/github-checks/1",
                "/repos/org/r/commits/abc/check-runs",
            ),
            (
                "telar.std/observe/github-pull/1",
                "/repos/org/r/commits/abc/pulls",
            ),
        ] {
            assert_github_piece_auth(&roster, piece, path);
        }

        let path = "/repos/org/r/commits/abc/pulls";
        let gh = target_for(
            NetworkScheme::Https,
            "api.github.com",
            HttpMethod::Get,
            path,
        );
        let req = req_for(&format!("https://api.github.com{path}"), None);
        for other in [
            "telar.std/observe/http-status/1",
            "acme/observe/github-checks/1",
            "acme/observe/github-pull/1",
        ] {
            let got = call_auth(&roster, other, &req, &gh, Some("gh_fake_tok")).unwrap();
            assert_eq!(got.github_auth, GithubAuthState::NotApplicable, "{other}");
            assert_eq!(got.headers, Vec::<(String, String)>::new(), "{other}");
        }
    }

    #[test]
    fn github_auth_missing_triggers_only_on_anonymous_401_403_or_404() {
        for status in [401, 403, 404] {
            let err = check_github_auth_status(GithubAuthState::Anonymous, status).unwrap_err();
            assert_eq!(err.code(), "GITHUB_AUTH_MISSING");
            assert_eq!(err.fix(), "run `gh auth login`, or set GH_TOKEN");
            assert!(check_github_auth_status(GithubAuthState::Authenticated, status).is_ok());
            assert!(check_github_auth_status(GithubAuthState::NotApplicable, status).is_ok());
        }
        assert!(check_github_auth_status(GithubAuthState::Anonymous, 200).is_ok());
        assert!(check_github_auth_status(GithubAuthState::Anonymous, 500).is_ok());
    }

    #[test]
    fn grant_entry_does_not_lend_its_secret_to_another_method_or_path_on_same_origin() {
        let roster = roster_from_grants(
            r#"{
              "acme":{"network":[
                {"scheme":"https","authority":"api.example.test","methods":["GET"],"pathPrefixes":["/read/"],"secrets":["env:READ_KEY"]},
                {"scheme":"https","authority":"api.example.test","methods":["PUT"],"pathPrefixes":["/read/"]},
                {"scheme":"https","authority":"api.example.test","methods":["GET"],"pathPrefixes":["/other/"]}
              ]}
            }"#,
        );
        let req = req_for("https://api.example.test/read/item", Some("env:READ_KEY"));
        let get_read = target_for(
            NetworkScheme::Https,
            "api.example.test",
            HttpMethod::Get,
            "/read/item",
        );
        let ok = call_auth(&roster, "acme/observe/read/1", &req, &get_read, None).unwrap();
        assert_eq!(
            ok.headers,
            vec![(
                String::from("Authorization"),
                String::from("Bearer read-val")
            )]
        );

        let put_read = target_for(
            NetworkScheme::Https,
            "api.example.test",
            HttpMethod::Put,
            "/read/item",
        );
        assert_eq!(
            call_auth(&roster, "acme/observe/read/1", &req, &put_read, None)
                .unwrap_err()
                .code(),
            "SECRET_NOT_GRANTED"
        );

        let get_other = target_for(
            NetworkScheme::Https,
            "api.example.test",
            HttpMethod::Get,
            "/other/item",
        );
        assert_eq!(
            call_auth(&roster, "acme/observe/read/1", &req, &get_other, None)
                .unwrap_err()
                .code(),
            "SECRET_NOT_GRANTED"
        );
    }

    #[test]
    fn github_token_secret_allows_granted_observers_and_actions_and_fails_closed() {
        let roster = roster_from_checks_and_grants(
            r#"{"ci":{"input":"empty","observe":{"observer":"acme/observe/ci/1","params":{}}}}"#,
            r#"{"acme":{"network":[{"scheme":"https","authority":"api.github.com","methods":["GET"],"pathPrefixes":["/repos/"],"secrets":["github:token"]},{"scheme":"https","authority":"api.github.com","methods":["POST"],"pathPrefixes":["/repos/"]}]}}"#,
        );
        let get_repo = target_for(
            NetworkScheme::Https,
            "api.github.com",
            HttpMethod::Get,
            "/repos/o/r",
        );
        let req = req_for("https://api.github.com/repos/o/r", Some("github:token"));
        for piece in ["acme/observe/ci/1", "acme/action/rerun/1"] {
            let ok = call_auth(&roster, piece, &req, &get_repo, Some("ghp_tok")).unwrap();
            assert_eq!(
                ok.headers,
                vec![(
                    String::from("Authorization"),
                    String::from("Bearer ghp_tok")
                )],
                "{piece}"
            );
            let miss = call_auth(&roster, piece, &req, &get_repo, None).unwrap_err();
            assert_eq!(miss.code(), "SECRET_NOT_FOUND", "{piece}");
            assert_eq!(miss.fix(), "run `gh auth login`, or set GH_TOKEN");
        }
        let post_repo = target_for(
            NetworkScheme::Https,
            "api.github.com",
            HttpMethod::Post,
            "/repos/o/r",
        );
        assert_eq!(
            call_auth(
                &roster,
                "acme/observe/ci/1",
                &req,
                &post_repo,
                Some("ghp_tok")
            )
            .unwrap_err()
            .code(),
            "SECRET_NOT_GRANTED"
        );
    }

    #[test]
    fn github_token_secret_refuses_non_observer_non_action_pieces_on_live_and_stub() {
        let roster = roster_from_checks_and_grants(
            r#"{"ci":{"input":"empty","observe":{"observer":"acme/observe/ci/1","params":{}}}}"#,
            r#"{"acme":{"network":[{"scheme":"https","authority":"api.github.com","methods":["GET"],"pathPrefixes":["/repos/"],"secrets":["github:token"]}]}}"#,
        );
        let get_repo = target_for(
            NetworkScheme::Https,
            "api.github.com",
            HttpMethod::Get,
            "/repos/o/r",
        );
        let req = req_for("https://api.github.com/repos/o/r", Some("github:token"));
        for piece in [
            "acme/runner/net/1",
            "acme/source/inbox/1",
            "acme/hook/send/1",
            "acme/other/x/1",
        ] {
            assert_piece_refused_github_token(&roster, piece, &get_repo, &req);
        }
    }

    fn assert_piece_refused_github_token(
        roster: &RosterSpec,
        piece: &str,
        target: &(ParsedTarget, AllowedOrigin),
        req: &JsNetworkReq,
    ) {
        let piece_id = PieceId::parse(piece).unwrap();
        for backend in [NetworkBackend::Live, NetworkBackend::Stub(Vec::new())] {
            let mut env_called = false;
            let mut gh_called = false;
            let ctx = AuthContext {
                roster,
                backend: &backend,
                piece: &piece_id,
                origin: &target.1,
                target: &target.0,
                req,
            };
            let err = resolve_auth_with(
                ctx,
                |_| {
                    env_called = true;
                    Ok(String::new())
                },
                || {
                    gh_called = true;
                    Some(String::from("ghp_should_not_read"))
                },
            )
            .unwrap_err();
            assert_eq!(err.code(), "GRANT_REFUSED", "{piece}");
            assert!(err.message().contains("github:token"), "{piece}: {err:?}");
            assert!(!env_called && !gh_called, "{piece}");
        }
    }

    #[test]
    fn github_token_request_validation_locks_to_https_api_github_com() {
        let req = req_for("https://api.github.com/repos/o/r", Some("github:token"));
        assert!(validate_secret_request(&req, NetworkScheme::Https, "api.github.com").is_ok());
        assert!(validate_secret_request(&req, NetworkScheme::Https, "API.GITHUB.COM").is_ok());
        for (scheme, authority) in [
            (NetworkScheme::Http, "api.github.com"),
            (NetworkScheme::Http, "127.0.0.1:9"),
            (NetworkScheme::Http, "localhost:8080"),
            (NetworkScheme::Https, "api.github.com:443"),
            (NetworkScheme::Https, "example.com"),
            (NetworkScheme::Https, "api.github.com.evil.test"),
        ] {
            let err = validate_secret_request(&req, scheme, authority).unwrap_err();
            assert_eq!(
                err.code(),
                "INVALID_NETWORK_REQUEST",
                "{scheme}://{authority}"
            );
            assert!(
                err.message().contains("github:token") && err.message().contains("api.github.com"),
                "{err:?}"
            );
        }
        let mut with_auth = req;
        with_auth
            .headers
            .insert(String::from("Authorization"), String::from("Bearer x"));
        assert_eq!(
            validate_secret_request(&with_auth, NetworkScheme::Https, "api.github.com")
                .unwrap_err()
                .code(),
            "INVALID_NETWORK_REQUEST"
        );
    }

    #[test]
    fn github_token_secret_allows_install_warn_under_read_only_grant() {
        let roster = roster_from_checks_and_grants(
            r#"{"ci":{"input":"empty","observe":{"observer":"acme/observe/ci/1","params":{}}}}"#,
            r#"{"acme":{"network":[{"scheme":"https","authority":"api.github.com","methods":["GET"],"pathPrefixes":["/repos/"],"secrets":["github:token"]},{"scheme":"https","authority":"api.github.com","methods":["POST"],"pathPrefixes":["/repos/"]}]}}"#,
        );
        let get_repo = target_for(
            NetworkScheme::Https,
            "api.github.com",
            HttpMethod::Get,
            "/repos/o/r/releases",
        );
        let req = req_for(
            "https://api.github.com/repos/o/r/releases",
            Some("github:token"),
        );
        let run = |piece: &PieceId, tok: Option<&str>| {
            resolve_auth_with(
                AuthContext {
                    roster: &roster,
                    backend: &NetworkBackend::Live,
                    piece,
                    origin: &get_repo.1,
                    target: &get_repo.0,
                    req: &req,
                },
                |_| Ok(String::new()),
                || tok.map(str::to_owned),
            )
        };
        let piece = PieceId::install_warn("acme");
        assert_eq!(
            run(&piece, Some("ghp_warn_tok")).unwrap().headers,
            vec![(
                String::from("Authorization"),
                String::from("Bearer ghp_warn_tok")
            )]
        );
        assert_eq!(run(&piece, None).unwrap_err().code(), "SECRET_NOT_FOUND");
        let parsed = PieceId::parse("acme/install/warn/1").unwrap();
        assert_eq!(
            run(&parsed, Some("ghp_warn_tok")).unwrap_err().code(),
            "GRANT_REFUSED"
        );
    }
}
