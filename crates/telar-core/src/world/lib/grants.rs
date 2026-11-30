use crate::protocol::{CaseId, GranteeGrants, NetworkGrantDecl, RosterSpec};
use core::fmt;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CommandError {
    #[error(
        "invalid command executable {value:?}: must be non-empty trimmed text without control characters"
    )]
    InvalidExecutable { value: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CommandMatch {
    Exact,
    Prefix,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AllowedCommand {
    executable: String,
    args: Vec<String>,
    mode: CommandMatch,
}

impl AllowedCommand {
    pub fn new(executable: impl Into<String>, args: Vec<String>) -> Result<Self, CommandError> {
        Self::with_mode(executable, args, CommandMatch::Exact)
    }

    pub fn prefix(
        executable: impl Into<String>,
        arg_prefix: Vec<String>,
    ) -> Result<Self, CommandError> {
        Self::with_mode(executable, arg_prefix, CommandMatch::Prefix)
    }

    fn with_mode(
        executable: impl Into<String>,
        args: Vec<String>,
        mode: CommandMatch,
    ) -> Result<Self, CommandError> {
        let executable = executable.into();
        if !CaseId::is_valid_non_empty(&executable) {
            return Err(CommandError::InvalidExecutable { value: executable });
        }
        Ok(Self {
            executable,
            args,
            mode,
        })
    }

    #[must_use]
    pub fn executable(&self) -> &str {
        &self.executable
    }

    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.args
    }

    #[must_use]
    pub const fn match_mode(&self) -> CommandMatch {
        self.mode
    }

    #[must_use]
    pub const fn is_prefix(&self) -> bool {
        matches!(self.mode, CommandMatch::Prefix)
    }

    #[must_use]
    pub fn matches(&self, executable: &str, args: &[String]) -> bool {
        if self.executable != executable {
            return false;
        }
        match self.mode {
            CommandMatch::Exact => self.args.as_slice() == args,
            CommandMatch::Prefix => args.starts_with(&self.args),
        }
    }

    #[must_use]
    pub fn subsumes(&self, requested: &Self) -> bool {
        if self.executable != requested.executable {
            return false;
        }
        match (self.mode, requested.mode) {
            (CommandMatch::Exact, CommandMatch::Exact) => self.args == requested.args,
            (CommandMatch::Exact, CommandMatch::Prefix) => false,
            (CommandMatch::Prefix, CommandMatch::Exact | CommandMatch::Prefix) => {
                requested.args.starts_with(&self.args)
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NetworkScheme {
    Http,
    Https,
}

impl NetworkScheme {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "http" => Some(Self::Http),
            "https" => Some(Self::Https),
            _ => None,
        }
    }

    #[must_use]
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

impl fmt::Display for NetworkScheme {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
}

impl HttpMethod {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
            Self::Head => "HEAD",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "GET" => Some(Self::Get),
            "POST" => Some(Self::Post),
            "PUT" => Some(Self::Put),
            "PATCH" => Some(Self::Patch),
            "DELETE" => Some(Self::Delete),
            "HEAD" => Some(Self::Head),
            _ => None,
        }
    }
}

impl fmt::Display for HttpMethod {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OriginError {
    #[error("invalid network authority {value:?}")]
    InvalidAuthority { value: String },
    #[error("invalid network path prefix {value:?}: must start with '/' without '..' segments")]
    InvalidPathPrefix { value: String },
    #[error("network grant requires at least one HTTP method")]
    EmptyMethods,
    #[error("network grant requires at least one path prefix")]
    EmptyPathPrefixes,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AllowedOrigin {
    scheme: NetworkScheme,
    authority: String,
    methods: Vec<HttpMethod>,
    path_prefixes: Vec<String>,
}

impl AllowedOrigin {
    pub fn new(
        scheme: NetworkScheme,
        authority: impl Into<String>,
        methods: Vec<HttpMethod>,
        path_prefixes: Vec<String>,
    ) -> Result<Self, OriginError> {
        let authority = authority.into();
        if !is_valid_authority(&authority) {
            return Err(OriginError::InvalidAuthority { value: authority });
        }
        if methods.is_empty() {
            return Err(OriginError::EmptyMethods);
        }
        if path_prefixes.is_empty() {
            return Err(OriginError::EmptyPathPrefixes);
        }
        for prefix in &path_prefixes {
            if !is_valid_path_prefix(prefix) {
                return Err(OriginError::InvalidPathPrefix {
                    value: prefix.clone(),
                });
            }
        }
        Ok(Self {
            scheme,
            authority: authority.to_ascii_lowercase(),
            methods,
            path_prefixes,
        })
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
    pub fn methods(&self) -> &[HttpMethod] {
        &self.methods
    }

    #[must_use]
    pub fn path_prefixes(&self) -> &[String] {
        &self.path_prefixes
    }

    #[must_use]
    pub fn matches(
        &self,
        scheme: NetworkScheme,
        authority: &str,
        method: HttpMethod,
        path: &str,
    ) -> bool {
        self.scheme == scheme
            && self.authority.eq_ignore_ascii_case(authority)
            && self.methods.contains(&method)
            && is_clean_request_path(path)
            && self
                .path_prefixes
                .iter()
                .any(|prefix| path_prefix_matches(prefix, path))
    }

    #[must_use]
    pub fn subsumes(&self, requested: &Self) -> bool {
        self.scheme == requested.scheme
            && self.authority.eq_ignore_ascii_case(&requested.authority)
            && requested.methods.iter().all(|m| self.methods.contains(m))
            && requested.path_prefixes.iter().all(|req_prefix| {
                self.path_prefixes
                    .iter()
                    .any(|granted_prefix| path_prefix_matches(granted_prefix, req_prefix))
            })
    }
}

fn is_valid_authority(raw: &str) -> bool {
    if raw.is_empty() || raw.trim() != raw {
        return false;
    }
    if !raw
        .bytes()
        .all(|b| b.is_ascii_graphic() && !matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\'))
    {
        return false;
    }
    if let Some(rest) = raw.strip_prefix('[') {
        let Some((addr, after)) = rest.split_once(']') else {
            return false;
        };
        if addr.is_empty() {
            return false;
        }
        return after.is_empty() || after.strip_prefix(':').is_some_and(is_valid_port);
    }
    if let Some((name, port)) = raw.rsplit_once(':') {
        !name.is_empty() && !name.contains(':') && is_valid_port(port)
    } else {
        true
    }
}

fn is_valid_port(raw: &str) -> bool {
    !raw.is_empty()
        && raw.bytes().all(|b| b.is_ascii_digit())
        && raw.parse::<u16>().is_ok_and(|p| p > 0)
}

fn is_valid_path_prefix(raw: &str) -> bool {
    raw.starts_with('/')
        && !raw.contains('?')
        && !raw.contains('#')
        && raw.bytes().all(|b| b.is_ascii_graphic())
        && !has_unsafe_url_segments(raw)
}

fn is_clean_request_path(raw: &str) -> bool {
    let path_only = raw.split_once('?').map_or(raw, |(p, _)| p);
    path_only.starts_with('/')
        && !raw.contains('#')
        && raw.bytes().all(|b| !b.is_ascii_control() && b != b' ')
        && !has_unsafe_url_segments(path_only)
}

fn has_dot_segments(path: &str) -> bool {
    path.split('/').any(|seg| seg == ".." || seg == ".")
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b.wrapping_sub(b'0')),
        b'a'..=b'f' => Some(b.wrapping_sub(b'a').wrapping_add(10)),
        b'A'..=b'F' => Some(b.wrapping_sub(b'A').wrapping_add(10)),
        _ => None,
    }
}

fn is_unsafe_url_segment(seg: &str) -> bool {
    let mut rest = seg.as_bytes();
    let mut decoded = Vec::with_capacity(rest.len());
    while let Some((&b, tail)) = rest.split_first() {
        if b == b'%'
            && let [h1, h2, after @ ..] = tail
            && let (Some(v1), Some(v2)) = (hex_val(*h1), hex_val(*h2))
        {
            let ch = (v1 << 4) | v2;
            if ch == b'/' || ch == b'\\' {
                return true;
            }
            decoded.push(ch);
            rest = after;
            continue;
        }
        decoded.push(b);
        rest = tail;
    }
    decoded == b"." || decoded == b".."
}

fn has_unsafe_url_segments(path: &str) -> bool {
    path.contains('\\') || path.split('/').any(is_unsafe_url_segment)
}

fn path_prefix_matches(prefix: &str, target: &str) -> bool {
    if prefix == "/" {
        return target.starts_with('/');
    }
    let Some(rest) = target.strip_prefix(prefix) else {
        return false;
    };
    rest.is_empty() || prefix.ends_with('/') || rest.starts_with('/') || rest.starts_with('?')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PowerKind {
    Process { allowed_execs: Vec<AllowedCommand> },
    Files { root: String },
    Network { allowed_origins: Vec<AllowedOrigin> },
    Clock,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GrantError {
    #[error("power {kind:?} is not granted")]
    NotGranted { kind: PowerKind },
    #[error("grant for {actual:?} does not allow {expected:?}")]
    WrongPower {
        expected: PowerKind,
        actual: PowerKind,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    kind: PowerKind,
}

impl Grant {
    #[must_use]
    pub const fn kind(&self) -> &PowerKind {
        &self.kind
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantIssuer {
    allowed: Vec<PowerKind>,
}

impl GrantIssuer {
    #[must_use]
    pub const fn new(allowed: Vec<PowerKind>) -> Self {
        Self { allowed }
    }

    #[must_use]
    pub fn from_roster(roster: &RosterSpec, grantee: &str) -> Self {
        roster
            .grants_for(grantee)
            .map_or_else(|| Self::new(Vec::new()), Self::from_grantee_grants)
    }

    #[must_use]
    pub fn from_grantee_grants(grants: &GranteeGrants) -> Self {
        let mut allowed = Vec::new();
        let execs: Vec<AllowedCommand> = grants
            .process
            .iter()
            .filter_map(|p| {
                if p.prefix {
                    AllowedCommand::prefix(p.executable.clone(), p.args.clone()).ok()
                } else {
                    AllowedCommand::new(p.executable.clone(), p.args.clone()).ok()
                }
            })
            .collect();
        if !execs.is_empty() {
            allowed.push(PowerKind::Process {
                allowed_execs: execs,
            });
        }
        for f in &grants.files {
            allowed.push(PowerKind::Files {
                root: f.root.clone(),
            });
        }
        let origins: Vec<AllowedOrigin> = grants
            .network
            .iter()
            .filter_map(network_grant_origin)
            .collect();
        if !origins.is_empty() {
            allowed.push(PowerKind::Network {
                allowed_origins: origins,
            });
        }
        if grants.clock {
            allowed.push(PowerKind::Clock);
        }
        Self { allowed }
    }

    #[must_use]
    pub fn allows_network_secret(
        roster: &RosterSpec,
        grantee: &str,
        secret: &str,
        requested: &AllowedOrigin,
    ) -> bool {
        roster.grants_for(grantee).is_some_and(|grants| {
            grants.network.iter().any(|n| {
                n.secrets.iter().any(|s| s == secret)
                    && network_grant_origin(n).is_some_and(|o| o.subsumes(requested))
            })
        })
    }

    #[must_use]
    pub fn allowed(&self) -> &[PowerKind] {
        &self.allowed
    }

    #[must_use]
    pub fn allows(&self, kind: &PowerKind) -> bool {
        self.allowed
            .iter()
            .any(|granted| power_subsumes(granted, kind))
    }

    pub fn issue(&self, kind: PowerKind) -> Result<Grant, GrantError> {
        if self.allows(&kind) {
            Ok(Grant { kind })
        } else {
            Err(GrantError::NotGranted { kind })
        }
    }
}

fn network_grant_origin(n: &NetworkGrantDecl) -> Option<AllowedOrigin> {
    let scheme = NetworkScheme::parse(&n.scheme)?;
    let methods: Option<Vec<HttpMethod>> = n.methods.iter().map(|m| HttpMethod::parse(m)).collect();
    AllowedOrigin::new(
        scheme,
        n.authority.clone(),
        methods?,
        n.path_prefixes.clone(),
    )
    .ok()
}

fn power_subsumes(granted: &PowerKind, requested: &PowerKind) -> bool {
    match (granted, requested) {
        (PowerKind::Clock, PowerKind::Clock) => true,
        (PowerKind::Files { root: g }, PowerKind::Files { root: r }) => files_root_subsumes(g, r),
        (PowerKind::Process { allowed_execs: g }, PowerKind::Process { allowed_execs: r }) => r
            .iter()
            .all(|req| g.iter().any(|allow| allow.subsumes(req))),
        (PowerKind::Network { allowed_origins: g }, PowerKind::Network { allowed_origins: r }) => r
            .iter()
            .all(|req| g.iter().any(|allow| allow.subsumes(req))),
        (
            PowerKind::Process { .. },
            PowerKind::Files { .. } | PowerKind::Network { .. } | PowerKind::Clock,
        )
        | (
            PowerKind::Files { .. },
            PowerKind::Process { .. } | PowerKind::Network { .. } | PowerKind::Clock,
        )
        | (
            PowerKind::Network { .. },
            PowerKind::Process { .. } | PowerKind::Files { .. } | PowerKind::Clock,
        )
        | (
            PowerKind::Clock,
            PowerKind::Process { .. } | PowerKind::Files { .. } | PowerKind::Network { .. },
        ) => false,
    }
}

fn files_root_subsumes(granted: &str, requested: &str) -> bool {
    if granted == requested {
        return true;
    }
    if has_dot_segments(requested) {
        return false;
    }
    let clean_granted = granted.trim_end_matches('/');
    let Some(rest) = requested.strip_prefix(clean_granted) else {
        return false;
    };
    clean_granted.is_empty() || rest.starts_with('/')
}
