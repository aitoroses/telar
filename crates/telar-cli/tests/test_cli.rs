#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use std::fs;
    use std::path::Path;
    use telar_scratch::{Scratch, scratch};

    const INSTALLATION: &str = r#"
const spec = {
  format: "telar.spec/1",
  name: "demo",
  governedBy: "ops",
  schemas: { ans: { kind: "struct", fields: { text: { schema: { kind: "string", nonEmpty: true } } } } },
  classes: { ops: { authorizedRoles: ["lead"], requires: [], admitsImpossible: false } },
  roles: { lead: { view: "all" } },
  checks: {},
  actions: {},
  messages: {},
  root: "p",
  protocols: {
    p: {
      states: ["start", "done"],
      start: "start",
      final: ["done"],
      data: "ans",
      openData: "ans",
      children: [],
      steps: [{ name: "go", from: "start", to: "done", needs: [{ kind: "answer", roles: ["lead"], shape: "ans" }], then: [] }],
    },
  },
  roster: { seating: {}, caps: {}, grants: {} },
};
const scenario = (id, end) => ({
  format: "telar.scenario/1",
  id,
  title: id,
  spec,
  steps: [
    { input: { kind: "open", protocol: "p", data: { text: "hi" }, as: "c" } },
    { input: { kind: "bind-seat", binding: "all", role: "lead", as: "lead" } },
    { input: { kind: "answer", case: "$c", seat: "$lead", payload: { text: "ok" } }, expect: { states: { $c: end } } },
  ],
});
const tests = [
  { scenario: scenario("demo/go", "done"), proofs: [{ name: "opened", sql: "SELECT kind, case_id FROM facts WHERE kind = 'case-opened'", rows: [{ kind: "case-opened", case_id: "c-000001" }] }, { name: "real-is-a-number", sql: "SELECT 1.0 AS whole, 0.5 AS half", rows: [{ whole: 1, half: 0.5 }] }] },
  { scenario: scenario("demo/again", "done") },
];
export const demo = { config: (settings) => settings };
export const declare = { type: "declare", v: 1, name: "demo", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer(tests);
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;

    fn telar(path: &Path) -> Command {
        let mut cmd = Command::cargo_bin("telar").unwrap();
        cmd.current_dir(path).env("PATH", "");
        cmd
    }

    fn installed(name: &str, module: &str) -> Scratch {
        let dir = scratch(name).unwrap();
        fs::write(dir.join("installation.mjs"), module).unwrap();
        telar(&dir)
            .args(["init", "./installation.mjs"])
            .assert()
            .success();
        dir
    }

    #[test]
    fn test_runs_every_scenario_and_proves_its_trail() {
        let dir = installed("test-pass", INSTALLATION);
        telar(&dir)
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (demo/go, 3 steps, replay ok)"))
            .stdout(contains("PASSED test 1 (demo/again, 3 steps, replay ok)"))
            .stdout(contains("PROVED test 0 (demo/go): opened"))
            .stdout(contains("PROVED test 0 (demo/go): real-is-a-number"))
            .stdout(contains("TESTED demo (2 scenarios, 2 trail proofs)"));
    }

    #[test]
    fn test_fails_when_proof_rows_differ() {
        let module = INSTALLATION.replace(r#"case_id: "c-000001""#, r#"case_id: "c-000009""#);
        let dir = installed("test-proof-fails", &module);
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stderr(contains(
                "FAILED test 0 (demo/go): proof opened: rows differ",
            ))
            .stderr(contains(r#""case_id":"c-000001""#))
            .stdout(contains("FAILED demo (2 scenarios, 2 trail proofs)"));
    }

    #[test]
    fn test_fails_when_a_scenario_fails() {
        let module = INSTALLATION.replace(
            r#"scenario("demo/again", "done")"#,
            r#"scenario("demo/again", "start")"#,
        );
        let dir = installed("test-scenario-fails", &module);
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stderr(contains("FAILED test 1 (demo/again):"))
            .stdout(contains("PASSED test 0 (demo/go"));
    }

    #[test]
    fn test_refuses_a_proof_that_writes() {
        let module = INSTALLATION.replace(
            "SELECT kind, case_id FROM facts WHERE kind = 'case-opened'",
            "DELETE FROM spec_artifacts",
        );
        let dir = installed("test-proof-writes", &module);
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stderr(contains("proof opened: "))
            .stderr(contains("readonly"));
    }

    #[test]
    fn test_refuses_an_installation_without_tests_and_takes_no_arguments() {
        let module = INSTALLATION.replace("return answer(tests)", "return answer([])");
        let dir = installed("test-none", &module);
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stderr(contains("NO_TESTS"));
        telar(&dir)
            .args(["test", "--trail"])
            .assert()
            .code(1)
            .stderr(contains("usage: telar test"));
    }
}
