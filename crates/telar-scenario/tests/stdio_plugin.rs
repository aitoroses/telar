#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use telar_core::case::replay_from_store;
    use telar_core::protocol::{Namespace, ValidatorRegistry};
    use telar_core::world::{AllowedCommand, GrantIssuer, PowerKind};
    use telar_powers::files::FilesPower;
    use telar_powers::process::ProcessPower;
    use telar_scenario::loader::{load_scenario, load_scenario_from_str};
    use telar_scenario::plugin::PluginSet;
    use telar_scenario::runner::{
        ScenarioOutcome, compare_replayed_world, run_loaded_scenario_in_memory_with_plugins,
        run_loaded_scenario_with_trail_with_plugins,
    };
    use telar_scratch::scratch;
    use telar_store::sqlite::SqliteTrailStore;

    const GATED_SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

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

    fn ext_scenario(steps: &Value, config: Option<Value>, world_ext: Option<Value>) -> Value {
        let mut s = json!({
            "format": "telar.scenario/1",
            "id": "t4a/ext-test",
            "title": "stdio plugin scenario",
            "spec": serde_json::from_str::<Value>(GATED_SPEC).unwrap(),
            "steps": steps
        });
        if let Some(c) = config {
            s["config"] = c;
        }
        if let Some(we) = world_ext {
            s["world"] = json!({ "extensions": we });
        }
        s
    }

    #[test]
    fn loader_config_object_rule_escape_and_world_extensions_refusal() {
        let dir = scratch("t4a-loader").unwrap();
        let root = dir.join("root");
        fs::create_dir_all(&root).unwrap();
        fs::write(dir.join("outside.json"), "{}").unwrap();
        fs::write(root.join("ok.json"), r#"{"team":"alpha"}"#).unwrap();
        fs::write(root.join("arr.json"), "[1,2]").unwrap();
        fs::write(root.join("null.json"), "null").unwrap();
        let files = files_power(&root);

        let steps = json!([{"input": {"kind": "guild.config-check", "raw": {}}, "expect": {"extensions": {"guild.ok": true}}}]);
        for (file, cfg) in [
            ("s-ok.json", json!("ok.json")),
            ("s-in.json", json!({"k": 1})),
        ] {
            fs::write(
                root.join(file),
                ext_scenario(&steps, Some(cfg), None).to_string(),
            )
            .unwrap();
            let loaded = load_scenario(&files, file).unwrap();
            assert!(loaded.config.as_ref().is_some_and(Value::is_object));
        }
        for bad_cfg in ["arr.json", "null.json", "../outside.json"] {
            fs::write(
                root.join("bad.json"),
                ext_scenario(&steps, Some(json!(bad_cfg)), None).to_string(),
            )
            .unwrap();
            let errs = load_scenario(&files, "bad.json").unwrap_err();
            assert!(
                errs.iter().any(|e| e.path == "config"),
                "{bad_cfg}: {errs:?}"
            );
        }
        let we_scen = load_scenario_from_str(
            &ext_scenario(&steps, None, Some(json!({"guild.seed": 1}))).to_string(),
            None,
            "",
        )
        .unwrap();
        let (power, cmds) = sh_plugin("true");
        let plugins = PluginSet::new(&power, cmds);
        assert!(matches!(
            run_loaded_scenario_in_memory_with_plugins(
                &we_scen,
                ValidatorRegistry::new(),
                Some(&plugins)
            ),
            ScenarioOutcome::Unsupported { .. }
        ));
    }

    fn assert_plugin_fails(label: &str, steps: &Value, script: &str, expected: &str) {
        let raw = ext_scenario(steps, None, None).to_string();
        let loaded = load_scenario_from_str(&raw, None, "").unwrap();
        let (power, cmds) = sh_plugin(script);
        let plugins = PluginSet::new(&power, cmds);
        let out = run_loaded_scenario_in_memory_with_plugins(
            &loaded,
            ValidatorRegistry::new(),
            Some(&plugins),
        );
        let ScenarioOutcome::Failed { failures } = out else {
            panic!("{label}: expected Failed, got {out:?}");
        };
        assert!(
            failures.iter().any(|f| f.message.contains(expected)),
            "{label}: {failures:?}"
        );
    }

    #[test]
    fn bad_declare_unregistered_point_call_id_and_foreign_namespace_refused() {
        let check = json!([{"input": {"kind": "guild.config-check"}}]);
        let unreg = json!([{"input": {"kind": "guild.unregistered-op"}}]);
        assert_plugin_fails(
            "non_declare",
            &check,
            r#"echo '{"type":"answer","id":"s-1","value":{}}'"#,
            "bad_declare",
        );
        assert_plugin_fails(
            "wrong_v",
            &check,
            r#"echo '{"type":"declare","v":2,"name":"g"}'"#,
            "wire_schema",
        );
        assert_plugin_fails(
            "foreign_fill",
            &check,
            r#"echo '{"type":"declare","v":1,"name":"g","fills":["input:other.x"]}'"#,
            "bad_declare",
        );
        assert_plugin_fails(
            "bn2_unreg",
            &unreg,
            r#"echo '{"type":"declare","v":1,"name":"g","fills":["input:guild.config-check"]}'; read -r _"#,
            "unregistered_point",
        );
        assert_plugin_fails(
            "bad_id",
            &check,
            r#"echo '{"type":"declare","v":1,"name":"g","fills":["input:guild.config-check"]}'; read -r _; echo '{"type":"answer","id":"s-999","value":{"extensions":{"guild.ok":true}}}'"#,
            "call_id_mismatch",
        );
        assert_plugin_fails(
            "foreign_key",
            &check,
            r#"echo '{"type":"declare","v":1,"name":"g","fills":["input:guild.config-check"]}'; read -r _; echo '{"type":"answer","id":"s-1","value":{"extensions":{"other.ok":true}}}'"#,
            "invalid_answer",
        );
    }

    #[test]
    fn capability_and_wrap_callbacks_refused_then_valid_answer_succeeds() {
        let script = concat!(
            r#"echo '{"type":"declare","v":1,"name":"cb","capabilities":[],"opens":[],"fills":["input:guild.config-check"],"wraps":[]}';"#,
            r#"read -r _;"#,
            r#"echo '{"type":"call","id":"cb-1","point":"cap:files.read","args":{}}';"#,
            r#"read -r r1; case "$r1" in *'"code":"capability_refused"'*) ;; *) exit 91 ;; esac;"#,
            r#"echo '{"type":"call","id":"cb-2","point":"input:guild.config-check","args":{},"wrap":true}';"#,
            r#"read -r r2; case "$r2" in *'"code":"unsupported_wrap"'*) ;; *) exit 92 ;; esac;"#,
            r#"echo '{"type":"answer","id":"s-1","value":{"extensions":{"guild.checked":true}}}'"#
        );
        let steps = json!([{"input": {"kind": "guild.config-check"}, "expect": {"extensions": {"guild.checked": true}}}]);
        let loaded =
            load_scenario_from_str(&ext_scenario(&steps, None, None).to_string(), None, "")
                .unwrap();
        let (power, cmds) = sh_plugin(script);
        let plugins = PluginSet::new(&power, cmds);
        assert_eq!(
            run_loaded_scenario_in_memory_with_plugins(
                &loaded,
                ValidatorRegistry::new(),
                Some(&plugins)
            ),
            ScenarioOutcome::Passed { steps_run: 1 }
        );
    }

    fn verify_tamper_mismatch(dir: &Path, files: &FilesPower, name: &str, sql: &str) {
        let clean = SqliteTrailStore::open_existing_granted(
            files.open_existing_sqlite("live.sqlite").unwrap(),
        )
        .unwrap();
        let baseline = replay_from_store(&clean, &ValidatorRegistry::new()).unwrap();
        fs::copy(dir.join("live.sqlite"), dir.join(name)).unwrap();
        let rw = SqliteTrailStore::open_granted(files.open_sqlite(name).unwrap()).unwrap();
        rw.handle().execute_batch(sql).unwrap();
        let rep = replay_from_store(&rw, &ValidatorRegistry::new()).unwrap();
        assert!(
            !compare_replayed_world(baseline.cases(), baseline.extension_observations(), &rep)
                .is_empty(),
            "{name} should fail replay comparison"
        );
    }

    fn canary_script(canary: &Path) -> String {
        format!(
            concat!(
                "echo x >> '{}';",
                r#"echo '{{"type":"declare","v":1,"name":"canary","capabilities":[],"opens":[],"fills":["input:guild.config-check"],"wraps":[]}}';"#,
                r#"read -r l1; case "$l1" in *'"team":"alpha"'*) ;; *) exit 81 ;; esac;"#,
                r#"echo '{{"type":"answer","id":"s-1","value":{{"extensions":{{"guild.config-errors":[],"guild.step":0}}}}}}';"#,
                r#"read -r _;"#,
                r#"echo '{{"type":"answer","id":"s-2","value":{{"extensions":{{"guild.config-errors":["e1"],"guild.step":1}}}}}}'"#
            ),
            canary.display()
        )
    }

    #[test]
    fn canary_plugin_runs_once_replays_zero_times_and_tamper_fails_replay() {
        let dir = scratch("t4a-canary").unwrap();
        let canary = dir.join("launches.log");
        let steps = json!([
            {"input": {"kind": "guild.config-check", "n": 1}, "expect": {"extensions": {"guild.config-errors": [], "guild.step": 0}}},
            {"input": {"kind": "guild.config-check", "n": 2}, "expect": {"extensions": {"guild.config-errors": ["e1"], "guild.step": 1}}}
        ]);
        let raw = ext_scenario(&steps, Some(json!({"team": "alpha"})), None).to_string();
        let loaded = load_scenario_from_str(&raw, None, "").unwrap();
        assert!(matches!(
            run_loaded_scenario_in_memory_with_plugins(&loaded, ValidatorRegistry::new(), None),
            ScenarioOutcome::Unsupported { .. }
        ));
        let files = files_power(&dir);
        let (power, cmds) = sh_plugin(&canary_script(&canary));
        let plugins = PluginSet::new(&power, cmds);
        let out = run_loaded_scenario_with_trail_with_plugins(
            &loaded,
            &files,
            "live.sqlite",
            ValidatorRegistry::new(),
            Some(&plugins),
        );
        assert_eq!(out, ScenarioOutcome::Passed { steps_run: 2 });
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
        let ro = files.open_existing_sqlite("live.sqlite").unwrap();
        let base = replay_from_store(
            &SqliteTrailStore::open_existing_granted(ro).unwrap(),
            &ValidatorRegistry::new(),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&canary).unwrap().lines().count(), 1);
        let d = base
            .extension_observations()
            .values()
            .next()
            .unwrap()
            .input_digest();
        let sql_d = format!(
            "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, '{d}', '{}') WHERE kind = 'extension-observed' AND seq = 1;",
            "b".repeat(64)
        );
        verify_tamper_mismatch(&dir, &files, "tamper-digest.sqlite", &sql_d);
        verify_tamper_mismatch(
            &dir,
            &files,
            "tamper-ext.sqlite",
            "DROP TRIGGER facts_no_update; UPDATE facts SET payload = replace(payload, '\"guild.step\":0', '\"guild.step\":99') WHERE kind = 'extension-observed';",
        );
    }
}
