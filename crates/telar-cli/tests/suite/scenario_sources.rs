#[cfg(test)]
mod tests {
    use assert_cmd::Command;
    use predicates::str::contains;
    use std::fs;
    use telar_scratch::{Scratch, scratch};

    const INST: &str = r#"import { answer, contract, defineClass, defineInstallation, fields, installation, protocol, role, step, t } from "telar/spec";
import { scenario } from "telar/scenario";
import { schedule } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const standup = protocol("standup", {
  data: fields({ slot: t.string({ nonEmpty: true }), team: t.string({ nonEmpty: true }) }),
  states: ["open", "done"], start: "open", final: ["done"],
  steps: [step("finish", { from: "open", to: "done", needs: [answer(lead, contract("empty", {}))] })],
});
const spec = installation({ name: "acme", governedBy: ops, roles: [lead], classes: [ops], root: standup, protocols: [standup], roster: { seating: {}, caps: {}, grants: {} } });
const opened = { trail: { scope: "step", contains: [{ kind: "case-opened" }] } } as const;
const none = { trail: { scope: "step", absent: [{ kind: "case-opened" }] } } as const;
const ms = (at: string) => at.replace("Z", ".000Z");
const ritual = (id: string, tz: string, slots: readonly [string, string, string]) =>
  scenario({
    id, title: id, spec,
    config: { sources: { standup: { source: schedule.id, options: { at: "09:00", tz }, opens: { protocol: "standup", data: { team: "core" } } } } },
    world: { clockStart: slots[0] },
  })
    .worldEvent({ kind: "source", instance: "standup" }, { bind: { $first: { kind: "case", protocol: standup } }, expect: { ...opened, data: { $first: { slot: ms(slots[0]), team: "core" } } } })
    .worldEvent({ kind: "source", instance: "standup" }, { expect: none })
    .clock({ at: slots[1] })
    .worldEvent({ kind: "source", instance: "standup" }, { expect: none })
    .clock({ at: slots[2] })
    .worldEvent({ kind: "source", instance: "standup" }, { bind: { $second: { kind: "case", protocol: standup } }, expect: { ...opened, data: { $second: { slot: ms(slots[2]), team: "core" } } } })
    .build();
export const acme = defineInstallation({
  name: "acme",
  sources: [schedule],
  spec: ({ name }: { readonly name: string }) => ({ ...spec, name }),
  test: () => [
    { scenario: ritual("acme/standup-utc", "UTC", ["2026-03-27T09:00:00Z", "2026-03-28T08:59:00Z", "2026-03-28T09:00:00Z"]) },
    { scenario: ritual("acme/standup-madrid-dst", "Europe/Madrid", ["2026-03-28T08:00:00Z", "2026-03-29T06:59:00Z", "2026-03-29T07:00:00Z"]) },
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

    fn installed(tag: &str, inst: &str) -> Scratch {
        let dir = scratch(tag).unwrap();
        fs::write(dir.join("installation.ts"), inst).unwrap();
        telar(&dir)
            .args(["init", "./installation.ts"])
            .assert()
            .success();
        dir
    }

    #[test]
    fn a_ritual_opens_once_per_slot_in_utc_and_across_a_dst_change() {
        let dir = installed("scenario-source-ritual", INST);
        telar(&dir)
            .arg("test")
            .assert()
            .success()
            .stdout(contains(
                "PASSED test 0 (acme/standup-utc, 6 steps, replay ok)",
            ))
            .stdout(contains(
                "PASSED test 1 (acme/standup-madrid-dst, 6 steps, replay ok)",
            ));
    }

    #[test]
    fn a_source_step_must_name_a_configured_instance() {
        let unknown = INST.replace(
            r#"{ kind: "source", instance: "standup" }, { expect: none })
    .clock"#,
            r#"{ kind: "source", instance: "nightly" as "standup" }, { expect: none })
    .clock"#,
        );
        let dir = installed("scenario-source-unknown", &unknown);
        telar(&dir)
            .arg("test")
            .assert()
            .code(1)
            .stderr(contains(
                r#"[UNKNOWN_SOURCE]: config.sources names no instance "nightly"; configured: [standup]"#,
            ));
    }
}
