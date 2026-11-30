use super::{CommandExecutor, EffectExecError, StdCommand, StdCommandOutput};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use telar_core::protocol::GitGrantDecl;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GitEffectError {
    #[error("history rewrite refused: {detail}")]
    HistoryRewriteRefused { detail: String },
    #[error("git push not granted for repo {repo:?} branch {branch:?}")]
    PushNotGranted { repo: String, branch: String },
    #[error("git push refused: branch {branch:?} head is pinned by open reading at {pinned_head}")]
    HeadPinnedByReadings { branch: String, pinned_head: String },
    #[error(
        "non-fast-forward push refused on {branch:?}: remote {remote_head} is not an ancestor of local {local_head}"
    )]
    NonFastForwardRefused {
        branch: String,
        remote_head: String,
        local_head: String,
    },
    #[error("grant refused: {detail}")]
    GrantRefused { detail: String },
    #[error("git command failed: {detail}")]
    CommandFailed { detail: String },
    #[error("invalid git input: {detail}")]
    InvalidInput { detail: String },
}

impl GitEffectError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::HistoryRewriteRefused { .. } => "HISTORY_REWRITE_REFUSED",
            Self::PushNotGranted { .. } => "PUSH_NOT_GRANTED",
            Self::HeadPinnedByReadings { .. } => "HEAD_PINNED_BY_READINGS",
            Self::NonFastForwardRefused { .. } => "NON_FAST_FORWARD_REFUSED",
            Self::GrantRefused { .. } => "GRANT_REFUSED",
            Self::CommandFailed { .. } => "GIT_COMMAND_FAILED",
            Self::InvalidInput { .. } => "INVALID_INPUT",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GitPushPolicy {
    pub allowed_repos: BTreeSet<String>,
    pub allowed_branches: BTreeSet<String>,
    pub open_reading_heads: BTreeMap<String, String>,
}

