#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::{Value, json};
    use std::fs;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_scratch::scratch;

    const SCENARIO: &str =
        include_str!("../../../.claude/skills/verify/fixtures/plugin.scenario.json");
    const SPEC: &str = include_str!("../../../docs/design/examples/t2-gated-check.spec.json");
    const CONFIG: &str = r#"
import type { Team } from './types.ts';
import {
    guild as installation,
} from "./installation.mjs";
export default installation.config({ name: "alpha" } satisfies Team);
"#;
    const MODULE: &str = r#"
export const guild = { config: settings => settings };
export const declare = {
    type: "declare", v: 1, name: "guild-config",
    capabilities: [], opens: [], fills: ["input:guild.config-check"], wraps: []
};
export function call(frame) {
    return { type: "answer", id: frame.id, value: { extensions: {
        "guild.config-errors": [], "guild.team": frame.args.scenarioConfig.team
    } } };
}
"#;

    #[test]
    fn config_pins_module_and_replay_needs_no_plugin() {
        let dir = scratch("cli-js-plugin").unwrap();
        fs::write(dir.join("telar.config.ts"), CONFIG).unwrap();
        fs::write(dir.join("installation.mjs"), MODULE).unwrap();
        fs::write(dir.join("plugin.scenario.json"), SCENARIO).unwrap();
        fs::write(dir.join("t2-gated-check.spec.json"), SPEC).unwrap();
        let telar = || {
            let mut cmd = Command::cargo_bin("telar").unwrap();
            cmd.current_dir(&dir);
            cmd
        };
        let run = || {
            let mut cmd = telar();
            cmd.args(["scenario", "run", "plugin.scenario.json"]);
            cmd
        };
        let mut first_run = run();
        first_run.args(["--trail", "out.sqlite"]);
        first_run.assert().success().stdout(contains("PASSED"));
        let lock = dir.join("telar.lock");
        let locked = fs::read_to_string(&lock).unwrap();
        let sha256 = sha256_bytes_hex(MODULE.as_bytes());
        assert_eq!(
            serde_json::from_str::<Value>(&locked).unwrap(),
            json!({"format": "telar.lock/1", "imports": [{"source": "./installation.mjs", "sha256": sha256}]})
        );
        run().assert().success().stdout(contains("PASSED"));
        fs::write(dir.join("installation.mjs"), "throw new Error('changed');").unwrap();
        run()
            .assert()
            .failure()
            .stderr(contains("INSTALLATION_HASH_MISMATCH"));
        fs::write(dir.join("another.mjs"), MODULE).unwrap();
        fs::write(
            dir.join("telar.config.ts"),
            CONFIG.replace("installation.mjs", "another.mjs"),
        )
        .unwrap();
        run().assert().failure().stderr(contains("INVALID_LOCK"));
        assert_eq!(fs::read_to_string(&lock).unwrap(), locked);
        telar()
            .args(["scenario", "replay", "out.sqlite"])
            .assert()
            .success()
            .stdout(contains("REPLAY_OK"));
    }
}
