#[cfg(test)]
mod tests {
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use predicates::str::contains;
    use std::fs;
    use std::path::Path;
    use telar_js::DEFAULT_MEMORY_BYTES;
    use telar_scratch::{Scratch, scratch};

    const INSTALLATION: &str = r#"
const spec = {
  format: "telar.spec/1",
  name: "demo",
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
    { input: { kind: "bind-seat", binding: "case", case: "$c", role: "lead", as: "lead" } },
    { input: { kind: "answer", case: "$c", seat: "$lead", payload: { text: "ok" } }, expect: { states: { $c: end } } },
  ],
});
const tests = [
  { scenario: scenario("demo/go", "done"), proofs: [{ query: "opened", sql: "SELECT kind, case_id FROM facts WHERE kind = 'case-opened'", params: {}, rows: [{ kind: "case-opened", case_id: "c-000001" }] }, { query: "real-is-a-number", sql: "SELECT 1.0 AS whole, 0.5 AS half", params: {}, rows: [{ whole: 1, half: 0.5 }] }] },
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
  if (frame.point === "install:query-rows") return answer(frame.args.rows);
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;

    fn telar(path: &Path) -> Command {
        let mut cmd = Command::cargo_bin("telar").unwrap();
        cmd.current_dir(path)
            .env("PATH", "")
            .env("XDG_CONFIG_HOME", path.join(".xdg-config"))
            .env("XDG_DATA_HOME", path.join(".xdg-data"))
            .env("XDG_STATE_HOME", path.join(".xdg-state"))
            .env(
                "XDG_CACHE_HOME",
                shared_cache_dir(path.join(".xdg-state")).with_file_name("xdg-cache"),
            );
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

    const COST: &str = r#"
const report = (model, work) => ({ ref: "t-1", state: "idle", holder: { runner: "fake", model }, work });
const done = (id, usd) => ({ id, startedAt: "2026-11-30T10:00:00.000Z", endedAt: "2026-11-30T10:00:05.000Z", ...(usd === undefined ? {} : { evidence: { readings: { usd } } }) });
const cost = {
  format: "telar.scenario/1",
  id: "demo/cost",
  title: "usd per outcome from a fake runner",
  spec,
  steps: [
    { input: { kind: "open", protocol: "p", data: { text: "a" }, as: "a" } },
    { input: { kind: "open", protocol: "p", data: { text: "b" }, as: "b" } },
    { input: { kind: "bind-seat", binding: "case", case: "$a", role: "lead", as: "sa" } },
    { input: { kind: "bind-seat", binding: "case", case: "$b", role: "lead", as: "sb" } },
    { input: { kind: "runner-report", seat: "$sa", report: report("sonnet", [done("w-1", 0.25)]) } },
    { input: { kind: "runner-report", seat: "$sa", report: report("sonnet", [done("w-1", 0.25)]) }, expect: { trail: { scope: "step", absent: [{ kind: "work-recorded" }] } } },
    { input: { kind: "runner-report", seat: "$sa", report: report("opus", [done("w-1", 0.25), done("w-2", 1.5)]) } },
    { input: { kind: "runner-report", seat: "$sb", report: report("sonnet", [done("w-1", 0.5), done("w-3")]) } },
  ],
};
const usd = "SELECT json_extract(s.payload, '$.binding.case_id') AS outcome, json_extract(s.payload, '$.holder.model') AS model, SUM(json_extract(w.payload, '$.evidence.readings.usd')) AS usd, COUNT(*) AS works FROM facts w JOIN facts s ON s.seq = (SELECT MAX(b.seq) FROM facts b WHERE b.kind = 'seat-bound' AND b.seq <= w.seq AND json_extract(b.payload, '$.seat_id') = json_extract(w.payload, '$.seat_id')) WHERE w.kind = 'work-recorded' GROUP BY 1, 2 ORDER BY 1, 2";
const tests = [{ scenario: cost, proofs: [{ query: "usd-per-outcome", sql: usd, params: {}, rows: [
  { outcome: "c-000001", model: "opus", usd: 1.5, works: 1 },
  { outcome: "c-000001", model: "sonnet", usd: 0.25, works: 1 },
  { outcome: "c-000002", model: "sonnet", usd: 0.5, works: 2 },
] }] }];
"#;

    #[test]
    fn a_fake_runner_scenario_proves_usd_per_outcome_and_records_work_once() {
        let (head, rest) = INSTALLATION.split_once("const tests = [").unwrap();
        let (_, tail) = rest.split_once("export const demo").unwrap();
        let module = format!("{head}{COST}export const demo{tail}");
        let dir = installed("test-cost", &module);
        telar(&dir)
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (demo/cost, 8 steps, replay ok)"))
            .stdout(contains("PROVED test 0 (demo/cost): usd-per-outcome"));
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
            .stdout(contains("NO_TESTS"));
        telar(&dir)
            .args(["test", "--trail"])
            .assert()
            .code(2)
            .stdout(contains("Usage: telar test"));
    }

    fn with_tests(name: &str, tests: &str) -> Scratch {
        let (head, rest) = INSTALLATION.split_once("const tests = [").unwrap();
        let (_, tail) = rest.split_once("export const demo").unwrap();
        installed(
            name,
            &format!("{head}const tests = [{tests}];\nexport const demo{tail}"),
        )
    }

    const STUCK: &str = r#"failsWith: "expected state start, got done""#;

    #[test]
    fn a_test_that_must_fail_holds_only_when_it_fails_with_its_text() {
        let dir = with_tests(
            "test-must-fail",
            &format!(
                r#"{{ scenario: scenario("demo/held", "start"), {STUCK} }},
                   {{ scenario: scenario("demo/passes", "done"), {STUCK} }},
                   {{ scenario: {{ ...scenario("demo/invalid", "start"), steps: [{{ input: {{ kind: "open", protocol: "nope", data: {{}}, as: "c" }} }}] }}, {STUCK} }}"#
            ),
        );
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stdout(contains(
                r#"HELD test 0 (demo/held): fails with "expected state start, got done""#,
            ))
            .stderr(contains(
                r#"FAILED test 1 (demo/passes): must fail with "expected state start, got done" and passed"#,
            ))
            .stderr(contains(
                r#"FAILED test 2 (demo/invalid): must fail with "expected state start, got done" and failed otherwise:"#,
            ))
            .stderr(contains("INVALID test 2:"))
            .stdout(contains("FAILED demo (3 scenarios, 0 trail proofs)"));
    }

    #[test]
    fn a_held_mutant_alone_passes_the_run_and_explore_skips_it() {
        let dir = with_tests(
            "test-held-only",
            &format!(
                r#"{{ scenario: scenario("demo/go", "done") }}, {{ scenario: scenario("demo/held", "start"), {STUCK} }}"#
            ),
        );
        telar(&dir)
            .arg("test")
            .assert()
            .success()
            .stdout(contains("HELD test 1 (demo/held)"))
            .stdout(contains("TESTED demo (2 scenarios, 0 trail proofs)"));
        telar(&dir)
            .args(["explore", "--depth", "2"])
            .assert()
            .stdout(contains("SKIPPED test 1 (demo/held): must fail"));
    }

    #[test]
    fn a_test_that_must_fail_refuses_proofs_and_an_empty_text() {
        let dir = with_tests(
            "test-must-fail-refusals",
            r#"{ scenario: scenario("demo/empty", "start"), failsWith: "" },
               { scenario: scenario("demo/proved", "start"), failsWith: "expected state", proofs: [{ query: "p", sql: "SELECT 1 AS one", params: {}, rows: [{ one: 1 }] }] }"#,
        );
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stderr(contains(
                "FAILED test 0 (demo/empty): failsWith must name the text the test fails with",
            ))
            .stderr(contains(
                "FAILED test 1 (demo/proved): a test that must fail takes no proofs",
            ));
    }

    const STREAM_ITEM_BYTES: usize = 256 * 1024;
    const STREAM_PACK_COUNT: usize = DEFAULT_MEMORY_BYTES
        .div_ceil(STREAM_ITEM_BYTES)
        .saturating_add(16);

    #[derive(Clone, Copy)]
    enum TestDelivery {
        Stream,
        SingleShot,
    }

    const LARGE_STREAM_INSTALLATION: &str = r#"
import {
  answer,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";
import { scenario } from "telar/scenario";

const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const ans = contract("ans", { text: t.string({ nonEmpty: true, description: "g".repeat(__ITEM_BYTES__) }) });
const pData = fields({ text: t.string({ nonEmpty: true }) });
const p = protocol("p", {
  data: pData,
  states: ["start", "done"],
  start: "start",
  final: ["done"],
  steps: [
    step("go", {
      from: "start",
      to: "done",
      needs: [answer(lead, ans)],
      then: [],
    }),
  ],
});

const inst = defineInstallation({
  name: "big",
  spec: ({ name }) =>
    installation({
      name,
      roles: [lead],
      classes: [ops],
      root: p,
      protocols: [p],
      roster: { seating: {}, caps: {}, grants: {} },
    }),
  test: function* (_cfg, spec) {
    for (let i = 0; i < __COUNT__; i += 1) {
      yield {
        scenario: scenario({ id: `big/s-${i}`, title: `s-${i}`, spec })
          .open("$c", { protocol: p, data: { text: "hi" } })
          .bindSeat("$lead", { binding: "case", role: lead, case: "$c" })
          .answer({ case: "$c", seat: "$lead", payload: { text: "ok" }, expect: { states: { $c: "done" } } })
          .build(),
      };
    }
  },
});

export const big = inst;
export const declare = inst.declare;
__CALL_EXPORT__
"#;

    fn stream_installation(item_bytes: usize, count: usize, delivery: TestDelivery) -> String {
        let call_export = match delivery {
            TestDelivery::Stream => "export const call = inst.call;",
            TestDelivery::SingleShot => {
                r#"export const call = (frame) => frame.point === "install:test" ? inst.call({ ...frame, args: { config: frame.args.config } }) : inst.call(frame);"#
            }
        };
        LARGE_STREAM_INSTALLATION
            .replace("__ITEM_BYTES__", &item_bytes.to_string())
            .replace("__COUNT__", &count.to_string())
            .replace("__CALL_EXPORT__", call_export)
    }

    #[test]
    fn streaming_pack_above_quickjs_limit_passes_telar_test() {
        assert!(
            STREAM_PACK_COUNT.saturating_mul(STREAM_ITEM_BYTES) > DEFAULT_MEMORY_BYTES,
            "pack must exceed DEFAULT_MEMORY_BYTES={DEFAULT_MEMORY_BYTES}"
        );
        let single_shot = stream_installation(
            STREAM_ITEM_BYTES,
            STREAM_PACK_COUNT,
            TestDelivery::SingleShot,
        );
        let single_dir = installed("test-large-single-shot", &single_shot);
        telar(&single_dir)
            .arg("test")
            .assert()
            .code(1)
            .stdout(contains("TEST_FAILED"))
            .stdout(contains("out of memory"));

        let streamed =
            stream_installation(STREAM_ITEM_BYTES, STREAM_PACK_COUNT, TestDelivery::Stream);
        let dir = installed("test-large-stream", &streamed);
        let last = STREAM_PACK_COUNT.saturating_sub(1);
        telar(&dir)
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (big/s-0, 3 steps, replay ok)"))
            .stdout(contains(format!(
                "PASSED test {last} (big/s-{last}, 3 steps, replay ok)"
            )))
            .stdout(contains(format!(
                "TESTED big ({STREAM_PACK_COUNT} scenarios, 0 trail proofs)"
            )));
    }

    #[test]
    fn empty_streaming_pack_returns_no_tests() {
        let module = stream_installation(STREAM_ITEM_BYTES, 0, TestDelivery::Stream);
        let dir = installed("test-empty-stream", &module);
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stdout(contains("NO_TESTS"));
    }

    #[test]
    fn explore_works_on_a_streaming_pack() {
        let module = stream_installation(16, 2, TestDelivery::Stream);
        let dir = installed("test-explore-stream", &module);
        telar(&dir)
            .args(["explore", "--depth", "2"])
            .assert()
            .success()
            .stdout(contains(r#""scenario":"big/s-0""#))
            .stdout(contains(r#""scenario":"big/s-1""#));
    }

    #[test]
    fn malformed_stream_replies_are_refused() {
        let cases = [
            (
                "both-done-and-test",
                "return answer({ done: true, test: tests[0] })",
            ),
            ("missing-test", "return answer({ done: false })"),
            ("unknown-field", "return answer({ done: true, extra: 1 })"),
            ("primitive-reply", "return answer(42)"),
        ];
        for (label, replacement) in cases {
            let module = INSTALLATION.replace("return answer(tests)", replacement);
            let dir = installed(label, &module);
            telar(&dir)
                .arg("test")
                .assert()
                .code(1)
                .stdout(contains("TEST_FAILED"));
        }
    }
}
