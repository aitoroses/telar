#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{
        CheckObserveDecl, DataMap, JsonInteger, NonEmptyString, ObserverId, parse_exact_json,
    };
    use telar_std::effects::{
        CommandExecutor, EffectExecError, HttpExecutor, StdCommand, StdCommandOutput,
        StdHttpRequest, StdHttpResponse,
    };
    use telar_std::observe::{
        COMMAND_OBSERVER, GITHUB_CHECKS_OBSERVER, HTTP_STATUS_OBSERVER, ObserverAnswer,
        ObserverContext, ObserverError, SecretResolver, run_observer,
    };

    struct StubReply {
        path: &'static str,
        status: u16,
        body: Value,
    }

    struct StubHttp {
        responses: BTreeMap<String, Result<StdHttpResponse, EffectExecError>>,
        require_bearer: Option<String>,
    }

    impl StubHttp {
        fn ok(entries: Vec<StubReply>) -> Self {
            let mut responses = BTreeMap::new();
            for entry in entries {
                let text = match entry.body {
                    Value::String(s) => s,
                    Value::Null
                    | Value::Bool(_)
                    | Value::Number(_)
                    | Value::Array(_)
                    | Value::Object(_) => entry.body.to_string(),
                };
                responses.insert(
                    entry.path.to_owned(),
                    Ok(StdHttpResponse {
                        status: entry.status,
                        body: text,
                    }),
                );
            }
            Self {
                responses,
                require_bearer: None,
            }
        }

        fn denied() -> Self {
            let mut responses = BTreeMap::new();
            responses.insert(
                String::from("*"),
                Err(EffectExecError::NotGranted {
                    detail: String::from("network origin not granted"),
                }),
            );
            Self {
                responses,
                require_bearer: None,
            }
        }
        fn check_bearer(&self, req: &StdHttpRequest) -> Result<(), EffectExecError> {
            let Some(expected) = &self.require_bearer else {
                return Ok(());
            };
            let expected_hdr = format!("Bearer {expected}");
            let matched = req
                .headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("authorization") && v == &expected_hdr);
            if matched {
                return Ok(());
            }
            Err(EffectExecError::Transport {
                detail: format!("missing expected bearer header in {:?}", req.headers),
            })
        }
    }

    impl HttpExecutor for StubHttp {
        fn request(&self, req: &StdHttpRequest) -> Result<StdHttpResponse, EffectExecError> {
            self.check_bearer(req)?;
            if let Some(res) = self.responses.get(&req.path) {
                return res.clone();
            }
            if let Some(res) = self.responses.get("*") {
                return res.clone();
            }
            Err(EffectExecError::Transport {
                detail: format!("unmatched path {}", req.path),
            })
        }
    }

    struct StubCmd {
        reply: Result<StdCommandOutput, EffectExecError>,
    }

    impl CommandExecutor for StubCmd {
        fn run(&self, _cmd: &StdCommand) -> Result<StdCommandOutput, EffectExecError> {
            self.reply.clone()
        }
    }

    struct StubSecrets {
        map: BTreeMap<String, String>,
    }

    impl SecretResolver for StubSecrets {
        fn resolve(&self, secret_ref: &str) -> Result<Option<String>, String> {
            Ok(self.map.get(secret_ref).cloned())
        }
    }

    fn data_map(val: &Value) -> DataMap {
        parse_exact_json(&val.to_string())
            .unwrap()
            .as_object()
            .unwrap()
            .clone()
    }

    fn observe_decl(observer: &str, params: &Value) -> CheckObserveDecl {
        CheckObserveDecl {
            observer: ObserverId::new(observer).unwrap(),
            params: data_map(params),
        }
    }

    fn github_params(secret_ref: Option<&str>) -> Value {
        let mut base = json!({
            "repo": { "$check": "repo" },
            "head": { "$check": "head" },
            "byRepo": {
                "api": { "owner": "acme", "name": "api", "required": ["build", "test"] }
            }
        });
        if let Some(sref) = secret_ref
            && let Some(obj) = base.as_object_mut()
        {
            obj.insert(String::from("secretRef"), json!(sref));
        }
        base
    }

    fn github_stub(runs: &Value) -> StubHttp {
        StubHttp::ok(vec![
            StubReply {
                path: "/repos/acme/api/commits/abc1234/check-runs",
                status: 200,
                body: json!({ "check_runs": runs }),
            },
            StubReply {
                path: "/repos/acme/api/commits/abc1234/status",
                status: 200,
                body: json!({ "statuses": [] }),
            },
        ])
    }

    fn timed_green_runs() -> Value {
        json!([
            {
                "id": 101,
                "name": "build",
                "status": "completed",
                "conclusion": "success",
                "html_url": "https://github.com/acme/api/runs/101",
                "started_at": "2026-11-30T10:00:00Z",
                "completed_at": "2026-11-30T10:00:40Z"
            },
            {
                "id": 102,
                "name": "test",
                "status": "completed",
                "conclusion": "success",
                "html_url": "https://github.com/acme/api/runs/102",
                "started_at": "2026-11-30T10:00:05Z",
                "completed_at": "2026-11-30T10:01:30Z"
            }
        ])
    }

    #[test]
    fn github_checks_true_false_and_null() {
        let args = data_map(&json!({ "repo": "api", "head": "abc1234" }));
        let obs = observe_decl(GITHUB_CHECKS_OBSERVER, &github_params(None));
        let ok_http = github_stub(&timed_green_runs());
        let fail_http = github_stub(&json!([
            { "id": 201, "name": "build", "status": "completed", "conclusion": "success" },
            { "id": 202, "name": "test", "status": "completed", "conclusion": "failure" }
        ]));
        let pending_http = github_stub(&json!([
            { "name": "build", "status": "completed", "conclusion": "success" },
            { "name": "test", "status": "in_progress", "conclusion": null }
        ]));
        let run = |http: &StubHttp| {
            let ctx = ObserverContext {
                http: Some(http),
                command: None,
                secrets: None,
                default_cwd: None,
            };
            run_observer(&obs, "ci.green", &args, &ctx)
        };
        let ok_ans = run(&ok_http).unwrap();
        assert_eq!(ok_ans.ok, Some(true));
        let ev = ok_ans.evidence.expect("github-checks evidence");
        assert_eq!(ev.duration_ms.map(JsonInteger::as_i64), Some(90_000));
        assert_eq!(ev.refs.len(), 2);
        assert_eq!(
            ev.refs[0].id.as_ref().map(NonEmptyString::as_str),
            Some("101")
        );
        assert_eq!(
            ev.refs[0].url.as_ref().map(NonEmptyString::as_str),
            Some("https://github.com/acme/api/runs/101")
        );
        let fail_ans = run(&fail_http).unwrap();
        assert_eq!(fail_ans.ok, Some(false));
        assert_eq!(fail_ans.evidence.unwrap().refs.len(), 2);
        let pend_ans = run(&pending_http).unwrap();
        assert_eq!(pend_ans.ok, None);
        assert_eq!(pend_ans.evidence, None);
    }

    #[test]
    fn github_checks_token_missing_token_and_refused_grant() {
        let args = data_map(&json!({ "repo": "api", "head": "abc1234" }));
        let obs = observe_decl(GITHUB_CHECKS_OBSERVER, &github_params(Some("github")));
        let mut http_ok = github_stub(&json!([
            { "name": "build", "status": "completed", "conclusion": "success" },
            { "name": "test", "status": "completed", "conclusion": "success" }
        ]));
        http_ok.require_bearer = Some(String::from("ghp_test"));
        let secrets = StubSecrets {
            map: BTreeMap::from([(String::from("github"), String::from("ghp_test"))]),
        };
        let ctx_ok = ObserverContext {
            http: Some(&http_ok),
            command: None,
            secrets: Some(&secrets),
            default_cwd: None,
        };
        assert_eq!(
            run_observer(&obs, "ci.green", &args, &ctx_ok).unwrap().ok,
            Some(true)
        );

        let empty = StubSecrets {
            map: BTreeMap::new(),
        };
        let ctx_missing = ObserverContext {
            http: Some(&http_ok),
            command: None,
            secrets: Some(&empty),
            default_cwd: None,
        };
        assert_eq!(
            run_observer(&obs, "ci.green", &args, &ctx_missing)
                .unwrap_err()
                .code(),
            "SECRET_NOT_FOUND"
        );

        let denied = StubHttp::denied();
        let ctx_denied = ObserverContext {
            http: Some(&denied),
            command: None,
            secrets: Some(&secrets),
            default_cwd: None,
        };
        assert_eq!(
            run_observer(&obs, "ci.green", &args, &ctx_denied)
                .unwrap_err()
                .code(),
            "GRANT_REFUSED"
        );
    }

    fn http_status_obs() -> CheckObserveDecl {
        observe_decl(
            HTTP_STATUS_OBSERVER,
            &json!({
                "project": { "$check": "project" },
                "head": { "$check": "head" },
                "byProject": {
                    "web": {
                        "url": "https://web.example.com/health",
                        "expectStatus": 200,
                        "versionField": "version"
                    }
                }
            }),
        )
    }

    #[test]
    fn http_status_true_false_null_and_grant() {
        let args = data_map(&json!({ "project": "web", "head": "abc1234" }));
        let obs = http_status_obs();
        let run_http = |http: &StubHttp| {
            let ctx = ObserverContext {
                http: Some(http),
                command: None,
                secrets: None,
                default_cwd: None,
            };
            run_observer(&obs, "production.seen", &args, &ctx)
        };
        let ok = StubHttp::ok(vec![StubReply {
            path: "/health",
            status: 200,
            body: json!({ "version": "abc1234" }),
        }]);
        let old = StubHttp::ok(vec![StubReply {
            path: "/health",
            status: 200,
            body: json!({ "version": "old0000" }),
        }]);
        let bad = StubHttp::ok(vec![StubReply {
            path: "/health",
            status: 503,
            body: json!({ "version": "abc1234" }),
        }]);
        let denied = StubHttp::denied();
        let ok_ans = run_http(&ok).unwrap();
        assert_eq!(ok_ans.ok, Some(true));
        let ok_ev = ok_ans.evidence.expect("http-status ok evidence");
        assert_eq!(ok_ev.status, Some(200));
        assert_eq!(
            ok_ev.refs[0].url.as_ref().map(NonEmptyString::as_str),
            Some("https://web.example.com/health")
        );
        assert_eq!(run_http(&old).unwrap().ok, None);
        let bad_ans = run_http(&bad).unwrap();
        assert_eq!(bad_ans.ok, Some(false));
        assert_eq!(bad_ans.evidence.unwrap().status, Some(503));
        assert_eq!(run_http(&denied).unwrap_err().code(), "GRANT_REFUSED");
    }

    #[test]
    fn http_status_missing_token() {
        let args = data_map(&json!({ "project": "web", "head": "abc1234" }));
        let ok = StubHttp::ok(vec![StubReply {
            path: "/health",
            status: 200,
            body: json!({ "version": "abc1234" }),
        }]);
        let obs_secret = observe_decl(
            HTTP_STATUS_OBSERVER,
            &json!({
                "url": "https://web.example.com/health",
                "expectStatus": 200,
                "secretRef": "prodToken"
            }),
        );
        let empty = StubSecrets {
            map: BTreeMap::new(),
        };
        let ctx_missing = ObserverContext {
            http: Some(&ok),
            command: None,
            secrets: Some(&empty),
            default_cwd: None,
        };
        assert_eq!(
            run_observer(&obs_secret, "production.seen", &args, &ctx_missing)
                .unwrap_err()
                .code(),
            "SECRET_NOT_FOUND"
        );
    }

    fn run_command_stdout(
        obs: &CheckObserveDecl,
        args: &DataMap,
        stdout: &str,
    ) -> Result<ObserverAnswer, ObserverError> {
        let cmd = StubCmd {
            reply: Ok(StdCommandOutput {
                exit_code: 0,
                stdout: stdout.to_owned(),
                stderr: String::new(),
            }),
        };
        let ctx = ObserverContext {
            http: None,
            command: Some(&cmd),
            secrets: None,
            default_cwd: None,
        };
        run_observer(obs, "health.no-regression", args, &ctx)
    }

    fn command_obs() -> CheckObserveDecl {
        observe_decl(
            COMMAND_OBSERVER,
            &json!({
                "repo": { "$check": "repo" },
                "byRepo": { "api": { "executable": "just", "args": ["measure"] } }
            }),
        )
    }

    #[test]
    fn command_observer_true_false_null_and_evidence() {
        let args = data_map(&json!({ "repo": "api", "head": "abc1234" }));
        let obs = command_obs();
        let plain_ok = run_command_stdout(&obs, &args, "{\"ok\":true}\n").unwrap();
        assert_eq!(plain_ok.ok, Some(true));
        assert_eq!(plain_ok.evidence, None);
        let with_ev = run_command_stdout(
            &obs,
            &args,
            "{\"ok\":true,\"evidence\":{\"durationMs\":250,\"readings\":{\"lint-warnings\":0,\"build-ms\":1840.5}}}\n",
        )
        .unwrap();
        assert_eq!(with_ev.ok, Some(true));
        let cmd_ev = with_ev.evidence.expect("command evidence");
        assert_eq!(cmd_ev.duration_ms.map(JsonInteger::as_i64), Some(250));
        assert_eq!(cmd_ev.readings.len(), 2);
        assert_eq!(
            run_command_stdout(&obs, &args, "{\"ok\":false}\n")
                .unwrap()
                .ok,
            Some(false)
        );
        assert_eq!(
            run_command_stdout(&obs, &args, "{\"ok\":null}\n")
                .unwrap()
                .ok,
            None
        );
        assert_eq!(
            run_command_stdout(&obs, &args, "{\"ok\":true,\"evidence\":{\"status\":999}}\n")
                .unwrap_err()
                .code(),
            "INVALID_OBSERVER_RESPONSE"
        );
    }

    #[test]
    fn command_observer_refused_grant() {
        let args = data_map(&json!({ "repo": "api", "head": "abc1234" }));
        let obs = command_obs();
        let cmd_denied = StubCmd {
            reply: Err(EffectExecError::NotGranted {
                detail: String::from("command not granted"),
            }),
        };
        let ctx_denied = ObserverContext {
            http: None,
            command: Some(&cmd_denied),
            secrets: None,
            default_cwd: None,
        };
        let err = run_observer(&obs, "health.no-regression", &args, &ctx_denied).unwrap_err();
        assert_eq!(err.code(), "GRANT_REFUSED");
        assert!(matches!(err, ObserverError::GrantRefused { .. }));
    }
}
