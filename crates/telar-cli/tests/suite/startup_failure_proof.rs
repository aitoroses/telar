#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use rusqlite::Connection;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use telar_scratch::{Scratch, scratch};

    const HEAD: &str = "c7da5640c7da5640c7da5640c7da5640c7da5640";
    const RUN_ID: &str = "47900304773";
    const RUN_URL: &str = "https://github.com/acme/api/actions/runs/47900304773";
    const RUN2_ID: &str = "47900912345";
    const RUN2_URL: &str = "https://github.com/acme/api/actions/runs/47900912345";

    const SCENARIOS: &str = r#"
import { defineInstallation, type StandardSchema } from "telar/spec";
import { githubChecksObserver } from "telar/std";

const HEAD = "__HEAD__";
const grant = () => ({
  "telar.std": { network: [{ scheme: "https", authority: "api.github.com", methods: ["GET"], pathPrefixes: ["/repos/"] }] },
});

const makeSpec = (checkParams: Record<string, unknown>) => ({
  format: "telar.spec/1", name: "startup-proof",
  schemas: {
    change: { kind: "struct", fields: { repo: { schema: { kind: "string", nonEmpty: true } }, head: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: { ops: { authorizedRoles: ["lead"], requires: [], admitsImpossible: false } },
  roles: { lead: { view: "all" } },
  checks: { "ci.green": {
    input: "change", guide: "Wait for CI on {{repo}}@{{head}}",
    observe: { observer: "telar.std/observe/github-checks/1", params: {
      repo: { $check: "repo" }, head: { $check: "head" },
      byRepo: { api: { owner: "acme", name: "api", required: ["build"] } },
      ...checkParams,
    } },
  } },
  actions: {}, messages: {}, root: "ship",
  protocols: { ship: {
    states: ["merging", "ci-failed", "done"], start: "merging", final: ["done", "ci-failed"], data: "change", children: [],
    steps: [
      { name: "ci-green", from: "merging", to: "done", then: [], needs: [
        { kind: "check", check: "ci.green", args: { repo: { $field: "repo" }, head: { $field: "head" } } },
      ] },
      { name: "ci-failed", from: "merging", to: "ci-failed", then: [], needs: [
        { kind: "check", check: "ci.green", args: { repo: { $field: "repo" }, head: { $field: "head" } }, expect: false },
      ] },
    ],
  } },
  roster: { seating: {}, caps: {}, grants: grant(), bindings: { lead: { by: "all" } } },
});

const net = (checkRuns: unknown[], workflowRuns: unknown[]) => [
  { method: "GET", path: `/repos/acme/api/commits/${HEAD}/check-runs`, status: 200, body: { check_runs: checkRuns } },
  { method: "GET", path: `/repos/acme/api/commits/${HEAD}/status`, status: 200, body: { statuses: [] } },
  { method: "GET", path: "/repos/acme/api/actions/runs", status: 200, body: { total_count: workflowRuns.length, workflow_runs: workflowRuns } },
];
const workflowRun = (conclusion: string | null, status: string, id = __RUN_ID__, url = "__RUN_URL__") => ({
  id, name: "ci", path: ".github/workflows/ci.yml", event: "pull_request", workflow_id: 7,
  head_sha: HEAD, run_attempt: 1, status, conclusion,
  html_url: url, url: `https://api.github.com/repos/acme/api/actions/runs/${id}`,
});
const greenBuild = { id: 101, name: "build", status: "completed", conclusion: "success", html_url: "https://github.com/acme/api/runs/101", started_at: "2026-12-07T19:00:00Z", completed_at: "2026-12-07T19:01:00Z" };
const openCase = { kind: "open", protocol: "ship", data: { repo: "api", head: HEAD }, as: "c" };
const scen = (id: string, spec: unknown, network: unknown[], steps: unknown[]) => ({ format: "telar.scenario/1", id, title: id, spec, world: { network }, steps });

const startupFailed = scen("proof/startup-failure-moves-to-ci-failed", makeSpec({}), net([], [workflowRun("startup_failure", "completed")]), [
  { input: openCase, expect: { states: { $c: "ci-failed" }, trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: false }] } } },
]);

const neverStartedStaysPending = scen("proof/queued-run-stays-merging", makeSpec({}), net([], [workflowRun(null, "queued")]), [
  { input: openCase, expect: { states: { $c: "merging" }, trail: { scope: "step", absent: [{ kind: "check-observed" }] } } },
]);

