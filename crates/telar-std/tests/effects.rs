#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use telar_core::protocol::GitGrantDecl;
    use telar_core::world::{HttpMethod, NetworkScheme};
    use telar_std::effects::{
        CheckState, CommandExecutor, EffectExecError, GitEffectError, GitPushPolicy,
        GitPushRequest, GithubApiTarget, GithubEffectError, HttpExecutor, MergeGate, MergeMethod,
        MergeRequest, ProcessEffectError, ProcessEffectRequest, StdCommand, StdCommandOutput,
        StdHttpRequest, StdHttpResponse, git_grep_count, git_push, github_merge_pr,
        github_merge_pr_via_gh, run_process_effect,
    };

    type CmdHandler = Box<dyn Fn(&StdCommand) -> Result<StdCommandOutput, EffectExecError>>;
    type HttpHandler = Box<dyn Fn(&StdHttpRequest) -> Result<StdHttpResponse, EffectExecError>>;

    struct StubCmd {
        seen: RefCell<Vec<StdCommand>>,
        handler: CmdHandler,
    }

    impl StubCmd {
        fn new(
            f: impl Fn(&StdCommand) -> Result<StdCommandOutput, EffectExecError> + 'static,
        ) -> Self {
            Self {
                seen: RefCell::new(Vec::new()),
                handler: Box::new(f),
            }
        }
    }

    impl CommandExecutor for StubCmd {
        fn run(&self, cmd: &StdCommand) -> Result<StdCommandOutput, EffectExecError> {
            self.seen.borrow_mut().push(cmd.clone());
            (self.handler)(cmd)
        }
    }

    struct StubHttp {
        seen: RefCell<Vec<StdHttpRequest>>,
        handler: HttpHandler,
    }

    impl StubHttp {
        fn new(
            f: impl Fn(&StdHttpRequest) -> Result<StdHttpResponse, EffectExecError> + 'static,
        ) -> Self {
            Self {
                seen: RefCell::new(Vec::new()),
                handler: Box::new(f),
            }
        }
    }

    impl HttpExecutor for StubHttp {
        fn request(&self, req: &StdHttpRequest) -> Result<StdHttpResponse, EffectExecError> {
            self.seen.borrow_mut().push(req.clone());
            (self.handler)(req)
        }
    }

    fn ok_cmd(stdout: &str) -> StdCommandOutput {
        StdCommandOutput {
            exit_code: 0,
            stdout: stdout.to_owned(),
            stderr: String::new(),
        }
    }

    #[test]
    fn process_effect_runs_granted_and_surfaces_refusal() {
        let ok = StubCmd::new(|_| Ok(ok_cmd("hello\n")));
        let req = ProcessEffectRequest {
            executable: String::from("echo"),
            args: vec![String::from("hello")],
            cwd: None,
            stdin: None,
        };
        let out = run_process_effect(&ok, &req).unwrap();
        assert_eq!(out.exit_code, 0);
        assert_eq!(out.stdout, "hello\n");

        let denied = StubCmd::new(|_| {
            Err(EffectExecError::NotGranted {
                detail: String::from("not granted"),
            })
        });
        let err = run_process_effect(&denied, &req).unwrap_err();
        assert_eq!(err.code(), "GRANT_REFUSED");
        assert!(matches!(err, ProcessEffectError::Refused { .. }));
    }

    fn base_push_req() -> GitPushRequest {
        GitPushRequest {
            repo_dir: String::from("/repo"),
            repo: String::from("org/repo"),
            remote: String::from("origin"),
            branch: String::from("feat/x"),
            refspec: None,
            force: false,
            extra_flags: Vec::new(),
        }
    }

    #[test]
    fn git_push_refuses_history_rewrite_ungranted_and_pinned_head() {
        let exec = StubCmd::new(|_| Ok(ok_cmd("")));
        let grant = GitGrantDecl {
            repos: vec![String::from("org/repo")],
            push_branches: vec![String::from("feat/x")],
        };
        let pinned = BTreeMap::from([(String::from("feat/x"), String::from("deadbeef"))]);
        let policy = GitPushPolicy::from_grant(Some(&grant), pinned);

        let force_req = GitPushRequest {
            force: true,
            ..base_push_req()
        };
        assert_eq!(
            git_push(&exec, &force_req, &policy).unwrap_err().code(),
            "HISTORY_REWRITE_REFUSED"
        );
        let plus_req = GitPushRequest {
            refspec: Some(String::from("+HEAD:refs/heads/feat/x")),
            ..base_push_req()
        };
        assert_eq!(
            git_push(&exec, &plus_req, &policy).unwrap_err().code(),
            "HISTORY_REWRITE_REFUSED"
        );
        let ungranted_req = GitPushRequest {
            branch: String::from("main"),
            ..base_push_req()
        };
        assert_eq!(
            git_push(&exec, &ungranted_req, &policy).unwrap_err().code(),
            "PUSH_NOT_GRANTED"
        );
        assert_eq!(
            git_push(&exec, &base_push_req(), &policy)
                .unwrap_err()
                .code(),
            "HEAD_PINNED_BY_READINGS"
        );
        assert!(exec.seen.borrow().is_empty());
    }

    #[test]
    fn git_push_refuses_non_fast_forward_and_allows_fast_forward() {
        let grant = GitGrantDecl {
            repos: vec![String::from("org/repo")],
            push_branches: vec![String::from("feat/x")],
        };
        let policy = GitPushPolicy::from_grant(Some(&grant), BTreeMap::new());
        let req = base_push_req();

        let non_ff = StubCmd::new(|cmd| match cmd.args.get(2).map(String::as_str) {
            Some("rev-parse") => Ok(ok_cmd("aaaa1111\n")),
            Some("ls-remote") => Ok(ok_cmd("bbbb2222\trefs/heads/feat/x\n")),
            Some("merge-base") => Ok(StdCommandOutput {
                exit_code: 1,
                stdout: String::new(),
                stderr: String::new(),
            }),
            _ => panic!("unexpected git command: {cmd:?}"),
        });
        assert!(matches!(
            git_push(&non_ff, &req, &policy),
            Err(GitEffectError::NonFastForwardRefused { .. })
        ));
        assert!(
            !non_ff
                .seen
                .borrow()
                .iter()
                .any(|c| c.args.contains(&String::from("push")))
        );

        let ff = StubCmd::new(|cmd| match cmd.args.get(2).map(String::as_str) {
            Some("rev-parse") => Ok(ok_cmd("aaaa1111\n")),
            Some("ls-remote") => Ok(ok_cmd("bbbb2222\trefs/heads/feat/x\n")),
            Some("merge-base" | "push") => Ok(ok_cmd("ok\n")),
            _ => panic!("unexpected git command: {cmd:?}"),
        });
        let pushed = git_push(&ff, &req, &policy).unwrap();
        assert_eq!(pushed.local_head, "aaaa1111");
    }

    #[test]
    fn git_grep_count_parses_counts_and_empty_result() {
        let exec = StubCmd::new(|_| Ok(ok_cmd("src/a.ts:3\nsrc/b.ts:1\n")));
        let rows = git_grep_count(&exec, "/repo", "node:fs", &[String::from("src")]).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].file, "src/a.ts");
        assert_eq!(rows[0].count, 3);
    }

    fn mock_github_http(ci_conclusion: &'static str, head_sha: &'static str) -> StubHttp {
        StubHttp::new(move |req| {
            let body = if req.path.ends_with("/pulls/42") {
                format!(
                    r#"{{"number":42,"state":"open","head":{{"sha":"{head_sha}","ref":"feat/a"}}}}"#
                )
            } else if req.path.ends_with("/check-runs") {
                format!(
                    r#"{{"check_runs":[{{"name":"ci/check","status":"completed","conclusion":"{ci_conclusion}"}}]}}"#
                )
            } else if req.path.ends_with("/status") {
                String::from(r#"{"statuses":[]}"#)
            } else if req.method == HttpMethod::Put && req.path.ends_with("/pulls/42/merge") {
                format!(r#"{{"merged":true,"sha":"{head_sha}","message":"merged"}}"#)
            } else {
                panic!("unexpected path {}", req.path);
            };
            Ok(StdHttpResponse { status: 200, body })
        })
    }

    fn sample_merge_req() -> MergeRequest {
        MergeRequest {
            repo: String::from("org/repo"),
            pr_number: 42,
            expected_head: String::from("abc123"),
            method: MergeMethod::Merge,
            reading_heads: vec![String::from("abc123")],
        }
    }

    #[test]
    fn github_merge_holds_its_own_ci_and_reading_gate() {
        let target = GithubApiTarget {
            scheme: NetworkScheme::Http,
            authority: String::from("127.0.0.1:9000"),
            token: None,
        };
        let gate = MergeGate {
            required_checks: vec![String::from("ci/check")],
            required_readings: 1,
        };
        let req = sample_merge_req();
        let has_put = |h: &StubHttp| h.seen.borrow().iter().any(|r| r.method == HttpMethod::Put);

        let red_ci = mock_github_http("failure", "abc123");
        let err = github_merge_pr(&red_ci, &target, &req, &gate).unwrap_err();
        assert!(matches!(
            err,
            GithubEffectError::RequiredCheckNotGreen { .. }
        ));
        assert!(!has_put(&red_ci));

        let stale = MergeRequest {
            reading_heads: vec![String::from("old000")],
            ..req.clone()
        };
        let green_http = mock_github_http("success", "abc123");
        let err = github_merge_pr(&green_http, &target, &stale, &gate).unwrap_err();
        assert!(matches!(err, GithubEffectError::ReadingsNotOnHead { .. }));
        assert!(!has_put(&green_http));

        let ok_http = mock_github_http("success", "abc123");
        let merged = github_merge_pr(&ok_http, &target, &req, &gate).unwrap();
        assert!(merged.merged);
        assert_eq!(merged.sha, "abc123");
        assert!(has_put(&ok_http));
    }

    #[test]
    fn github_merge_via_gh_holds_gate_and_merges_when_green() {
        let gate = MergeGate {
            required_checks: vec![String::from("ci/check")],
            required_readings: 1,
        };
        let req = MergeRequest {
            repo: String::from("org/repo"),
            pr_number: 42,
            expected_head: String::from("abc123"),
            method: MergeMethod::Merge,
            reading_heads: vec![String::from("abc123")],
        };
        let gh_exec = StubCmd::new(|cmd| match cmd.args.get(1).map(String::as_str) {
            Some("repos/org/repo/pulls/42") => Ok(ok_cmd(
                r#"{"number":42,"state":"open","head":{"sha":"abc123","ref":"feat/a"}}"#,
            )),
            Some("repos/org/repo/commits/abc123/check-runs") => Ok(ok_cmd(
                r#"{"check_runs":[{"name":"ci/check","status":"completed","conclusion":"success"}]}"#,
            )),
            Some("repos/org/repo/commits/abc123/status") => Ok(ok_cmd(r#"{"statuses":[]}"#)),
            Some("merge") => Ok(ok_cmd("Merged pull request #42\n")),
            _ => panic!("unexpected gh command: {cmd:?}"),
        });
        let gh_merged = github_merge_pr_via_gh(&gh_exec, &req, &gate).unwrap();
        assert!(gh_merged.merged);
        assert_eq!(CheckState::Green.as_str(), "green");
    }
}
