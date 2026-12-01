# How to write an action

An action is a world effect a step calls once its needs hold. This guide writes one, proves it with the action contract, and wires it into an installation. See [Actions](../reference/actions.md) for the full contract.

## 1. Write it

A tag action creates a git tag in a repository inside the checkout:

```ts
import { ActionError, contract, defineAction, t } from "telar/spec";

export const tag = defineAction({
  id: "acme/action/tag/1",
  input: contract("tag-in", { repoDir: t.string({ nonEmpty: true }), name: t.string({ nonEmpty: true }) }),
  output: contract("tagged", { name: t.string() }),
  run: ({ repoDir, name }, powers) => {
    if (name.startsWith("-")) throw new ActionError("INVALID_INPUT", `invalid tag ${name}`);
    const out = powers.process({ executable: "git", args: ["tag", name], cwd: repoDir });
    if (out.exitCode !== 0) throw new ActionError("GIT_COMMAND_FAILED", out.stderr.trim());
    return { name };
  },
});
```

Four rules make it a good action:
- **The namespace is yours.** The id is `<installation>/action/<name>/<v>`, and the host grants its powers from `roster.grants[<installation>]`.
- **It returns its declared `output`.** The host checks the output before it records it, and records `INVALID_OUTPUT` when it does not match.
- **It refuses with a code.** Throw `ActionError(code, message)` with an UPPER_SNAKE code. A bare error is recorded as `HANDLER_ERROR`.
- **It can run twice.** A host that stops between the effect and the record runs the action again, so the same input must give the same kind of outcome.

## 2. Prove it

Run the contract in your tests. Give each case the world it runs in, and name the code it refuses with:

```ts
import { checkAction } from "telar/contract";
import { fakeRead } from "telar/spec";
import { expect, it } from "vitest";
import { tag } from "./tag.ts";

const git = (exitCode: number) => ({
  process: () => ({ exitCode, stdout: "", stderr: exitCode === 0 ? "" : "fatal: tag exists", startedAt: "2026-01-01T00:00:00Z", endedAt: "2026-01-01T00:00:01Z" }),
  read: fakeRead(),
});

it("passes the action contract", () => {
  expect(
    checkAction(tag, {
      cases: [
        { input: { repoDir: "repo", name: "v1" }, powers: git(0) },
        { input: { repoDir: "repo", name: "v1" }, powers: git(128), code: "GIT_COMMAND_FAILED" },
        { input: { repoDir: "repo", name: "--force" }, powers: git(0), code: "INVALID_INPUT" },
      ],
    }),
  ).toEqual([]);
});
```

| Rule | Holds when |
| --- | --- |
| `id` | The id has the form `<namespace>/action/<name>/<v>` |
| `outcome` | Each case succeeds with output that round-trips through JSON, or refuses with an UPPER_SNAKE code, and the outcome is the one the case names |
| `repeat` | Running the same input twice gives the same kind of outcome |
| `grant` | With no grant, a call that touches a power ends in `GRANT_REFUSED`, never in a success or another code |

The contract does not check the output against `output`: the host does that with the same validator it uses for every other contract.

## 3. Wire it

List it in the installation, with any std action a step calls, and grant what `run` uses:

```ts
import { stdActions } from "telar/std";

export const acme = defineInstallation({
  name: "acme",
  actions: [tag, stdActions.gitFetch],
  capabilities: ["process"],
  spec: ({ name }) => installation({
    …,
    roster: { seating: {}, caps: {}, grants: {
      acme: { process: [{ executable: "git", argsPrefix: ["tag"] }] },
      "telar.std": { process: [{ executable: "git", argsPrefix: ["fetch"] }] },
    } },
  }),
});
```

`telar check` and `telar host` refuse a step that calls an action nothing runs, with `UNKNOWN_ACTION` and the id to list. A `cwd` outside the configuration's directory and the namespace's granted roots is refused with `CWD_OUTSIDE_ROOTS`.
