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
            Self::proving("[]")
        }

        fn proving(proofs: &str) -> Self {
            let root = scratch("telar-query").unwrap();
            let dir = root.join("team");
            let data = root.join("xdg-data");
            fs::create_dir_all(dir.join("home")).unwrap();
            let scenario: Value =
                serde_json::from_str(&fs::read_to_string(SCENARIO).unwrap()).unwrap();
            let module = INSTALLATION
                .replace("__SPEC__", &scenario["spec"].to_string())
                .replace("__SCENARIO__", &scenario.to_string())
                .replace("__PROOFS__", proofs);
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

        fn show_args(&self, args: &[&str]) -> (i32, Value) {
            let out = self.telar().arg("query").args(args).output().unwrap();
            let stream = if out.status.success() {
                &out.stdout
            } else {
                &out.stderr
            };
            let text = String::from_utf8_lossy(stream);
            let parsed = serde_json::from_str(text.trim())
                .unwrap_or_else(|err| panic!("show {args:?}: {err}: {text}"));
            (out.status.code().unwrap(), parsed)
        }

        fn show(&self, query: &str) -> (i32, Value) {
            self.show_args(&[query])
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
const kind = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: (value) =>
      typeof value === "string" && value.length > 0
        ? { value }
        : { issues: [{ message: "expected a fact kind" }] },
  },
};
const never = {
  "~standard": {
    version: 1,
    vendor: "test",
    validate: () => ({ issues: [{ message: "renamed field", path: ["n"] }] }),
  },
};

const factsOf = defineQuery({
  name: "facts-of",
  args: { kind: { schema: kind, description: "a fact kind, such as case-opened" } },
  sql: "SELECT COUNT(*) AS n FROM facts WHERE kind = :kind AND :kind <> ''",
  row: any,
});
const undeclared = defineQuery({ name: "undeclared", sql: "SELECT 1 AS n", row: any });
const model = defineQuery({
  name: "model",
  sql: "SELECT (SELECT COUNT(*) FROM cases) AS cases, (SELECT now_ms FROM clock) - (SELECT MAX(at_ms) FROM facts) AS lag",
  row: any,
});

