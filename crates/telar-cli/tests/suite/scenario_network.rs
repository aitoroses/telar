#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use std::fs;
    use std::path::Path;
    use telar_scratch::scratch;

    const INSTALLATION: &str = r#"
import { defineInstallation, defineObserver, type StandardSchema } from "telar/spec";
import { githubChecksObserver, httpStatusObserver } from "telar/std";

const ghGrant = () => ({
  "telar.std": { network: [{ scheme: "https", authority: "api.github.com", methods: ["GET"], pathPrefixes: ["/repos/"] }] },
});
const httpGrant = (secrets?: readonly string[]) => ({
  "telar.std": { network: [{ scheme: "https", authority: "api.acme.example", methods: ["GET"], pathPrefixes: ["/health"], ...(secrets ? { secrets } : {}) }] },
});

const makeSpec = (checkDecl: Record<string, unknown>, grants: Record<string, unknown>) => ({
  format: "telar.spec/1", name: "ci-demo",  schemas: {
    empty: { kind: "struct", fields: {} },
    change: { kind: "struct", fields: { repo: { schema: { kind: "string", nonEmpty: true } }, head: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: { ops: { authorizedRoles: ["lead"], requires: [], admitsImpossible: false } },
  roles: { lead: { view: "all" } },
  checks: { "ci.green": checkDecl }, actions: {}, messages: {}, root: "ship",
  protocols: { ship: {
    states: ["open", "done"], start: "open", final: ["done"], data: "change", children: [],
    steps: [{ name: "merge", from: "open", to: "done", then: [], needs: [
      { kind: "answer", roles: ["lead"], shape: "empty" },
      { kind: "check", check: "ci.green", args: { repo: { $field: "repo" }, head: { $field: "head" } } },
    ] }],
  } },
  roster: { seating: {}, caps: {}, grants, bindings: { lead: { by: "all" } } },
});

const ghCheck = () => ({
  input: "change", guide: "Wait for CI on {{repo}}@{{head}}",
  observe: { observer: "telar.std/observe/github-checks/1", params: {
    repo: { $check: "repo" }, head: { $check: "head" },
    byRepo: { api: { owner: "acme", name: "api", required: ["build", "test"] } },
  } },
});
const httpCheck = (secretRef?: string) => ({
  input: "change",
  observe: { observer: "telar.std/observe/http-status/1", params: { url: "https://api.acme.example/health", expectStatus: 200, versionField: "sha", head: { $check: "head" }, ...(secretRef ? { secretRef } : {}) } },
});
const ghNet = (runs: unknown[]) => [
  { method: "GET", path: "/repos/acme/api/commits/abc1234/check-runs", status: 200, body: { check_runs: runs } },
  { method: "GET", path: "/repos/acme/api/commits/abc1234/status", status: 200, body: { statuses: [] } },
];
const greenRuns = [
  { id: 101, name: "build", status: "completed", conclusion: "success", html_url: "https://github.com/acme/api/runs/101", started_at: "2026-11-30T10:00:00Z", completed_at: "2026-11-30T10:00:40Z" },
  { id: 102, name: "test", status: "completed", conclusion: "success", html_url: "https://github.com/acme/api/runs/102", started_at: "2026-11-30T10:00:05Z", completed_at: "2026-11-30T10:01:30Z" },
];
const bindLead = { input: { kind: "bind-seat", binding: "all", role: "lead", as: "lead" } };
const openCase = { kind: "open", protocol: "ship", data: { repo: "api", head: "abc1234" }, as: "c" };
const scen = (id: string, spec: unknown, network: unknown[], steps: unknown[]) => ({ format: "telar.scenario/1", id, title: id, spec, world: { network }, steps });

const greenScenario = scen("network/github-green", makeSpec(ghCheck(), ghGrant()), ghNet(greenRuns), [
  bindLead,
  { input: openCase, expect: { trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: true, evidence: {
    durationMs: 90000,
    refs: [
      { kind: "check-run", id: "101", url: "https://github.com/acme/api/runs/101" },
      { kind: "check-run", id: "102", url: "https://github.com/acme/api/runs/102" },
    ],
  } }] } } },
  { input: { kind: "answer", case: "$c", seat: "$lead", payload: {} }, expect: { states: { $c: "done" } } },
]);

