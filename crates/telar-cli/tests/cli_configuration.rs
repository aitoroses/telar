#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use serde_json::Value;
    use std::fs;
    use std::path::Path;
    use telar_core::protocol::sha256_hex;
    use telar_scratch::scratch;

    const BUNDLE: &str = include_str!("../../../examples/score/installation.mjs");
    const TYPES: &str = include_str!("../../../examples/score/installation.d.mts");

    fn telar(path: &Path) -> Command {
        let mut cmd = Command::cargo_bin("telar").unwrap();
        cmd.current_dir(path).env("PATH", "");
        cmd
    }

    fn installation(path: &Path) {
        fs::write(path.join("installation.mjs"), BUNDLE).unwrap();
        fs::write(path.join("installation.d.mts"), TYPES).unwrap();
    }

    #[test]
    fn init_and_check_admit_and_replay_the_installation_pack() {
        let dir = scratch("init-check").unwrap();
        installation(&dir);
        telar(&dir)
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        assert!(dir.join("tsconfig.json").is_file());
        let config = fs::read_to_string(dir.join("telar.config.ts")).unwrap();
        assert!(config.contains("./installation.mjs"));
        telar(&dir)
            .arg("check")
            .assert()
            .success()
            .stdout(contains("1 scenarios, replay ok"));

        let project = "export const name: string = 'outside';\n";
        fs::write(dir.join("project.ts"), project).unwrap();
        fs::write(
            dir.join("telar.config.ts"),
            r#"
import { score } from "./installation.mjs";
import { name } from "./project.ts";
const cfg = score.config({ name });
export default cfg;
"#,
        )
        .unwrap();
        telar(&dir)
            .arg("check")
            .assert()
            .success()
            .stdout(contains("CHECKED outside"));
        let lock = fs::read_to_string(dir.join("telar.lock")).unwrap();
        let locked: Value = serde_json::from_str(&lock).unwrap();
        assert_eq!(locked["imports"][1]["source"], "./project.ts");
        assert_eq!(locked["imports"][1]["sha256"], sha256_hex(project));

        fs::write(dir.join("project.ts"), "export const name = 14;\n").unwrap();
        telar(&dir)
            .arg("check")
            .assert()
            .failure()
            .stderr(contains("Type 'number' is not assignable to type 'string'"));
        assert_eq!(fs::read_to_string(dir.join("telar.lock")).unwrap(), lock);
    }
}
