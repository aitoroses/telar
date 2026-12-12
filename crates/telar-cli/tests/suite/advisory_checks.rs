#[cfg(test)]
mod tests {
    use crate::support::shared_cache_dir;
    use assert_cmd::Command;
    use assert_cmd::assert::Assert;
    use predicates::str::contains;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use telar_scratch::{Scratch, scratch};

    const SCENARIO_INST: &str = r#"import { answer, check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, ObserverError, type StandardSchema } from "telar/spec";
import { scenario } from "telar/scenario";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const empty = contract("empty", {});
const repoIn = contract("repo-in", { repo: t.string({ nonEmpty: true }) });
const params: StandardSchema<{ readonly mode: string }> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => {
  const mode = typeof raw === "object" && raw !== null ? Reflect.get(raw, "mode") : undefined;
  return typeof mode === "string" ? { value: { mode } } : { issues: [{ path: ["mode"], message: "mode must be a string" }] };
} } };
const probe = defineObserver({ id: "acme/observe/probe/1", params,
  observe: ({ check: name, params: p }, powers) => {
    const out = powers.process({ executable: "probe", args: [p.mode] });
    if (out.exitCode !== 0) throw new ObserverError("PROBE_CRASH", out.stderr.trim() || "probe failed");
    const v = out.stdout.trim();
    return { ok: v === "ok", evidence: { refs: [{ kind: "probe", id: name }] } };
  } });
