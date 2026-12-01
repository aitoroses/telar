#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Output;
    use telar_core::protocol::sha256_bytes_hex;
    use telar_scenario::fixture::{bundle, installation};
    use telar_scratch::{Scratch, scratch};

    const EXPLORE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../telar-scenario/tests/fixtures/explore"
    );
    const TYPES: &str = "export declare const fixture: {\n  config(settings: { readonly name: string }): { readonly name: string };\n};\n";

    struct Team {
        root: Scratch,
        dir: PathBuf,
    }

    impl Team {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team");
            fs::create_dir_all(&dir).unwrap();
            Self { root, dir }
        }

        fn telar(&self, args: &[&str]) -> Output {
            Command::cargo_bin("telar")
                .unwrap()
                .current_dir(&self.dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", self.root.join("home"))
                .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
                .env("XDG_DATA_HOME", self.root.join("xdg-data"))
                .env("XDG_STATE_HOME", self.root.join("xdg-state"))
                .env("XDG_CACHE_HOME", self.cache())
                .args(args)
                .output()
                .unwrap()
        }

        fn cache(&self) -> PathBuf {
            self.root.join("xdg-cache")
        }

        fn write(&self, path: &str, text: &str) {
            fs::write(self.dir.join(path), text).unwrap();
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.dir.join(path)).unwrap()
        }
    }

    fn checkable() -> String {
        let read = |file: &str| -> Value {
            serde_json::from_str(&fs::read_to_string(format!("{EXPLORE}/{file}")).unwrap()).unwrap()
        };
        let mut scenario = read("clean.scenario.json");
        scenario["spec"] = read("clean.spec.json");
        installation(&[scenario])
    }

    fn typed_bundle(telar_version: &str) -> String {
        let mut value: Value = serde_json::from_str(&bundle("fixture", &checkable())).unwrap();
        value["types"] = json!(TYPES);
        value["telarVersion"] = json!(telar_version);
        format!("{value}\n")
    }

    fn refusal(output: &Output) -> Value {
        assert!(!output.status.success(), "expected a refusal: {output:?}");
        serde_json::from_slice(&output.stderr).unwrap()
    }

    fn succeeds(output: &Output) -> String {
        assert!(
            output.status.success(),
            "stdout {}\nstderr {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn lock_entries(team: &Team) -> Vec<(String, String)> {
        let lock: Value = serde_json::from_str(&team.read("telar.lock")).unwrap();
        lock["imports"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                (
                    entry["source"].as_str().unwrap().to_owned(),
                    entry["sha256"].as_str().unwrap().to_owned(),
                )
            })
            .collect()
    }

    #[test]
    fn a_raw_installation_module_is_refused_and_names_telar_build() {
        let team = Team::new("bundle-raw");
        team.write("installation.mjs", &installation(&[]));
        let init = refusal(&team.telar(&["init", "./installation.mjs"]));
        assert_eq!(init["code"], "INSTALLATION_NOT_BUNDLED");
        assert!(
            init["fix"].as_str().unwrap().contains("telar build"),
            "{init}"
        );
        team.write(
            "telar.config.ts",
            "import { fixture } from \"./installation.mjs\";\nexport default fixture.config({ name: \"raw\" });\n",
        );
        let check = refusal(&team.telar(&["check"]));
        assert_eq!(check["code"], "INSTALLATION_NOT_BUNDLED", "{check}");
        assert!(
            check["message"]
                .as_str()
                .unwrap()
                .contains("./installation.mjs"),
            "{check}"
        );
    }

    #[test]
    fn the_lock_pins_the_bundle_file_and_not_the_teams_own_modules() {
        let team = Team::new("bundle-lock");
        let text = typed_bundle(env!("CARGO_PKG_VERSION"));
        team.write("fixture.telar.json", &text);
        succeeds(&team.telar(&["init", "./fixture.telar.json"]));
        assert_eq!(
            lock_entries(&team),
            [(
                String::from("./fixture.telar.json"),
                sha256_bytes_hex(text.as_bytes())
            )]
        );
        team.write("name.ts", "export const name: string = \"alpha\";\n");
        team.write(
            "telar.config.ts",
            "import { fixture as installation } from \"./fixture.telar.json\";\nimport { name } from \"./name.ts\";\nexport default installation.config({ name });\n",
        );
        succeeds(&team.telar(&["check"]));
        team.write("name.ts", "export const name: string = \"beta\";\n");
        succeeds(&team.telar(&["check"]));
        team.write("fixture.telar.json", &format!("{text}\n"));
        let stale = refusal(&team.telar(&["check"]));
        assert_eq!(stale["code"], "LOCK_STALE", "{stale}");
        let update = succeeds(&team.telar(&["update"]));
        assert!(
            update.contains("./fixture.telar.json ") && update.contains(" -> "),
            "{update}"
        );
        succeeds(&team.telar(&["check"]));
    }

    #[test]
    fn the_configuration_type_checks_against_the_bundles_types() {
        let team = Team::new("bundle-types");
        team.write(
            "fixture.telar.json",
            &typed_bundle(env!("CARGO_PKG_VERSION")),
        );
        succeeds(&team.telar(&["init", "./fixture.telar.json"]));
        assert_eq!(team.read("fixture.telar.d.json.ts"), TYPES);
        let tsconfig: Value = serde_json::from_str(&team.read("tsconfig.json")).unwrap();
        assert_eq!(
            tsconfig["compilerOptions"]["allowArbitraryExtensions"],
            true
        );
        team.write(
            "telar.config.ts",
            "import { fixture as installation } from \"./fixture.telar.json\";\nexport default installation.config({ name: 7 });\n",
        );
        let check = refusal(&team.telar(&["check"]));
        assert!(
            check["message"].as_str().unwrap().contains("TS2322"),
            "{check}"
        );
    }

    #[test]
    fn a_bundle_from_a_newer_telar_is_refused() {
        let team = Team::new("bundle-version");
        team.write("fixture.telar.json", &typed_bundle("999.0.0"));
        let refused = refusal(&team.telar(&["init", "./fixture.telar.json"]));
        assert_eq!(refused["code"], "TELAR_VERSION", "{refused}");
        assert!(
            refused["message"].as_str().unwrap().contains("999.0.0"),
            "{refused}"
        );
    }

    #[test]
    fn a_locked_github_bundle_is_read_from_the_cache_without_the_network() {
        let team = Team::new("bundle-github-cache");
        let text = typed_bundle(env!("CARGO_PKG_VERSION"));
        let hash = sha256_bytes_hex(text.as_bytes());
        let cached: &Path = &team.cache().join("telar/installations");
        fs::create_dir_all(cached).unwrap();
        fs::write(cached.join(format!("{hash}.telar.json")), &text).unwrap();
        let source = "github:telar-test-owner/no-such-repo@v0.0.1";
        team.write(
            "telar.config.ts",
            &format!("import {{ fixture as installation }} from \"{source}\";\nexport default installation.config({{ name: \"cached\" }});\n"),
        );
        team.write(
            "telar.lock",
            &format!(
                "{}\n",
                json!({"format": "telar.lock/1", "imports": [{"source": source, "sha256": hash}]})
            ),
        );
        let checked = succeeds(&team.telar(&["check"]));
        assert!(checked.starts_with("CHECKED cached"), "{checked}");
        let tested = succeeds(&team.telar(&["test"]));
        assert!(tested.contains("PASS"), "{tested}");
    }
}