const greenUnchanged = scen("proof/green-run-and-checks-unchanged", makeSpec({}), net([greenBuild], [workflowRun("success", "completed")]), [
  { input: openCase, expect: { states: { $c: "done" }, trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: true }] } } },
]);

const declaredRestartIsNotAFailure = scen("proof/declared-restart-is-not-yet-a-failure", makeSpec({ startupRetries: 1 }), net([], [workflowRun("startup_failure", "completed")]), [
  { input: openCase, expect: { states: { $c: "merging" }, trail: { scope: "step", absent: [{ kind: "check-observed", ok: false }] } } },
]);

const secondFailureFails = scen("proof/second-startup-failure-fails-ci-with-retries-1", makeSpec({ startupRetries: 1 }), net([], [workflowRun("startup_failure", "completed"), workflowRun("startup_failure", "completed", __RUN2_ID__, "__RUN2_URL__")]), [
  { input: openCase, expect: { states: { $c: "ci-failed" }, trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: false }] } } },
]);

export const demo = defineInstallation({
  name: "demo",
  capabilities: ["network"],
  observers: [githubChecksObserver],
  admit: () => [],
  spec: () => makeSpec({}) as never,
  pack: () => [startupFailed] as never,
  test: () => [
    { scenario: startupFailed },
    { scenario: neverStartedStaysPending },
    { scenario: greenUnchanged },
    { scenario: declaredRestartIsNotAFailure },
    { scenario: secondFailureFails },
  ] as never,
});

export const { declare, call } = demo;
"#;

    const RESTART_SCENARIOS: &str = r#"
import { defineInstallation } from "telar/spec";
import { githubChecksObserver, githubUnstartedObserver, githubRestartRuns } from "telar/std";

const HEAD = "__HEAD__";
const RESTART = "telar.std/action/github-restart-runs/1";
const restart = githubRestartRuns({});
const grant = () => ({
  "telar.std": { network: [
    { scheme: "https", authority: "api.github.com", methods: ["GET"], pathPrefixes: ["/repos/"] },
    { scheme: "https", authority: "api.github.com", methods: ["POST", "PATCH"], pathPrefixes: ["/repos/acme/api/"] },
  ] },
});
const params = (retries: number) => ({
  repo: { $check: "repo" }, head: { $check: "head" },
  byRepo: { api: { owner: "acme", name: "api", required: ["build"] } },
  startupRetries: retries,
});
const args = { repo: { $field: "repo" }, head: { $field: "head" } };

const makeSpec = (retries: number) => ({
  format: "telar.spec/1", name: "restart-proof",
  schemas: {
    change: { kind: "struct", fields: { repo: { schema: { kind: "string", nonEmpty: true } }, head: { schema: { kind: "string", nonEmpty: true } } } },
    "std-github-restart-in": { kind: "struct", fields: { repo: { schema: { kind: "string", nonEmpty: true } }, head: { schema: { kind: "string", nonEmpty: true } } } },
    "std-github-restart-out": { kind: "struct", fields: { restarted: { schema: { kind: "array", item: { kind: "struct", fields: { runId: { schema: { kind: "string" } }, how: { schema: { kind: "string" } } } } } } } },
  },
  classes: { ops: { authorizedRoles: ["lead"], requires: [], admitsImpossible: false } },
  roles: { lead: { view: "all" } },
  checks: {
    "ci.green": { input: "change", observe: { observer: "telar.std/observe/github-checks/1", params: params(retries) } },
    "ci.unstarted": { input: "change", observe: { observer: "telar.std/observe/github-unstarted/1", params: params(retries) } },
  },
  actions: { [RESTART]: { input: "std-github-restart-in", output: "std-github-restart-out" } }, messages: {}, root: "ship",
  protocols: { ship: {
    states: ["merging", "restarting", "ci-failed", "done"], start: "merging", final: ["done", "ci-failed"], data: "change", children: [],
    steps: [
      { name: "ci-green", from: "merging", to: "done", then: [], needs: [{ kind: "check", check: "ci.green", args }] },
      { name: "ci-failed", from: "merging", to: "ci-failed", then: [], needs: [{ kind: "check", check: "ci.green", args, expect: false }] },
      { name: "restart", from: "merging", to: "restarting", needs: [{ kind: "check", check: "ci.unstarted", args }],
        then: [{ kind: "call-action", action: RESTART, args: { repo: { $literal: "acme/api" }, head: { $field: "head" } } }] },
      { name: "ci-green-after-restart", from: "restarting", to: "done", then: [], needs: [{ kind: "check", check: "ci.green", args }] },
      { name: "ci-failed-after-restart", from: "restarting", to: "ci-failed", then: [], needs: [{ kind: "check", check: "ci.green", args, expect: false }] },
    ],
  } },
  roster: { seating: {}, caps: {}, grants: grant(), bindings: { lead: { by: "all" } } },
});

