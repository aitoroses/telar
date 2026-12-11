#[cfg(test)]
mod tests {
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
}
