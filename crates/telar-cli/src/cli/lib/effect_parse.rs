use super::req_flag_val;
use std::collections::BTreeMap;
use telar_core::world::{HttpMethod, NetworkScheme};
use telar_std::effects::MergeMethod;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GithubTransport {
    Http,
    Gh,
}

#[derive(Debug)]
pub(super) struct EffectArgs {
    pub spec_path: String,
    pub grantee: String,
    pub action: EffectAction,
}

#[derive(Debug)]
pub(super) enum EffectAction {
    Process {
        executable: String,
        args: Vec<String>,
        cwd: Option<String>,
    },
    Network {
        scheme: NetworkScheme,
        authority: String,
        method: HttpMethod,
        path: String,
        headers: Vec<(String, String)>,
        body: Option<String>,
    },
    GitPush {
        repo_dir: String,
        repo: String,
        remote: String,
        branch: String,
        refspec: Option<String>,
        force: bool,
        open_reading_heads: BTreeMap<String, String>,
    },
    GitFetch {
        repo_dir: String,
        remote: String,
        rev: String,
    },
    GitGrepCount {
        repo_dir: String,
        pattern: String,
        paths: Vec<String>,
    },
    GithubChecks {
        repo: String,
        head: String,
        scheme: NetworkScheme,
        authority: String,
        token: Option<String>,
        transport: GithubTransport,
    },
    GithubMerge {
        repo: String,
        pr: u64,
        head: String,
        method: MergeMethod,
        required_checks: Vec<String>,
        required_readings: usize,
        reading_heads: Vec<String>,
        scheme: NetworkScheme,
        authority: String,
        token: Option<String>,
        transport: GithubTransport,
    },
}

pub(super) fn parse_effect_args(rest: &[String]) -> Result<EffectArgs, String> {
    let first = rest.first().map(String::as_str);
    let second = rest.get(1).map(String::as_str);
    match (first, second) {
        (Some("process"), _) => parse_process_args(rest.get(1..).unwrap_or_default()),
        (Some("network"), _) => parse_network_args(rest.get(1..).unwrap_or_default()),
        (Some("git"), Some("push")) => parse_git_push_args(rest.get(2..).unwrap_or_default()),
        (Some("git"), Some("fetch")) => parse_git_fetch_args(rest.get(2..).unwrap_or_default()),
        (Some("git"), Some("grep-count")) => parse_git_grep_args(rest.get(2..).unwrap_or_default()),
        (Some("github"), Some("checks")) => parse_gh_checks_args(rest.get(2..).unwrap_or_default()),
        (Some("github"), Some("merge")) => parse_gh_merge_args(rest.get(2..).unwrap_or_default()),
        _ => Err(String::from(
            "usage: telar effect <process | network | git push|fetch|grep-count | github checks|merge> --spec <path> --grantee <id> ...",
        )),
    }
}

fn req_opt(val: Option<String>, flag: &str) -> Result<String, String> {
    val.ok_or_else(|| format!("missing required {flag}"))
}

