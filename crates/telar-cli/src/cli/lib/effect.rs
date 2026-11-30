use super::effect_adapters::{GrantedHttpExecutor, GrantedProcessExecutor};
use super::effect_parse::{EffectAction, EffectArgs, GithubTransport};
use super::{Streams, grant_for_path};
use serde_json::{Value, json};
use std::io::{self, Write};
use telar_core::protocol::{GranteeGrants, InstallationSpec};
use telar_core::world::GrantIssuer;
use telar_powers::process::ExitCode;
use telar_std::effects::{
    EffectExecError, GitPushPolicy, GitPushRequest, GithubApiTarget, HttpExecutor, MergeGate,
    MergeRequest, ProcessEffectRequest, StdHttpRequest, git_fetch, git_grep_count, git_push,
    github_check_runs, github_check_runs_via_gh, github_merge_pr, github_merge_pr_via_gh,
    run_process_effect,
};

struct Refusal {
    code: &'static str,
    message: String,
}

impl Refusal {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub(super) fn cmd_effect<O: Write, E: Write>(
    args: &EffectArgs,
    streams: &mut Streams<'_, O, E>,
) -> io::Result<ExitCode> {
    let spec = match load_spec(&args.spec_path) {
        Ok(spec) => spec,
        Err(refusal) => return write_refusal(streams.err, &refusal),
    };
    let issuer = GrantIssuer::from_roster(spec.roster(), &args.grantee);
    let grantee_grants = spec.roster().grants_for(&args.grantee);
    match execute_action(&args.action, issuer, grantee_grants) {
        Ok(value) => {
            writeln!(streams.out, "{}", json!({ "ok": true, "result": value }))?;
            Ok(ExitCode::SUCCESS)
        }
        Err(refusal) => write_refusal(streams.err, &refusal),
    }
}

fn load_spec(path: &str) -> Result<InstallationSpec, Refusal> {
    let (files, rel) = grant_for_path(path).map_err(|msg| Refusal::new("SPEC_LOAD_ERROR", msg))?;
    let raw = files
        .read_to_string(&rel)
        .map_err(|err| Refusal::new("SPEC_LOAD_ERROR", err.to_string()))?;
    InstallationSpec::from_json(&raw).map_err(|errs| {
        let joined = errs
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("; ");
        Refusal::new("INVALID_SPEC", joined)
    })
}

fn execute_action(
    action: &EffectAction,
    issuer: GrantIssuer,
    grantee_grants: Option<&GranteeGrants>,
) -> Result<Value, Refusal> {
    match action {
        EffectAction::Process {
            executable,
            args,
            cwd,
        } => exec_process(issuer, executable, args, cwd.as_deref()),
        EffectAction::Network {
            scheme,
            authority,
            method,
            path,
            headers,
            body,
        } => exec_network(
            issuer,
            &StdHttpRequest {
                scheme: *scheme,
                authority: authority.clone(),
                method: *method,
                path: path.clone(),
                headers: headers.clone(),
                body: body.clone(),
            },
        ),
        EffectAction::GitPush { .. } => exec_git_push(action, issuer, grantee_grants),
        EffectAction::GitFetch { .. } | EffectAction::GitGrepCount { .. } => {
            exec_git_query(action, issuer)
        }
        EffectAction::GithubChecks { .. } => exec_github_checks(action, issuer),
        EffectAction::GithubMerge { .. } => exec_github_merge(action, issuer),
    }
}

fn exec_process(
    issuer: GrantIssuer,
    executable: &str,
    args: &[String],
    cwd: Option<&str>,
) -> Result<Value, Refusal> {
    let exec = GrantedProcessExecutor::new(issuer);
    let req = ProcessEffectRequest {
        executable: executable.to_owned(),
        args: args.to_vec(),
        cwd: cwd.map(str::to_owned),
        stdin: None,
    };
    let out =
        run_process_effect(&exec, &req).map_err(|err| Refusal::new(err.code(), err.to_string()))?;
    to_json(out)
}

fn exec_network(issuer: GrantIssuer, req: &StdHttpRequest) -> Result<Value, Refusal> {
    let http = GrantedHttpExecutor::new(issuer);
    let resp = http.request(req).map_err(|err| match err {
        EffectExecError::NotGranted { detail } => Refusal::new("GRANT_REFUSED", detail),
        EffectExecError::Transport { detail } => Refusal::new("NETWORK_ERROR", detail),
    })?;
    Ok(json!({ "status": resp.status, "body": resp.body }))
}

fn exec_git_push(
    action: &EffectAction,
    issuer: GrantIssuer,
    grantee_grants: Option<&GranteeGrants>,
) -> Result<Value, Refusal> {
    let EffectAction::GitPush {
        repo_dir,
        repo,
        remote,
        branch,
        refspec,
        force,
        open_reading_heads,
    } = action
    else {
        return Err(Refusal::new("INTERNAL_ERROR", "unexpected non-push action"));
    };
    let exec = GrantedProcessExecutor::new(issuer);
    let policy = GitPushPolicy::from_grant(
        grantee_grants.and_then(|g| g.git.as_ref()),
        open_reading_heads.clone(),
    );
    let req = GitPushRequest {
        repo_dir: repo_dir.clone(),
        repo: repo.clone(),
        remote: remote.clone(),
        branch: branch.clone(),
        refspec: refspec.clone(),
        force: *force,
        extra_flags: Vec::new(),
    };
    let out =
        git_push(&exec, &req, &policy).map_err(|err| Refusal::new(err.code(), err.to_string()))?;
    to_json(out)
}

fn exec_git_query(action: &EffectAction, issuer: GrantIssuer) -> Result<Value, Refusal> {
    let exec = GrantedProcessExecutor::new(issuer);
    match action {
        EffectAction::GitFetch {
            repo_dir,
            remote,
            rev,
        } => {
            let stdout = git_fetch(&exec, repo_dir, remote, rev)
                .map_err(|err| Refusal::new(err.code(), err.to_string()))?;
            Ok(json!({ "fetched": rev, "stdout": stdout }))
        }
        EffectAction::GitGrepCount {
            repo_dir,
            pattern,
            paths,
        } => {
            let counts = git_grep_count(&exec, repo_dir, pattern, paths)
                .map_err(|err| Refusal::new(err.code(), err.to_string()))?;
            to_json(counts)
        }
        EffectAction::Process { .. }
        | EffectAction::Network { .. }
        | EffectAction::GitPush { .. }
        | EffectAction::GithubChecks { .. }
        | EffectAction::GithubMerge { .. } => {
            Err(Refusal::new("INTERNAL_ERROR", "unexpected non-git query"))
        }
    }
}

fn exec_github_checks(action: &EffectAction, issuer: GrantIssuer) -> Result<Value, Refusal> {
    let EffectAction::GithubChecks {
        repo,
        head,
        scheme,
        authority,
        token,
        transport,
    } = action
    else {
        return Err(Refusal::new(
            "INTERNAL_ERROR",
            "unexpected non-checks action",
        ));
    };
    let checks = match transport {
        GithubTransport::Http => {
            let http = GrantedHttpExecutor::new(issuer);
            let target = GithubApiTarget {
                scheme: *scheme,
                authority: authority.clone(),
                token: token.clone(),
            };
            github_check_runs(&http, &target, repo, head)
        }
        GithubTransport::Gh => {
            let exec = GrantedProcessExecutor::new(issuer);
            github_check_runs_via_gh(&exec, repo, head)
        }
    }
    .map_err(|err| Refusal::new(err.code(), err.to_string()))?;
    to_json(checks)
}

fn exec_github_merge(action: &EffectAction, issuer: GrantIssuer) -> Result<Value, Refusal> {
    let EffectAction::GithubMerge {
        repo,
        pr,
        head,
        method,
        required_checks,
        required_readings,
        reading_heads,
        scheme,
        authority,
        token,
        transport,
    } = action
    else {
        return Err(Refusal::new(
            "INTERNAL_ERROR",
            "unexpected non-merge action",
        ));
    };
    let req = MergeRequest {
        repo: repo.clone(),
        pr_number: *pr,
        expected_head: head.clone(),
        method: *method,
        reading_heads: reading_heads.clone(),
    };
    let gate = MergeGate {
        required_checks: required_checks.clone(),
        required_readings: *required_readings,
    };
    let outcome = match transport {
        GithubTransport::Http => {
            let http = GrantedHttpExecutor::new(issuer);
            let target = GithubApiTarget {
                scheme: *scheme,
                authority: authority.clone(),
                token: token.clone(),
            };
            github_merge_pr(&http, &target, &req, &gate)
        }
        GithubTransport::Gh => {
            let exec = GrantedProcessExecutor::new(issuer);
            github_merge_pr_via_gh(&exec, &req, &gate)
        }
    }
    .map_err(|err| Refusal::new(err.code(), err.to_string()))?;
    to_json(outcome)
}

fn to_json(val: impl serde::Serialize) -> Result<Value, Refusal> {
    serde_json::to_value(val).map_err(|err| Refusal::new("SERIALIZE_ERROR", err.to_string()))
}

fn write_refusal(err: &mut impl Write, refusal: &Refusal) -> io::Result<ExitCode> {
    writeln!(
        err,
        "{}",
        json!({
            "ok": false,
            "code": refusal.code,
            "message": refusal.message,
        })
    )?;
    Ok(ExitCode::from(1))
}