const httpNet = [
  { scheme: "https", authority: "api.acme.example", method: "GET", path: "/health", status: 200, body: { sha: "abc1234" } },
];
const httpScenario = scen("network/http-seen", makeSpec(httpCheck(), httpGrant()), httpNet, [
  { input: openCase, expect: { trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: true, evidence: {
    status: 200, refs: [{ kind: "http", url: "https://api.acme.example/health" }],
  } }] } } },
]);

const failScenario = scen("network/github-fail", makeSpec(ghCheck(), ghGrant()), ghNet([
  { name: "build", status: "completed", conclusion: "success" },
  { name: "test", status: "completed", conclusion: "failure" },
]), [
  bindLead,
  { input: openCase, expect: { trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: false }] } } },
  { input: { kind: "answer", case: "$c", seat: "$lead", payload: {} }, expect: { result: { ok: false }, states: { $c: "open" } } },
]);

const pendingScenario = scen("network/github-pending", makeSpec(ghCheck(), ghGrant()), ghNet([
  { name: "build", status: "completed", conclusion: "success" },
  { name: "test", status: "in_progress", conclusion: null },
]), [{ input: openCase, expect: { states: { $c: "open" }, trail: { scope: "step", absent: [{ kind: "check-observed" }] } } }]);

const noGrant = scen("network/no-grant", makeSpec(ghCheck(), {}), ghNet(greenRuns), [{ input: openCase }]);
const noSecret = scen("network/no-secret-grant", makeSpec(httpCheck("env:PROBE_KEY"), httpGrant()), httpNet, [{ input: openCase }]);
const withSecret = scen("network/secret-granted", makeSpec(httpCheck("env:PROBE_KEY"), httpGrant(["env:PROBE_KEY"])), httpNet, [
  { input: openCase, expect: { trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: true }] } } },
]);

const anyParams: StandardSchema<Record<string, unknown>> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => ({ value: (raw ?? {}) as Record<string, unknown> }) } };
const caught = (id: `${string}/observe/${string}/${number}`, after: () => { ok: boolean }) => defineObserver({ id, params: anyParams, observe: (_req, powers) => {
  try { powers.network({ url: "https://api.github.com/repos/acme/api/commits/abc1234/status" }); } catch { return after(); }
  return { ok: false };
} });
const caughtAnswer = caught("acme/observe/caught-answer/1", () => ({ ok: true }));
const caughtThrow = caught("acme/observe/caught-throw/1", () => { throw new Error("unrelated boom"); });
const caughtCheck = (observer: string) => ({ input: "change", observe: { observer, params: {} } });
const caughtAnswerScenario = scen("network/caught-answer", makeSpec(caughtCheck("acme/observe/caught-answer/1"), ghGrant()), ghNet(greenRuns), [
  { input: openCase, expect: { trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: true }] } } },
]);
const caughtThrowScenario = scen("network/caught-throw", makeSpec(caughtCheck("acme/observe/caught-throw/1"), ghGrant()), ghNet(greenRuns), [{ input: openCase }]);

export const demo = defineInstallation({
  name: "demo",
  capabilities: ["network"],
  observers: [githubChecksObserver, httpStatusObserver, caughtAnswer, caughtThrow],
  admit: () => [],
  spec: () => makeSpec(ghCheck(), ghGrant()) as never,
  pack: () => [greenScenario] as never,
  test: () => [
    { scenario: greenScenario },
    { scenario: httpScenario },
    { scenario: failScenario },
    { scenario: pendingScenario },
    { scenario: noGrant, failsWith: "GRANT_REFUSED" },
    { scenario: noSecret, failsWith: "SECRET_NOT_GRANTED" },
    { scenario: withSecret },
    { scenario: caughtAnswerScenario },
    { scenario: caughtThrowScenario, failsWith: "unrelated boom" },
  ] as never,
});

