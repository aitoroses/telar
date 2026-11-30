#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use serde_json::{Value, json};
    use std::fs;
    use std::path::{Path, PathBuf};
    use telar_scenario::fixture::write_trail;
    use telar_scratch::{Scratch, scratch};

    const SCENARIO: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/query/judgment-accuracy.scenario.json"
    );

    struct Team {
        _root: Scratch,
        dir: PathBuf,
        data: PathBuf,
    }

    impl Team {
        fn new() -> Self {
            let root = scratch("telar-query").unwrap();
            let dir = root.join("team");
            let data = root.join("xdg-data");
            fs::create_dir_all(dir.join("home")).unwrap();
            let scenario: Value =
                serde_json::from_str(&fs::read_to_string(SCENARIO).unwrap()).unwrap();
            let module = INSTALLATION.replace("__SPEC__", &scenario["spec"].to_string());
            fs::write(dir.join("installation.js"), module).unwrap();
            let team = Self {
                dir,
                data,
                _root: root,
            };
            team.telar()
                .args(["init", "./installation.js"])
                .assert()
                .code(0);
            team
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", self.dir.join("home"))
                .env("XDG_DATA_HOME", &self.data);
            cmd
        }

        fn trail(&self) -> PathBuf {
            self.data.join("telar").join("acme").join("trail.sqlite")
        }

        fn show(&self, query: &str) -> (i32, Value) {
            let out = self.telar().args(["show", query]).output().unwrap();
            let stream = if out.status.success() {
                &out.stdout
            } else {
                &out.stderr
            };
            let text = String::from_utf8_lossy(stream);
            let parsed = serde_json::from_str(text.trim())
                .unwrap_or_else(|err| panic!("show {query}: {err}: {text}"));
            (out.status.code().unwrap(), parsed)
        }

        fn refused(&self, query: &str) -> Value {
            let (code, refusal) = self.show(query);
            assert_eq!(code, 1, "show {query} must be refused: {refusal}");
            refusal
        }
    }

    const INSTALLATION: &str = r#"import { defineInstallation, defineQuery } from "telar/spec";
import { judgmentAccuracy } from "telar/std";

const any = { "~standard": { version: 1, vendor: "test", validate: (value) => ({ value }) } };
const never = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: () => ({ issues: [{ message: "renamed field", path: ["n"] }] }),
  },
};

export const acme = defineInstallation({
  name: "acme",
  spec: () => (__SPEC__),
  queries: [
    judgmentAccuracy,
    defineQuery({ name: "renamed", sql: "SELECT 1 AS n", row: never }),
    defineQuery({ name: "deletes", sql: "DELETE FROM facts", row: any }),
    defineQuery({ name: "two-statements", sql: "SELECT 1; DELETE FROM facts", row: any }),
    defineQuery({ name: "fact-count", sql: "SELECT COUNT(*) AS n FROM facts", row: any }),
  ],
});
export const declare = acme.declare;
export const call = acme.call;
"#;

    fn bytes(path: &Path) -> Vec<u8> {
        fs::read(path).unwrap()
    }

    #[test]
    fn show_runs_a_declared_query_read_only_and_decodes_its_rows() {
        let team = Team::new();
        assert_eq!(team.refused("judgment-accuracy")["code"], "NO_TRAIL");

        fs::create_dir_all(team.trail().parent().unwrap()).unwrap();
        write_trail(Path::new(SCENARIO), &team.trail(), &[]).unwrap();
        let before = bytes(&team.trail());

        let (code, out) = team.show("judgment-accuracy");
        assert_eq!(code, 0, "{out}");
        assert_eq!(out["query"], "judgment-accuracy");
        let row = |rung, labelled, correct, unlabelled, accuracy| {
            json!({ "question": "release-ready", "questionVersion": "1", "rung": rung,
                    "labelled": labelled, "correct": correct, "unlabelled": unlabelled,
                    "accuracy": accuracy })
        };
        assert_eq!(out["rows"], json!([row(0, 1, 0, 1, 0), row(1, 1, 1, 0, 1)]));

        let renamed = team.refused("renamed");
        assert_eq!(renamed["code"], "QUERY_FAILED");
        let message = renamed["message"].as_str().unwrap();
        assert!(message.contains("ROW_DECODE_ERROR"), "{message}");
        assert!(message.contains("n: renamed field"), "{message}");

        for writer in ["deletes", "two-statements"] {
            assert_eq!(team.refused(writer)["code"], "QUERY_FAILED", "{writer}");
        }
        let unknown = team.refused("no-such-query");
        assert_eq!(unknown["code"], "UNKNOWN_QUERY");
        assert!(
            unknown["message"]
                .as_str()
                .unwrap()
                .contains("judgment-accuracy")
        );

        let (code, count) = team.show("fact-count");
        assert_eq!(code, 0, "{count}");
        let n = &count["rows"][0]["n"];
        assert!(n.is_number() && *n != json!(0), "{count}");
        assert_eq!(bytes(&team.trail()), before, "a query changed the trail");
    }

    #[test]
    fn a_seat_cannot_run_a_query() {
        let team = Team::new();
        let out = team
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["show", "judgment-accuracy"])
            .assert()
            .code(1);
        let refusal: Value =
            serde_json::from_slice(&out.get_output().stderr).unwrap_or(Value::Null);
        assert_eq!(refusal["code"], "QUERY_NEEDS_HOST");
    }
}
