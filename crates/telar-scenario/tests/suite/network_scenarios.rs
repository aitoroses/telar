#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::panic::AssertUnwindSafe;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use telar_core::protocol::{Namespace, ValidatorRegistry};
    use telar_powers::process::CallDeadline;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::plugin::{
        PluginError, PluginSet, PluginTransport, StdioFrame, TransportFactory, decode_wire_frame,
    };
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    type Reply = Result<Value, (String, String)>;
    type Seen = Arc<Mutex<Vec<Value>>>;

    struct FakeObserver {
        reply: AssertUnwindSafe<Arc<Reply>>,
        calls: AssertUnwindSafe<Arc<AtomicUsize>>,
        seen: AssertUnwindSafe<Seen>,
    }

    impl PluginTransport for FakeObserver {
        fn declare(&mut self, _: CallDeadline) -> Result<StdioFrame, PluginError> {
            decode_wire_frame(
                r#"{"type":"declare","v":1,"name":"demo","capabilities":[],"opens":[],"fills":["observer:observe"],"wraps":[]}"#,
            )
        }

        fn exchange(
            &mut self,
            call: &StdioFrame,
            _: CallDeadline,
        ) -> Result<StdioFrame, PluginError> {
            let StdioFrame::Call { id, args, .. } = call else {
                return Err(PluginError::InvalidAnswer {
                    message: String::from("expected call frame"),
                });
            };
            self.calls.0.fetch_add(1, Ordering::SeqCst);
            if let Ok(mut guard) = self.seen.0.lock() {
                guard.push(args.clone().unwrap_or(Value::Null));
            }
            match self.reply.0.as_ref() {
                Ok(value) => Ok(StdioFrame::Answer {
                    id: id.clone(),
                    value: value.clone(),
                }),
                Err((code, message)) => Ok(StdioFrame::Error {
                    id: id.clone(),
                    code: code.clone(),
                    message: message.clone(),
                }),
            }
        }

        fn shutdown(self: Box<Self>) -> Result<(), PluginError> {
            Ok(())
        }
    }

    impl TransportFactory for FakeObserver {
        fn open(&self, _: CallDeadline) -> Result<Box<dyn PluginTransport>, PluginError> {
            Ok(Box::new(Self {
                reply: AssertUnwindSafe(Arc::clone(&self.reply.0)),
                calls: AssertUnwindSafe(Arc::clone(&self.calls.0)),
                seen: AssertUnwindSafe(Arc::clone(&self.seen.0)),
            }))
        }
    }

    struct FakeHandle {
        plugins: PluginSet,
        calls: Arc<AtomicUsize>,
        seen: Seen,
    }

    fn fake_observer(reply: Reply) -> FakeHandle {
        let (calls, seen) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(vec![])));
        let factory = Arc::new(FakeObserver {
            reply: AssertUnwindSafe(Arc::new(reply)),
            calls: AssertUnwindSafe(Arc::clone(&calls)),
            seen: AssertUnwindSafe(Arc::clone(&seen)),
        });
        let mut plugins = PluginSet::empty();
        plugins.insert_module(Namespace::new("demo").unwrap(), factory);
        FakeHandle {
            plugins,
            calls,
            seen,
        }
    }

    #[derive(Clone, Copy)]
    enum GrantMode {
        Granted,
        Denied,
    }

    fn github_grants(mode: GrantMode) -> Value {
        match mode {
            GrantMode::Granted => json!({
                "telar.std": {
                    "network": [{
                        "scheme": "https",
                        "authority": "api.github.com",
                        "methods": ["GET"],
                        "pathPrefixes": ["/repos/"]
                    }]
                }
            }),
            GrantMode::Denied => json!({}),
        }
    }

    fn github_check_decl() -> Value {
        json!({
            "input": "change",
            "observe": {
                "observer": "telar.std/observe/github-checks/1",
                "params": {
                    "repo": { "$check": "repo" },
                    "head": { "$check": "head" },
                    "byRepo": {
                        "api": { "owner": "acme", "name": "api", "required": ["build", "test"] }
                    }
                }
            },
            "guide": "Wait for CI on {{repo}}@{{head}}"
        })
    }

    fn github_spec(mode: GrantMode) -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "ci-demo",
            "governedBy": "ops",
            "schemas": {
                "empty": { "kind": "struct", "fields": {} },
                "change": {
                    "kind": "struct",
                    "fields": {
                        "repo": { "schema": { "kind": "string", "nonEmpty": true } },
                        "head": { "schema": { "kind": "string", "nonEmpty": true } }
                    }
                }
            },
            "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
            "roles": { "lead": { "view": "all" } },
            "checks": { "ci.green": github_check_decl() },
            "actions": {},
            "messages": {},
            "root": "ship",
            "protocols": {
                "ship": {
                    "states": ["open", "done"],
                    "start": "open",
                    "final": ["done"],
                    "data": "change",
                    "children": [],
                    "steps": [{
                        "name": "merge",
                        "from": "open",
                        "to": "done",
                        "needs": [
                            { "kind": "answer", "roles": ["lead"], "shape": "empty" },
                            {
                                "kind": "check",
                                "check": "ci.green",
                                "args": { "repo": { "$field": "repo" }, "head": { "$field": "head" } }
                            }
                        ],
                        "then": []
                    }]
                }
            },
            "roster": { "seating": {}, "bindings": {"lead": {"by": "all"}}, "caps": {}, "grants": github_grants(mode) }
        })
    }

    fn run_with(raw: &str, plugins: Option<&PluginSet>) -> ScenarioOutcome {
        let loaded = load_scenario_from_str(raw, None, "").unwrap();
        let options = RunOptions::in_memory(ValidatorRegistry::new()).with_plugins(plugins);
        run_loaded_scenario(&loaded, options)
    }

    fn github_network(runs: &Value) -> Value {
        json!([
            {
                "method": "GET",
                "path": "/repos/acme/api/commits/abc1234/check-runs",
                "status": 200,
                "body": { "check_runs": runs }
            },
            {
                "method": "GET",
                "path": "/repos/acme/api/commits/abc1234/status",
                "status": 200,
                "body": { "statuses": [] }
            }
        ])
    }

    fn green_runs_with_times() -> Value {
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
    fn world_network_observes_github_checks_green_and_admits_merge() {
        let raw = json!({
            "format": "telar.scenario/1",
            "id": "network/github-green",
            "title": "fake GitHub green lets merge pass with evidence",
            "spec": github_spec(GrantMode::Granted),
            "world": { "network": github_network(&green_runs_with_times()) },
            "steps": [
                { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "lead" } },
                {
                    "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc1234" }, "as": "c" },
                    "expect": { "trail": { "scope": "step", "contains": [{
                        "kind": "check-observed",
                        "check": "ci.green",
                        "ok": true,
                        "evidence": {
                            "durationMs": 90_000,
                            "refs": [
                                { "kind": "check-run", "id": "101", "url": "https://github.com/acme/api/runs/101" },
                                { "kind": "check-run", "id": "102", "url": "https://github.com/acme/api/runs/102" }
                            ]
                        }
                    }] } }
                },
                {
                    "input": { "kind": "answer", "case": "$c", "seat": "$lead", "payload": {} },
                    "expect": { "states": { "$c": "done" } }
                }
            ]
        })
        .to_string();
        let fake = fake_observer(Ok(json!({
            "ok": true,
            "evidence": {
                "durationMs": 90_000,
                "refs": [
                    { "kind": "check-run", "id": "101", "url": "https://github.com/acme/api/runs/101" },
                    { "kind": "check-run", "id": "102", "url": "https://github.com/acme/api/runs/102" }
                ]
            }
        })));
        let outcome = run_with(&raw, Some(&fake.plugins));
        assert!(
            matches!(outcome, ScenarioOutcome::Passed { .. }),
            "{outcome:?}"
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
        let req = &fake.seen.lock().unwrap()[0];
        assert_eq!(req["observer"], "telar.std/observe/github-checks/1");
        assert_eq!(req["params"]["repo"], "api");
        assert_eq!(req["params"]["head"], "abc1234");
    }

    fn http_seen_spec() -> Value {
        let mut spec = github_spec(GrantMode::Granted);
        spec["checks"]["ci.green"] = json!({
            "input": "change",
            "observe": {
                "observer": "telar.std/observe/http-status/1",
                "params": {
                    "url": "https://api.acme.example/health",
                    "expectStatus": 200,
                    "versionField": "sha",
                    "head": { "$check": "head" }
                }
            }
        });
        spec["roster"]["grants"]["telar.std"]["network"] = json!([{
            "scheme": "https",
            "authority": "api.acme.example",
            "methods": ["GET"],
            "pathPrefixes": ["/health"]
        }]);
        spec
    }

    #[test]
    fn world_network_observes_http_status_with_seen_evidence() {
        let raw = json!({
            "format": "telar.scenario/1",
            "id": "network/http-seen",
            "title": "http-status records status and url ref evidence",
            "spec": http_seen_spec(),
            "world": { "network": [{
                "scheme": "https",
                "authority": "api.acme.example",
                "method": "GET",
                "path": "/health",
                "status": 200,
                "body": { "sha": "abc1234" }
            }] },
            "steps": [{
                "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc1234" }, "as": "c" },
                "expect": { "trail": { "scope": "step", "contains": [{
                    "kind": "check-observed",
                    "check": "ci.green",
                    "ok": true,
                    "evidence": {
                        "status": 200,
                        "refs": [{
                            "kind": "http",
                            "url": "https://api.acme.example/health"
                        }]
                    }
                }] } }
            }]
        })
        .to_string();
        let fake = fake_observer(Ok(json!({
            "ok": true,
            "evidence": { "status": 200, "refs": [{ "kind": "http", "url": "https://api.acme.example/health" }] }
        })));
        let outcome = run_with(&raw, Some(&fake.plugins));
        assert!(
            matches!(outcome, ScenarioOutcome::Passed { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn world_network_observes_github_checks_failure_and_refuses_merge() {
        let raw = json!({
            "format": "telar.scenario/1",
            "id": "network/github-fail",
            "title": "fake GitHub failure refuses merge",
            "spec": github_spec(GrantMode::Granted),
            "world": {
                "network": github_network(&json!([
                    { "name": "build", "status": "completed", "conclusion": "success" },
                    { "name": "test", "status": "completed", "conclusion": "failure" }
                ]))
            },
            "steps": [
                { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "lead" } },
                {
                    "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc1234" }, "as": "c" },
                    "expect": { "trail": { "scope": "step", "contains": [{ "kind": "check-observed", "check": "ci.green", "ok": false }] } }
                },
                {
                    "input": { "kind": "answer", "case": "$c", "seat": "$lead", "payload": {} },
                    "expect": { "result": { "ok": false }, "states": { "$c": "open" } }
                }
            ]
        })
        .to_string();
        let fake = fake_observer(Ok(json!({ "ok": false })));
        let outcome = run_with(&raw, Some(&fake.plugins));
        assert!(
            matches!(outcome, ScenarioOutcome::Passed { .. }),
            "{outcome:?}"
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn world_network_observes_pending_as_null_and_nothing_moves() {
        let raw = json!({
            "format": "telar.scenario/1",
            "id": "network/github-pending",
            "title": "fake GitHub pending records nothing",
            "spec": github_spec(GrantMode::Granted),
            "world": {
                "network": github_network(&json!([
                    { "name": "build", "status": "completed", "conclusion": "success" },
                    { "name": "test", "status": "in_progress", "conclusion": null }
                ]))
            },
            "steps": [{
                "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc1234" }, "as": "c" },
                "expect": {
                    "states": { "$c": "open" },
                    "trail": { "scope": "step", "absent": [{ "kind": "check-observed" }] }
                }
            }]
        })
        .to_string();
        let fake = fake_observer(Ok(json!({ "ok": null })));
        let outcome = run_with(&raw, Some(&fake.plugins));
        assert!(
            matches!(outcome, ScenarioOutcome::Passed { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn world_network_enforces_roster_grants() {
        let raw = json!({
            "format": "telar.scenario/1",
            "id": "network/no-grant",
            "title": "ungranted observer fails with GRANT_REFUSED",
            "spec": github_spec(GrantMode::Denied),
            "world": {
                "network": github_network(&json!([
                    { "name": "build", "status": "completed", "conclusion": "success" },
                    { "name": "test", "status": "completed", "conclusion": "success" }
                ]))
            },
            "steps": [{
                "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc1234" }, "as": "c" }
            }]
        })
        .to_string();
        let fake = fake_observer(Err((
            String::from("GRANT_REFUSED"),
            String::from("not granted"),
        )));
        let outcome = run_with(&raw, Some(&fake.plugins));
        let ScenarioOutcome::Failed { failures } = outcome else {
            panic!("expected grant failure, got {outcome:?}");
        };
        assert!(
            failures[0].message.contains("GRANT_REFUSED"),
            "{failures:?}"
        );
        let ScenarioOutcome::Failed { failures } = run_with(&raw, None) else {
            panic!("expected missing plugin failure");
        };
        assert!(
            failures[0].message.contains("observer:observe"),
            "{failures:?}"
        );
    }

    #[test]
    fn spec_admission_rejects_unknown_check_ref_and_evaluator_with_observe() {
        let mut bad_ref = github_spec(GrantMode::Granted);
        bad_ref["checks"]["ci.green"]["observe"]["params"]["repo"] = json!({ "$check": "bogus" });
        let raw = json!({
            "format": "telar.scenario/1",
            "id": "network/bad-ref",
            "title": "unknown $check field refused",
            "spec": bad_ref,
            "steps": [{ "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc1234" }, "as": "c" } }]
        })
        .to_string();
        let errs = load_scenario_from_str(&raw, None, "").unwrap_err();
        assert!(
            errs.iter().any(|e| e
                .path
                .contains("checks.ci.green.observe.params.repo.$check")),
            "{errs:?}"
        );

        let mut both = github_spec(GrantMode::Granted);
        both["checks"]["ci.green"]["evaluator"] = json!("telar.std/compare/1");
        let raw_both = json!({
            "format": "telar.scenario/1",
            "id": "network/both",
            "title": "evaluator and observe mutually exclusive",
            "spec": both,
            "steps": [{ "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc1234" }, "as": "c" } }]
        })
        .to_string();
        let errs_both = load_scenario_from_str(&raw_both, None, "").unwrap_err();
        assert!(
            errs_both
                .iter()
                .any(|e| e.message.contains("both evaluator and observe")),
            "{errs_both:?}"
        );
    }
}