const run = (id: number, url: string) => ({
  id, name: "ci", path: ".github/workflows/ci.yml", event: "pull_request", workflow_id: 7,
  head_sha: HEAD, run_attempt: 1, status: "completed", conclusion: "startup_failure", html_url: url,
  url: `https://api.github.com/repos/acme/api/actions/runs/${id}`,
});
const first = run(__RUN_ID__, "__RUN_URL__");
const second = run(__RUN2_ID__, "__RUN2_URL__");
const net = (runs: unknown[]) => [
  { method: "GET", path: `/repos/acme/api/commits/${HEAD}/check-runs`, status: 200, body: { check_runs: [] } },
  { method: "GET", path: `/repos/acme/api/commits/${HEAD}/status`, status: 200, body: { statuses: [] } },
  { method: "GET", path: "/repos/acme/api/actions/runs", status: 200, body: { total_count: runs.length, workflow_runs: runs } },
];
const restartStub = { [RESTART]: { returns: { restarted: [{ runId: "__RUN_ID__", how: "rerun" }] } } };
const openCase = { kind: "open", protocol: "ship", data: { repo: "api", head: HEAD }, as: "c" };
const scen = (id: string, retries: number, runs: unknown[], steps: unknown[]) => ({
  format: "telar.scenario/1", id, title: id, spec: makeSpec(retries), world: { network: net(runs), actions: restartStub }, steps,
});

const firstRequestsRestart = scen("network/github-startup-retry-first", 1, [first], [
  { input: openCase, expect: { states: { $c: "restarting" }, trail: { scope: "step", contains: [{ kind: "action-requested", case: "$c", action: RESTART }], absent: [{ kind: "check-observed", check: "ci.green", ok: false }] } } },
]);
const secondFailsCi = scen("network/github-startup-retry-second", 1, [first, second], [
  { input: openCase, expect: { states: { $c: "ci-failed" }, trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: false }], absent: [{ kind: "action-requested" }] } } },
]);
const defaultNeverRestarts = scen("network/github-startup-retry-default-off", 0, [first], [
  { input: openCase, expect: { states: { $c: "ci-failed" }, trail: { scope: "step", contains: [{ kind: "check-observed", check: "ci.green", ok: false }], absent: [{ kind: "action-requested" }] } } },
]);

export const demo = defineInstallation({
  name: "demo",
  capabilities: ["network"],
  observers: [githubChecksObserver, githubUnstartedObserver],
  actions: [restart],
  admit: () => [],
  spec: () => makeSpec(1) as never,
  pack: () => [firstRequestsRestart] as never,
  test: () => [
    { scenario: firstRequestsRestart },
    { scenario: secondFailsCi },
    { scenario: defaultNeverRestarts },
  ] as never,
});