const data = fields({ repo: t.string({ nonEmpty: true }) });
const grants = { acme: { process: [{ executable: "probe", argsPrefix: [] }] } };
const makeSpec = (mode: string) => {
  const adv = check("adv.probe", { input: repoIn, advisory: true, observe: { observer: probe.id, params: { mode } } });
  const work = protocol("work", { data, states: ["open", "done"], start: "open", final: ["done"],
    steps: [step("finish", { from: "open", to: "done", needs: [answer(lead, empty), adv({ repo: data.repo })] })] });
  return installation({ name: "acme", roles: [lead], classes: [ops], root: work, protocols: [work], roster: { seating: {}, bindings: { lead: { by: "all" } }, caps: {}, grants } });
};
const makeScenario = (id: string, mode: string, process: readonly { readonly executable: string; readonly args?: readonly string[]; readonly stdout?: string; readonly stderr?: string; readonly exitCode?: number }[], expectOk: boolean | null) => {
  const base = scenario({ id, title: id, spec: makeSpec(mode), world: { process } })
    .bindSeat("$lead", { role: lead, binding: "all" })
    .open("$c", { protocol: "work", data: { repo: "api" } }, {
      expect: expectOk === null
        ? { states: { $c: "open" }, trail: { absent: [{ kind: "check-observed", case: "$c", check: "adv.probe" }] } }
        : { states: { $c: "open" }, trail: { contains: [{ kind: "check-observed", case: "$c", check: "adv.probe", ok: expectOk }] } },
    })
    .answer({ case: "$c", seat: "$lead", payload: {} }, { expect: { result: { ok: true }, states: { $c: "done" }, phases: { $c: "closed" } } });
  return base.build();
};
export const acme = defineInstallation({
  name: "acme",
  observers: [probe],
  capabilities: ["process"],
  spec: ({ name }: { readonly name: string }) => ({ ...makeSpec("pass"), name }),
  test: () => [
    { scenario: makeScenario("acme/advisory-pass", "pass", [{ executable: "probe", args: ["pass"], stdout: "ok" }], true) },
    { scenario: makeScenario("acme/advisory-fail", "fail", [{ executable: "probe", args: ["fail"], stdout: "no" }], false) },
    { scenario: makeScenario("acme/advisory-error", "err", [{ executable: "probe", args: ["err"], stdout: "", stderr: "boom", exitCode: 1 }], null) },
  ],
});
export const { declare, call } = acme;
"#;

    struct HostWorld {
        root: Scratch,
        dir: PathBuf,
        bin: PathBuf,
        xdg: [PathBuf; 3],
        check_script: PathBuf,
    }

    impl HostWorld {
        fn new(tag: &str) -> Self {
            let root = scratch(tag).unwrap();
            let (dir, bin) = (root.join("team"), root.join("bin"));
            fs::create_dir_all(&dir).unwrap();
            fs::create_dir_all(&bin).unwrap();
            let xdg = [root.join("cfg"), root.join("data"), root.join("state")];
            Self {
                check_script: root.join("check.sh"),
                root,
                dir,
                bin,
                xdg,
            }
        }

        fn telar(&self) -> Command {
            let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
            cmd.current_dir(&self.dir)
                .env_clear()
                .env("PATH", format!("{}:/usr/bin:/bin", self.bin.display()))
                .env(
                    "XDG_CACHE_HOME",
                    shared_cache_dir(self.root.join("xdg-cache")),
                )
                .env("XDG_CONFIG_HOME", &self.xdg[0])
                .env("XDG_DATA_HOME", &self.xdg[1])
                .env("XDG_STATE_HOME", &self.xdg[2]);
            cmd
        }

        fn host_once(&self) -> String {
            let out = self.telar().args(["host", "--once"]).assert().code(0);
            String::from_utf8(out.get_output().stderr.clone()).unwrap()
        }

        fn status_json(&self) -> Value {
            let out = self.telar().args(["status", "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn case_text(&self, cid: &str, extra: &[&str]) -> String {
            let mut cmd = self.telar();
            cmd.args(["case", cid]).args(extra);
            let out = cmd.assert().code(0);
            String::from_utf8(out.get_output().stdout.clone()).unwrap()
        }

        fn case_json(&self, cid: &str) -> Value {
            let out = self.telar().args(["case", cid, "--json"]).assert().code(0);
            serde_json::from_slice(&out.get_output().stdout).unwrap()
        }

        fn trail_payloads(&self) -> String {
            let conn = Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = conn.prepare("SELECT payload FROM facts").unwrap();
            let rows: Vec<String> = stmt
                .query_map([], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            rows.join("\n")
        }

        fn check_observed_payloads(&self, check: &str) -> Vec<Value> {
            let conn = Connection::open(self.xdg[1].join("telar/acme/trail.sqlite")).unwrap();
            let mut stmt = conn
                .prepare("SELECT payload FROM facts WHERE kind = 'check-observed'")
                .unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|r| serde_json::from_str::<Value>(&r.unwrap()).unwrap())
                .filter(|v| v["check"] == check)
                .collect()
        }

        fn set_check_script(&self, body: &str) {
            write_exec(&self.check_script, body);
        }
    }

    fn write_exec(path: &Path, body: &str) {
        fs::write(path, body).unwrap();
        let mut perms = fs::metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(path, perms).unwrap();
    }

    fn write_runner_helper(w: &HostWorld) -> PathBuf {
        let helper = w.bin.join("stub-runner");
        write_exec(
            &helper,
            "#!/bin/sh\nset -eu\nif [ \"$1\" = \"wake\" ]; then printf 'ref-%s' \"$2\"; exit 0; fi\nif [ \"$1\" = \"poll\" ]; then printf 'running'; exit 0; fi\nexit 0\n",
        );
        helper
    }

    #[derive(Clone, Copy)]
    enum CheckMode {
        Advisory,
        Gating,
    }

    fn build_host_inst(runner_bin: &Path, check_script: &Path, mode: CheckMode) -> String {
        let adv_str = match mode {
            CheckMode::Advisory => "true",
            CheckMode::Gating => "false",
        };
        format!(
            concat!(
                "import {{ answer, check, contract, defineClass, defineInstallation, defineObserver, defineRunner, fields, installation, protocol, role, step, t, ObserverError, type StandardSchema }} from \"telar/spec\";\n",
                "const operator = role(\"operator\", {{ view: \"all\" }});\n",
                "const ops = defineClass(\"ops\", {{ authorized: [operator] }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const refIn = contract(\"ref-in\", {{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const anySchema: StandardSchema<Record<string, unknown>> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (v) => ({{ value: (v ?? {{}}) as Record<string, unknown> }}) }} }};\n",
                "const obs = defineObserver({{ id: \"acme/observe/check/1\", params: anySchema, observe: (_req, p) => {{\n",
                "  const out = p.process({{ executable: \"{chk}\", args: [] }});\n",
                "  if (out.exitCode !== 0) throw new ObserverError(\"PROBE_ERR\", out.stderr.trim() || \"failed\");\n",
                "  return JSON.parse(out.stdout.trim());\n",
                "}} }});\n",
                "const runner = defineRunner({{ id: \"acme/runner/stub/1\", options: anySchema,\n",
                "  wake: (req, p) => {{ const out = p.process({{ executable: \"{bin}\", args: [\"wake\", req.seat.seat] }}); return {{ ref: out.stdout.trim(), state: \"working\" }}; }},\n",
                "  poll: (req, p) => {{ p.process({{ executable: \"{bin}\", args: [\"poll\", req.ref] }}); return {{ ref: req.ref, state: \"working\" }}; }},\n",
                "  end: () => {{}},\n",
                "}});\n",
                "const adv = check(\"adv.gate\", {{ input: refIn, advisory: {adv}, observe: {{ observer: obs.id, params: {{}} }} }});\n",
                "const data = fields({{ target: t.string({{ nonEmpty: true }}) }});\n",
                "const work = protocol(\"work\", {{ data, states: [\"open\", \"done\"], start: \"open\", final: [\"done\"], steps: [\n",
                "  step(\"finish\", {{ from: \"open\", to: \"done\", needs: [answer(operator, empty), adv({{ target: data.target }})] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [obs], runners: [runner], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [operator], classes: [ops], root: work, protocols: [work],\n",
                "    roster: {{ seating: {{}}, bindings: {{ operator: {{ by: \"all\" }} }}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"{bin}\", argsPrefix: [] }}, {{ executable: \"{chk}\", args: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            bin = runner_bin.display(),
            chk = check_script.display(),
            adv = adv_str,
        )
    }

    fn setup_host_world(w: &HostWorld, mode: CheckMode, script: &str) -> PathBuf {
        let runner_bin = write_runner_helper(w);
        w.set_check_script(script);
        fs::write(
            w.dir.join("installation.ts"),
            build_host_inst(&runner_bin, &w.check_script, mode),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        fs::write(
            w.dir.join("telar.config.ts"),
            concat!(
                "import { acme } from \"./installation.ts\";\n",
                "export default acme.config({\n",
                "  name: \"acme\",\n",
                "  seating: { runner: \"acme/runner/stub/1\", onStuckRole: \"operator\" },\n",
                "  initialCases: [{ kind: \"open\", protocol: \"work\", data: { target: \"r1\" } }],\n",
                "} as never);\n",
            ),
        )
        .unwrap();
        runner_bin
    }

    #[test]
    fn scenario_tests_cover_pass_fail_and_observer_error_for_advisory_check() {
        let dir = scratch("advisory-scenarios").unwrap();
        fs::write(dir.join("installation.ts"), SCENARIO_INST).unwrap();
        let mut init = assert_cmd::cargo::cargo_bin_cmd!("telar");
        init.current_dir(&dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        let mut test = assert_cmd::cargo::cargo_bin_cmd!("telar");
        test.current_dir(&dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (acme/advisory-pass"))
            .stdout(contains("PASSED test 1 (acme/advisory-fail"))
            .stdout(contains("PASSED test 2 (acme/advisory-error"));
    }

    fn answer_case(w: &HostWorld, seat: &str, cid: &str) -> Assert {
        let ans = w.root.join("ans.json");
        fs::write(&ans, "{}").unwrap();
        w.telar()
            .env("TELAR_SEAT", format!("acme/{seat}"))
            .args(["answer", cid, ans.to_str().unwrap()])
            .assert()
    }

    #[test]
    fn advisory_observer_error_over_multiple_passes_never_marks_gate_broken_or_blocks_seat() {
        let w = HostWorld::new("advisory-err-host");
        setup_host_world(
            &w,
            CheckMode::Advisory,
            "#!/bin/sh\necho 'boom' >&2\nexit 1\n",
        );

        w.host_once();
        w.host_once();
        w.host_once();

        let status = w.status_json();
        assert_eq!(status["stuck"], json!([]));
        assert!(status["instances"][0].get("checkErrors").is_none());
        assert!(status["instances"][0].get("unobservable").is_none());
        assert!(!w.trail_payloads().contains("stuck-notice"));

        let case_text = w.case_text("c-000001", &[]);
        assert!(!case_text.contains("[gate broken]"), "{case_text}");
        assert!(
            case_text.contains("needs check adv.gate ok pending [advisory]"),
            "{case_text}"
        );

        answer_case(&w, "s-000001", "c-000001").code(0);
        assert_eq!(w.case_json("c-000001")["state"], "done");
    }

    fn assert_promotion_blocks_until_pass(w: &HostWorld, runner_bin: &Path) {
        fs::write(
            w.dir.join("installation.ts"),
            build_host_inst(runner_bin, &w.check_script, CheckMode::Gating),
        )
        .unwrap();
        w.telar().arg("update").assert().code(0);
        w.host_once();

        assert_eq!(
            w.case_json("c-000001")["spec"]["moves"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let story_after = w.case_text("c-000001", &["--story"]);
        assert!(story_after.contains("spec moved"), "{story_after}");
        assert!(
            story_after.contains("adv.gate failed (advisory)"),
            "{story_after}"
        );

        answer_case(w, "s-000001", "c-000001")
            .code(1)
            .stdout(contains("DEBT_NOT_OPEN"));
        w.set_check_script("#!/bin/sh\nprintf '{\"ok\":true}'\n");
        w.host_once();
        answer_case(w, "s-000001", "c-000001").code(0);
        assert_eq!(w.case_json("c-000001")["state"], "done");
    }

    #[test]
    fn advisory_unobservable_never_marks_gate_broken_and_fail_marks_views_then_promotion_gates() {
        let w = HostWorld::new("advisory-promote-host");
        let runner_bin = setup_host_world(
            &w,
            CheckMode::Advisory,
            "#!/bin/sh\nprintf '{\"ok\":null,\"unobservable\":\"down\"}'\n",
        );

        w.host_once();
        let status = w.status_json();
        assert_eq!(status["stuck"], json!([]));
        assert!(status["instances"][0].get("unobservable").is_none());
        assert!(!w.trail_payloads().contains("stuck-notice"));

        w.set_check_script(
            "#!/bin/sh\nprintf '{\"ok\":false,\"evidence\":{\"refs\":[{\"kind\":\"ci\",\"id\":\"r-1\",\"url\":\"https://example.com/1\"}]}}'\n",
        );
        w.host_once();
        assert_eq!(w.case_json("c-000001")["links"][0]["advisory"], json!(true));
        assert!(
            w.case_text("c-000001", &[])
                .contains("adv.gate fail [advisory]")
        );
        assert!(
            w.case_text("c-000001", &["--story"])
                .contains("adv.gate failed (advisory)")
        );
        assert_promotion_blocks_until_pass(&w, &runner_bin);
    }

    fn run_cli_scenario(tag: &str, module_src: &str) {
        let w = HostWorld::new(tag);
        fs::write(w.dir.join("installation.mjs"), module_src).unwrap();
        w.telar()
            .args(["init", "./installation.mjs"])
            .assert()
            .code(0);
        w.telar()
            .arg("test")
            .assert()
            .code(0)
            .stdout(contains("PASSED test 0"));
    }

    const MIXED_PLUGIN_MODULE: &str = r#"
const spec = {
  format: "telar.spec/1",
  name: "mixed-plugin-cli",
  schemas: {
    "case-data": { kind: "struct", fields: { version: { schema: { kind: "string", nonEmpty: true } } } },
    "num-input": { kind: "struct", fields: { version: { schema: { kind: "number" } } } },
    "str-input": { kind: "struct", fields: { version: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: {},
  roles: { owner: { view: "all" } },
  checks: {
    "release.bad": { input: "num-input", evaluator: "acme/evaluator/pass/1", advisory: true },
    "release.good": { input: "str-input", evaluator: "acme/evaluator/pass/1" },
  },
  actions: {},
  messages: {},
  root: "release",
  protocols: {
    release: {
      states: ["open", "done"],
      start: "open",
      final: ["done"],
      data: "case-data",
      children: [],
      steps: [{
        name: "finish",
        from: "open",
        to: "done",
        needs: [
          { kind: "check", check: "release.bad", args: { version: { $field: "version" } } },
          { kind: "check", check: "release.good", args: { version: { $field: "version" } } },
        ],
        then: [],
      }],
    },
  },
  roster: { seating: {}, bindings: { owner: { by: "all" } }, caps: {}, grants: {} },
};
const scenario = {
  format: "telar.scenario/1",
  id: "mixed-plugin-invalid-args",
  title: "advisory invalid args and gating pass share plugin evaluator",
  spec,
  world: { clockStart: "2026-01-01T00:00:00Z" },
  steps: [{
    input: { kind: "open", protocol: "release", data: { version: "1.0.0" }, as: "r1" },
    expect: {
      result: { ok: true },
      states: { $r1: "done" },
      phases: { $r1: "closed" },
      trail: {
        contains: [
          { kind: "check-observed", case: "$r1", check: "release.bad", ok: false },
          { kind: "check-observed", case: "$r1", check: "release.good", ok: true },
        ],
      },
    },
  }],
};
export const acme = { config: (s) => s };
export const declare = { type: "declare", v: 1, name: "acme", capabilities: [], opens: [], fills: ["evaluator:acme/evaluator/pass/1"], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer([{ scenario }]);
  if (frame.point === "evaluator:acme/evaluator/pass/1") return answer({ holds: true });
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;

    const LATE_MUTATED_MODULE: &str = r#"
const spec = {
  format: "telar.spec/1",
  name: "late-advisory-cli",
  schemas: {
    "release-data": { kind: "struct", fields: { version: { schema: { kind: "string", nonEmpty: true } } } },
    "ci-input": { kind: "struct", fields: { version: { schema: { kind: "string", nonEmpty: true } } } },
    "health-input": { kind: "struct", fields: { version: { schema: { kind: "string", nonEmpty: true } } } },
  },
  classes: {},
  roles: { owner: { view: "all" } },
  checks: {
    "release.ci-green": { input: "ci-input", advisory: true },
    "release.health-ok": { input: "health-input" },
  },
  actions: {},
  messages: {},
  root: "release",
  protocols: {
    release: {
      states: ["boarded", "verified", "released"],
      start: "boarded",
      final: ["released"],
      data: "release-data",
      children: [],
      steps: [
        {
          name: "verify-ci",
          from: "boarded",
          to: "verified",
          needs: [{ kind: "check", check: "release.ci-green", args: { version: { $field: "version" } } }],
          then: [{ kind: "record-data", targetField: "version", mode: "set", value: { $literal: "2.0.0" } }],
        },
        {
          name: "verify-health",
          from: "verified",
          to: "released",
          needs: [{ kind: "check", check: "release.health-ok", args: { version: { $field: "version" } } }],
          then: [],
        },
      ],
    },
  },
  roster: { seating: {}, bindings: { owner: { by: "all" } }, caps: {}, grants: {} },
};
const scenario = {
  format: "telar.scenario/1",
  id: "late-advisory-mutated-arg",
  title: "late advisory verdict matches guarded step arg not mutated data",
  spec,
  world: { clockStart: "2026-01-01T00:00:00Z" },
  steps: [
    {
      input: { kind: "open", protocol: "release", data: { version: "1.0.0" }, as: "r1" },
      expect: { result: { ok: true }, states: { $r1: "verified" } },
    },
    {
      input: { kind: "world-event", event: { kind: "check", check: "release.ci-green", args: { version: "2.0.0" }, ok: false } },
      expect: { trail: { scope: "step", absent: [{ kind: "check-observed", case: "$r1", check: "release.ci-green" }] } },
    },
    {
      input: { kind: "world-event", event: { kind: "check", check: "release.ci-green", args: { version: "1.0.0" }, ok: false } },
      expect: { trail: { scope: "step", contains: [{ kind: "check-observed", case: "$r1", check: "release.ci-green", ok: false }] } },
    },
    {
      input: { kind: "world-event", event: { kind: "check", check: "release.health-ok", args: { version: "2.0.0" }, ok: true } },
      expect: { states: { $r1: "released" }, phases: { $r1: "closed" } },
    },
  ],
};
export const fixture = { config: (s) => s };
export const declare = { type: "declare", v: 1, name: "fixture", capabilities: [], opens: [], fills: [], wraps: [] };
export function call(frame) {
  const answer = (value) => ({ type: "answer", id: frame.id, value });
  if (frame.point === "install:admit") return answer([]);
  if (frame.point === "install:spec") return answer(spec);
  if (frame.point === "install:pack") return answer([]);
  if (frame.point === "install:test") return answer([{ scenario }]);
  return { type: "error", id: frame.id, code: "UNKNOWN_POINT", message: frame.point };
}
"#;

    #[test]
    fn mixed_plugin_advisory_invalid_args_and_gating_pass_replays_in_telar_test() {
        run_cli_scenario("advisory-mixed-plugin-cli", MIXED_PLUGIN_MODULE);
    }

    #[test]
    fn late_advisory_verdict_after_record_data_replays_in_telar_test() {
        run_cli_scenario("advisory-late-mutated-cli", LATE_MUTATED_MODULE);
    }

    fn build_invalid_late_host_inst(ci_script: &Path, health_script: &Path) -> String {
        format!(
            concat!(
                "import {{ check, contract, defineInstallation, fields, installation, protocol, role, set, step, t }} from \"telar/spec\";\n",
                "import {{ commandObserver }} from \"telar/std\";\n",
                "const owner = role(\"owner\", {{ view: \"all\" }});\n",
                "const ciIn = contract(\"ci-input\", {{ version: t.number() }});\n",
                "const healthIn = contract(\"health-input\", {{ version: t.string({{ nonEmpty: true }}) }});\n",
                "const ciObs = {{ observer: \"telar.std/observe/command/1\", params: {{ executable: \"{ci}\", args: [] }} }};\n",
                "const healthObs = {{ observer: \"telar.std/observe/command/1\", params: {{ executable: \"{health}\", args: [] }} }};\n",
                "const ci = check(\"release.ci-green\", {{ input: ciIn, advisory: true, observe: ciObs }});\n",
                "const health = check(\"release.health-ok\", {{ input: healthIn, observe: healthObs }});\n",
                "const data = fields({{ version: t.string({{ nonEmpty: true }}) }});\n",
                "const rel = protocol(\"release\", {{ data, states: [\"boarded\", \"verified\", \"released\"], start: \"boarded\", final: [\"released\"], steps: [\n",
                "  step(\"verify-ci\", {{ from: \"boarded\", to: \"verified\", needs: [ci({{ version: data.version as never }})], then: [set(data.version, \"2.0.0\")] }}),\n",
                "  step(\"verify-health\", {{ from: \"verified\", to: \"released\", needs: [health({{ version: data.version }})] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [commandObserver], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [owner], classes: [], root: rel, protocols: [rel],\n",
                "    roster: {{ seating: {{}}, bindings: {{ owner: {{ by: \"all\" }} }}, caps: {{}}, grants: {{ \"telar.std\": {{ process: [{{ executable: \"{ci}\", args: [] }}, {{ executable: \"{health}\", args: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            ci = ci_script.display(),
            health = health_script.display(),
        )
    }

    #[test]
    fn invalid_late_advisory_args_never_abort_host_pass_and_allow_gating_release() {
        let w = HostWorld::new("advisory-invalid-late-host");
        let ci_script = w.root.join("ci-check.sh");
        let ci_called = w.root.join("ci-called");
        write_exec(
            &ci_script,
            &format!("#!/bin/sh\ntouch {}\nexit 1\n", ci_called.display()),
        );
        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null}'\n");
        fs::write(
            w.dir.join("installation.ts"),
            build_invalid_late_host_inst(&ci_script, &w.check_script),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        fs::write(
            w.dir.join("telar.config.ts"),
            concat!(
                "import { acme } from \"./installation.ts\";\n",
                "export default acme.config({\n",
                "  name: \"acme\",\n",
                "  initialCases: [{ kind: \"open\", protocol: \"release\", data: { version: \"1.0.0\" } }],\n",
                "} as never);\n",
            ),
        )
        .unwrap();
        w.host_once();
        assert_eq!(w.case_json("c-000001")["state"], "verified");
        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true}'\n");
        w.host_once();
        assert_eq!(w.case_json("c-000001")["state"], "released");
        assert_eq!(w.case_json("c-000001")["nextSteps"], json!([]));
        assert!(!ci_called.exists());
        let ci_facts = w.check_observed_payloads("release.ci-green");
        assert_eq!(ci_facts.len(), 1);
        assert_eq!(ci_facts[0]["args"], json!({"version": "1.0.0"}));
        assert_eq!(ci_facts[0]["ok"], json!(false));
        assert_eq!(
            ci_facts[0]["method"],
            json!({"kind": "observed", "invalid_args": true})
        );
        assert!(w.trail_payloads().contains("release.health-ok"));
        assert!(
            w.case_text("c-000001", &["--story"])
                .contains("release.ci-green failed (advisory)")
        );
        assert_eq!(w.status_json()["stuck"], json!([]));
        w.telar().arg("replay").assert().code(0);
    }

    #[test]
    fn invalid_late_advisory_args_recorded_before_same_pass_gating_close() {
        let w = HostWorld::new("advisory-invalid-late-same-pass");
        let ci_script = w.root.join("ci-check.sh");
        let ci_called = w.root.join("ci-called");
        write_exec(
            &ci_script,
            &format!("#!/bin/sh\ntouch {}\nexit 1\n", ci_called.display()),
        );
        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true}'\n");
        fs::write(
            w.dir.join("installation.ts"),
            build_invalid_late_host_inst(&ci_script, &w.check_script),
        )
        .unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        fs::write(
            w.dir.join("telar.config.ts"),
            concat!(
                "import { acme } from \"./installation.ts\";\n",
                "export default acme.config({\n",
                "  name: \"acme\",\n",
                "  initialCases: [{ kind: \"open\", protocol: \"release\", data: { version: \"1.0.0\" } }],\n",
                "} as never);\n",
            ),
        )
        .unwrap();
        w.host_once();
        w.host_once();
        assert_eq!(w.case_json("c-000001")["state"], "released");
        assert!(!ci_called.exists());
        let ci_facts = w.check_observed_payloads("release.ci-green");
        assert_eq!(ci_facts.len(), 1);
        assert_eq!(ci_facts[0]["args"], json!({"version": "1.0.0"}));
        assert_eq!(
            ci_facts[0]["method"],
            json!({"kind": "observed", "invalid_args": true})
        );
        assert!(
            w.case_text("c-000001", &["--story"])
                .contains("release.ci-green failed (advisory)")
        );
        w.telar().arg("replay").assert().code(0);
    }

    fn build_adoption_invalid_adv_inst(
        ci_script: &Path,
        health_script: &Path,
        mode: CheckMode,
    ) -> String {
        let (states, steps) = match mode {
            CheckMode::Advisory => (
                "[\"boarded\", \"verified\", \"staged\", \"released\"]",
                concat!(
                    "  step(\"enter\", { from: \"boarded\", to: \"verified\", needs: [answer(owner, empty)] }),\n",
                    "  step(\"verify-ci\", { from: \"verified\", to: \"staged\", needs: [ci({ version: data.version as never })], then: [set(data.label, \"v2\")] }),\n",
                    "  step(\"verify-health\", { from: \"staged\", to: \"released\", needs: [health({ label: data.label })] }),",
                ),
            ),
            CheckMode::Gating => (
                "[\"boarded\", \"verified\", \"released\"]",
                concat!(
                    "  step(\"enter\", { from: \"boarded\", to: \"verified\", needs: [answer(owner, empty)] }),\n",
                    "  step(\"verify-health\", { from: \"verified\", to: \"released\", needs: [health({ label: data.label })] }),",
                ),
            ),
        };
        format!(
            concat!(
                "import {{ answer, check, contract, defineInstallation, defineObserver, fields, installation, protocol, role, set, step, t, type StandardSchema }} from \"telar/spec\";\n",
                "import {{ commandObserver }} from \"telar/std\";\n",
                "const owner = role(\"owner\", {{ view: \"all\" }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "const ciIn = contract(\"ci-input\", {{ version: t.string({{ nonEmpty: true }}) }});\n",
                "const healthIn = contract(\"health-input\", {{ label: t.string({{ nonEmpty: true }}) }});\n",
                "const strParams: StandardSchema<{{ readonly tag: string }}> = {{ \"~standard\": {{ version: 1, vendor: \"acme\", validate: (raw) => {{\n",
                "  const tag = typeof raw === \"object\" && raw !== null ? Reflect.get(raw, \"tag\") : undefined;\n",
                "  return typeof tag === \"string\" ? {{ value: {{ tag }} }} : {{ issues: [{{ path: [\"tag\"], message: \"tag must be a string\" }}] }};\n",
                "}} }} }};\n",
                "const strictObs = defineObserver({{ id: \"acme/observe/strict/1\", params: strParams,\n",
                "  observe: (_req, p) => {{ p.process({{ executable: \"{ci}\", args: [] }}); return {{ ok: false }}; }} }});\n",
                "const ci = check(\"release.ci-green\", {{ input: ciIn, advisory: true, observe: {{ observer: strictObs.id, params: {{ tag: {{ $check: \"version\" }} }} }} }});\n",
                "const health = check(\"release.health-ok\", {{ input: healthIn, observe: {{ observer: \"telar.std/observe/command/1\", params: {{ executable: \"{health}\", args: [] }} }} }});\n",
                "const data = fields({{ version: t.number(), label: t.string({{ nonEmpty: true }}) }});\n",
                "const rel = protocol(\"release\", {{ data, states: {states}, start: \"boarded\", final: [\"released\"], steps: [\n",
                "{steps}\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [strictObs, commandObserver], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [owner], classes: [], root: rel, protocols: [rel],\n",
                "    roster: {{ seating: {{}}, bindings: {{ owner: {{ by: \"all\" }} }}, caps: {{}}, grants: {{ acme: {{ process: [{{ executable: \"{ci}\", args: [] }}] }}, \"telar.std\": {{ process: [{{ executable: \"{health}\", args: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            ci = ci_script.display(),
            health = health_script.display(),
            states = states,
            steps = steps,
        )
    }

    #[test]
    fn host_adoption_with_pending_invalid_advisory_and_check_arg_observer_param_succeeds() {
        let w = HostWorld::new("advisory-adopt-pending-invalid");
        let (ci_script, ci_called) = (w.root.join("ci-check.sh"), w.root.join("ci-called"));
        write_exec(
            &ci_script,
            &format!("#!/bin/sh\ntouch {}\nexit 1\n", ci_called.display()),
        );
        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true}'\n");
        init_manual_owner_world(
            &w,
            build_adoption_invalid_adv_inst(&ci_script, &w.check_script, CheckMode::Advisory),
            "{ kind: \"open\", protocol: \"release\", data: { version: 1, label: \"v1\" } }",
        );
        w.host_once();
        answer_case(&w, "s-000001", "c-000001").code(0);
        assert_eq!(w.case_json("c-000001")["state"], "staged");
        fs::write(
            w.dir.join("installation.ts"),
            build_adoption_invalid_adv_inst(&ci_script, &w.check_script, CheckMode::Gating),
        )
        .unwrap();
        w.telar()
            .env("XDG_DATA_HOME", w.root.join("lock-only-data"))
            .arg("update")
            .assert()
            .code(0);
        w.telar().arg("check").assert().code(0);
        w.host_once();
        assert_eq!(w.case_json("c-000001")["state"], "released");
        assert!(!ci_called.exists());
        let ci_facts = w.check_observed_payloads("release.ci-green");
        assert_eq!(ci_facts.len(), 1);
        assert_eq!(ci_facts[0]["args"], json!({"version": 1}));
        assert_eq!(
            ci_facts[0]["method"],
            json!({"kind": "observed", "invalid_args": true})
        );
        assert_eq!(w.status_json()["stuck"], json!([]));
        w.telar().arg("replay").assert().code(0);
    }

    fn init_manual_owner_world(w: &HostWorld, inst_src: String, initial_case: &str) {
        fs::write(w.dir.join("installation.ts"), inst_src).unwrap();
        w.telar()
            .args(["init", "./installation.ts"])
            .assert()
            .code(0);
        fs::write(
            w.dir.join("telar.config.ts"),
            format!(
                concat!(
                    "import {{ acme }} from \"./installation.ts\";\n",
                    "export default acme.config({{\n",
                    "  name: \"acme\",\n",
                    "  seating: {{ roles: {{ owner: {{ manual: true }} }} }},\n",
                    "  initialCases: [{initial}],\n",
                    "}} as never);\n",
                ),
                initial = initial_case,
            ),
        )
        .unwrap();
    }

    fn build_mixed_pinned_inst(ci_script: &Path, health_script: &Path, mode: CheckMode) -> String {
        let (ci_decl, rel_states, rel_steps) = match mode {
            CheckMode::Gating => (
                format!(
                    "const ciIn = contract(\"ci-input\", {{ version: t.string({{ nonEmpty: true }}) }});\nconst ci = check(\"release.ci-green\", {{ input: ciIn, observe: {{ observer: \"telar.std/observe/command/1\", params: {{ executable: \"{}\", args: [] }} }} }});",
                    ci_script.display()
                ),
                "[\"boarded\", \"released\"]",
                "step(\"verify-ci\", { from: \"boarded\", to: \"released\", needs: [ci({ version: data.version })] })",
            ),
            CheckMode::Advisory => (
                format!(
                    "const ciIn = contract(\"ci-input\", {{ version: t.number() }});\nconst ci = check(\"release.ci-green\", {{ input: ciIn, advisory: true, observe: {{ observer: \"telar.std/observe/command/1\", params: {{ executable: \"{}\", args: [] }} }} }});",
                    ci_script.display()
                ),
                "[\"boarded\", \"verified\", \"released\"]",
                "step(\"verify-ci\", { from: \"boarded\", to: \"verified\", needs: [ci({ version: data.version as never })], then: [set(data.version, \"2.0.0\")] }),\n  step(\"verify-health\", { from: \"verified\", to: \"released\", needs: [health({ version: data.version })] })",
            ),
        };
        format!(
            concat!(
                "import {{ answer, check, contract, defineInstallation, fields, installation, openChild, protocol, role, set, step, t }} from \"telar/spec\";\n",
                "import {{ commandObserver }} from \"telar/std\";\n",
                "const owner = role(\"owner\", {{ view: \"all\" }});\n",
                "const empty = contract(\"empty\", {{}});\n",
                "{ci_decl}\n",
                "const healthIn = contract(\"health-input\", {{ version: t.string({{ nonEmpty: true }}) }});\n",
                "const health = check(\"release.health-ok\", {{ input: healthIn, observe: {{ observer: \"telar.std/observe/command/1\", params: {{ executable: \"{health}\", args: [] }} }} }});\n",
                "const data = fields({{ version: t.string({{ nonEmpty: true }}) }});\n",
                "const rel = protocol(\"release\", {{ data, states: {rel_states}, start: \"boarded\", final: [\"released\"], steps: [\n",
                "  {rel_steps},\n",
                "] }});\n",
                "const batch = protocol(\"batch\", {{ data: fields({{}}), states: [\"open\", \"second\", \"third\", \"done\"], start: \"open\", final: [\"done\"], children: [rel], steps: [\n",
                "  step(\"spawn1\", {{ from: \"open\", to: \"second\", needs: [answer(owner, empty)], then: [openChild(rel, {{ for: owner, data: {{ version: \"1.0.0\" }} }})] }}),\n",
                "  step(\"spawn2\", {{ from: \"second\", to: \"third\", needs: [answer(owner, empty)], then: [openChild(rel, {{ for: owner, data: {{ version: \"1.0.0\" }} }})] }}),\n",
                "  step(\"finish\", {{ from: \"third\", to: \"done\", needs: [answer(owner, empty)] }}),\n",
                "] }});\n",
                "export const acme = defineInstallation({{ name: \"acme\", observers: [commandObserver], capabilities: [\"process\"],\n",
                "  spec: ({{ name }}: {{ readonly name: string }}) => installation({{ name, roles: [owner], classes: [], root: batch, protocols: [batch, rel],\n",
                "    roster: {{ seating: {{}}, bindings: {{ owner: {{ by: \"all\" }} }}, caps: {{}}, grants: {{ \"telar.std\": {{ process: [{{ executable: \"{ci}\", args: [] }}, {{ executable: \"{health}\", args: [] }}] }} }} }} }}) }});\n",
                "export const {{ declare, call }} = acme;\n",
            ),
            ci_decl = ci_decl,
            rel_states = rel_states,
            rel_steps = rel_steps,
            ci = ci_script.display(),
            health = health_script.display(),
        )
    }

    #[test]
    fn mixed_pinned_specs_host_pass_records_invalid_advisory_and_valid_gating_peer() {
        let w = HostWorld::new("advisory-mixed-pinned-host");
        let (v1_ci, v1_called, v2_ci) = (
            w.root.join("v1-ci.sh"),
            w.root.join("v1-ci-called"),
            w.root.join("v2-ci.sh"),
        );
        write_exec(
            &v1_ci,
            &format!("#!/bin/sh\ntouch {}\nexit 1\n", v1_called.display()),
        );
        write_exec(
            &v2_ci,
            "#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":true}'\n",
        );
        w.set_check_script("#!/bin/sh\ncat >/dev/null\nprintf '{\"ok\":null}'\n");
        init_manual_owner_world(
            &w,
            build_mixed_pinned_inst(&v1_ci, &w.check_script, CheckMode::Advisory),
            "{ kind: \"open\", protocol: \"batch\", data: {} }",
        );
        w.host_once();
        answer_case(&w, "s-000001", "c-000001").code(0);
        w.host_once();
        assert_eq!(w.case_json("c-000002")["state"], "verified");
        fs::write(
            w.dir.join("installation.ts"),
            build_mixed_pinned_inst(&v2_ci, &w.check_script, CheckMode::Gating),
        )
        .unwrap();
        w.telar().arg("update").assert().code(0);
        w.host_once();
        answer_case(&w, "s-000001", "c-000001").code(0);
        w.host_once();
        assert_eq!(w.case_json("c-000003")["state"], "released");
        assert_eq!(w.case_json("c-000002")["state"], "verified");
        assert!(!v1_called.exists());
        let ci_facts = w.check_observed_payloads("release.ci-green");
        assert_eq!(ci_facts.len(), 2);
        assert!(ci_facts.iter().any(|f| f["case_id"] == "c-000002"
            && f["ok"] == false
            && f["method"] == json!({"kind": "observed", "invalid_args": true})));
        assert!(
            ci_facts
                .iter()
                .any(|f| f["case_id"] == "c-000003" && f["ok"] == true)
        );
        assert_eq!(w.status_json()["stuck"], json!([]));
        w.telar().arg("replay").assert().code(0);
    }
}
