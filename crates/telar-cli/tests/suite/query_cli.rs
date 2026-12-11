#[cfg(test)]
mod tests {
    use crate::support::{parse_refusal, shared_cache_dir};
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
            Self::with_views("[]", EXTRA_VIEWS)
        }

        fn proving(proofs: &str) -> Self {
            Self::with_views(proofs, "")
        }

        fn with_views(proofs: &str, extra_views: &str) -> Self {
            let root = scratch("telar-query").unwrap();
            let dir = root.join("team");
            let data = root.join("xdg-data");
            fs::create_dir_all(dir.join("home")).unwrap();
            let scenario: Value =
                serde_json::from_str(&fs::read_to_string(SCENARIO).unwrap()).unwrap();
            let module = INSTALLATION
                .replace("__SPEC__", &scenario["spec"].to_string())
                .replace("__SCENARIO__", &scenario.to_string())
                .replace("__PROOFS__", proofs)
                .replace("__EXTRA_VIEWS__", extra_views);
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
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.dir.join("xdg-cache")),
                )
                .env("XDG_DATA_HOME", &self.data);
            cmd
        }

        fn trail(&self) -> PathBuf {
            self.data.join("telar").join("acme").join("trail.sqlite")
        }

        fn show_args(&self, args: &[&str]) -> (i32, Value) {
            let out = self
                .telar()
                .arg("query")
                .args(args)
                .arg("--json")
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            let parsed: Value = serde_json::from_str(text.trim())
                .unwrap_or_else(|err| panic!("show {args:?}: {err}: {text}"));
            let val = if out.status.success() {
                parsed
            } else {
                parsed["error"].clone()
            };
            (out.status.code().unwrap(), val)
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

    const EXTRA_VIEWS: &str = r#",
    defineView({ name: "renamed", summary: "Renamed row", sql: "SELECT 1 AS n", row: never, columns: { n: "id" }, show: ["n"] }),
    defineView({ name: "deletes", summary: "Deletes facts", sql: "DELETE FROM facts", row: any, columns: { n: "id" }, show: ["n"] }),
    defineView({ name: "two-statements", summary: "Two statements", sql: "SELECT 1; DELETE FROM facts", row: any, columns: { n: "id" }, show: ["n"] }),
    defineView({ name: "undeclared-param", summary: "Undeclared param", sql: "SELECT :x AS n", row: any, columns: { n: "id" }, show: ["n"] }),
    defineView({ name: "unused-arg", summary: "Unused arg", args: { kind: { schema: kind } }, sql: "SELECT 1 AS n", row: any, columns: { n: "id" }, show: ["n"] })"#;

    const INSTALLATION: &str = r#"import { defineInstallation, defineView } from "telar/spec";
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

const factsOf = defineView({
  name: "facts-of",
  summary: "Count facts by kind",
  args: { kind: { schema: kind, description: "a fact kind, such as case-opened" } },
  sql: "SELECT COUNT(*) AS n FROM facts WHERE kind = :kind AND :kind <> ''",
  row: any,
  columns: { n: "id" },
  show: ["n"],
  examples: ["telar query facts-of case-opened"],
});
const undeclared = defineView({
  name: "undeclared",
  summary: "Undeclared",
  sql: "SELECT 1 AS n",
  row: any,
  columns: { n: "id" },
  show: ["n"],
});
const model = defineView({
  name: "model",
  summary: "Read model check",
  sql: "SELECT (SELECT COUNT(*) FROM cases) AS cases, (SELECT now_ms FROM clock) - (SELECT MAX(at_ms) FROM facts) AS lag",
  row: any,
  columns: { cases: "id", lag: "count" },
  show: ["cases", "lag"],
});

export const acme = defineInstallation({
  name: "acme",
  spec: () => (__SPEC__),
  test: () => [{ scenario: __SCENARIO__, proofs: __PROOFS__ }],
  views: [
    judgmentAccuracy,
    defineView({ name: "fact-count", summary: "Fact count", sql: "SELECT COUNT(*) AS n FROM facts", row: any, columns: { n: "id" }, show: ["n"] }),
    factsOf,
    model__EXTRA_VIEWS__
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
        assert_eq!(out["format"], "telar.view/1");
        assert_eq!(out["view"], "judgment-accuracy");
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
            unlisted["fix"]
                .as_str()
                .unwrap()
                .contains("defineInstallation({ views })"),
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
        assert_eq!(opened["view"], "facts-of");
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
            r#"[{ view: factsOf, args: { kind: "case-opened" }, rows: [{ n: 7 }] }]"#,
        );
        let (code, out, err) = telar_test(&proved);
        assert_eq!(code, 0, "{out}{err}");
        assert!(out.contains("PROVED test 0 ("), "{out}");
        assert!(out.contains("): facts-of"), "{out}");

        let wrong = Team::proving(
            r#"[{ view: factsOf, args: { kind: "case-opened" }, rows: [{ n: 6 }] }]"#,
        );
        let (code, _, err) = telar_test(&wrong);
        assert_eq!(code, 1);
        assert!(err.contains("proof facts-of: rows differ"), "{err}");

        let unbound = Team::proving(r#"[{ view: factsOf, args: { kind: "" }, rows: [] }]"#);
        let (code, out, _) = telar_test(&unbound);
        assert_eq!(code, 1);
        assert!(
            out.contains("INVALID_QUERY_ARGS") && out.contains("kind: expected a fact kind"),
            "{out}"
        );

        let read_model = Team::proving("[{ view: model, rows: [{ cases: 7, lag: 0 }] }]");
        let (code, out, err) = telar_test(&read_model);
        assert_eq!(code, 0, "{out}{err}");

        let not_listed = Team::proving("[{ view: undeclared, rows: [{ n: 1 }] }]");
        let (code, out, _) = telar_test(&not_listed);
        assert_eq!(code, 1);
        assert!(
            out.contains("proof view undeclared is not declared"),
            "{out}"
        );
    }

    const SHOW_FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/show");

    const READ_MODEL_QUERIES: &str = r#"const any = { "~standard": { version: 1, vendor: "test", validate: (value) => ({ value }) } };
const views = [
  defineView({ name: "model-cases", summary: "Model cases", sql: "SELECT id AS \"case\", protocol, state, phase, parent FROM cases ORDER BY id", row: any, columns: { case: "id", protocol: "enum", state: "state", phase: "enum", parent: "case" }, show: ["case", "protocol", "state", "phase"] }),
  defineView({ name: "model-waiting", summary: "Model waiting", sql: "SELECT case_id AS \"case\", json_group_array(role) AS roles FROM (SELECT DISTINCT case_id, role FROM debts WHERE waiting ORDER BY case_id, role) GROUP BY case_id ORDER BY case_id", row: any, columns: { case: "id", roles: "json" }, show: ["case"] }),
  defineView({ name: "model-count", summary: "Model count", sql: "SELECT COUNT(*) AS n FROM cases", row: any, columns: { n: "id" }, show: ["n"] }),
  defineView({ name: "model-clock", summary: "Model clock", sql: "SELECT now_ms > (SELECT MAX(at_ms) FROM facts) AS ahead FROM clock", row: any, columns: { ahead: "id" }, show: ["ahead"] }),
  defineView({ name: "fact-cases", summary: "Fact cases", sql: "SELECT DISTINCT case_id AS \"case\" FROM facts WHERE case_id IS NOT NULL ORDER BY case_id", row: any, columns: { case: "id" }, show: ["case"] }),
  defineView({ name: "all-facts", summary: "All facts", sql: "SELECT * FROM facts ORDER BY seq", row: any, columns: { seq: "id", batch_id: "id", id: "fact", at_ms: "time", kind: "enum", case_id: "case", spec_version: "id", source: "enum", ref: "id", method: "enum", payload: "json" }, show: ["seq", "id", "kind", "case_id"] }),
  defineView({ name: "fact-seats", summary: "Fact seats", sql: "SELECT json_extract(payload, '$.seat_id') AS seat FROM facts WHERE kind = 'seat-bound' ORDER BY seat", row: any, columns: { seat: "id" }, show: ["seat"] }),
];"#;

    fn seeded_std_team(tag: &str) -> Team {
        let root = scratch(tag).unwrap();
        let (dir, data) = (root.join("team"), root.join("xdg-data"));
        fs::create_dir_all(dir.join("home/.config/telar/acme")).unwrap();
        let spec = fs::read_to_string(Path::new(SHOW_FIXTURES).join("show.spec.json")).unwrap();
        fs::write(
            dir.join("installation.js"),
            format!("import {{ defineInstallation, defineView }} from \"telar/spec\";\n{READ_MODEL_QUERIES}\nexport const acme = defineInstallation({{ name: \"acme\", spec: () => ({spec}), views }});\nexport const declare = acme.declare;\nexport const call = acme.call;\n"),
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
        assert_eq!(team.show_args(&["model-cases"]).1["code"], "NO_TRAIL");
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

    #[test]
    fn a_query_reads_the_engine_read_model_as_the_cases_debts_and_clock_tables() {
        let team = seeded_std_team("telar-read-model");
        let before = bytes(&team.trail());
        let out = team
            .telar()
            .args(["cases", "--all", "--flat", "--json"])
            .assert()
            .code(0);
        let doc: Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        let mut builtin = doc["rows"].as_array().cloned().unwrap();
        builtin.sort_by(|a, b| a["case"].as_str().cmp(&b["case"].as_str()));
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
        let builtin_cases: Vec<Value> = builtin.iter().map(pick).collect();
        let model_cases: Vec<Value> = model.as_array().unwrap().iter().map(pick).collect();
        assert_eq!(model_cases, builtin_cases, "{model}");

        let waiting: Vec<Value> = builtin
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

    fn seat_rows(team: &Team, seat: &str, args: &[&str]) -> Value {
        let out = team
            .telar()
            .env("TELAR_SEAT", format!("acme/{seat}"))
            .arg("query")
            .args(args)
            .arg("--json")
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
                .args(["show", "--json", "--full"])
                .output()
                .unwrap();
            let shown: Value = serde_json::from_slice(&out.stdout).unwrap();
            let rows = seat_rows(team, seat, &["model-cases"]);
            assert_eq!(
                column(&rows, "case"),
                column(&shown["cases"], "case"),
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
        assert_eq!(column(&reader(&["fact-cases"]), "case"), in_view);
        assert_eq!(
            column(&reader(&["fact-seats"]), "seat"),
            [json!("s-000001"), json!("s-000003")]
        );
        assert_query_cases_match_the_seat_view(&team);
        let unknown = team
            .telar()
            .env("TELAR_SEAT", "acme/s-000009")
            .args(["query", "model-count"])
            .assert()
            .code(1);
        let refusal = parse_refusal(&unknown.get_output().stdout);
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
    fn query_typo_suggests_near_match_and_check_enforces_sql_roles_and_examples() {
        let team = Team::new();
        let typo = team.refused("fact-countz");
        assert_eq!(typo["code"], "UNKNOWN_QUERY");
        assert!(
            typo["message"]
                .as_str()
                .unwrap()
                .contains("did you mean \"fact-count\""),
            "{typo}"
        );
        assert_eq!(typo["fix"], "telar query fact-count");

        let missing_role = Team::with_views(
            "[]",
            r#", defineView({ name: "leak", summary: "Missing role", sql: "SELECT 'x' AS id, 1 AS extra", row: any, columns: { id: "id" }, show: ["id"] })"#,
        );
        let check_out = missing_role.telar().arg("check").assert().code(1);
        let err = parse_refusal(&check_out.get_output().stdout);
        assert_eq!(err["code"], "MISSING_COLUMN_ROLE");
        assert!(err["message"].as_str().unwrap().contains("extra"), "{err}");

        let bad_example = Team::with_views(
            "[]",
            r#", defineView({ name: "bad-ex", summary: "Bad example", sql: "SELECT 'x' AS id", row: any, columns: { id: "id" }, show: ["id"], examples: ["telar query bad-ex --limit nope"] })"#,
        );
        let ex_out = bad_example.telar().arg("check").assert().code(1);
        let ex_err = parse_refusal(&ex_out.get_output().stdout);
        assert_eq!(ex_err["code"], "INVALID_VIEW");
        assert!(
            ex_err["message"].as_str().unwrap().contains("--limit"),
            "{ex_err}"
        );
    }

    #[test]
    fn telar_test_requires_binding_for_parameterized_views_and_tokenizes_quoted_examples() {
        let no_example = Team::with_views(
            "[]",
            r#", defineView({ name: "needs-arg", summary: "Missing example", args: { kind: { schema: kind } }, sql: "SELECT :kind AS id FROM no_such_table", row: any, columns: { id: "id" }, show: ["id"] })"#,
        );
        let (code, out, err) = telar_test(&no_example);
        assert_eq!(code, 1, "{out}{err}");
        assert!(out.contains("needs-arg"), "{out}{err}");

        let quoted = Team::with_views(
            "[]",
            r#", defineView({ name: "quoted-arg", summary: "Quoted example", args: { kind: { schema: kind } }, sql: "SELECT :kind AS id", row: any, columns: { id: "id" }, show: ["id"], examples: ["telar query quoted-arg \"hello world\""] })"#,
        );
        let (code, out, err) = telar_test(&quoted);
        assert_eq!(code, 0, "{out}{err}");

        let zero_row_missing = Team::with_views(
            "[]",
            r#", defineView({ name: "zero-leak", summary: "Zero rows missing role", sql: "SELECT 'x' AS id, 1 AS extra WHERE 0", row: any, columns: { id: "id" }, show: ["id"] })"#,
        );
        let (code, out, err) = telar_test(&zero_row_missing);
        assert_eq!(code, 1, "{out}{err}");
        assert!(
            out.contains("MISSING_COLUMN_ROLE") && out.contains("extra"),
            "{out}{err}"
        );
    }

    #[test]
    fn check_rejects_overflowing_since_and_flag_as_match_and_dash_fix_runs_cleanly() {
        for bad_ex in [
            "telar query probe --since 9223372036854775808d",
            "telar query probe --match --json",
            "telar query probe -x",
            "telar query probe \"\"",
        ] {
            let team = Team::with_views(
                "[]",
                &format!(
                    r#", defineView({{ name: "probe", summary: "Probe", sql: "SELECT 'x' AS id, 't' AS title, 0 AS at", row: any, columns: {{ id: "id", title: "title", at: "time" }}, show: ["id", "title", "at"], match: ["title"], examples: [{bad_ex:?}] }})"#
                ),
            );
            let out = team.telar().arg("check").assert().code(1);
            let err = parse_refusal(&out.get_output().stdout);
            assert_eq!(err["code"], "INVALID_VIEW", "{bad_ex}: {err}");
        }

        let echo = Team::with_views(
            "[]",
            r#", defineView({ name: "echo", summary: "Echo", args: { word: { schema: kind } }, sql: "SELECT :word AS id, :word AS title", row: any, columns: { id: "id", title: "title" }, show: ["id", "title"], match: ["title"], examples: ["telar query echo -- -x", "telar query echo x --match \"\" --json", "telar query echo x --limit 9007199254740992 --json"] })"#,
        );
        echo.telar().arg("check").assert().success();
        echo.telar().args(["host", "--once"]).assert().success();
        let bad_field = echo
            .telar()
            .args(["query", "--fields", "titlez", "echo", "--", "-x"])
            .assert()
            .code(1);
        let err = parse_refusal(&bad_field.get_output().stdout);
        assert_eq!(err["fix"], "telar query echo --fields title -- -x");
        let rerun = echo
            .telar()
            .args(["query", "echo", "--fields", "title", "--", "-x"])
            .assert()
            .success();
        let text = String::from_utf8(rerun.get_output().stdout.clone()).unwrap();
        assert!(text.contains("-x"), "{text}");
    }

    #[test]
    fn check_accepts_unicode_whitespace_examples_and_refuses_invalid_ones_via_rust() {
        let nel = Team::with_views(
            "[]",
            r#",
            defineView({ name: "nel", summary: "NEL whitespace", sql: "SELECT 'x' AS id", row: any, columns: { id: "id" }, show: ["id"], examples: ["telar\u0085query\u0085nel", "telar query nel\u0085--json"] }),
            defineView({ name: "nel-arg", summary: "NEL arg whitespace", args: { kind: { schema: kind } }, sql: "SELECT :kind AS id", row: any, columns: { id: "id" }, show: ["id"], examples: ["telar\u0085query\u0085nel-arg\u0085case-opened\u0085--json"] })"#,
        );
        nel.telar().arg("check").assert().success();
        let (code, out, err) = telar_test(&nel);
        assert_eq!(code, 0, "{out}{err}");

        for bad_ex in [
            "ls -la",
            "telar query bad-arg \"unclosed",
            "telar query bad-arg case-opened --unknown-flag",
            "telar query bad-arg",
            "telar query bad-arg \"\"",
        ] {
            let team = Team::with_views(
                "[]",
                &format!(
                    r#", defineView({{ name: "bad-arg", summary: "Bad arg", args: {{ kind: {{ schema: kind }} }}, sql: "SELECT :kind AS id", row: any, columns: {{ id: "id" }}, show: ["id"], examples: [{bad_ex:?}] }})"#
                ),
            );
            let out = team.telar().arg("check").assert().code(1);
            let err = parse_refusal(&out.get_output().stdout);
            assert_eq!(err["code"], "INVALID_VIEW", "{bad_ex}: {err}");
            assert!(
                err["message"]
                    .as_str()
                    .unwrap()
                    .contains("view bad-arg example"),
                "{bad_ex}: {err}"
            );
        }
    }

    fn absent_section_args_installation(spec: &str) -> String {
        format!(
            r#"import {{ defineInstallation, defineView }} from "telar/spec";
const any = {{ "~standard": {{ version: 1, vendor: "test", validate: (v) => ({{ value: v }}) }} }};
const nonEmpty = {{
  "~standard": {{
    version: 1,
    vendor: "test",
    validate: (v) => (typeof v === "string" && v.length > 0 ? {{ value: v }} : {{ issues: [{{ message: "must be non-empty" }}] }})
  }}
}};
const views = [
  defineView({{ name: "by-parent", summary: "By parent", args: {{ p: {{ schema: nonEmpty }} }}, sql: "SELECT :p AS id", row: any, columns: {{ id: "id" }}, show: ["id"] }}),
  defineView({{ name: "by-tag", summary: "By tag", args: {{ t: {{ schema: nonEmpty }} }}, sql: "SELECT :t AS id", row: any, columns: {{ id: "id" }}, show: ["id"] }}),
  defineView({{ name: "by-case", summary: "By case", args: {{ c: {{ schema: nonEmpty }} }}, sql: "SELECT :c AS id", row: any, columns: {{ id: "id" }}, show: ["id"] }}),
];
export const acme = defineInstallation({{ name: "acme", spec: () => ({spec}), views }});
export const declare = acme.declare;
export const call = acme.call;
"#
        )
    }

    fn absent_section_args_spec() -> Value {
        let sections = json!([
            { "view": "by-parent", "args": { "p": "$parent" } },
            { "view": "by-tag", "args": { "t": { "$field": "tag" } } },
            { "view": "by-case", "args": { "c": "$case" } }
        ]);
        json!({
            "format": "telar.spec/1", "name": "acme",
            "schemas": {
                "work-data": { "kind": "struct", "fields": {
                    "title": { "schema": { "kind": "string" } },
                    "tag": { "schema": { "kind": "string" }, "optional": true }
                }},
                "done": { "kind": "struct", "fields": {} }
            },
            "roles": { "lead": { "view": "all", "brief": { "work": { "fields": ["title"], "sections": sections } } } },
            "classes": {}, "checks": {}, "actions": {}, "messages": {},
            "roster": { "seating": {}, "caps": {}, "grants": {} }, "root": "work",
            "protocols": { "work": {
                "data": "work-data",
                "display": { "title": "{{title}}", "fields": ["title"], "sections": sections },
                "states": ["open", "closed"], "start": "open", "final": ["closed"], "children": [],
                "steps": [{ "name": "finish", "from": "open", "to": "closed",
                    "needs": [{ "kind": "answer", "roles": ["lead"], "shape": "done" }], "then": [] }]
            }}
        })
    }

    fn seeded_absent_section_team() -> Team {
        let root = scratch("absent-section-args").unwrap();
        let (dir, data) = (root.join("team"), root.join("xdg-data"));
        fs::create_dir_all(dir.join("home/.config/telar/acme")).unwrap();
        let spec_str = absent_section_args_spec().to_string();
        fs::write(
            dir.join("installation.js"),
            absent_section_args_installation(&spec_str),
        )
        .unwrap();
        fs::write(dir.join("spec.json"), &spec_str).unwrap();
        let scen = json!({
            "format": "telar.scenario/1", "id": "absent/root", "title": "Root without parent or tag",
            "spec": "spec.json",
            "steps": [
                { "input": { "kind": "open", "protocol": "work", "data": { "title": "Root work" }, "as": "w" } },
                { "input": { "kind": "bind-seat", "binding": "case", "case": "$w", "role": "lead", "as": "l" } }
            ]
        });
        let scen_path = dir.join("root.scenario.json");
        fs::write(&scen_path, scen.to_string()).unwrap();
        let team = Team {
            _root: root,
            dir,
            data,
        };
        team.telar()
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
        fs::create_dir_all(team.trail().parent().unwrap()).unwrap();
        write_trail(&scen_path, &team.trail(), &[]).unwrap();
        team
    }

    #[test]
    fn absent_parent_and_optional_field_sections_are_skipped_not_refused() {
        let team = seeded_absent_section_team();
        let case_out = team
            .telar()
            .args(["case", "c-000001", "--json"])
            .assert()
            .code(0);
        let case_doc: Value = serde_json::from_slice(&case_out.get_output().stdout).unwrap();
        let case_views: Vec<&str> = case_doc["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["view"].as_str().unwrap())
            .collect();
        assert_eq!(case_views, vec!["by-case"]);

        let show_out = team
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["show", "--json"])
            .assert()
            .code(0);
        let show_doc: Value = serde_json::from_slice(&show_out.get_output().stdout).unwrap();
        let show_views: Vec<&str> = show_doc["debts"][0]["sections"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["view"].as_str().unwrap())
            .collect();
        assert_eq!(show_views, vec!["by-case"]);

        let full_out = team
            .telar()
            .env("TELAR_SEAT", "acme/s-000001")
            .args(["show", "--full", "--json"])
            .assert()
            .code(0);
        let full_doc: Value = serde_json::from_slice(&full_out.get_output().stdout).unwrap();
        assert_eq!(show_doc["debts"], full_doc["debts"]);
        assert_eq!(show_doc["unread"], full_doc["unread"]);
        assert_eq!(show_doc["waiting"], full_doc["waiting"]);
    }

    const LEGACY_INSTALLATION: &str = r#"import { defineInstallation, defineQuery } from "telar/spec";
import { judgmentAccuracy } from "telar/std";

const legacyList = defineQuery({
  name: "legacy-list",
  sql: "SELECT 'c-000001' AS id, 2 AS total, json_array('a', 'b') AS tags",
  row: {
    "~standard": {
      version: 1,
      vendor: "test",
      validate: (raw) => ({
        value: { id: raw.id, total: raw.total, tags: JSON.parse(raw.tags) },
      }),
    },
  },
});

export const acme = defineInstallation({
  name: "acme",
  spec: () => (__SPEC__),
  queries: [legacyList, judgmentAccuracy],
  test: () => [
    {
      scenario: __SCENARIO__,
      proofs: [
        { query: legacyList, rows: [{ id: "c-000001", total: 2, tags: ["a", "b"] }] },
        {
          query: judgmentAccuracy,
          rows: [
            { question: "release-ready", questionVersion: "1", rung: 0, labelled: 1, correct: 0, unlabelled: 1, accuracy: 0 },
            { question: "release-ready", questionVersion: "1", rung: 1, labelled: 1, correct: 1, unlabelled: 0, accuracy: 1 },
          ],
        },
      ],
    },
  ],
});
export const declare = acme.declare;
export const call = acme.call;
"#;

    #[test]
    fn deprecated_queries_pass_check_test_and_render_with_fallback_columns() {
        let root = scratch("telar-legacy-query").unwrap();
        let (dir, data) = (root.join("team"), root.join("xdg-data"));
        fs::create_dir_all(dir.join("home")).unwrap();
        let scenario: Value = serde_json::from_str(&fs::read_to_string(SCENARIO).unwrap()).unwrap();
        let module = LEGACY_INSTALLATION
            .replace("__SPEC__", &scenario["spec"].to_string())
            .replace("__SCENARIO__", &scenario.to_string());
        fs::write(dir.join("installation.js"), module).unwrap();
        let team = Team {
            dir,
            data,
            _root: root,
        };
        team.telar()
            .args(["init", "./installation.js"])
            .assert()
            .code(0);
        team.telar().arg("check").assert().code(0);
        let test_out = team.telar().arg("test").output().unwrap();
        assert_eq!(test_out.status.code(), Some(0));
        let test_stdout = String::from_utf8_lossy(&test_out.stdout);
        assert!(test_stdout.contains("PROVED test 0"));
        assert!(test_stdout.contains("legacy-list"));

        fs::create_dir_all(team.trail().parent().unwrap()).unwrap();
        write_trail(Path::new(SCENARIO), &team.trail(), &[]).unwrap();
        let (code, doc) = team.show("legacy-list");
        assert_eq!(code, 0);
        assert_eq!(doc["columns"]["id"], "text");
        assert_eq!(doc["columns"]["total"], "text");
        assert_eq!(doc["columns"]["tags"], "json");
        assert_eq!(doc["show"], json!(["id", "total"]));

        let rendered_out = team
            .telar()
            .args(["query", "legacy-list"])
            .output()
            .unwrap();
        assert_eq!(rendered_out.status.code(), Some(0));
        let rendered = String::from_utf8_lossy(&rendered_out.stdout);
        assert!(
            rendered.contains("c-000001"),
            "expected row value in text:\n{rendered}"
        );
        assert!(
            rendered.contains("tags (json-only)"),
            "expected json column in footer:\n{rendered}"
        );
    }
}
