#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::rc::Rc;
    use telar_core::case::replay_from_store;
    use telar_core::protocol::NamespacedName;
    use telar_core::protocol::{
        CaseId, FactId, MessageKindName, Namespace, ProtocolName, RoleName, SchemaName, StepName,
        ValidatorRegistry,
    };
    use telar_core::seat::SeatId;
    use telar_core::world::GateError;
    use telar_core::world::{
        AllowedCommand, CaseSummary, GrantIssuer, PowerKind, SeatSummary, SendInput, SendOrigin,
        SendSubject, SendVerdict,
    };
    use telar_powers::files::FilesPower;
    use telar_powers::process::ProcessPower;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::plugin::{PluginHost, PluginSet, StdioSendGate};
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};
    use telar_scratch::scratch;
    use telar_store::sqlite::SqliteTrailStore;

    const VECTORS_JSON: &str =
        include_str!("../../../../docs/design/examples/std-send-hook-vectors.json");

    fn files_power(root: &Path) -> FilesPower {
        let kind = PowerKind::Files {
            root: root.to_str().unwrap().to_owned(),
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        FilesPower::from_grant(grant).unwrap()
    }

    fn sh_plugin(script: &str) -> (ProcessPower, BTreeMap<Namespace, AllowedCommand>) {
        let cmd =
            AllowedCommand::new("/bin/sh", vec![String::from("-c"), script.to_owned()]).unwrap();
        let kind = PowerKind::Process {
            allowed_execs: vec![cmd.clone()],
        };
        let grant = GrantIssuer::new(vec![kind.clone()]).issue(kind).unwrap();
        let power = ProcessPower::from_grant(grant).unwrap();
        (
            power,
            BTreeMap::from([(Namespace::new("guild").unwrap(), cmd)]),
        )
    }

    fn host(plugins: &PluginSet) -> Rc<RefCell<PluginHost>> {
        Rc::new(RefCell::new(PluginHost::new(Some(plugins))))
    }

    fn hook_scenario(with_hook: &str, text: &str, expect_trail: &Value) -> Value {
        let mut spec = json!({
            "format": "telar.spec/1", "name": "hook-scen", "governedBy": "ops",
            "schemas": {
                "d": { "kind": "struct", "fields": {} },
                "m": { "kind": "struct", "fields": { "text": { "schema": { "kind": "string", "nonEmpty": true } } } }
            },
            "classes": { "ops": { "authorizedRoles": ["lead"], "requires": [], "admitsImpossible": false } },
            "roles": { "lead": { "view": "all" }, "worker": { "view": "all" } },
            "checks": {}, "actions": {},
            "messages": { "note": { "payload": "m", "template": "{{text}}", "ack": { "kind": "none" } } },
            "root": "p",
            "protocols": { "p": {
                "states": ["open", "done"], "start": "open", "final": ["done"], "data": "d", "children": [],
                "steps": [{ "name": "done", "from": "open", "to": "done", "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "m" }], "then": [] }]
            } },
            "roster": { "seating": {}, "bindings": {"worker": {"by": "all"}, "lead": {"by": "all"}}, "caps": {}, "grants": {} }
        });
        if !with_hook.is_empty() {
            spec["hooks"] = json!({ "send": with_hook });
        }
        json!({
            "format": "telar.scenario/1",
            "id": "t6a/send-hook",
            "title": "send hook delivery scenario",
            "spec": spec,
            "steps": [
                { "input": { "kind": "open", "protocol": "p", "data": {}, "as": "c" } },
                { "input": { "kind": "bind-seat", "role": "worker", "binding": "all", "as": "w" } },
                { "input": { "kind": "bind-seat", "role": "lead", "binding": "all", "as": "l" } },
                {
                    "input": { "kind": "message", "case": "$c", "seat": "$w", "toRole": "lead", "messageKind": "note", "payload": { "text": text } },
                    "expect": { "trail": expect_trail }
                }
            ]
        })
    }

    const DENY_SECRET_SCRIPT: &str = concat!(
        r#"printf '%s\n' '{"type":"declare","v":1,"name":"guild-send","fills":["hook:guild.send"]}';"#,
        r#"while IFS= read -r line; do "#,
        r#"id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
        r#"case "$line" in *secret*) printf '{"type":"answer","id":"%s","value":{"allow":false,"reason":"cross-project text"}}\n' "$id";;"#,
        r#"*) printf '{"type":"answer","id":"%s","value":{"allow":true}}\n' "$id";; esac; done"#
    );

    #[test]
    fn send_hook_deny_records_withheld_and_replays_without_plugin() {
        let dir = scratch("t6a-send-hook-deny").unwrap();
        let files = files_power(&dir);
        let expect = json!({
            "scope": "step",
            "contains": [
                { "kind": "extension-observed", "point": "hook:guild.send" },
                { "kind": "message-withheld", "seat_id": "$l", "attempt": 1, "reason": "cross-project text" }
            ],
            "absent": [{ "kind": "message-delivered" }]
        });
        let raw = hook_scenario("guild.send", "secret beta text", &expect).to_string();
        let loaded = load_scenario_from_str(&raw, None, "").unwrap();
        let (power, cmds) = sh_plugin(DENY_SECRET_SCRIPT);
        let plugins = PluginSet::new(&power, cmds);
        let outcome = run_loaded_scenario(
            &loaded,
            RunOptions::in_memory(ValidatorRegistry::new())
                .with_plugins(Some(&plugins))
                .with_trail(&files, "trail.sqlite"),
        );
        assert_eq!(outcome, ScenarioOutcome::Passed { steps_run: 4 });
        let granted = files.open_existing_sqlite("trail.sqlite").unwrap();
        let store = SqliteTrailStore::open_existing_granted(granted).unwrap();
        let replayed = replay_from_store(&store, &ValidatorRegistry::new()).unwrap();
        assert_eq!(replayed.cases().len(), 1);
    }

    #[test]
    fn send_hook_allow_no_hook_and_malformed_verdict_fail() {
        let allow_expect = json!({
            "scope": "step",
            "contains": [
                { "kind": "extension-observed", "point": "hook:guild.send" },
                { "kind": "message-delivered", "seat_id": "$l", "attempt": 1 }
            ]
        });
        let allow_scen = load_scenario_from_str(
            &hook_scenario("guild.send", "public note", &allow_expect).to_string(),
            None,
            "",
        )
        .unwrap();
        let (power, cmds) = sh_plugin(DENY_SECRET_SCRIPT);
        let plugins = PluginSet::new(&power, cmds);
        assert_eq!(
            run_loaded_scenario(
                &allow_scen,
                RunOptions::in_memory(ValidatorRegistry::new()).with_plugins(Some(&plugins)),
            ),
            ScenarioOutcome::Passed { steps_run: 4 }
        );
        let no_hook_expect = json!({
            "scope": "step",
            "contains": [{ "kind": "message-delivered", "seat_id": "$l", "attempt": 1 }],
            "absent": [{ "kind": "extension-observed" }]
        });
        let no_hook = load_scenario_from_str(
            &hook_scenario("", "plain note", &no_hook_expect).to_string(),
            None,
            "",
        )
        .unwrap();
        assert_eq!(
            run_loaded_scenario(&no_hook, RunOptions::in_memory(ValidatorRegistry::new())),
            ScenarioOutcome::Passed { steps_run: 4 }
        );
        let bad_script = concat!(
            r#"printf '%s\n' '{"type":"declare","v":1,"name":"bad","fills":["hook:guild.send"]}';"#,
            r#"while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p');"#,
            r#"printf '{"type":"answer","id":"%s","value":{"allow":false,"reason":""}}\n' "$id"; done"#
        );
        let (bad_pow, bad_cmds) = sh_plugin(bad_script);
        let bad_plugins = PluginSet::new(&bad_pow, bad_cmds);
        let out = run_loaded_scenario(
            &allow_scen,
            RunOptions::in_memory(ValidatorRegistry::new()).with_plugins(Some(&bad_plugins)),
        );
        assert!(matches!(out, ScenarioOutcome::Failed { .. }));
    }

    #[test]
    fn a_plugin_filling_the_send_hook_and_a_check_starts_once() {
        let dir = scratch("t6a-send-hook-shared").unwrap();
        let canary = dir.join("launches.log");
        let delivered = json!({
            "scope": "step",
            "contains": [{ "kind": "message-delivered", "seat_id": "$l", "attempt": 1 }]
        });
        let mut scen = hook_scenario("guild.send", "hello", &delivered);
        scen["spec"]["checks"] =
            json!({ "vote": { "input": "d", "evaluator": "guild/evaluator/majority/1" } });
        let need = json!({ "kind": "check", "check": "vote", "args": {} });
        scen["spec"]["protocols"]["p"]["steps"][0]["needs"]
            .as_array_mut()
            .unwrap()
            .push(need);
        scen["steps"].as_array_mut().unwrap().push(json!({
            "input": { "kind": "answer", "case": "$c", "seat": "$l", "payload": { "text": "x" } },
            "expect": { "states": { "$c": "done" } }
        }));
        let script = format!(
            concat!(
                "echo x >> '{}';",
                r#"echo '{{"type":"declare","v":1,"name":"both","fills":["hook:guild.send","evaluator:guild/evaluator/majority/1"]}}';"#,
                r#"while IFS= read -r line; do id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p'); "#,
                r#"case "$line" in *hook:guild.send*) v='{{"allow":true}}';; *) v='{{"holds":true,"evidence":"seen"}}';; esac; "#,
                r#"echo "{{\"type\":\"answer\",\"id\":\"$id\",\"value\":$v}}"; done"#
            ),
            canary.display()
        );
        let loaded = load_scenario_from_str(&scen.to_string(), None, "").unwrap();
        let (power, cmds) = sh_plugin(&script);
        let plugins = PluginSet::new(&power, cmds);
        let outcome = run_loaded_scenario(
            &loaded,
            RunOptions::in_memory(ValidatorRegistry::new()).with_plugins(Some(&plugins)),
        );
        assert_eq!(outcome, ScenarioOutcome::Passed { steps_run: 5 });
        let launches = fs::read_to_string(&canary).unwrap();
        assert_eq!(launches.lines().count(), 1, "{launches}");
    }

    #[test]
    fn a_plugin_that_does_not_fill_the_send_hook_is_refused_before_any_call() {
        let hook = NamespacedName::new("guild.send").unwrap();
        let (power, cmds) = sh_plugin(
            r#"printf '%s\n' '{"type":"declare","v":1,"name":"other","fills":["input:guild.other"]}'; cat >/dev/null"#,
        );
        let plugins = PluginSet::new(&power, cmds);
        let refused = StdioSendGate::from_host(hook.clone(), host(&plugins)).unwrap_err();
        assert!(
            matches!(refused, GateError::PluginRequired { .. }),
            "{refused:?}"
        );
        let (none_power, _) = sh_plugin("true");
        let unconfigured = PluginSet::new(&none_power, BTreeMap::new());
        let missing = StdioSendGate::from_host(hook, host(&unconfigured)).unwrap_err();
        assert!(
            matches!(missing, GateError::PluginRequired { .. }),
            "{missing:?}"
        );
    }

    fn message_vectors() -> Vec<(&'static str, SendInput)> {
        vec![
            (
                "message-allow",
                SendInput {
                    subject: SendSubject::Message {
                        message: FactId::new("f-000012").unwrap(),
                        message_kind: MessageKindName::new("ask-brief").unwrap(),
                        origin: Some(step_origin("brief-clear")),
                    },
                    case: CaseSummary {
                        id: CaseId::new("c-000003").unwrap(),
                        protocol: ProtocolName::new("conversation").unwrap(),
                        project: Some(String::from("alpha")),
                        scope: Some(String::from("alpha")),
                    },
                    to_role: RoleName::new("lead").unwrap(),
                    seat: SeatSummary {
                        id: SeatId::new("s-000002").unwrap(),
                        role: RoleName::new("lead").unwrap(),
                        labels: BTreeMap::new(),
                    },
                    rendered: String::from("# Drop legacy v1 endpoint\n\nUrgency: normal"),
                },
            ),
            (
                "message-deny",
                SendInput {
                    subject: SendSubject::Message {
                        message: FactId::new("f-000019").unwrap(),
                        message_kind: MessageKindName::new("note").unwrap(),
                        origin: Some(seat_origin("s-000004")),
                    },
                    case: CaseSummary {
                        id: CaseId::new("c-000004").unwrap(),
                        protocol: ProtocolName::new("conversation").unwrap(),
                        project: None,
                        scope: None,
                    },
                    to_role: RoleName::new("owner").unwrap(),
                    seat: SeatSummary {
                        id: SeatId::new("s-000005").unwrap(),
                        role: RoleName::new("owner").unwrap(),
                        labels: BTreeMap::from([(String::from("channel"), String::from("direct"))]),
                    },
                    rendered: String::from("Secret project beta note"),
                },
            ),
        ]
    }

    fn brief_vectors() -> Vec<(&'static str, SendInput)> {
        vec![
            brief_vector(
                "message-direct-deny",
                ("f-000021", Some(seat_origin("s-000002"))),
                (alpha_case("c-000003"), "# Ship it today\n\nUrgency: high"),
            ),
            brief_vector(
                "message-pre-origin",
                ("f-000008", None),
                (
                    CaseSummary {
                        id: CaseId::new("c-000001").unwrap(),
                        protocol: ProtocolName::new("conversation").unwrap(),
                        project: None,
                        scope: None,
                    },
                    "# Opened before send origins\n\nUrgency: normal",
                ),
            ),
        ]
    }

    fn step_origin(step: &str) -> SendOrigin {
        SendOrigin::Step {
            step: StepName::new(step).unwrap(),
        }
    }

    fn seat_origin(seat: &str) -> SendOrigin {
        SendOrigin::Seat {
            seat: SeatId::new(seat).unwrap(),
            role: RoleName::new("lead").unwrap(),
        }
    }

    fn alpha_case(id: &str) -> CaseSummary {
        CaseSummary {
            id: CaseId::new(id).unwrap(),
            protocol: ProtocolName::new("conversation").unwrap(),
            project: Some(String::from("alpha")),
            scope: Some(String::from("alpha")),
        }
    }

    fn brief_vector(
        name: &'static str,
        (message, origin): (&str, Option<SendOrigin>),
        (case, rendered): (CaseSummary, &str),
    ) -> (&'static str, SendInput) {
        let input = SendInput {
            subject: SendSubject::Message {
                message: FactId::new(message).unwrap(),
                message_kind: MessageKindName::new("ask-brief").unwrap(),
                origin,
            },
            case,
            to_role: RoleName::new("user").unwrap(),
            seat: SeatSummary {
                id: SeatId::new("s-000001").unwrap(),
                role: RoleName::new("user").unwrap(),
                labels: BTreeMap::new(),
            },
            rendered: rendered.to_owned(),
        };
        (name, input)
    }

    fn draft_vectors() -> Vec<(&'static str, SendInput)> {
        vec![
            (
                "draft-allow",
                SendInput {
                    subject: SendSubject::Draft {
                        shape: SchemaName::new("outcome-answer").unwrap(),
                        variant: Some(String::from("Merge")),
                    },
                    case: CaseSummary {
                        id: CaseId::new("c-000003").unwrap(),
                        protocol: ProtocolName::new("conversation").unwrap(),
                        project: None,
                        scope: Some(String::from("alpha")),
                    },
                    to_role: RoleName::new("lead").unwrap(),
                    seat: SeatSummary {
                        id: SeatId::new("s-000002").unwrap(),
                        role: RoleName::new("lead").unwrap(),
                        labels: BTreeMap::new(),
                    },
                    rendered: String::from("{\"format\":\"telar.draft/1\"}"),
                },
            ),
            (
                "draft-deny",
                SendInput {
                    subject: SendSubject::Draft {
                        shape: SchemaName::new("review-answer").unwrap(),
                        variant: None,
                    },
                    case: CaseSummary {
                        id: CaseId::new("c-000007").unwrap(),
                        protocol: ProtocolName::new("review").unwrap(),
                        project: Some(String::from("beta")),
                        scope: None,
                    },
                    to_role: RoleName::new("reviewer").unwrap(),
                    seat: SeatSummary {
                        id: SeatId::new("s-000009").unwrap(),
                        role: RoleName::new("reviewer").unwrap(),
                        labels: BTreeMap::new(),
                    },
                    rendered: String::from("{\"format\":\"telar.draft/1\"}"),
                },
            ),
        ]
    }

    #[test]
    fn send_hook_vectors_match_engine_encoding_and_verdict_codec() {
        let doc: Value = serde_json::from_str(VECTORS_JSON).unwrap();
        let vectors = doc["vectors"].as_array().unwrap();
        let mut built = message_vectors();
        built.extend(brief_vectors());
        built.extend(draft_vectors());
        assert_eq!(vectors.len(), built.len());
        for (vec_json, (name, input)) in vectors.iter().zip(built.iter()) {
            assert_eq!(vec_json["name"].as_str().unwrap(), *name);
            assert_eq!(input.to_hook_args(), vec_json["args"], "args {name}");
            let verdict = SendVerdict::from_wire_value(&vec_json["verdict"]).unwrap();
            assert_eq!(
                verdict.to_wire_value(),
                vec_json["verdict"],
                "verdict {name}"
            );
        }
        for bad in doc["malformedVerdicts"].as_array().unwrap() {
            assert!(
                SendVerdict::from_wire_value(bad).is_err(),
                "expected malformed verdict: {bad}"
            );
        }
    }
}
