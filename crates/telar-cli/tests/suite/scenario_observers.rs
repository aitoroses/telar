#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use std::fs;
    use telar_scratch::{Scratch, scratch};

    const INST: &str = r#"import { check, contract, defineClass, defineInstallation, defineObserver, fields, installation, protocol, role, step, t, type StandardSchema } from "telar/spec";
import { scenario } from "telar/scenario";
import { commandObserver } from "telar/std";
const w = role("worker", { view: "all" });
const ops = defineClass("ops", { authorized: [w] });
const repoIn = contract("repo-in", { repo: t.string({ nonEmpty: true }) });
const params: StandardSchema<{ readonly executable: string }> = { "~standard": { version: 1, vendor: "acme", validate: (raw) => {
  const executable = typeof raw === "object" && raw !== null ? Reflect.get(raw, "executable") : undefined;
  return typeof executable === "string" ? { value: { executable } } : { issues: [{ path: ["executable"], message: "executable must be a string" }] };
} } };
const flag = defineObserver({ id: "acme/observe/flag/1", params,
  observe: ({ check, params: p }, powers) => {
    const root = powers.roots["work"] ?? "";
    const out = powers.process({ executable: p.executable, args: [], cwd: `${root}/s-1` });
    const state = root === "/scenario/state/roots/work" ? out.stdout.trim() : "wrong root";
    return state === "pending" ? { ok: null } : { ok: state === "on", evidence: { refs: [{ kind: "flag", id: check }] } };
  } });
const caught = defineObserver({ id: "acme/observe/caught/1", params,
  observe: ({ params: p }, powers) => {
    try { powers.process({ executable: p.executable, args: [] }); } catch { return { ok: true }; }
    return { ok: false };
  } });
const data = fields({ repo: t.string({ nonEmpty: true }) });
const grants = { "telar.std": { process: [{ executable: "health", args: [] }] }, acme: { process: [{ executable: "flags", args: [] }, { executable: "nope", args: [] }], roots: [{ root: "work" }] } };
const spec = (flagExe: string, observer: string = flag.id) => {
  const healthy = check("health.ok", { input: repoIn, observe: { observer: commandObserver.id, params: { executable: "health", args: [] } } });
  const flagged = check("flag.on", { input: repoIn, observe: { observer, params: { executable: flagExe } } });
  const work = protocol("work", { data, states: ["open", "done"], start: "open", final: ["done"],
    steps: [step("finish", { from: "open", to: "done", needs: [healthy({ repo: data.repo }), flagged({ repo: data.repo })] })] });
  return installation({ name: "acme", governedBy: ops, roles: [w], classes: [ops], root: work, protocols: [work], roster: { seating: {}, caps: {}, grants } });
};
const stubs = [{ executable: "health", stdout: '{"ok":true,"evidence":{"durationMs":5}}' }, { executable: "flags", stdout: "__FLAG__" }];
const run = (id: string, flagExe: string, process: readonly { readonly executable: string; readonly stdout: string }[] | undefined, end: string, observer?: string) =>
  scenario({ id, title: id, spec: spec(flagExe, observer), world: process === undefined ? {} : { process } })
    .open("$w", { protocol: "work", data: { repo: "api" } }, { expect: { states: { $w: end } } })
    .build();
export const acme = defineInstallation({
  name: "acme",
  observers: [commandObserver, flag, caught],
  capabilities: ["process"],
  spec: ({ name }: { readonly name: string }) => ({ ...spec("flags"), name }),
  test: () => [
    { scenario: run("acme/observed", "flags", stubs, "done") },
    { scenario: run("acme/manual", "flags", undefined, "open") },
    { scenario: run("acme/not-granted", "health", stubs, "done"), failsWith: "world.process.flag.on: GRANT_REFUSED" },
    { scenario: run("acme/unstubbed", "nope", stubs, "done"), failsWith: "world.process.flag.on: PROCESS_UNSTUBBED" },
    { scenario: run("acme/caught", "health", stubs, "done", caught.id) },
  ],
});
export const { declare, call } = acme;
"#;

    fn telar(dir: &Scratch) -> Command {
        let mut cmd = assert_cmd::cargo::cargo_bin_cmd!("telar");
        cmd.current_dir(dir)
            .env_clear()
            .env("PATH", "/usr/bin:/bin");
        cmd
    }

    fn installed(tag: &str, flag: &str) -> Scratch {
        let dir = scratch(tag).unwrap();
        fs::write(dir.join("installation.ts"), INST.replace("__FLAG__", flag)).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        dir
    }

    #[test]
    fn a_scenario_runs_installation_observers_under_stubbed_and_granted_processes() {
        let dir = installed("scenario-observers", "on");
        telar(&dir)
            .arg("test")
            .assert()
            .success()
            .stdout(contains("PASSED test 0 (acme/observed, 1 steps, replay ok)"))
            .stdout(contains("PASSED test 1 (acme/manual, 1 steps, replay ok)"))
            .stdout(contains(
                r#"HELD test 2 (acme/not-granted): fails with "world.process.flag.on: GRANT_REFUSED""#,
            ))
            .stdout(contains(
                r#"HELD test 3 (acme/unstubbed): fails with "world.process.flag.on: PROCESS_UNSTUBBED""#,
            ))
            .stdout(contains("PASSED test 4 (acme/caught, 1 steps, replay ok)"));
    }

    #[test]
    fn a_false_answer_leaves_the_case_waiting() {
        let dir = installed("scenario-observers-off", "off");
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stderr(contains("FAILED test 0 (acme/observed):"))
            .stderr(contains("expected state done, got open"));
    }
}
