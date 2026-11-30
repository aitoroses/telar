mod git;
mod github;
mod process;

pub use self::git::{
    GitEffectError, GitGrepCount, GitPushOutput, GitPushPolicy, GitPushRequest, git_fetch,
    git_grep_count, git_push, git_rev_parse,
};
pub use self::github::{
    CheckState, GithubApiTarget, GithubCheckRunDetail, GithubCheckRunsReport, GithubEffectError,
    MergeEvidence, MergeGate, MergeMethod, MergeOutcome, MergeRequest, PullRequestInfo,
    github_check_runs, github_check_runs_detailed, github_get_pull, github_merge_pr,
    verify_merge_gate,
};
pub use self::process::{
    ProcessEffectError, ProcessEffectOutput, ProcessEffectRequest, run_process_effect,
};

use telar_core::world::{HttpMethod, NetworkScheme};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EffectExecError {
    #[error("grant refused: {detail}")]
    NotGranted { detail: String },
    #[error("transport failed: {detail}")]
    Transport { detail: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdCommand {
    pub executable: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub stdin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdCommandOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub trait CommandExecutor {
    fn run(&self, cmd: &StdCommand) -> Result<StdCommandOutput, EffectExecError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdHttpRequest {
    pub scheme: NetworkScheme,
    pub authority: String,
    pub method: HttpMethod,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StdHttpResponse {
    pub status: u16,
    pub body: String,
}

pub trait HttpExecutor {
    fn request(&self, req: &StdHttpRequest) -> Result<StdHttpResponse, EffectExecError>;
}
