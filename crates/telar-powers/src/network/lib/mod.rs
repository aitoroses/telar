mod http;

use core::time::Duration;
use telar_core::world::{AllowedOrigin, Grant, GrantError, HttpMethod, NetworkScheme, PowerKind};
use thiserror::Error;
use ureq::http::Response as UreqResponse;

pub const DEFAULT_NETWORK_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_HTTPS_BODY_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NetworkError {
    #[error("network request not granted: {method} {scheme}://{authority}{path}")]
    OriginNotGranted {
        scheme: NetworkScheme,
        authority: String,
        method: HttpMethod,
        path: String,
    },
    #[error("invalid network request: {message}")]
    InvalidRequest { message: String },
    #[error("failed to resolve or connect to {authority}: {message}")]
    Connect { authority: String, message: String },
    #[error("network I/O error: {message}")]
    Io { message: String },
    #[error("invalid HTTP response: {message}")]
    InvalidResponse { message: String },
    #[error("network response exceeded {limit_bytes} bytes")]
    ResponseTooLarge { limit_bytes: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    scheme: NetworkScheme,
    authority: String,
    method: HttpMethod,
    path: String,
    headers: Vec<(String, String)>,
    body: Option<String>,
    timeout: Duration,
}

impl HttpRequest {
    #[must_use]
    pub fn new(
        scheme: NetworkScheme,
        authority: impl Into<String>,
        method: HttpMethod,
        path: impl Into<String>,
    ) -> Self {
        Self {
            scheme,
            authority: authority.into(),
            method,
            path: path.into(),
            headers: Vec::new(),
            body: None,
            timeout: DEFAULT_NETWORK_TIMEOUT,
        }
    }

    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    #[must_use]
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.headers.extend(headers);
        self
    }

    #[must_use]
    pub fn with_body(mut self, body: impl Into<String>) -> Self {
        self.body = Some(body.into());
        self
    }

    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    #[must_use]
    pub const fn scheme(&self) -> NetworkScheme {
        self.scheme
    }

    #[must_use]
    pub fn authority(&self) -> &str {
        &self.authority
    }

    #[must_use]
    pub const fn method(&self) -> HttpMethod {
        self.method
    }

    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    #[must_use]
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    #[must_use]
    pub fn body(&self) -> Option<&str> {
        self.body.as_deref()
    }

    #[must_use]
    pub const fn timeout(&self) -> Duration {
        self.timeout
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResponse {
    pub(super) const fn new(status: u16, headers: Vec<(String, String)>, body: String) -> Self {
        Self {
            status,
            headers,
            body,
        }
    }

    #[must_use]
    pub const fn status(&self) -> u16 {
        self.status
    }

    #[must_use]
    pub fn headers(&self) -> &[(String, String)] {
        &self.headers
    }

    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    #[must_use]
    pub fn body(&self) -> &str {
        &self.body
    }

    #[must_use]
    pub const fn is_success(&self) -> bool {
        self.status >= 200 && self.status < 300
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkPower {
    grant: Grant,
    allowed_origins: Vec<AllowedOrigin>,
}

impl NetworkPower {
    pub fn from_grant(grant: Grant) -> Result<Self, GrantError> {
        match grant.kind() {
            PowerKind::Network { allowed_origins } => {
                let allowed_origins = allowed_origins.clone();
                Ok(Self {
                    grant,
                    allowed_origins,
                })
            }
            PowerKind::Process { .. } | PowerKind::Files { .. } | PowerKind::Clock => {
                Err(GrantError::WrongPower {
                    expected: PowerKind::Network {
                        allowed_origins: Vec::new(),
                    },
                    actual: grant.kind().clone(),
                })
            }
        }
    }

    pub fn get_text(&self, url: &str) -> Result<String, String> {
        let (authority, path) = parse_https_url(url)?;
        let permitted = self
            .allowed_origins
            .iter()
            .any(|origin| origin.matches(NetworkScheme::Https, authority, HttpMethod::Get, path));
        if !permitted {
            return Err(format!("network access is not granted for {url}"));
        }
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        agent
            .get(url)
            .call()
            .map_err(|err| err.to_string())?
            .body_mut()
            .with_config()
            .limit(16 * 1024 * 1024)
            .read_to_string()
            .map_err(|err| err.to_string())
    }

    #[must_use]
    pub const fn grant(&self) -> &Grant {
        &self.grant
    }

    #[must_use]
    pub fn allowed_origins(&self) -> &[AllowedOrigin] {
        &self.allowed_origins
    }

    pub fn request(&self, req: &HttpRequest) -> Result<HttpResponse, NetworkError> {
        validate_request(req)?;
        let permitted = self
            .allowed_origins
            .iter()
            .any(|origin| origin.matches(req.scheme, &req.authority, req.method, &req.path));
        if !permitted {
            return Err(NetworkError::OriginNotGranted {
                scheme: req.scheme,
                authority: req.authority.clone(),
                method: req.method,
                path: req.path.clone(),
            });
        }
        match req.scheme {
            NetworkScheme::Http => http::send_http(req),
            NetworkScheme::Https => send_https(req),
        }
    }
}

fn parse_https_url(url: &str) -> Result<(&str, &str), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| format!("expected https URL, got {url:?}"))?;
    let (authority, path) = rest.find('/').map_or((rest, "/"), |idx| rest.split_at(idx));
    if authority.is_empty() {
        return Err(format!("missing authority in URL {url:?}"));
    }
    Ok((authority, path))
}

fn send_https(req: &HttpRequest) -> Result<HttpResponse, NetworkError> {
    let url = format!("https://{}{}", req.authority, req.path);
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(req.timeout))
        .build()
        .new_agent();
    let mut response = dispatch_ureq(&agent, req, &url)?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(k, v)| {
            v.to_str()
                .ok()
                .map(|val| (k.as_str().to_owned(), val.to_owned()))
        })
        .collect();
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_HTTPS_BODY_BYTES)
        .read_to_string()
        .map_err(|err| NetworkError::Io {
            message: err.to_string(),
        })?;
    Ok(HttpResponse::new(status, headers, body))
}

