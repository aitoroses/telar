#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use telar_core::protocol::ValidatorRegistry;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};

    fn spec() -> Value {
        json!({
            "format": "telar.spec/1",
            "name": "health-demo",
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
            "checks": { "health.no-regression": { "input": "change" } },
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
                        "name": "close",
                        "from": "open",
                        "to": "done",
                        "needs": [{
                            "kind": "check",
                            "check": "health.no-regression",
                            "args": { "repo": { "$field": "repo" }, "head": { "$field": "head" } }
                        }],
                        "then": []
                    }]
                }
            },
            "roster": { "seating": {}, "caps": {}, "grants": {} }
        })
    }

    fn scenario(event: &Value, expect: &Value) -> String {
        json!({
            "format": "telar.scenario/1",
            "id": "world/check-evidence",
            "title": "a check event carries observer evidence",
            "spec": spec(),
            "steps": [
                { "input": { "kind": "open", "protocol": "ship", "data": { "repo": "api", "head": "abc" }, "as": "c" } },
                { "input": { "kind": "world-event", "event": event }, "expect": expect }
            ]
        })
        .to_string()
    }

    fn event(extra: &Value) -> Value {
        let mut ev = json!({
            "kind": "check",
            "check": "health.no-regression",
            "args": { "repo": "api", "head": "abc" },
            "ok": true
        });
        if let (Some(ev), Some(extra)) = (ev.as_object_mut(), extra.as_object()) {
            ev.extend(extra.clone());
        }
        ev
    }

    fn issue_paths(raw: &str) -> Vec<String> {
        load_scenario_from_str(raw, None, "")
            .unwrap_err()
            .into_iter()
            .map(|i| format!("{}: {}", i.path, i.message))
            .collect()
    }

    #[test]
    fn a_check_event_writes_its_evidence_on_check_observed() {
        let evidence =
            json!({ "readings": { "lint-warnings": 5, "coverage": 82.5 }, "durationMs": 1200 });
        let expect = json!({
            "states": { "$c": "done" },
            "trail": { "scope": "step", "contains": [{
                "kind": "check-observed",
                "check": "health.no-regression",
                "ok": true,
                "evidence": evidence
            }] }
        });
        let raw = scenario(&event(&json!({ "evidence": evidence })), &expect);
        let loaded = load_scenario_from_str(&raw, None, "").unwrap();
        let outcome = run_loaded_scenario(&loaded, RunOptions::in_memory(ValidatorRegistry::new()));
        assert!(
            matches!(outcome, ScenarioOutcome::Passed { .. }),
            "{outcome:?}"
        );
    }

    #[test]
    fn a_check_event_refuses_malformed_evidence_and_evidence_with_a_hint() {
        let expect = json!({});
        let bad = scenario(
            &event(&json!({ "evidence": { "readings": { "x": "five" } } })),
            &expect,
        );
        let paths = issue_paths(&bad);
        assert!(
            paths
                .iter()
                .any(|p| p.starts_with("steps[1].input.event.evidence")),
            "{paths:?}"
        );

        let both = scenario(
            &event(&json!({ "hint": "h", "evidence": { "durationMs": 1 } })),
            &expect,
        );
        let paths = issue_paths(&both);
        assert!(
            paths
                .iter()
                .any(|p| p.contains("a check event takes a hint or evidence, not both")),
            "{paths:?}"
        );
    }
}