export const { declare, call } = demo;
"#;

    fn installation() -> String {
        fill(SCENARIOS)
    }

    fn restart_installation() -> String {
        fill(RESTART_SCENARIOS)
    }

    fn fill(template: &str) -> String {
        template
            .replace("__HEAD__", HEAD)
            .replace("__RUN_ID__", RUN_ID)
            .replace("__RUN_URL__", RUN_URL)
            .replace("__RUN2_ID__", RUN2_ID)
            .replace("__RUN2_URL__", RUN2_URL)
    }

    #[test]
    fn restart_scenarios_hold() {
        let w = World::new("startup-proof-restart");
        fs::write(w.dir.join("installation.ts"), restart_installation()).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        w.telar()
            .arg("test")
            .assert()
            .success()
            .stdout(contains(
                "PASSED test 0 (network/github-startup-retry-first",
            ))
            .stdout(contains(
                "PASSED test 1 (network/github-startup-retry-second",
            ))
            .stdout(contains(
                "PASSED test 2 (network/github-startup-retry-default-off",
            ))
            .stdout(contains("TESTED demo (3 scenarios"));
    }

    struct World {
        _root: Scratch,
        dir: PathBuf,
        xdg: [PathBuf; 3],
    }

    impl World {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let dir = root.join("team-config");
            fs::create_dir_all(&dir).unwrap();
            let xdg = [
                root.join("xdg-config"),
                root.join("xdg-data"),
                root.join("xdg-state"),
            ];
            Self {
                _root: root,
                dir,
                xdg,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2]);
            cmd
        }

        fn facts(&self, name: &str) -> Vec<String> {
            let path = self.xdg[1].join(format!("telar/{name}/trail.sqlite"));
            let conn = Connection::open(path).unwrap();
            let mut stmt = conn
                .prepare("SELECT payload FROM facts ORDER BY rowid")
                .unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        }
    }

    #[test]
    fn startup_failure_scenarios_hold() {
        let w = World::new("startup-proof-scenarios");
        fs::write(w.dir.join("installation.ts"), installation()).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        w.telar()
            .arg("test")
            .assert()
            .success()
            .stdout(contains(
                "PASSED test 0 (proof/startup-failure-moves-to-ci-failed",
            ))
            .stdout(contains("PASSED test 1 (proof/queued-run-stays-merging"))
            .stdout(contains(
                "PASSED test 2 (proof/green-run-and-checks-unchanged",
            ))
            .stdout(contains(
                "PASSED test 3 (proof/declared-restart-is-not-yet-a-failure",
            ))
            .stdout(contains(
                "PASSED test 4 (proof/second-startup-failure-fails-ci-with-retries-1",
            ))
            .stdout(contains("TESTED demo (5 scenarios"));
    }

    const LIVE: &str = concat!(
        "import { check, contract, checkFailed, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { githubChecksObserver } from \"telar/std\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const headIn = contract(\"head-in\", { head: t.string({ nonEmpty: true }) });\n",
        "const data = fields({ head: t.string({ nonEmpty: true }) });\n",
        "const ci = check(\"ci.green\", { input: headIn, observe: { observer: \"telar.std/observe/github-checks/1\", params: { owner: \"acme\", name: \"api\", required: [\"build\"], head: { $check: \"head\" }, apiScheme: \"http\", apiAuthority: \"__AUTHORITY__\" } } });\n",
        "const ship = protocol(\"ship\", { data, states: [\"merging\", \"ci-failed\", \"done\"], start: \"merging\", final: [\"done\", \"ci-failed\"], steps: [\n",
        "  step(\"ci-green\", { from: \"merging\", to: \"done\", needs: [ci({ head: data.head })] }),\n",
        "  step(\"ci-failed\", { from: \"merging\", to: \"ci-failed\", needs: [checkFailed(ci({ head: data.head }))] }),\n",
        "] });\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [githubChecksObserver], capabilities: [\"network\"], spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: ship, protocols: [ship], roster: { seating: {}, caps: {}, grants: { \"telar.std\": { network: [{ scheme: \"http\", authority: \"__AUTHORITY__\", methods: [\"GET\"], pathPrefixes: [\"/repos/acme/api/\"] }] } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn answer(line: &str, restarted: &AtomicBool) -> (&'static str, String) {
        if line.starts_with("POST ") && line.contains("/actions/runs/") && line.contains("/rerun") {
            restarted.store(true, Ordering::SeqCst);
            return ("201 Created", "{}".to_owned());
        }
        if !line.starts_with("GET ") {
            return ("405 Method Not Allowed", "{}".to_owned());
        }
        if line.contains("/check-runs") {
            return ("200 OK", r#"{"check_runs":[]}"#.to_owned());
        }
        if line.contains("/status") {
            return ("200 OK", r#"{"statuses":[]}"#.to_owned());
        }
        if line.contains("/actions/runs") {
            let run = |id: &str, url: &str| {
                format!(
                    r#"{{"id":{id},"name":"ci","path":".github/workflows/ci.yml","event":"pull_request","workflow_id":7,"head_sha":"{HEAD}","run_attempt":1,"status":"completed","conclusion":"startup_failure","html_url":"{url}"}}"#
                )
            };
            let mut runs = vec![run(RUN_ID, RUN_URL)];
            if restarted.load(Ordering::SeqCst) {
                runs.push(run(RUN2_ID, RUN2_URL));
            }
            return (
                "200 OK",
                format!(
                    r#"{{"total_count":{},"workflow_runs":[{}]}}"#,
                    runs.len(),
                    runs.join(",")
                ),
            );
        }
        if line.contains("/pulls") {
            return ("200 OK", "[]".to_owned());
        }
        ("404 Not Found", "{}".to_owned())
    }

    fn serve(mut s: TcpStream, seen: &Mutex<Vec<String>>, restarted: &AtomicBool) {
        let mut buf = [0_u8; 4096];
        let n = s.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        let line = req.lines().next().unwrap_or("").to_owned();
        if line.is_empty() {
            return;
        }
        let (status, body) = answer(&line, restarted);
        seen.lock().unwrap().push(line);
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        s.write_all(resp.as_bytes()).unwrap_or(());
    }

    fn fake_github(
        listener: TcpListener,
        stop: Arc<AtomicBool>,
        seen: Arc<Mutex<Vec<String>>>,
        restarted: Arc<AtomicBool>,
    ) -> thread::JoinHandle<()> {
        thread::spawn(move || {
            for stream in listener
                .incoming()
                .flatten()
                .take_while(|_| !stop.load(Ordering::SeqCst))
            {
                serve(stream, &seen, &restarted);
            }
        })
    }

    fn live_installation(authority: &str) -> String {
        LIVE.replace("__AUTHORITY__", authority)
    }

    fn write_config(dir: &Path) {
        let cfg = format!(
            "import {{ acme }} from \"./installation.ts\";\nexport default acme.config({{ name: \"startup-live\", seating: {{ roles: {{ worker: {{ manual: true }} }} }}, initialCases: [{{ kind: \"open\", protocol: \"ship\", data: {{ head: \"{HEAD}\" }} }}] }} as never);\n"
        );
        fs::write(dir.join("telar.config.ts"), cfg).unwrap();
    }

    #[test]
    fn host_pass_moves_a_case_whose_ci_never_started_to_ci_failed_with_the_run_link() {
        let w = World::new("startup-proof-live");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        fs::write(w.dir.join("installation.ts"), live_installation(&authority)).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        write_config(&w.dir);
        w.telar().arg("check").assert().success();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let restarted = Arc::new(AtomicBool::new(false));
        let srv = fake_github(listener, Arc::clone(&stop), Arc::clone(&seen), restarted);
        w.telar().args(["host", "--once"]).assert().success();
        stop.store(true, Ordering::SeqCst);
        TcpStream::connect(&authority).unwrap();
        srv.join().unwrap();
        let facts = w.facts("startup-live");
        let observed = facts
            .iter()
            .find(|p| p.contains("\"check\":\"ci.green\""))
            .unwrap_or_else(|| panic!("no check-observed fact: {facts:?}"));
        assert!(
            observed.contains("\"ok\":false"),
            "startup_failure must record ok:false: {observed}"
        );
        assert!(
            observed.contains(RUN_URL) || observed.contains(RUN_ID),
            "the fact carries the run link: {observed}"
        );
        let moved = facts.iter().any(|p| p.contains("\"to\":\"ci-failed\""));
        assert!(
            moved,
            "the case leaves merging for ci-failed in one pass: {facts:?}"
        );
        let requests = seen.lock().unwrap().clone();
        assert!(
            requests.iter().all(|l| l.starts_with("GET ")),
            "an observer only reads: {requests:?}"
        );
        w.telar().arg("replay").assert().success();
    }

    const LIVE_RETRY: &str = concat!(
        "import { check, contract, checkFailed, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from \"telar/spec\";\n",
        "import { githubChecksObserver, githubUnstartedObserver, githubRestartRuns } from \"telar/std\";\n",
        "const w = role(\"worker\", { view: \"all\" });\n",
        "const ops = defineClass(\"ops\", { authorized: [w] });\n",
        "const headIn = contract(\"head-in\", { head: t.string({ nonEmpty: true }) });\n",
        "const data = fields({ head: t.string({ nonEmpty: true }) });\n",
        "const params = { owner: \"acme\", name: \"api\", required: [\"build\"], head: { $check: \"head\" }, startupRetries: 1, apiScheme: \"http\", apiAuthority: \"__AUTHORITY__\" };\n",
        "const ci = check(\"ci.green\", { input: headIn, observe: { observer: \"telar.std/observe/github-checks/1\", params } });\n",
        "const unstarted = check(\"ci.unstarted\", { input: headIn, observe: { observer: \"telar.std/observe/github-unstarted/1\", params } });\n",
        "const restart = githubRestartRuns({ apiScheme: \"http\", apiAuthority: \"__AUTHORITY__\" });\n",
        "const ship = protocol(\"ship\", { data, states: [\"merging\", \"restarting\", \"ci-failed\", \"done\"], start: \"merging\", final: [\"done\", \"ci-failed\"], steps: [\n",
        "  step(\"ci-green\", { from: \"merging\", to: \"done\", needs: [ci({ head: data.head })] }),\n",
        "  step(\"ci-failed\", { from: \"merging\", to: \"ci-failed\", needs: [checkFailed(ci({ head: data.head }))] }),\n",
        "  step(\"restart\", { from: \"merging\", to: \"restarting\", needs: [unstarted({ head: data.head })], then: [restart({ repo: \"acme/api\", head: data.head })] }),\n",
        "  step(\"ci-green-after-restart\", { from: \"restarting\", to: \"done\", needs: [ci({ head: data.head })] }),\n",
        "  step(\"ci-failed-after-restart\", { from: \"restarting\", to: \"ci-failed\", needs: [checkFailed(ci({ head: data.head }))] }),\n",
        "] });\n",
        "export const acme = defineInstallation({ name: \"acme\", observers: [githubChecksObserver, githubUnstartedObserver], actions: [restart], capabilities: [\"network\"], spec: ({ name }: { readonly name: string }) => installation({ name, roles: [w], classes: [ops], root: ship, protocols: [ship], roster: { seating: {}, caps: {}, grants: { \"telar.std\": { network: [{ scheme: \"http\", authority: \"__AUTHORITY__\", methods: [\"GET\"], pathPrefixes: [\"/repos/acme/api/\"] }, { scheme: \"http\", authority: \"__AUTHORITY__\", methods: [\"POST\", \"PATCH\"], pathPrefixes: [\"/repos/acme/api/\"] }] } } } }) });\n",
        "export const { declare, call } = acme;\n",
    );

    fn live_facts(w: &World) -> String {
        w.facts("startup-live").join("\n")
    }

    fn assert_second_failure(facts: &str, requests: &[String]) {
        assert!(
            facts.contains("\"ok\":false") && facts.contains("\"to\":\"ci-failed\""),
            "the second startup failure fails CI: {facts}"
        );
        assert!(
            facts.contains(RUN_URL) && facts.contains(RUN2_URL),
            "the failed CI result carries both run links: {facts}"
        );
        let writes: Vec<_> = requests.iter().filter(|l| !l.starts_with("GET ")).collect();
        assert!(
            writes.len() == 1 && writes[0].starts_with("POST ") && writes[0].contains("/rerun"),
            "the only write is one rerun: {requests:?}"
        );
    }

    #[test]
    fn host_restarts_the_first_startup_failure_and_fails_ci_only_on_the_second_with_both_links() {
        let w = World::new("startup-proof-live-retry");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let authority = format!("127.0.0.1:{}", listener.local_addr().unwrap().port());
        fs::write(
            w.dir.join("installation.ts"),
            LIVE_RETRY.replace("__AUTHORITY__", &authority),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        write_config(&w.dir);
        w.telar().arg("check").assert().success();
        let stop = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let restarted = Arc::new(AtomicBool::new(false));
        let srv = fake_github(
            listener,
            Arc::clone(&stop),
            Arc::clone(&seen),
            Arc::clone(&restarted),
        );
        w.telar().args(["host", "--once"]).assert().success();
        let first_pass = live_facts(&w);
        assert!(
            first_pass.contains("github-restart-runs"),
            "the first startup failure requests the restart: {first_pass}"
        );
        assert!(
            !first_pass.contains("\"ok\":false"),
            "the first startup failure is not a failed CI result: {first_pass}"
        );
        assert!(
            !first_pass.contains("\"to\":\"ci-failed\""),
            "the case stays out of ci-failed after the first failure: {first_pass}"
        );
        assert!(
            restarted.load(Ordering::SeqCst),
            "the restart reached GitHub as a rerun of the failed run"
        );
        w.telar().args(["host", "--once"]).assert().success();
        stop.store(true, Ordering::SeqCst);
        TcpStream::connect(&authority).unwrap();
        srv.join().unwrap();
        assert_second_failure(&live_facts(&w), &seen.lock().unwrap());
        w.telar().arg("replay").assert().success();
    }
}