export const { declare, call } = demo;
"#;

    fn telar(dir: &Path) -> Command {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
        cmd.current_dir(dir)
            .env("PATH", "/usr/bin:/bin")
            .env("XDG_CONFIG_HOME", dir.join(".xdg-config"))
            .env("XDG_DATA_HOME", dir.join(".xdg-data"))
            .env("XDG_STATE_HOME", dir.join(".xdg-state"));
        cmd
    }

    #[test]
    fn world_network_runs_ts_std_observers_in_check_test_and_explore() {
        let dir = scratch("scenario-world-network").unwrap();
        fs::write(dir.join("installation.ts"), INSTALLATION).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        telar(&dir)
            .arg("check")
            .assert()
            .success()
            .stdout(contains("CHECKED demo (1 scenarios, replay ok"));
        telar(&dir)
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (network/github-green"))
            .stdout(contains("PASSED test 1 (network/http-seen"))
            .stdout(contains("PASSED test 2 (network/github-fail"))
            .stdout(contains("PASSED test 3 (network/github-pending"))
            .stdout(contains(
                "HELD test 4 (network/no-grant): fails with \"GRANT_REFUSED\"",
            ))
            .stdout(contains(
                "HELD test 5 (network/no-secret-grant): fails with \"SECRET_NOT_GRANTED\"",
            ))
            .stdout(contains("PASSED test 6 (network/secret-granted"))
            .stdout(contains("PASSED test 7 (network/caught-answer"))
            .stdout(contains(
                "HELD test 8 (network/caught-throw): fails with \"unrelated boom\"",
            ))
            .stdout(contains("TESTED demo (9 scenarios, 0 trail proofs)"));
        telar(&dir)
            .args(["explore", "--depth", "1"])
            .assert()
            .success();
    }

    #[test]
    fn world_network_refuses_ungranted_origin_and_ungranted_secret() {
        let dir = scratch("scenario-world-network-grants").unwrap();
        let raw_failures = INSTALLATION
            .replace(
                r#"{ scenario: noGrant, failsWith: "GRANT_REFUSED" },"#,
                "{ scenario: noGrant },",
            )
            .replace(
                r#"{ scenario: noSecret, failsWith: "SECRET_NOT_GRANTED" },"#,
                "{ scenario: noSecret },",
            )
            .replace(
                r#"{ scenario: caughtThrowScenario, failsWith: "unrelated boom" },"#,
                "{ scenario: caughtThrowScenario },",
            );
        fs::write(dir.join("installation.ts"), raw_failures).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let out = telar(&dir).arg("test").assert().code(1);
        let stderr = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
        let (_, caught) = stderr
            .split_once("FAILED test 8 (network/caught-throw):")
            .unwrap();
        assert!(
            caught.contains("world.ci.green: HANDLER_ERROR: unrelated boom")
                && !caught.contains("GRANT_REFUSED"),
            "{stderr}"
        );
        out.stderr(contains("FAILED test 4 (network/no-grant):"))
            .stderr(contains("world.network.ci.green: GRANT_REFUSED"))
            .stderr(contains("FAILED test 5 (network/no-secret-grant):"))
            .stderr(contains("world.network.ci.green: SECRET_NOT_GRANTED"));
    }

    #[test]
    fn world_network_refuses_when_network_capability_is_omitted() {
        let dir = scratch("scenario-world-network-no-cap").unwrap();
        let no_cap = INSTALLATION.replace(r#"capabilities: ["network"],"#, "capabilities: [],");
        fs::write(dir.join("installation.ts"), no_cap).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        telar(&dir)
            .arg("check")
            .assert()
            .code(1)
            .stderr(contains("GRANT_REFUSED"));
    }
}
