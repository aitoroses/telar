#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use telar_core::protocol::{CheckObserveDecl, DataMap, ObserverId, parse_exact_json};
    use telar_std::effects::{
        CommandExecutor, EffectExecError, HttpExecutor, StdCommand, StdCommandOutput,
        StdHttpRequest, StdHttpResponse,
    };
    use telar_std::observe::{
        COMMAND_OBSERVER, GITHUB_CHECKS_OBSERVER, HTTP_STATUS_OBSERVER, ObserverContext,
        ObserverError, SecretResolver, run_observer,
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

    #[test]
    fn github_checks_true_false_and_null() {
        let args = data_map(&json!({ "repo": "api", "head": "abc1234" }));
        let obs = observe_decl(GITHUB_CHECKS_OBSERVER, &github_params(None));
        let ok_http = github_stub(&json!([
            { "name": "build", "status": "completed", "conclusion": "success" },
            { "name": "test", "status": "completed", "conclusion": "success" }
        ]));
        let fail_http = github_stub(&json!([
            { "name": "build", "status": "completed", "conclusion": "success" },
            { "name": "test", "status": "completed", "conclusion": "failure" }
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
        assert_eq!(run(&ok_http), Ok(Some(true)));
        assert_eq!(run(&fail_http), Ok(Some(false)));
        assert_eq!(run(&pending_http), Ok(None));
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
            run_observer(&obs, "ci.green", &args, &ctx_ok),
            Ok(Some(true))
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

    #[test]
    fn http_status_true_false_null_and_grant() {
        let args = data_map(&json!({ "project": "web", "head": "abc1234" }));
        let obs = observe_decl(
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
        );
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
        assert_eq!(run_http(&ok), Ok(Some(true)));
        assert_eq!(run_http(&old), Ok(None));
        assert_eq!(run_http(&bad), Ok(Some(false)));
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

    #[test]
    fn command_observer_true_false_null_and_refused_grant() {
        let args = data_map(&json!({ "repo": "api", "head": "abc1234" }));
        let obs = observe_decl(
            COMMAND_OBSERVER,
            &json!({
                "repo": { "$check": "repo" },
                "byRepo": { "api": { "executable": "just", "args": ["measure"] } }
            }),
        );
        let run_out = |stdout: &str| {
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
            run_observer(&obs, "health.no-regression", &args, &ctx)
        };
        assert_eq!(run_out("{\"ok\":true}\n"), Ok(Some(true)));
        assert_eq!(run_out("{\"ok\":false}\n"), Ok(Some(false)));
        assert_eq!(run_out("{\"ok\":null}\n"), Ok(None));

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