fn parse_process_args(rest: &[String]) -> Result<EffectArgs, String> {
    let (mut spec, mut grantee, mut cwd) = (None, None, None);
    let mut cmd_parts = Vec::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--spec" => spec = Some(req_flag_val(&mut iter, "--spec")?.to_owned()),
            "--grantee" => grantee = Some(req_flag_val(&mut iter, "--grantee")?.to_owned()),
            "--cwd" => cwd = Some(req_flag_val(&mut iter, "--cwd")?.to_owned()),
            "--" => {
                cmd_parts.extend(iter.cloned());
                break;
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    let Some((exe, args)) = cmd_parts.split_first() else {
        return Err(String::from(
            "usage: telar effect process --spec <path> --grantee <id> [--cwd <dir>] -- <exec> [args...]",
        ));
    };
    Ok(EffectArgs {
        spec_path: req_opt(spec, "--spec")?,
        grantee: req_opt(grantee, "--grantee")?,
        action: EffectAction::Process {
            executable: exe.clone(),
            args: args.to_vec(),
            cwd,
        },
    })
}

fn parse_network_args(rest: &[String]) -> Result<EffectArgs, String> {
    let (mut spec, mut grantee, mut authority, mut path, mut body) = (None, None, None, None, None);
    let mut scheme = NetworkScheme::Http;
    let mut method = HttpMethod::Get;
    let mut headers = Vec::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--spec" => spec = Some(req_flag_val(&mut iter, "--spec")?.to_owned()),
            "--grantee" => grantee = Some(req_flag_val(&mut iter, "--grantee")?.to_owned()),
            "--scheme" => scheme = parse_scheme(req_flag_val(&mut iter, "--scheme")?)?,
            "--authority" => authority = Some(req_flag_val(&mut iter, "--authority")?.to_owned()),
            "--method" => method = parse_method(req_flag_val(&mut iter, "--method")?)?,
            "--path" => path = Some(req_flag_val(&mut iter, "--path")?.to_owned()),
            "--header" => headers.push(parse_header(req_flag_val(&mut iter, "--header")?)?),
            "--body" => body = Some(req_flag_val(&mut iter, "--body")?.to_owned()),
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(EffectArgs {
        spec_path: req_opt(spec, "--spec")?,
        grantee: req_opt(grantee, "--grantee")?,
        action: EffectAction::Network {
            scheme,
            authority: req_opt(authority, "--authority")?,
            method,
            path: req_opt(path, "--path")?,
            headers,
            body,
        },
    })
}

fn parse_git_push_args(rest: &[String]) -> Result<EffectArgs, String> {
    let (mut spec, mut grantee, mut repo_dir, mut repo, mut branch, mut refspec) =
        (None, None, None, None, None, None);
    let mut remote = String::from("origin");
    let mut force = false;
    let mut open_reading_heads = BTreeMap::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--spec" => spec = Some(req_flag_val(&mut iter, "--spec")?.to_owned()),
            "--grantee" => grantee = Some(req_flag_val(&mut iter, "--grantee")?.to_owned()),
            "--repo-dir" => repo_dir = Some(req_flag_val(&mut iter, "--repo-dir")?.to_owned()),
            "--repo" => repo = Some(req_flag_val(&mut iter, "--repo")?.to_owned()),
            "--remote" => req_flag_val(&mut iter, "--remote")?.clone_into(&mut remote),
            "--branch" => branch = Some(req_flag_val(&mut iter, "--branch")?.to_owned()),
            "--refspec" => refspec = Some(req_flag_val(&mut iter, "--refspec")?.to_owned()),
            "--force" => force = true,
            "--open-reading-head" => {
                let raw = req_flag_val(&mut iter, "--open-reading-head")?;
                let (b, sha) = raw
                    .split_once('=')
                    .ok_or_else(|| format!("--open-reading-head must be <branch>=<sha>: {raw}"))?;
                open_reading_heads.insert(b.to_owned(), sha.to_owned());
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(EffectArgs {
        spec_path: req_opt(spec, "--spec")?,
        grantee: req_opt(grantee, "--grantee")?,
        action: EffectAction::GitPush {
            repo_dir: req_opt(repo_dir, "--repo-dir")?,
            repo: req_opt(repo, "--repo")?,
            remote,
            branch: req_opt(branch, "--branch")?,
            refspec,
            force,
            open_reading_heads,
        },
    })
}

fn parse_git_fetch_args(rest: &[String]) -> Result<EffectArgs, String> {
    let (mut spec, mut grantee, mut repo_dir, mut rev) = (None, None, None, None);
    let mut remote = String::from("origin");
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--spec" => spec = Some(req_flag_val(&mut iter, "--spec")?.to_owned()),
            "--grantee" => grantee = Some(req_flag_val(&mut iter, "--grantee")?.to_owned()),
            "--repo-dir" => repo_dir = Some(req_flag_val(&mut iter, "--repo-dir")?.to_owned()),
            "--remote" => req_flag_val(&mut iter, "--remote")?.clone_into(&mut remote),
            "--rev" => rev = Some(req_flag_val(&mut iter, "--rev")?.to_owned()),
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(EffectArgs {
        spec_path: req_opt(spec, "--spec")?,
        grantee: req_opt(grantee, "--grantee")?,
        action: EffectAction::GitFetch {
            repo_dir: req_opt(repo_dir, "--repo-dir")?,
            remote,
            rev: req_opt(rev, "--rev")?,
        },
    })
}

fn parse_git_grep_args(rest: &[String]) -> Result<EffectArgs, String> {
    let (mut spec, mut grantee, mut repo_dir, mut pattern) = (None, None, None, None);
    let mut paths = Vec::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--spec" => spec = Some(req_flag_val(&mut iter, "--spec")?.to_owned()),
            "--grantee" => grantee = Some(req_flag_val(&mut iter, "--grantee")?.to_owned()),
            "--repo-dir" => repo_dir = Some(req_flag_val(&mut iter, "--repo-dir")?.to_owned()),
            "--pattern" => pattern = Some(req_flag_val(&mut iter, "--pattern")?.to_owned()),
            "--" => {
                paths.extend(iter.cloned());
                break;
            }
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(EffectArgs {
        spec_path: req_opt(spec, "--spec")?,
        grantee: req_opt(grantee, "--grantee")?,
        action: EffectAction::GitGrepCount {
            repo_dir: req_opt(repo_dir, "--repo-dir")?,
            pattern: req_opt(pattern, "--pattern")?,
            paths,
        },
    })
}

fn parse_gh_checks_args(rest: &[String]) -> Result<EffectArgs, String> {
    let (mut spec, mut grantee, mut repo, mut head, mut token) = (None, None, None, None, None);
    let mut scheme = NetworkScheme::Https;
    let mut authority = String::from("api.github.com");
    let mut transport = GithubTransport::Http;
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--spec" => spec = Some(req_flag_val(&mut iter, "--spec")?.to_owned()),
            "--grantee" => grantee = Some(req_flag_val(&mut iter, "--grantee")?.to_owned()),
            "--repo" => repo = Some(req_flag_val(&mut iter, "--repo")?.to_owned()),
            "--head" => head = Some(req_flag_val(&mut iter, "--head")?.to_owned()),
            "--api-scheme" => scheme = parse_scheme(req_flag_val(&mut iter, "--api-scheme")?)?,
            "--api-authority" => {
                req_flag_val(&mut iter, "--api-authority")?.clone_into(&mut authority);
            }
            "--token" => token = Some(req_flag_val(&mut iter, "--token")?.to_owned()),
            "--transport" => transport = parse_transport(req_flag_val(&mut iter, "--transport")?)?,
            other => return Err(format!("unknown flag {other}")),
        }
    }
    Ok(EffectArgs {
        spec_path: req_opt(spec, "--spec")?,
        grantee: req_opt(grantee, "--grantee")?,
        action: EffectAction::GithubChecks {
            repo: req_opt(repo, "--repo")?,
            head: req_opt(head, "--head")?,
            scheme,
            authority,
            token,
            transport,
        },
    })
}