impl GitPushPolicy {
    #[must_use]
    pub fn from_grant(
        grant: Option<&GitGrantDecl>,
        open_reading_heads: BTreeMap<String, String>,
    ) -> Self {
        let Some(decl) = grant else {
            return Self {
                allowed_repos: BTreeSet::new(),
                allowed_branches: BTreeSet::new(),
                open_reading_heads,
            };
        };
        Self {
            allowed_repos: decl.repos.iter().cloned().collect(),
            allowed_branches: decl.push_branches.iter().cloned().collect(),
            open_reading_heads,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitPushRequest {
    pub repo_dir: String,
    pub repo: String,
    pub remote: String,
    pub branch: String,
    pub refspec: Option<String>,
    pub force: bool,
    pub extra_flags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitPushOutput {
    pub repo: String,
    pub remote: String,
    pub branch: String,
    pub local_head: String,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitGrepCount {
    pub file: String,
    pub count: usize,
}

pub fn git_push(
    exec: &dyn CommandExecutor,
    req: &GitPushRequest,
    policy: &GitPushPolicy,
) -> Result<GitPushOutput, GitEffectError> {
    reject_history_rewrite(req)?;
    validate_clean_ref(&req.remote, "remote")?;
    validate_clean_ref(&req.branch, "branch")?;
    if !policy.allowed_repos.contains(&req.repo) || !policy.allowed_branches.contains(&req.branch) {
        return Err(GitEffectError::PushNotGranted {
            repo: req.repo.clone(),
            branch: req.branch.clone(),
        });
    }
    if let Some(pinned_head) = policy.open_reading_heads.get(&req.branch) {
        return Err(GitEffectError::HeadPinnedByReadings {
            branch: req.branch.clone(),
            pinned_head: pinned_head.clone(),
        });
    }
    let local_head = git_rev_parse(exec, &req.repo_dir, "HEAD")?;
    check_fast_forward(exec, &req.repo_dir, &req.remote, &req.branch, &local_head)?;
    let target_refspec = format!("{local_head}:refs/heads/{}", req.branch);
    let out = run_git(
        exec,
        &req.repo_dir,
        vec![String::from("push"), req.remote.clone(), target_refspec],
    )?;
    if out.exit_code != 0 {
        return Err(GitEffectError::CommandFailed {
            detail: out.stderr.trim().to_owned(),
        });
    }
    Ok(GitPushOutput {
        repo: req.repo.clone(),
        remote: req.remote.clone(),
        branch: req.branch.clone(),
        local_head,
        stdout: out.stdout,
        stderr: out.stderr,
    })
}

pub fn git_fetch(
    exec: &dyn CommandExecutor,
    repo_dir: &str,
    remote: &str,
    rev: &str,
) -> Result<String, GitEffectError> {
    validate_clean_ref(remote, "remote")?;
    validate_clean_ref(rev, "rev")?;
    let out = run_git(
        exec,
        repo_dir,
        vec![
            String::from("fetch"),
            String::from("-q"),
            remote.to_owned(),
            rev.to_owned(),
        ],
    )?;
    if out.exit_code != 0 {
        return Err(GitEffectError::CommandFailed {
            detail: out.stderr.trim().to_owned(),
        });
    }
    Ok(out.stdout)
}

pub fn git_rev_parse(
    exec: &dyn CommandExecutor,
    repo_dir: &str,
    rev: &str,
) -> Result<String, GitEffectError> {
    validate_clean_ref(rev, "rev")?;
    let out = run_git(
        exec,
        repo_dir,
        vec![String::from("rev-parse"), rev.to_owned()],
    )?;
    if out.exit_code != 0 {
        return Err(GitEffectError::CommandFailed {
            detail: out.stderr.trim().to_owned(),
        });
    }
    let sha = out.stdout.trim();
    if sha.is_empty() {
        return Err(GitEffectError::CommandFailed {
            detail: format!("empty rev-parse output for {rev:?}"),
        });
    }
    Ok(sha.to_owned())
}

pub fn git_grep_count(
    exec: &dyn CommandExecutor,
    repo_dir: &str,
    pattern: &str,
    paths: &[String],
) -> Result<Vec<GitGrepCount>, GitEffectError> {
    if pattern.is_empty() {
        return Err(GitEffectError::InvalidInput {
            detail: String::from("git grep pattern must be non-empty"),
        });
    }
    let mut args = vec![
        String::from("grep"),
        String::from("-c"),
        String::from("-F"),
        String::from("--"),
        pattern.to_owned(),
    ];
    args.extend(paths.iter().cloned());
    let out = run_git(exec, repo_dir, args)?;
    if out.exit_code == 1 && out.stderr.trim().is_empty() {
        return Ok(Vec::new());
    }
    if out.exit_code != 0 {
        return Err(GitEffectError::CommandFailed {
            detail: out.stderr.trim().to_owned(),
        });
    }
    parse_grep_counts(&out.stdout)
}

fn reject_history_rewrite(req: &GitPushRequest) -> Result<(), GitEffectError> {
    if req.force {
        return Err(GitEffectError::HistoryRewriteRefused {
            detail: String::from("force push is unconditionally refused"),
        });
    }
    if let Some(refspec) = &req.refspec
        && (refspec.starts_with('+') || refspec.starts_with(':'))
    {
        return Err(GitEffectError::HistoryRewriteRefused {
            detail: format!("refspec {refspec:?} forces or deletes history"),
        });
    }
    for flag in &req.extra_flags {
        if is_rewrite_flag(flag) {
            return Err(GitEffectError::HistoryRewriteRefused {
                detail: format!("flag {flag:?} rewrites or deletes history"),
            });
        }
    }
    Ok(())
}

fn is_rewrite_flag(flag: &str) -> bool {
    matches!(
        flag,
        "-f" | "--force"
            | "--force-with-lease"
            | "--force-if-includes"
            | "-d"
            | "--delete"
            | "--mirror"
    ) || flag.starts_with("--force=")
        || flag.starts_with("--force-with-lease=")
}

fn check_fast_forward(
    exec: &dyn CommandExecutor,
    repo_dir: &str,
    remote: &str,
    branch: &str,
    local_head: &str,
) -> Result<(), GitEffectError> {
    let remote_ref = format!("refs/heads/{branch}");
    let ls = run_git(
        exec,
        repo_dir,
        vec![
            String::from("ls-remote"),
            String::from("--heads"),
            remote.to_owned(),
            remote_ref,
        ],
    )?;
    if ls.exit_code != 0 {
        return Err(GitEffectError::CommandFailed {
            detail: ls.stderr.trim().to_owned(),
        });
    }
    let Some(remote_head) = ls
        .stdout
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().next())
        .filter(|s| !s.is_empty())
    else {
        return Ok(());
    };
    if remote_head == local_head {
        return Ok(());
    }
    let ancestor = run_git(
        exec,
        repo_dir,
        vec![
            String::from("merge-base"),
            String::from("--is-ancestor"),
            remote_head.to_owned(),
            local_head.to_owned(),
        ],
    )?;
    if ancestor.exit_code != 0 {
        return Err(GitEffectError::NonFastForwardRefused {
            branch: branch.to_owned(),
            remote_head: remote_head.to_owned(),
            local_head: local_head.to_owned(),
        });
    }
    Ok(())
}

fn run_git(
    exec: &dyn CommandExecutor,
    repo_dir: &str,
    git_args: Vec<String>,
) -> Result<StdCommandOutput, GitEffectError> {
    let mut args = Vec::with_capacity(git_args.len().saturating_add(2));
    args.push(String::from("-C"));
    args.push(repo_dir.to_owned());
    args.extend(git_args);
    let cmd = StdCommand {
        executable: String::from("git"),
        args,
        cwd: None,
        stdin: None,
    };
    exec.run(&cmd).map_err(|err| match err {
        EffectExecError::NotGranted { detail } => GitEffectError::GrantRefused { detail },
        EffectExecError::Transport { detail } => GitEffectError::CommandFailed { detail },
    })
}

fn validate_clean_ref(value: &str, label: &str) -> Result<(), GitEffectError> {
    if value.is_empty()
        || value.starts_with('-')
        || value.starts_with('+')
        || !value.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(GitEffectError::InvalidInput {
            detail: format!("invalid {label} {value:?}"),
        });
    }
    Ok(())
}

fn parse_grep_counts(stdout: &str) -> Result<Vec<GitGrepCount>, GitEffectError> {
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((file, count_str)) = trimmed.rsplit_once(':') else {
            return Err(GitEffectError::CommandFailed {
                detail: format!("unexpected git grep line {trimmed:?}"),
            });
        };
        let count = count_str
            .parse::<usize>()
            .map_err(|_parse| GitEffectError::CommandFailed {
                detail: format!("invalid git grep count {count_str:?}"),
            })?;
        rows.push(GitGrepCount {
            file: file.to_owned(),
            count,
        });
    }
    Ok(rows)
}
