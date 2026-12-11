#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use telar_core::case::{ReplayError, replay_from_store_with};
    use telar_core::protocol::{
        ExactJson, Namespace, ValidatorRegistry, parse_exact_json, validate_json_schema,
    };
    use telar_core::world::{AllowedCommand, EvaluatorRegistry, GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_powers::process::ProcessPower;
    use telar_scenario::loader::load_scenario_from_str;
    use telar_scenario::plugin::PluginSet;
    use telar_scenario::runner::{RunOptions, ScenarioOutcome, run_loaded_scenario};
    use telar_scratch::scratch;
    use telar_store::sqlite::SqliteTrailStore;

    const SPEC: &str = include_str!("../../../../docs/design/examples/t7a-plugin-check.spec.json");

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

    fn majority_script(canary: &Path, fill: &str, holds: &str) -> String {
        format!(
            concat!(
                "echo x >> '{}';",
                r#"echo '{{"type":"declare","v":1,"name":"maj","fills":["{}"]}}';"#,
                r#"while IFS= read -r line; do id=${{line#*'"id":"'}}; id=${{id%%'"'*}}; "#,
                r#"case "$line" in *'"tag":"ok"'*) h={};; *) h=false;; esac; "#,
                r#"echo "{{\"type\":\"answer\",\"id\":\"$id\",\"value\":{{\"holds\":$h,\"evidence\":\"seen\"}}}}"; done"#
            ),
            canary.display(),
            fill,
            holds
        )
    }

    fn scenario(steps: &Value) -> String {
        json!({
            "format": "telar.scenario/1",
            "id": "t7a/plugin-check",
            "title": "plugin check",
            "spec": serde_json::from_str::<Value>(SPEC).unwrap(),
            "steps": steps
        })
        .to_string()
    }

    fn gated_steps() -> Value {
        let answer = |case: &str, expect: Value| json!({ "input": { "kind": "answer", "case": case, "seat": "$s", "payload": { "text": "x" } }, "expect": expect });
        json!([
            { "input": { "kind": "open", "protocol": "p", "data": { "tag": "no" }, "as": "refused" } },
            { "input": { "kind": "open", "protocol": "p", "data": { "tag": "ok" }, "as": "held" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "s" } },
            answer("$refused", json!({ "result": { "ok": false, "code": "UNSATISFIED_NEED" } })),
            answer("$held", json!({ "states": { "$held": "done" } }))
        ])
    }

    fn run_with(script: &str, steps: &Value, files: Option<&FilesPower>) -> ScenarioOutcome {
        let loaded = load_scenario_from_str(&scenario(steps), None, "").unwrap();
        let (power, cmds) = sh_plugin(script);
        let plugins = PluginSet::new(&power, cmds);
        let mut options =
            RunOptions::in_memory(ValidatorRegistry::new()).with_plugins(Some(&plugins));
        if let Some(files) = files {
            options = options.with_trail(files, "live.sqlite");
        }
        run_loaded_scenario(&loaded, options)
    }

    fn open_trail(files: &FilesPower, name: &str) -> SqliteTrailStore {
        let granted = files.open_existing_sqlite(name).unwrap();
        SqliteTrailStore::open_existing_granted(granted).unwrap()
    }

    fn replay(files: &FilesPower, name: &str) -> Result<(), ReplayError> {
        let store = open_trail(files, name);
        let mut evaluators = EvaluatorRegistry::new();
        replay_from_store_with(&store, &ValidatorRegistry::new(), &mut evaluators).map(drop)
    }

    #[test]
    fn plugin_check_replays_without_plugin_and_rejects_changed_args() {
        let dir = scratch("t7a-plugin-check").unwrap();
        let (canary, files) = (dir.join("launches.log"), files_power(&dir));
        let script = majority_script(&canary, "evaluator:guild/evaluator/majority/1", "true");
        let out = run_with(&script, &gated_steps(), Some(&files));
        assert_eq!(out, ScenarioOutcome::Passed { steps_run: 5 });
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
        replay(&files, "live.sqlite").unwrap();
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
        fs::copy(dir.join("live.sqlite"), dir.join("forged.sqlite")).unwrap();
        let forged =
            SqliteTrailStore::open_granted(files.open_sqlite("forged.sqlite").unwrap()).unwrap();
        forged
            .handle()
            .execute_batch(
                "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, '\"tag\":\"ok\"', '\"tag\":\"zz\"') WHERE kind = 'check-observed';",
            )
            .unwrap();
        let err = replay(&files, "forged.sqlite").unwrap_err();
        assert!(
            matches!(err, ReplayError::UnjustifiedTransition { .. }),
            "{err:?}"
        );
    }

    #[test]
    fn a_non_boolean_holds_fails_the_run_loudly() {
        let dir = scratch("t7a-plugin-holds").unwrap();
        let script = majority_script(
            &dir.join("launches.log"),
            "evaluator:guild/evaluator/majority/1",
            "\\\"yes\\\"",
        );
        let ScenarioOutcome::Failed { failures } = run_with(&script, &gated_steps(), None) else {
            panic!("expected Failed");
        };
        let found = failures
            .iter()
            .any(|f| f.message.contains("holds must be a boolean"));
        assert!(found, "{failures:?}");
    }

    #[test]
    fn an_undeclared_check_fails_and_an_unconfigured_one_is_unsupported() {
        let dir = scratch("t7a-plugin-fill").unwrap();
        let canary = dir.join("launches.log");
        let script = majority_script(&canary, "evaluator:guild/evaluator/other/1", "true");
        let steps = json!([
            { "input": { "kind": "open", "protocol": "p", "data": { "tag": "ok" }, "as": "c" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "s" } },
            { "input": { "kind": "answer", "case": "$c", "seat": "$s", "payload": { "text": "x" } } }
        ]);
        let ScenarioOutcome::Failed { failures } = run_with(&script, &steps, None) else {
            panic!("expected Failed");
        };
        assert!(
            failures
                .iter()
                .any(|f| f.message.contains("unregistered_point")),
            "{failures:?}"
        );
        let loaded = load_scenario_from_str(&scenario(&gated_steps()), None, "").unwrap();
        let bare = RunOptions::in_memory(ValidatorRegistry::new());
        assert!(matches!(
            run_loaded_scenario(&loaded, bare),
            ScenarioOutcome::Unsupported { .. }
        ));
    }

    const STDIO_SCHEMA: &str = include_str!("../../../../docs/design/telar.stdio.v1.schema.json");

    #[test]
    fn check_answer_value_is_published_and_refuses_empty_evidence() {
        let mut doc = parse_exact_json(STDIO_SCHEMA).unwrap();
        let ExactJson::Object(root) = &mut doc else {
            panic!("schema must be an object");
        };
        root.remove("oneOf");
        let target = ExactJson::String(String::from("#/$defs/checkAnswerValue"));
        root.insert(String::from("$ref"), target);
        let valid = |raw: &str| validate_json_schema(&doc, &[], &parse_exact_json(raw).unwrap());
        assert_eq!(valid(r#"{"holds":true}"#), []);
        assert_eq!(valid(r#"{"holds":false,"evidence":"seen"}"#), []);
        for bad in [
            "{}",
            r#"{"holds":"yes"}"#,
            r#"{"holds":true,"evidence":""}"#,
            r#"{"holds":true,"why":"x"}"#,
        ] {
            assert!(!valid(bad).is_empty(), "{bad}");
        }
        let dir = scratch("t7a-plugin-evidence").unwrap();
        let script = majority_script(
            &dir.join("launches.log"),
            "evaluator:guild/evaluator/majority/1",
            "true",
        )
        .replace(r#"\"evidence\":\"seen\""#, r#"\"evidence\":\"\""#);
        let held = json!([
            { "input": { "kind": "open", "protocol": "p", "data": { "tag": "ok" }, "as": "held" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "s" } },
            { "input": { "kind": "answer", "case": "$held", "seat": "$s", "payload": { "text": "x" } } }
        ]);
        let ScenarioOutcome::Failed { failures } = run_with(&script, &held, None) else {
            panic!("expected Failed");
        };
        let found = failures
            .iter()
            .any(|f| f.message.contains("checkAnswerValue"));
        assert!(found, "{failures:?}");
    }

    #[test]
    fn a_case_pinned_to_a_retired_evaluator_id_resolves_through_its_seam_id_after_adopt() {
        let dir = scratch("t7a-plugin-pinned").unwrap();
        let (canary, files) = (dir.join("launches.log"), files_power(&dir));
        let mut current: Value = serde_json::from_str(SPEC).unwrap();
        let mut retired = current.clone();
        retired["checks"]["guild.majority"]["evaluator"] = json!("guild.majority");
        current["schemas"]["chk"]["fields"]["owner"] = json!({"schema": {"kind": "string"}});
        let steps = json!([
            { "input": { "kind": "open", "protocol": "p", "data": { "tag": "ok" }, "as": "held" } },
            { "input": { "kind": "bind-seat", "binding": "all", "role": "lead", "as": "s" } },
            { "input": { "kind": "adopt", "spec": current } },
            { "input": { "kind": "answer", "case": "$held", "seat": "$s", "payload": { "text": "x" } },
              "expect": { "states": { "$held": "done" } } }
        ]);
        let scen = json!({
            "format": "telar.scenario/1",
            "id": "t7a/plugin-check-pinned",
            "title": "an old case keeps its retired evaluator id",
            "spec": retired,
            "steps": steps
        })
        .to_string();
        let loaded = load_scenario_from_str(&scen, None, "").unwrap();
        let script = majority_script(&canary, "evaluator:guild/evaluator/majority/1", "true");
        let (power, cmds) = sh_plugin(&script);
        let plugins = PluginSet::new(&power, cmds);
        let options = RunOptions::in_memory(ValidatorRegistry::new())
            .with_plugins(Some(&plugins))
            .with_trail(&files, "live.sqlite");
        let out = run_loaded_scenario(&loaded, options);
        assert_eq!(out, ScenarioOutcome::Passed { steps_run: 4 });
        let rows = open_trail(&files, "live.sqlite")
            .select_rows(
                "SELECT json_extract(payload, '$.method.evaluator') AS evaluator FROM facts WHERE kind = 'check-observed'",
                &serde_json::Map::new(),
                &[],
                &mut |_| Ok(Vec::new()),
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["evaluator"], json!("guild.majority"));
    }
}
