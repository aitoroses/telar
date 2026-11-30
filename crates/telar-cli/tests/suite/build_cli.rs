#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::Value;
    use std::fs;
    use std::path::Path;
    use telar_core::protocol::{parse_exact_json, validate_json_schema};
    use telar_scratch::scratch;

    const MODULE: &str = include_str!("../../../../examples/score/installation.mjs");
    const TYPES: &str = include_str!("../../../../examples/score/installation.d.mts");
    const SCHEMA: &str = include_str!("../../../../docs/design/telar.bundle.v1.schema.json");

    const VERSION: &str = env!("CARGO_PKG_VERSION");

    fn build(dir: &Path, module: &str, types: &str) -> (Option<i32>, String, String) {
        fs::write(dir.join("installation.mjs"), module).unwrap();
        fs::write(dir.join("installation.d.mts"), types).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_telar"))
            .current_dir(dir)
            .args([
                "build",
                "installation.mjs",
                "installation.d.mts",
                "--out",
                "dist",
            ])
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    fn stamped(body: &str) -> String {
        format!("// telar-sdk @aitoroses/telar@{VERSION}\n{body}")
    }

    #[test]
    fn build_refuses_a_module_without_the_stamp_of_the_sdk_at_its_own_version() {
        let body = MODULE.split_once('\n').unwrap().1;
        assert_eq!(stamped(body), MODULE);
        for (module, detail) in [
            (body.to_owned(), "has no telar-sdk stamp"),
            (
                format!("// telar-sdk @aitoroses/telar@0.0.0\n{body}"),
                "was made with @aitoroses/telar@0.0.0",
            ),
        ] {
            let dir = scratch("build-sdk").unwrap();
            let (code, _, stderr) = build(&dir, &module, TYPES);
            assert_eq!(code, Some(1), "{detail}: {stderr}");
            let refusal: Value = serde_json::from_str(stderr.trim()).unwrap();
            assert_eq!(refusal["code"], "BUILD_SDK", "{stderr}");
            assert!(stderr.contains(detail), "{stderr}");
            assert_eq!(
                refusal["fix"],
                format!(
                    "pnpm add -D telar@npm:@aitoroses/telar@{VERSION}, then rebuild the module with telar-module"
                )
            );
            assert!(!dir.join("dist").exists());
        }
    }

    #[test]
    fn build_packs_the_module_and_types_into_a_canonical_bundle_named_after_the_installation() {
        let dir = scratch("build-score").unwrap();
        let (code, stdout, stderr) = build(&dir, MODULE, TYPES);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(stdout, "BUILT dist/score.telar.json\n");
        let bytes = fs::read_to_string(dir.join("dist/score.telar.json")).unwrap();
        let errors = validate_json_schema(
            &parse_exact_json(SCHEMA).unwrap(),
            &[],
            &parse_exact_json(&bytes).unwrap(),
        );
        assert!(errors.is_empty(), "{errors:?}");
        let bundle: Value = serde_json::from_str(&bytes).unwrap();
        assert_eq!(bundle["format"], "telar.bundle/1");
        assert_eq!(bundle["name"], "score");
        assert_eq!(bundle["telarVersion"], env!("CARGO_PKG_VERSION"));
        assert_eq!(bundle["module"], MODULE);
        assert_eq!(bundle["types"], TYPES);
        assert!(bytes.starts_with("{\"format\":\"telar.bundle/1\",\"module\":"));

        let (code, _, stderr) = build(&dir, MODULE, TYPES);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(
            fs::read_to_string(dir.join("dist/score.telar.json")).unwrap(),
            bytes
        );
    }

    #[test]
    fn build_refuses_what_is_not_a_self_contained_installation() {
        let unexported = MODULE.replace(",mn as score}", "}");
        let cases = [
            (
                stamped(&format!(
                    "import \"effect\";\n{}",
                    MODULE.split_once('\n').unwrap().1
                )),
                TYPES.to_owned(),
                "BUILD_IMPORT",
                "\\\"effect\\\"",
            ),
            (
                MODULE.to_owned(),
                format!("import type {{ Schema }} from \"./schema.ts\";\n{TYPES}"),
                "BUILD_IMPORT",
                "./schema.ts",
            ),
            (
                MODULE.to_owned(),
                String::from("export declare const score: Missing;\n"),
                "BUILD_TYPES",
                "Cannot find name 'Missing'",
            ),
            (
                stamped("export const score = 1;\n"),
                TYPES.to_owned(),
                "BUILD_MODULE",
                "declare",
            ),
            (
                unexported,
                TYPES.to_owned(),
                "INSTALLATION_EXPORT_MISSING",
                "exports nothing under that name",
            ),
        ];
        for (module, types, code, detail) in cases {
            let dir = scratch("build-refused").unwrap();
            let (status, _, stderr) = build(&dir, &module, &types);
            assert_eq!(status, Some(1), "{code}: {stderr}");
            let refusal: Value = serde_json::from_str(stderr.trim()).unwrap();
            assert_eq!(refusal["code"], code, "{stderr}");
            assert!(stderr.contains(detail), "{code}: {stderr}");
            assert!(refusal["fix"].as_str().is_some_and(|fix| !fix.is_empty()));
            assert!(!dir.join("dist").exists(), "{code} wrote a bundle");
        }
    }
}
