#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use assert_cmd::assert::Assert;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use std::rc::Rc;
    use std::time::Duration;
    use telar_cli::cli::JsTransportFactory;
    use telar_core::protocol::{Namespace, Sha256Hex, sha256_bytes_hex};
    use telar_core::trail::{ExtensionPoint, StepIndex};
    use telar_js::{Limits, VerifiedModule};
    use telar_powers::process::ProcessError;
    use telar_scenario::plugin::{PluginError, PluginHost, PluginSet};
    use telar_scratch::scratch;

    const GATED_SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");

    fn telar_cmd() -> Command {
        assert_cmd::cargo::cargo_bin_cmd!("telar")
    }

    fn write_file(dir: &Path, rel: &str, content: &str) {
        let path = dir.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&path, content).unwrap();
    }

    fn write_manifest(dir: &Path, ns: &str, module_rel: &str, src: &str, config: Option<&str>) {
        write_file(dir, module_rel, src);
        let hash = sha256_bytes_hex(src.as_bytes());
        let mut manifest = json!({
            "format": "telar.installation/1",
            "installation": { "namespace": ns, "module": module_rel, "sha256": hash }
        });
        if let Some(cfg) = config {
            manifest["config"] = json!(cfg);
        }
        write_file(dir, "telar.json", &manifest.to_string());
    }

    fn js_host(ns: &str, source: &str, timeout_ms: u64) -> PluginHost {
        let hash = Sha256Hex::new(sha256_bytes_hex(source.as_bytes())).unwrap();
        let verified = VerifiedModule::from_bytes(source.as_bytes(), &hash).unwrap();
        let mut set = PluginSet::empty();
        set.insert_module(
            Namespace::new(ns).unwrap(),
            Rc::new(JsTransportFactory::new(verified, Limits::standard())),
        );
        PluginHost::new(Some(&set)).with_call_timeout(Duration::from_millis(timeout_ms))
    }

    fn config_echo_js() -> &'static str {
        r#"export const declare = {
  type: "declare", v: 1, name: "cfg-js", capabilities: [], opens: [],
  fills: ["input:guild.config-check"], wraps: []
};
export function call(frame) {
  const team = frame.args && frame.args.scenarioConfig ? frame.args.scenarioConfig.team : "none";
  return { type: "answer", id: frame.id, value: { extensions: { "guild.team": team } } };
}"#
    }

    fn cfg_scenario(id: &str, team: &str, inline_cfg: Option<Value>) -> String {
        let spec: Value = serde_json::from_str(GATED_SPEC).unwrap();
        let mut scen = json!({
            "format": "telar.scenario/1", "id": id, "title": id, "spec": spec,
            "steps": [{
                "input": { "kind": "guild.config-check", "raw": 1 },
                "expect": { "extensions": { "guild.team": team } }
            }]
        });
        if let Some(cfg) = inline_cfg {
            scen["config"] = cfg;
        }
        scen.to_string()
    }

    #[test]
    fn telar_json_config_feeds_extension_input_and_inline_overrides_and_replays_offline() {
        let dir = scratch("cli-inst-config").unwrap();
        write_file(&dir, "team.json", r#"{"team":"from-manifest"}"#);
        write_manifest(
            &dir,
            "guild",
            "plugin.js",
            config_echo_js(),
            Some("team.json"),
        );
        write_file(
            &dir,
            "default.scenario.json",
            &cfg_scenario("inst/default", "from-manifest", None),
        );
        write_file(
            &dir,
            "inline.scenario.json",
            &cfg_scenario(
                "inst/inline",
                "from-scenario",
                Some(json!({"team": "from-scenario"})),
            ),
        );

        telar_cmd()
            .current_dir(&dir)
            .args([
                "scenario",
                "run",
                "--trail",
                "run.sqlite",
                "default.scenario.json",
            ])
            .assert()
            .code(0)
            .stdout(contains("PASSED"))
            .stdout(contains("replay ok"));
        telar_cmd()
            .current_dir(&dir)
            .args(["scenario", "run", "inline.scenario.json"])
            .assert()
            .code(0)
            .stdout(contains("PASSED"));

        fs::remove_file(dir.join("telar.json")).unwrap();
        fs::remove_file(dir.join("plugin.js")).unwrap();
        telar_cmd()
            .current_dir(&dir)
            .args(["scenario", "replay", "run.sqlite"])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
    }

    fn run_with_inst(dir: &Path, inst: &str, scen: &str) -> Assert {
        telar_cmd()
            .current_dir(dir)
            .args(["scenario", "run", "--installation", inst, scen])
            .assert()
    }

    fn run_with_stdio(dir: &Path, ns: &str, sh: &str, scen: &str) -> Assert {
        telar_cmd()
            .current_dir(dir)
            .args([
                "scenario", "run", "--plugin", ns, "--exec", "/bin/sh", "--arg", "-c", "--arg", sh,
                scen,
            ])
            .assert()
    }

    #[test]
    fn explicit_installation_flag_and_error_codes_report_fixes_before_js_runs() {
        let dir = scratch("cli-inst-errors").unwrap();
        write_file(
            &dir,
            "s.scenario.json",
            &cfg_scenario("inst/flag", "sub", None),
        );
        let sub = dir.join("nested");
        write_file(&sub, "cfg.json", r#"{"team":"sub"}"#);
        write_manifest(&sub, "guild", "mod.js", config_echo_js(), Some("cfg.json"));

        run_with_inst(&dir, "nested/telar.json", "s.scenario.json")
            .code(0)
            .stdout(contains("PASSED"));
        run_with_inst(&dir, "missing/telar.json", "s.scenario.json")
            .code(1)
            .stderr(contains("INSTALLATION_NOT_FOUND"))
            .stderr(contains("Fix:"));

        write_file(&sub, "mod.js", "for (;;) {}");
        run_with_inst(&dir, "nested/telar.json", "s.scenario.json")
            .code(1)
            .stderr(contains("INSTALLATION_HASH_MISMATCH"))
            .stderr(contains("Fix:"));

        let bad_ns = json!({
            "format": "telar.installation/1",
            "installation": { "namespace": "BadNS", "module": "mod.js", "sha256": "0".repeat(64) }
        });
        write_file(&dir, "bad-ns.json", &bad_ns.to_string());
        run_with_inst(&dir, "bad-ns.json", "s.scenario.json")
            .code(1)
            .stderr(contains("INSTALLATION_NAMESPACE"))
            .stderr(contains("Fix:"));
    }

    #[test]
    fn js_and_stdio_plugins_coexist_on_distinct_namespaces_and_collide_on_same() {
        let dir = scratch("cli-inst-coexist").unwrap();
        write_file(&dir, "team.json", r#"{"team":"js-team"}"#);
        write_manifest(
            &dir,
            "guild",
            "plugin.js",
            config_echo_js(),
            Some("team.json"),
        );
        let spec: Value = serde_json::from_str(GATED_SPEC).unwrap();
        let scen = json!({
            "format": "telar.scenario/1", "id": "inst/coexist", "title": "coexist", "spec": spec,
            "steps": [
                { "input": { "kind": "guild.config-check", "raw": 1 }, "expect": { "extensions": { "guild.team": "js-team" } } },
                { "input": { "kind": "helper.ping", "raw": 2 }, "expect": { "extensions": { "helper.pong": true } } }
            ]
        });
        write_file(&dir, "coexist.scenario.json", &scen.to_string());
        let sh = concat!(
            r#"echo '{"type":"declare","v":1,"name":"helper","capabilities":[],"opens":[],"fills":["input:helper.ping"],"wraps":[]}';"#,
            r#"while IFS= read -r line; do echo '{"type":"answer","id":"s-1","value":{"extensions":{"helper.pong":true}}}'; done"#
        );

        run_with_stdio(&dir, "helper", sh, "coexist.scenario.json")
            .code(0)
            .stdout(contains("PASSED"));
        run_with_stdio(&dir, "guild", sh, "coexist.scenario.json")
            .code(1)
            .stderr(contains("INSTALLATION_NAMESPACE"))
            .stderr(contains("Fix:"));
    }

    #[test]
    fn js_transport_conforms_to_wire_errors_and_startup_and_call_timeouts() {
        let point = ExtensionPoint::parse("input:guild.go").unwrap();
        let step = StepIndex::from_usize(0).unwrap();

        let mut init_loop = js_host("guild", "for (;;) {}", 40);
        let err = init_loop
            .invoke(step, point.clone(), &json!({}), None)
            .unwrap_err();
        assert!(
            matches!(err, PluginError::Process(ProcessError::TimedOut { .. })),
            "{err}"
        );

        let mut call_loop = js_host(
            "guild",
            r#"export const declare = { type: "declare", v: 1, name: "spin", fills: ["input:guild.go"] };
export function call() { for (;;) {} }"#,
            40,
        );
        let err = call_loop
            .invoke(step, point.clone(), &json!({}), None)
            .unwrap_err();
        assert!(
            matches!(err, PluginError::Process(ProcessError::TimedOut { .. })),
            "{err}"
        );

        let mut bad_cap = js_host(
            "guild",
            r#"export const declare = { type: "declare", v: 1, name: "cap", capabilities: ["clock"], fills: ["input:guild.go"] };
export function call(f) { return { type: "answer", id: f.id, value: { extensions: {} } }; }"#,
            500,
        );
        assert!(matches!(
            bad_cap
                .invoke(step, point.clone(), &json!({}), None)
                .unwrap_err(),
            PluginError::BadDeclare { .. }
        ));

        let mut wrong_id = js_host(
            "guild",
            r#"export const declare = { type: "declare", v: 1, name: "wid", fills: ["input:guild.go"] };
export function call() { return { type: "answer", id: "wrong", value: { extensions: {} } }; }"#,
            500,
        );
        assert!(matches!(
            wrong_id.invoke(step, point, &json!({}), None).unwrap_err(),
            PluginError::CallIdMismatch { .. }
        ));
    }

    #[test]
    fn live_commands_use_telar_json_for_send_hook_and_check_without_flags() {
        let dir = scratch("cli-inst-live").unwrap();
        let score_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/score");
        for name in ["telar.json", "score.js", "spec.json", "inputs.json"] {
            fs::copy(score_dir.join(name), dir.join(name)).unwrap();
        }
        telar_cmd()
            .current_dir(&dir)
            .args([
                "apply",
                "--trail",
                "live.sqlite",
                "--spec",
                "spec.json",
                "inputs.json",
            ])
            .assert()
            .code(0);
        telar_cmd()
            .current_dir(&dir)
            .args(["show", "--trail", "live.sqlite", "--json"])
            .assert()
            .code(0)
            .stdout(contains("telar.show/1"));

        fs::remove_file(dir.join("telar.json")).unwrap();
        fs::remove_file(dir.join("score.js")).unwrap();
        telar_cmd()
            .current_dir(&dir)
            .args(["scenario", "replay", "live.sqlite"])
            .assert()
            .code(0)
            .stdout(contains("REPLAY_OK"));
    }
}