fn dispatch_ureq(
    agent: &ureq::Agent,
    req: &HttpRequest,
    url: &str,
) -> Result<UreqResponse<ureq::Body>, NetworkError> {
    let map_err = |err: ureq::Error| NetworkError::Connect {
        authority: req.authority.clone(),
        message: err.to_string(),
    };
    match req.method {
        HttpMethod::Get => {
            let mut builder = agent.get(url);
            for (name, value) in &req.headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            builder.call().map_err(map_err)
        }
        HttpMethod::Head => {
            let mut builder = agent.head(url);
            for (name, value) in &req.headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            builder.call().map_err(map_err)
        }
        HttpMethod::Delete => {
            let mut builder = agent.delete(url);
            for (name, value) in &req.headers {
                builder = builder.header(name.as_str(), value.as_str());
            }
            builder.call().map_err(map_err)
        }
        HttpMethod::Post | HttpMethod::Put | HttpMethod::Patch => {
            dispatch_ureq_with_body(agent, req, url)
        }
    }
}

fn dispatch_ureq_with_body(
    agent: &ureq::Agent,
    req: &HttpRequest,
    url: &str,
) -> Result<UreqResponse<ureq::Body>, NetworkError> {
    let mut builder = match req.method {
        HttpMethod::Put => agent.put(url),
        HttpMethod::Patch => agent.patch(url),
        HttpMethod::Post | HttpMethod::Get | HttpMethod::Head | HttpMethod::Delete => {
            agent.post(url)
        }
    };
    for (name, value) in &req.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let body = req.body.as_deref().unwrap_or("");
    builder.send(body).map_err(|err| NetworkError::Connect {
        authority: req.authority.clone(),
        message: err.to_string(),
    })
}

fn validate_request(req: &HttpRequest) -> Result<(), NetworkError> {
    if req.authority.is_empty() || has_crlf_or_space(&req.authority) {
        return Err(NetworkError::InvalidRequest {
            message: format!("invalid authority {:?}", req.authority),
        });
    }
    if !req.path.starts_with('/') || has_crlf_or_space(&req.path) {
        return Err(NetworkError::InvalidRequest {
            message: format!("invalid request path {:?}", req.path),
        });
    }
    for (name, value) in &req.headers {
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b':' && b != b'\r' && b != b'\n')
        {
            return Err(NetworkError::InvalidRequest {
                message: format!("invalid header name {name:?}"),
            });
        }
        if value.contains('\r') || value.contains('\n') || value.contains('\0') {
            return Err(NetworkError::InvalidRequest {
                message: format!("header {name:?} value contains CR, LF, or NUL"),
            });
        }
    }
    Ok(())
}

fn has_crlf_or_space(raw: &str) -> bool {
    raw.bytes().any(|b| b.is_ascii_control() || b == b' ')
}
