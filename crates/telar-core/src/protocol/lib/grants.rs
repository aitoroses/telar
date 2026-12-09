use super::ids::{CaseId, is_identifier};
use super::spec::{SpecProblem, SpecProblemKind};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessGrantDecl {
    pub executable: String,
    pub args: Vec<String>,
    pub prefix: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootGrantDecl {
    pub root: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilesGrantMode {
    Read,
    ReadWrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesGrantDecl {
    pub root: String,
    pub mode: FilesGrantMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkGrantDecl {
    pub scheme: String,
    pub authority: String,
    pub methods: Vec<String>,
    pub path_prefixes: Vec<String>,
    pub secrets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitGrantDecl {
    pub repos: Vec<String>,
    pub push_branches: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadGrant;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GranteeGrants {
    pub process: Vec<ProcessGrantDecl>,
    pub roots: Vec<RootGrantDecl>,
    pub files: Vec<FilesGrantDecl>,
    pub network: Vec<NetworkGrantDecl>,
    pub clock: bool,
    pub read: Option<ReadGrant>,
    pub instances: Vec<String>,
    pub git: Option<GitGrantDecl>,
}

impl GranteeGrants {
    #[must_use]
    pub fn allows_instance(&self, instance: &str) -> bool {
        is_valid_instance_name(instance)
            && self
                .instances
                .iter()
                .any(|entry| entry == "*" || entry == instance)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawProcessGrant {
    executable: String,
    #[serde(default)]
    args: Option<Vec<String>>,
    #[serde(default)]
    args_prefix: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawRootGrant {
    root: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawFilesGrant {
    root: String,
    #[serde(default)]
    mode: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawNetworkGrant {
    #[serde(default)]
    scheme: Option<String>,
    authority: String,
    #[serde(default)]
    methods: Option<Vec<String>>,
    #[serde(default)]
    path_prefixes: Option<Vec<String>>,
    #[serde(default)]
    secrets: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawGitGrant {
    #[serde(default)]
    repos: Vec<String>,
    #[serde(default)]
    push_branches: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct RawGranteeGrants {
    #[serde(default)]
    process: Vec<RawProcessGrant>,
    #[serde(default)]
    roots: Vec<RawRootGrant>,
    #[serde(default)]
    files: Vec<RawFilesGrant>,
    #[serde(default)]
    network: Vec<RawNetworkGrant>,
    #[serde(default)]
    clock: bool,
    #[serde(default)]
    read: Option<bool>,
    #[serde(default)]
    instances: Vec<String>,
    #[serde(default)]
    git: Option<RawGitGrant>,
}

pub(super) type AdmittedGrants = Result<BTreeMap<String, GranteeGrants>, Vec<SpecProblem>>;

pub(super) fn convert_roster_grants(raw: BTreeMap<String, RawGranteeGrants>) -> AdmittedGrants {
    let mut out = BTreeMap::new();
    let mut problems = Vec::new();
    for (grantee, decl) in raw {
        let base = format!("roster.grants.{grantee}");
        if !is_grantee_id(&grantee) {
            problems.push(schema_err(&base, format!("invalid grantee id {grantee:?}")));
            continue;
        }
        let converted = convert_grantee(&base, decl, &mut problems);
        out.insert(grantee, converted);
    }
    if problems.is_empty() {
        Ok(out)
    } else {
        Err(problems)
    }
}

fn convert_grantee(
    base: &str,
    raw: RawGranteeGrants,
    problems: &mut Vec<SpecProblem>,
) -> GranteeGrants {
    let process = convert_process_grants(base, raw.process, problems);
    let roots = convert_root_grants(base, raw.roots, problems);
    let files = convert_files_grants(base, raw.files, &roots, problems);
    let network = convert_network_grants(base, raw.network, problems);
    let instances = convert_instance_grants(base, raw.instances, problems);
    let git = raw.git.map(|g| convert_git_grant(base, g, problems));
    GranteeGrants {
        process,
        roots,
        files,
        network,
        clock: raw.clock,
        read: raw.read.unwrap_or_default().then_some(ReadGrant),
        instances,
        git,
    }
}

fn convert_instance_grants(
    base: &str,
    raw: Vec<String>,
    problems: &mut Vec<SpecProblem>,
) -> Vec<String> {
    for (idx, entry) in raw.iter().enumerate() {
        if !is_valid_instance_grant(entry) {
            problems.push(schema_err(
                &format!("{base}.instances[{idx}]"),
                format!(
                    "invalid instance grant {entry:?}: expected \"*\" or a valid instance name"
                ),
            ));
        }
    }
    raw
}

#[must_use]
pub fn is_valid_instance_name(raw: &str) -> bool {
    is_identifier(raw)
}

#[must_use]
pub fn is_valid_instance_grant(raw: &str) -> bool {
    raw == "*" || is_identifier(raw)
}

fn convert_process_grants(
    base: &str,
    raw: Vec<RawProcessGrant>,
    problems: &mut Vec<SpecProblem>,
) -> Vec<ProcessGrantDecl> {
    let mut out = Vec::with_capacity(raw.len());
    for (idx, item) in raw.into_iter().enumerate() {
        let path = format!("{base}.process[{idx}]");
        if !CaseId::is_valid_non_empty(&item.executable) {
            problems.push(schema_err(
                &format!("{path}.executable"),
                "executable must be non-empty trimmed text without control characters",
            ));
        }
        if item.args.is_some() && item.args_prefix.is_some() {
            problems.push(schema_err(
                &path,
                "process grant cannot specify both args and argsPrefix",
            ));
        }
        let (args, prefix) = match (item.args, item.args_prefix) {
            (_, Some(pfx)) => (pfx, true),
            (Some(exact), None) => (exact, false),
            (None, None) => (Vec::new(), false),
        };
        out.push(ProcessGrantDecl {
            executable: item.executable,
            args,
            prefix,
        });
    }
    out
}

fn convert_root_grants(
    base: &str,
    raw: Vec<RawRootGrant>,
    problems: &mut Vec<SpecProblem>,
) -> Vec<RootGrantDecl> {
    let mut out = Vec::with_capacity(raw.len());
    for (idx, item) in raw.into_iter().enumerate() {
        let path = format!("{base}.roots[{idx}].root");
        if !CaseId::is_valid_non_empty(&item.root)
            || has_parent_segment(&item.root)
            || item.root.starts_with('/')
            || item.root == "config"
            || item.root == "artifacts"
        {
            problems.push(schema_err(
                &path,
                "a granted root must be a relative path under the installation's state directory, without '..' segments, and not the reserved names 'config' or 'artifacts'",
            ));
        }
        out.push(RootGrantDecl { root: item.root });
    }
    out
}

fn parse_files_grant_mode(
    path: &str,
    raw: Option<&str>,
    problems: &mut Vec<SpecProblem>,
) -> FilesGrantMode {
    match raw {
        None | Some("read-write") => FilesGrantMode::ReadWrite,
        Some("read") => FilesGrantMode::Read,
        Some(other) => {
            problems.push(schema_err(
                &format!("{path}.mode"),
                format!(
                    "unsupported files grant mode {other:?}: expected \"read\" or \"read-write\""
                ),
            ));
            FilesGrantMode::Read
        }
    }
}

fn convert_files_grants(
    base: &str,
    raw: Vec<RawFilesGrant>,
    roots: &[RootGrantDecl],
    problems: &mut Vec<SpecProblem>,
) -> Vec<FilesGrantDecl> {
    let declared: BTreeSet<&str> = roots.iter().map(|r| r.root.as_str()).collect();
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw.len());
    for (idx, item) in raw.into_iter().enumerate() {
        let path = format!("{base}.files[{idx}]");
        let mode = parse_files_grant_mode(&path, item.mode.as_deref(), problems);
        if item.root == "config" {
            if mode != FilesGrantMode::Read {
                problems.push(schema_err(
                    &format!("{path}.mode"),
                    "files grant on root \"config\" only allows mode \"read\"",
                ));
            }
        } else if item.root.split('/').all(|seg| seg.is_empty() || seg == ".") {
            problems.push(schema_err(
                &format!("{path}.root"),
                format!(
                    "files grant root {:?} must name a subdirectory under {base}.roots",
                    item.root
                ),
            ));
        } else if !declared.contains(item.root.as_str()) {
            problems.push(schema_err(
                &format!("{path}.root"),
                format!(
                    "files grant root {:?} must be \"config\" or declared in {base}.roots",
                    item.root
                ),
            ));
        }
        if !seen.insert(item.root.clone()) {
            problems.push(schema_err(
                &format!("{path}.root"),
                format!("duplicate files grant for root {:?}", item.root),
            ));
        }
        out.push(FilesGrantDecl {
            root: item.root,
            mode,
        });
    }
    out
}

fn convert_network_grants(
    base: &str,
    raw: Vec<RawNetworkGrant>,
    problems: &mut Vec<SpecProblem>,
) -> Vec<NetworkGrantDecl> {
    let mut out = Vec::with_capacity(raw.len());
    for (idx, item) in raw.into_iter().enumerate() {
        let path = format!("{base}.network[{idx}]");
        let scheme = item.scheme.unwrap_or_else(|| String::from("https"));
        if !matches!(scheme.as_str(), "http" | "https") {
            problems.push(schema_err(
                &format!("{path}.scheme"),
                format!("unsupported network scheme {scheme:?}"),
            ));
        }
        if !is_valid_authority(&item.authority) {
            problems.push(schema_err(
                &format!("{path}.authority"),
                format!("invalid network authority {:?}", item.authority),
            ));
        }
        let methods = item.methods.unwrap_or_else(|| vec![String::from("GET")]);
        validate_methods(&path, &methods, problems);
        let prefixes = item
            .path_prefixes
            .unwrap_or_else(|| vec![String::from("/")]);
        validate_prefixes(&path, &prefixes, problems);
        validate_secrets(&path, &scheme, &item.authority, &item.secrets, problems);
        out.push(NetworkGrantDecl {
            scheme,
            authority: item.authority.to_ascii_lowercase(),
            methods,
            path_prefixes: prefixes,
            secrets: item.secrets,
        });
    }
    out
}

fn validate_methods(path: &str, methods: &[String], problems: &mut Vec<SpecProblem>) {
    if methods.is_empty() {
        problems.push(schema_err(
            &format!("{path}.methods"),
            "network grant requires at least one HTTP method",
        ));
        return;
    }
    for (i, m) in methods.iter().enumerate() {
        if !matches!(
            m.as_str(),
            "GET" | "POST" | "PUT" | "PATCH" | "DELETE" | "HEAD"
        ) {
            problems.push(schema_err(
                &format!("{path}.methods[{i}]"),
                format!("unsupported HTTP method {m:?}"),
            ));
        }
    }
}

fn validate_prefixes(path: &str, prefixes: &[String], problems: &mut Vec<SpecProblem>) {
    if prefixes.is_empty() {
        problems.push(schema_err(
            &format!("{path}.pathPrefixes"),
            "network grant requires at least one path prefix",
        ));
        return;
    }
    for (i, p) in prefixes.iter().enumerate() {
        if !is_valid_path_prefix(p) {
            problems.push(schema_err(
                &format!("{path}.pathPrefixes[{i}]"),
                format!("invalid path prefix {p:?}"),
            ));
        }
    }
}

pub const GITHUB_TOKEN_SECRET_REF: &str = "github:token";
pub const GITHUB_API_AUTHORITY: &str = "api.github.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretRef<'a> {
    Env(&'a str),
    GithubToken,
}

#[must_use]
pub fn parse_secret_ref(raw: &str) -> Option<SecretRef<'_>> {
    if raw == GITHUB_TOKEN_SECRET_REF {
        return Some(SecretRef::GithubToken);
    }
    parse_env_secret_ref(raw).map(SecretRef::Env)
}

fn parse_env_secret_ref(raw: &str) -> Option<&str> {
    let name = raw.strip_prefix("env:")?;
    let first = name.as_bytes().first()?;
    let valid_first = first.is_ascii_alphabetic() || *first == b'_';
    let valid_rest = name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    (valid_first && valid_rest).then_some(name)
}

fn validate_secrets(
    path: &str,
    scheme: &str,
    authority: &str,
    secrets: &[String],
    problems: &mut Vec<SpecProblem>,
) {
    for (i, s) in secrets.iter().enumerate() {
        match parse_secret_ref(s) {
            Some(SecretRef::Env(_)) => {}
            Some(SecretRef::GithubToken) => {
                if scheme != "https" || !authority.eq_ignore_ascii_case(GITHUB_API_AUTHORITY) {
                    problems.push(schema_err(
                        &format!("{path}.secrets[{i}]"),
                        format!(
                            "secret reference {GITHUB_TOKEN_SECRET_REF:?} is only allowed for https://{GITHUB_API_AUTHORITY}"
                        ),
                    ));
                }
            }
            None => {
                problems.push(schema_err(
                    &format!("{path}.secrets[{i}]"),
                    format!(
                        "invalid secret reference {s:?}: expected \"env:NAME\" or {GITHUB_TOKEN_SECRET_REF:?}"
                    ),
                ));
            }
        }
    }
}

fn convert_git_grant(
    base: &str,
    raw: RawGitGrant,
    problems: &mut Vec<SpecProblem>,
) -> GitGrantDecl {
    for (i, repo) in raw.repos.iter().enumerate() {
        if !is_clean_token(repo) {
            problems.push(schema_err(
                &format!("{base}.git.repos[{i}]"),
                format!("invalid git repo {repo:?}"),
            ));
        }
    }
    for (i, branch) in raw.push_branches.iter().enumerate() {
        if !is_clean_token(branch) || branch.starts_with('-') || branch.starts_with('+') {
            problems.push(schema_err(
                &format!("{base}.git.pushBranches[{i}]"),
                format!("invalid git branch {branch:?}"),
            ));
        }
    }
    GitGrantDecl {
        repos: raw.repos,
        push_branches: raw.push_branches,
    }
}

fn is_grantee_id(raw: &str) -> bool {
    let Some(first) = raw.as_bytes().first() else {
        return false;
    };
    first.is_ascii_lowercase()
        && raw.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
}

fn is_clean_token(raw: &str) -> bool {
    !raw.is_empty() && raw.bytes().all(|b| b.is_ascii_graphic())
}

fn has_parent_segment(path: &str) -> bool {
    path.split('/').any(|seg| seg == "..")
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
        && !raw.split('/').any(|seg| seg == ".." || seg == ".")
}

fn schema_err(path: &str, msg: impl Into<String>) -> SpecProblem {
    SpecProblem::new(path, msg, SpecProblemKind::SchemaViolation)
}

#[cfg(test)]
mod tests {
    use super::{
        GranteeGrants, convert_instance_grants, is_valid_instance_grant, is_valid_instance_name,
    };

    #[test]
    fn instance_grant_validation_allows_star_and_valid_names_and_rejects_traversal() {
        assert!(is_valid_instance_name("alpha"));
        assert!(is_valid_instance_name("product-team-os"));
        assert!(is_valid_instance_name("team-1"));
        for bad in [
            "",
            " ",
            " alpha",
            ".",
            "..",
            "../etc",
            "a/b",
            "a\\b",
            "a\nb",
            "Alpha",
            "BETA",
            "team_1",
            "team.prod",
            "1team",
            "-team",
            "alpha\u{0085}",
            "alpha\u{009b}",
        ] {
            assert!(!is_valid_instance_name(bad), "expected invalid: {bad:?}");
            assert!(!is_valid_instance_grant(bad), "expected invalid: {bad:?}");
        }
        assert!(is_valid_instance_grant("*"));
        assert!(!is_valid_instance_grant("alpha*"));

        let mut problems = Vec::new();
        let ok = convert_instance_grants(
            "roster.grants.telar.std",
            vec![String::from("*"), String::from("alpha")],
            &mut problems,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(ok, vec!["*", "alpha"]);

        let mut bad_problems = Vec::new();
        drop(convert_instance_grants(
            "roster.grants.telar.std",
            vec![
                String::from("../escape"),
                String::from("Alpha"),
                String::from("alpha\u{0085}"),
                String::new(),
            ],
            &mut bad_problems,
        ));
        assert_eq!(bad_problems.len(), 4);
    }

    #[test]
    fn grantee_grants_allows_instance_enforces_wildcard_and_named_entries() {
        let empty = GranteeGrants::default();
        assert!(!empty.allows_instance("alpha"));

        let named = GranteeGrants {
            instances: vec![String::from("alpha")],
            ..GranteeGrants::default()
        };
        assert!(named.allows_instance("alpha"));
        assert!(!named.allows_instance("beta"));
        assert!(!named.allows_instance("../alpha"));

        let wildcard = GranteeGrants {
            instances: vec![String::from("*")],
            ..GranteeGrants::default()
        };
        assert!(wildcard.allows_instance("alpha"));
        assert!(wildcard.allows_instance("beta"));
        assert!(!wildcard.allows_instance("../alpha"));
    }
}
