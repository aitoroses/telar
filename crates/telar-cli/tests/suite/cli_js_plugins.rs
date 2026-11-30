#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::Path;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_scenario::fixture::bundle;
    use telar_scratch::scratch;

    const SCENARIO: &str =
        include_str!("../../../../.claude/skills/verify/fixtures/plugin.scenario.json");
    const SPEC: &str = include_str!("../../../../docs/design/examples/t2-gated-check.spec.json");
    const CONFIG: &str = r#"
import type { Team } from './types.ts';
import {
    "guild-config" as installation,
} from "./guild-config.telar.json";
export default installation.config({ name: "alpha" } satisfies Team);
"#;
    const MODULE: &str = r#"
export const guild = { config: settings => settings };
export { guild as "guild-config" };
export const declare = {
    type: "declare", v: 1, name: "guild-config",
    capabilities: [], opens: [], fills: ["input:guild.config-check"], wraps: []
};
export function call(frame) {
    const answer = value => ({ type: "answer", id: frame.id, value });
    if (frame.point === "install:admit" || frame.point === "install:pack") return answer([]);
    if (frame.point === "install:spec") return answer(scenario.spec);
    if (frame.point === "install:test") return answer([{ scenario }]);
    return answer({ extensions: {
        "guild.config-errors": [], "guild.team": frame.args.scenarioConfig.team
    } });
}
"#;

    fn module() -> String {
        let mut scenario: Value = serde_json::from_str(SCENARIO).unwrap();
        scenario["spec"] = serde_json::from_str(SPEC).unwrap();
        format!("const scenario = {scenario};{MODULE}")
    }

    fn bundled() -> String {
        bundle("guild-config", &module())
    }

    #[test]
    fn config_pins_the_module_that_telar_test_runs() {
        let dir = scratch("cli-js-plugin").unwrap();
        fs::write(dir.join("telar.config.ts"), CONFIG).unwrap();
        fs::write(dir.join("guild-config.telar.json"), bundled()).unwrap();
        let telar = || {
            let mut cmd = Command::cargo_bin("telar").unwrap();
            cmd.current_dir(&dir);
            cmd
        };
        let run = || {
            let mut cmd = telar();
            cmd.arg("test");
            cmd
        };
        let missing = run().assert().failure();
        let error: Value = serde_json::from_slice(&missing.get_output().stderr).unwrap();
        assert_eq!(error["code"], "LOCK_MISSING");
        assert_eq!(error["fix"], "run telar update");
        assert!(!dir.join("telar.lock").exists());
        fs::remove_file(dir.join("telar.config.ts")).unwrap();
        telar()
            .args(["init", "./guild-config.telar.json"])
            .assert()
            .success();
        fs::write(dir.join("telar.config.ts"), CONFIG).unwrap();
        assert_locked_execution(&dir, &run);
    }

    fn assert_locked_execution(dir: &Path, run: &impl Fn() -> Command) {
        run().assert().success().stdout(contains(
            "PASSED test 0 (verify/plugin-config-check, 2 steps, replay ok)",
        ));
        let lock = dir.join("telar.lock");
        let locked = fs::read_to_string(&lock).unwrap();
        let sha256 = sha256_bytes_hex(bundled().as_bytes());
        assert_eq!(
            serde_json::from_str::<Value>(&locked).unwrap(),
            json!({"format": "telar.lock/1", "imports": [{"source": "./guild-config.telar.json", "sha256": sha256}]})
        );
        run().assert().success().stdout(contains("PASSED"));
        fs::write(
            dir.join("guild-config.telar.json"),
            "throw new Error('changed');",
        )
        .unwrap();
        let mismatch = run().assert().failure();
        let error: Value = serde_json::from_slice(&mismatch.get_output().stderr).unwrap();
        assert_eq!(error["code"], "INSTALLATION_HASH_MISMATCH");
        assert_eq!(
            error["fix"],
            "the installation changed since telar.lock was written; review it, then run telar update to lock it again"
        );

        fs::write(dir.join("another.telar.json"), bundled()).unwrap();
        fs::write(
            dir.join("telar.config.ts"),
            CONFIG.replace("guild-config.telar.json", "another.telar.json"),
        )
        .unwrap();
        run().assert().failure().stderr(contains("INVALID_LOCK"));
        assert_eq!(fs::read_to_string(&lock).unwrap(), locked);
    }
}