export const acme = defineInstallation({
  name: "acme",
  spec: () => (__SPEC__),
  test: () => [{ scenario: __SCENARIO__, proofs: __PROOFS__ }],
  queries: [
    judgmentAccuracy,
    defineQuery({ name: "renamed", sql: "SELECT 1 AS n", row: never }),
    defineQuery({ name: "deletes", sql: "DELETE FROM facts", row: any }),
    defineQuery({ name: "two-statements", sql: "SELECT 1; DELETE FROM facts", row: any }),
    defineQuery({ name: "fact-count", sql: "SELECT COUNT(*) AS n FROM facts", row: any }),
    factsOf,
    model,
    defineQuery({ name: "undeclared-param", sql: "SELECT :x AS n", row: any }),
    defineQuery({ name: "unused-arg", args: { kind: { schema: kind } }, sql: "SELECT 1 AS n", row: any }),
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
        let unlisted = team.refused("cases");
        assert_eq!(unlisted["code"], "UNKNOWN_QUERY");
        assert!(
            unlisted["fix"].as_str().unwrap().contains("telar/std"),
            "{unlisted}"
        );
        let unknown = team.refused("no-such-query");
        assert_eq!(unknown["code"], "UNKNOWN_QUERY");
        let fix = unknown["fix"].as_str().unwrap();
        assert!(fix.contains("telar query judgment-accuracy"), "{fix}");
        assert!(fix.contains("telar query facts-of <kind>"), "{fix}");

        let (code, count) = team.show("fact-count");
        assert_eq!(code, 0, "{count}");
        let n = &count["rows"][0]["n"];
        assert!(n.is_number() && *n != json!(0), "{count}");
        assert_eq!(bytes(&team.trail()), before, "a query changed the trail");
    }

    #[test]
    fn show_binds_typed_arguments_and_names_the_call_when_they_are_wrong() {
        let team = Team::new();
        fs::create_dir_all(team.trail().parent().unwrap()).unwrap();
        write_trail(Path::new(SCENARIO), &team.trail(), &[]).unwrap();

        let (code, opened) = team.show_args(&["facts-of", "case-opened"]);
        assert_eq!(code, 0, "{opened}");
        assert_eq!(opened["query"], "facts-of");
        assert_ne!(opened["rows"][0]["n"], json!(0), "{opened}");
        let (_, none) = team.show_args(&["facts-of", "no-such-kind"]);
        assert_eq!(none["rows"], json!([{ "n": 0 }]));

        let usage = "telar query facts-of <kind> (<kind>: a fact kind, such as case-opened)";
        for args in [
            &["facts-of"][..],
            &["facts-of", "a", "b"][..],
            &["facts-of", ""][..],
        ] {
            let (code, refusal) = team.show_args(args);
            assert_eq!(code, 1, "{args:?}: {refusal}");
            assert_eq!(refusal["code"], "INVALID_QUERY_ARGS", "{args:?}");
            assert!(
                refusal["fix"].as_str().unwrap().contains(usage),
                "{refusal}"
            );
        }
        let (_, empty) = team.show_args(&["facts-of", ""]);
        let message = empty["message"].as_str().unwrap();
        assert!(message.contains("kind: expected a fact kind"), "{message}");
        assert_eq!(
            team.show_args(&["fact-count", "extra"]).1["code"],
            "INVALID_QUERY_ARGS"
        );

        let undeclared = team.refused("undeclared-param");
        assert_eq!(undeclared["code"], "INVALID_QUERY", "{undeclared}");
        assert!(undeclared["message"].as_str().unwrap().contains(":x"));
        let (_, unused) = team.show_args(&["unused-arg", "case-opened"]);
        assert_eq!(unused["code"], "INVALID_QUERY", "{unused}");
    }

    fn telar_test(team: &Team) -> (i32, String, String) {
        let out = team.telar().arg("test").output().unwrap();
        let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (
            out.status.code().unwrap(),
            text(&out.stdout),
            text(&out.stderr),
        )
    }

    #[test]
    fn a_trail_proof_runs_its_declared_query_with_args_and_compares_decoded_rows() {
        let proved = Team::proving(
            r#"[{ query: factsOf, args: { kind: "case-opened" }, rows: [{ n: 7 }] }]"#,
        );
        let (code, out, err) = telar_test(&proved);
        assert_eq!(code, 0, "{out}{err}");
        assert!(out.contains("PROVED test 0 ("), "{out}");
        assert!(out.contains("): facts-of"), "{out}");

        let wrong = Team::proving(
            r#"[{ query: factsOf, args: { kind: "case-opened" }, rows: [{ n: 6 }] }]"#,
        );
        let (code, _, err) = telar_test(&wrong);
        assert_eq!(code, 1);
        assert!(err.contains("proof facts-of: rows differ"), "{err}");

        let unbound = Team::proving(r#"[{ query: factsOf, args: { kind: "" }, rows: [] }]"#);
        let (code, _, err) = telar_test(&unbound);
        assert_eq!(code, 1);
        assert!(
            err.contains("INVALID_QUERY_ARGS") && err.contains("kind: expected a fact kind"),
            "{err}"
        );

        let read_model = Team::proving("[{ query: model, rows: [{ cases: 7, lag: 0 }] }]");
        let (code, out, err) = telar_test(&read_model);
        assert_eq!(code, 0, "{out}{err}");

        let not_listed = Team::proving("[{ query: undeclared, rows: [{ n: 1 }] }]");
        let (code, _, err) = telar_test(&not_listed);
        assert_eq!(code, 1);
        assert!(
            err.contains("proof query undeclared is not declared"),
            "{err}"
        );
    }

    const SHOW_FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");

    fn json_i64(val: &Value) -> i64 {
        serde_json::from_value(val.clone()).unwrap_or_else(|e| panic!("expected i64: {val}: {e}"))
    }

    const READ_MODEL_QUERIES: &str = r#"const any = { "~standard": { version: 1, vendor: "test", validate: (value) => ({ value }) } };
const queries = [
  defineQuery({ name: "model-cases", sql: "SELECT id AS \"case\", protocol, state, phase, parent FROM cases ORDER BY id", row: any }),
  defineQuery({ name: "model-waiting", sql: "SELECT case_id AS \"case\", json_group_array(role) AS roles FROM (SELECT DISTINCT case_id, role FROM debts WHERE waiting ORDER BY case_id, role) GROUP BY case_id ORDER BY case_id", row: any }),
  defineQuery({ name: "model-count", sql: "SELECT COUNT(*) AS n FROM cases", row: any }),
  defineQuery({ name: "model-clock", sql: "SELECT now_ms > (SELECT MAX(at_ms) FROM facts) AS ahead FROM clock", row: any }),
  defineQuery({ name: "fact-cases", sql: "SELECT DISTINCT case_id AS \"case\" FROM facts WHERE case_id IS NOT NULL ORDER BY case_id", row: any }),
  defineQuery({ name: "all-facts", sql: "SELECT * FROM facts ORDER BY seq", row: any }),
  defineQuery({ name: "fact-seats", sql: "SELECT json_extract(payload, '$.seat_id') AS seat FROM facts WHERE kind = 'seat-bound' ORDER BY seat", row: any }),
];"#;

    fn seeded_std_team(tag: &str) -> Team {
        let root = scratch(tag).unwrap();
        let (dir, data) = (root.join("team"), root.join("xdg-data"));
        fs::create_dir_all(dir.join("home/.config/telar/acme")).unwrap();
        let spec = fs::read_to_string(Path::new(SHOW_FIXTURES).join("show.spec.json")).unwrap();
        fs::write(
            dir.join("installation.js"),
            format!("import {{ defineInstallation, defineQuery }} from \"telar/spec\";\nimport {{ caseStory, cases }} from \"telar/std\";\n{READ_MODEL_QUERIES}\nexport const acme = defineInstallation({{ name: \"acme\", spec: () => ({spec}), queries: [cases, caseStory, ...queries] }});\nexport const declare = acme.declare;\nexport const call = acme.call;\n"),
        )
        .unwrap();
        let team = Team {
            _root: root,
            dir,
            data,
        };
        team.telar()
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
        assert_eq!(team.show_args(&["cases"]).1["code"], "NO_TRAIL");
        assert_eq!(
            team.show_args(&["case-story", "c-000001"]).1["code"],
            "NO_TRAIL"
        );
        fs::create_dir_all(team.trail().parent().unwrap()).unwrap();
        write_trail(
            &Path::new(SHOW_FIXTURES).join("base.scenario.json"),
            &team.trail(),
            &[],
        )
        .unwrap();
        let verdict = team.dir.join("verdict.json");
        fs::write(&verdict, "{}").unwrap();
        team.telar()
            .env("TELAR_SEAT", "acme/s-000002")
            .args(["answer", "c-000002", verdict.to_str().unwrap()])
            .assert()
            .code(0);
        team
    }

    type ExpectedCase<'a> = (&'a str, &'a str, &'a str, &'a str, Option<&'a str>);

    fn assert_case_row(row: &Value, exp: ExpectedCase<'_>, waiting: &Value) {
        assert_eq!(row["case"].as_str(), Some(exp.0));
        assert_eq!(row["protocol"].as_str(), Some(exp.1));
        assert_eq!(row["state"].as_str(), Some(exp.2));
        assert_eq!(row["phase"].as_str(), Some(exp.3));
        assert_eq!(row["parent"].as_str(), exp.4);
        assert_eq!(&row["waitingOn"], waiting);
        assert!(json_i64(&row["enteredAt"]) >= 0);
        let dur = json_i64(&row["timeInStateMs"]);
        assert!(if exp.3 == "open" { dur > 0 } else { dur == 0 }, "{row}");
    }

    #[test]
    fn std_query_cases_lists_every_case_when_the_installation_lists_it() {
        let team = seeded_std_team("telar-std-cases");
        let before = bytes(&team.trail());
        let (code, out) = team.show_args(&["cases"]);
        assert_eq!((code, out["query"].as_str()), (0, Some("cases")));
        let rows = out["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3, "{out}");
        assert_case_row(
            &rows[0],
            ("c-000001", "outcome", "open", "open", None),
            &json!([]),
        );
        assert_case_row(
            &rows[1],
            ("c-000002", "reading", "done", "closed", Some("c-000001")),
            &json!([]),
        );
        assert_case_row(
            &rows[2],
            ("c-000003", "reading", "asked", "open", Some("c-000001")),
            &json!(["reader"]),
        );
        assert_eq!(bytes(&team.trail()), before);
    }

    #[test]
    fn a_query_reads_the_engine_read_model_as_the_cases_debts_and_clock_tables() {
        let team = seeded_std_team("telar-read-model");
        let before = bytes(&team.trail());
        let builtin = team.show_args(&["cases"]).1["rows"].clone();
        let pick = |row: &Value| {
            json!([
                row["case"],
                row["protocol"],
                row["state"],
                row["phase"],
                row["parent"]
            ])
        };
        let model = team.show_args(&["model-cases"]).1["rows"].clone();
        let builtin_cases: Vec<Value> = builtin.as_array().unwrap().iter().map(pick).collect();
        let model_cases: Vec<Value> = model.as_array().unwrap().iter().map(pick).collect();
        assert_eq!(model_cases, builtin_cases, "{model}");

        let waiting: Vec<Value> = builtin
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["waitingOn"] != json!([]))
            .map(|row| json!({ "case": row["case"], "roles": row["waitingOn"].to_string() }))
            .collect();
        assert_eq!(team.show_args(&["model-waiting"]).1["rows"], json!(waiting));
        assert_eq!(
            team.show_args(&["model-count"]).1["rows"],
            json!([{ "n": 3 }])
        );
        assert_eq!(
            team.show_args(&["model-clock"]).1["rows"],
            json!([{ "ahead": 1 }])
        );
        assert_eq!(bytes(&team.trail()), before, "a query changed the trail");
    }

    fn assert_std_refusals(team: &Team) {
        for (args, expected) in [
            (&["case-story"][..], "INVALID_QUERY_ARGS"),
            (
                &["case-story", "c-000001", "extra"][..],
                "INVALID_QUERY_ARGS",
            ),
            (&["cases", "extra"][..], "INVALID_QUERY_ARGS"),
            (&["case-story", ""][..], "INVALID_QUERY_ARGS"),
        ] {
            assert_eq!(team.show_args(args).1["code"], expected, "{args:?}");
        }
    }

    fn seat_rows(team: &Team, seat: &str, args: &[&str]) -> Value {
        let out = team
            .telar()
            .env("TELAR_SEAT", format!("acme/{seat}"))
            .arg("query")
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{seat} {args:?}: {text}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["rows"].clone()
    }

    fn column(rows: &Value, key: &str) -> Vec<Value> {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row[key].clone())
            .collect()
    }

    fn assert_no_trace_of_the_other_reader(team: &Team) {
        let host = team.show_args(&["all-facts"]).1["rows"].to_string();
        assert!(
            host.contains("child-ended") && host.contains("c-000002"),
            "{host}"
        );
        for (seat, other_case, other_seat) in [
            ("s-000003", "c-000002", "s-000002"),
            ("s-000002", "c-000003", "s-000003"),
        ] {
            for row in seat_rows(team, seat, &["all-facts"]).as_array().unwrap() {
                let text = row.to_string();
                assert!(
                    !text.contains(other_case) && !text.contains(other_seat),
                    "{seat}: {text}"
                );
            }
        }
    }

    fn assert_query_cases_match_the_seat_view(team: &Team) {
        for seat in ["s-000001", "s-000002", "s-000003"] {
            let out = team
                .telar()
                .env("TELAR_SEAT", format!("acme/{seat}"))
                .arg("show")
                .output()
                .unwrap();
            let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
            let rows = seat_rows(team, seat, &["model-cases"]);
            assert_eq!(
                column(&rows, "case"),
                column(&shown["cases"], "id"),
                "{seat}"
            );
        }
    }

    #[test]
    fn a_seat_query_reads_only_the_cases_and_facts_in_its_view() {
        let team = seeded_std_team("telar-seat-view");
        let before = bytes(&team.trail());
        assert_no_trace_of_the_other_reader(&team);
        let reader = |args: &[&str]| seat_rows(&team, "s-000003", args);
        let in_view = [json!("c-000001"), json!("c-000003")];
        assert_eq!(column(&reader(&["model-cases"]), "case"), in_view);
        assert_eq!(reader(&["model-count"]), json!([{ "n": 2 }]));
        assert_eq!(
            column(&reader(&["model-waiting"]), "case"),
            [json!("c-000003")]
        );
        assert_eq!(column(&reader(&["cases"]), "case"), in_view);
        assert_eq!(column(&reader(&["fact-cases"]), "case"), in_view);
        assert_eq!(
            column(&reader(&["fact-seats"]), "seat"),
            [json!("s-000001"), json!("s-000003")]
        );
        assert_eq!(reader(&["case-story", "c-000002"]), json!([]));
        assert_ne!(
            column(&reader(&["case-story", "c-000003"]), "seq"),
            Vec::<Value>::new()
        );
        assert_query_cases_match_the_seat_view(&team);
        let unknown = team
            .telar()
            .env("TELAR_SEAT", "acme/s-000009")
            .args(["query", "model-count"])
            .assert()
            .code(1);
        let refusal: Value = serde_json::from_slice(&unknown.get_output().stderr).unwrap();
        assert!(
            refusal["message"]
                .as_str()
                .unwrap()
                .contains("UNKNOWN_SEAT"),
            "{refusal}"
        );
        assert_eq!(
            bytes(&team.trail()),
            before,
            "a seat query changed the trail"
        );
    }

    #[test]
    fn std_query_case_story_lists_facts_and_refuses_bad_calls() {
        let team = seeded_std_team("telar-std-story");
        let before = bytes(&team.trail());
        let (code, out) = team.show_args(&["case-story", "c-000002"]);
        assert_eq!((code, out["query"].as_str()), (0, Some("case-story")));
        let events = out["rows"].as_array().unwrap();
        assert!(events.len() >= 6, "{out}");
        let mut prev_seq = 0_i64;
        for ev in events {
            let seq = json_i64(&ev["seq"]);
            assert!(seq > prev_seq && ev["id"].as_str().unwrap().starts_with("f-"));
            prev_seq = seq;
            let _ = json_i64(&ev["when"]);
            for key in ["kind", "who", "what", "why"] {
                assert_ne!(ev[key].as_str().unwrap(), "", "{key} empty in {ev}");
            }
        }
        assert!(events.iter().any(|e| e["kind"] == "case-opened"
            && e["what"].as_str().unwrap().contains("under c-000001")));
        assert!(
            events
                .iter()
                .any(|e| e["kind"] == "answer-recorded" && e["who"] == "reader (s-000002)")
        );
        assert!(events.iter().any(|e| e["kind"] == "case-closed"));
        let p_rows = team.show_args(&["case-story", "c-000001"]).1["rows"]
            .as_array()
            .unwrap()
            .clone();
        assert!(p_rows.iter().any(|e| e["kind"] == "child-ended"));
        assert!(!p_rows.iter().any(|e| e["kind"] == "answer-recorded"));
        assert_eq!(
            team.show_args(&["case-story", "c-999999"]).1["rows"],
            json!([])
        );
        assert_std_refusals(&team);
        assert_eq!(bytes(&team.trail()), before);
    }
}