struct GhMergeBuilder {
    spec: Option<String>,
    grantee: Option<String>,
    repo: Option<String>,
    pr: Option<u64>,
    head: Option<String>,
    method: MergeMethod,
    required_checks: Vec<String>,
    required_readings: usize,
    reading_heads: Vec<String>,
    scheme: NetworkScheme,
    authority: String,
    token: Option<String>,
    transport: GithubTransport,
}

impl GhMergeBuilder {
    fn new() -> Self {
        Self {
            spec: None,
            grantee: None,
            repo: None,
            pr: None,
            head: None,
            method: MergeMethod::Merge,
            required_checks: Vec::new(),
            required_readings: 0,
            reading_heads: Vec::new(),
            scheme: NetworkScheme::Https,
            authority: String::from("api.github.com"),
            token: None,
            transport: GithubTransport::Http,
        }
    }

    fn apply(&mut self, flag: &str, val: &str) -> Result<(), String> {
        match flag {
            "--spec" => self.spec = Some(val.to_owned()),
            "--grantee" => self.grantee = Some(val.to_owned()),
            "--repo" => self.repo = Some(val.to_owned()),
            "--pr" => {
                self.pr = Some(
                    val.parse::<u64>()
                        .map_err(|_err| format!("invalid --pr {val}"))?,
                );
            }
            "--head" => self.head = Some(val.to_owned()),
            "--method" => {
                self.method =
                    MergeMethod::parse(val).ok_or_else(|| format!("invalid --method {val}"))?;
            }
            "--required-check" => self.required_checks.push(val.to_owned()),
            "--required-readings" => {
                self.required_readings = val
                    .parse::<usize>()
                    .map_err(|_err| format!("invalid --required-readings {val}"))?;
            }
            "--reading-head" => self.reading_heads.push(val.to_owned()),
            "--api-scheme" => self.scheme = parse_scheme(val)?,
            "--api-authority" => val.clone_into(&mut self.authority),
            "--token" => self.token = Some(val.to_owned()),
            "--transport" => self.transport = parse_transport(val)?,
            _ => return Err(format!("unknown flag {flag}")),
        }
        Ok(())
    }
}

fn parse_gh_merge_args(rest: &[String]) -> Result<EffectArgs, String> {
    let mut b = GhMergeBuilder::new();
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        let val = req_flag_val(&mut iter, arg)?;
        b.apply(arg, val)?;
    }
    let pr = b.pr.ok_or_else(|| String::from("missing required --pr"))?;
    Ok(EffectArgs {
        spec_path: req_opt(b.spec, "--spec")?,
        grantee: req_opt(b.grantee, "--grantee")?,
        action: EffectAction::GithubMerge {
            repo: req_opt(b.repo, "--repo")?,
            pr,
            head: req_opt(b.head, "--head")?,
            method: b.method,
            required_checks: b.required_checks,
            required_readings: b.required_readings,
            reading_heads: b.reading_heads,
            scheme: b.scheme,
            authority: b.authority,
            token: b.token,
            transport: b.transport,
        },
    })
}

fn parse_scheme(raw: &str) -> Result<NetworkScheme, String> {
    NetworkScheme::parse(raw).ok_or_else(|| format!("invalid scheme {raw:?}"))
}

fn parse_method(raw: &str) -> Result<HttpMethod, String> {
    HttpMethod::parse(raw).ok_or_else(|| format!("invalid HTTP method {raw:?}"))
}

fn parse_header(raw: &str) -> Result<(String, String), String> {
    let Some((k, v)) = raw.split_once(':') else {
        return Err(format!("--header must have Name:Value form: {raw:?}"));
    };
    Ok((k.trim().to_owned(), v.trim().to_owned()))
}

fn parse_transport(raw: &str) -> Result<GithubTransport, String> {
    match raw {
        "http" => Ok(GithubTransport::Http),
        "gh" => Ok(GithubTransport::Gh),
        _ => Err(format!("invalid --transport {raw:?}: expected http or gh")),
    }
}
