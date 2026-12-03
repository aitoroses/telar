# Give a seat a Git workspace

Give each [seat](../learn/03-roles-seats-and-views.md#seat) an isolated [Git workspace](../learn/06-std-patterns.md#git-workspace) in a [runner](../learn/04-world-and-powers.md#runner)'s `wake`, grant its commands and [granted roots](../learn/05-versions-and-queries.md#granted-root), and remove the worktree in `end`.

## What it assumes

- [03. Roles, seats, and views](../learn/03-roles-seats-and-views.md#seat) — seats and bindings.
- [04. World and powers](../learn/04-world-and-powers.md#runner) — powers, grants, and runners.
- [05. Versions and queries](../learn/05-versions-and-queries.md#granted-root) — granted roots.
- [06. Standard patterns](../learn/06-std-patterns.md#git-workspace) — Git workspaces.
- [Write a seat runner](write-a-runner.md) — custom runner structure and process grants.

## 1. Prepare the workspace in wake and remove it in end

Read the granted `repos` and `workspaces` paths from `powers.roots` ([Powers](../reference/runners.md#powers)), call [`gitWorkspace`](../reference/git-workspace.md#shape)'s [`prepare`](../reference/git-workspace.md#prepare) in `wake`, start the agent inside the worktree directory, and call [`remove`](../reference/git-workspace.md#remove) in `end`. Let `WORKSPACE_BUSY` ([`GitWorkspaceError`](../reference/git-workspace.md#refusals)) propagate from `wake` so the host retries on the next pass ([The lock](../reference/git-workspace.md#the-lock)).

```ts
// fold-start
import { defineRunner, RunnerError, type StandardSchema, type WorldPowers } from "telar/spec";
import { gitWorkspace, type GitWorkspaceRoots } from "telar/std";
const emptyOptions: StandardSchema<Record<string, never>> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => (raw === undefined || (typeof raw === "object" && raw !== null && !Array.isArray(raw) && Object.keys(raw).length === 0) ? { value: {} } : { issues: [{ message: "takes no options" }] }) },
};
// fold-end
function rootsFrom(powers: WorldPowers): GitWorkspaceRoots {
  const [repos, workspaces] = [powers.roots["repos"], powers.roots["workspaces"]];
  if (repos === undefined || workspaces === undefined) throw new RunnerError("MISSING_ROOT", "grant repos and workspaces roots");
  return { repos, workspaces };
}
export const codeRunner = defineRunner({
  id: "acme/runner/code/1", options: emptyOptions,
  wake({ seat, prompt, ref }, powers) {
    const workspace = gitWorkspace(powers, rootsFrom(powers)).prepare({
      seat: seat.seat, branch: `acme/${seat.seat}`, repos: [{ id: "app", url: "https://github.com/acme/app.git", base: "main" }],
    });
    const repo = workspace.repos[0];
    if (repo === undefined) throw new RunnerError("WORKSPACE_EMPTY", "missing prepared repo");
    const out = powers.process({ executable: "agent", args: ref === undefined ? ["spawn", seat.seat] : ["tell", ref], stdin: prompt, cwd: repo.dir, env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` } });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    const reply = JSON.parse(out.stdout) as { readonly id: string };
    return { ref: reply.id, state: "working", holder: { runner: "code", thread: reply.id } };
  },
  poll({ ref }, powers) {
    const out = powers.process({ executable: "agent", args: ["poll", ref] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    return { ref, state: (JSON.parse(out.stdout) as { readonly state: "working" | "idle" | "ended" }).state };
  },
  end({ seat, ref }, powers) {
    const out = powers.process({ executable: "agent", args: ["end", ref, seat.seat] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    gitWorkspace(powers, rootsFrom(powers)).remove({ seat: seat.seat, repos: ["app"] });
  },
});
```

## 2. Grant git commands and roots

Declare `capabilities: ["process"]`, spread [`GIT_WORKSPACE_GRANT`](../reference/git-workspace.md#grant) into `roster.grants.acme.process` alongside the agent executable, and grant `repos` and `workspaces` under `roster.grants.acme.roots` ([Grant](../reference/git-workspace.md#grant), [Powers](../reference/runners.md#powers)).

```ts
// fold-start
import { defineClass, defineInstallation, installation, protocol, role, step, type AnyRunner } from "telar/spec";
import { GIT_WORKSPACE_GRANT } from "telar/std";
const builder = role("builder", { view: "all" });
const ops = defineClass("ops", { authorized: [builder] });
const task = protocol("task", { data: {}, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done" })] });
// fold-end
export const wireAcme = (runner: AnyRunner) => defineInstallation({
  name: "acme", capabilities: ["process"], runners: [runner],
  spec: ({ name }) => installation({
    name, roles: [builder], classes: [ops], root: task, protocols: [task],
    roster: { seating: {}, caps: {}, grants: {
      acme: { roots: [{ root: "repos" }, { root: "workspaces" }], process: [...GIT_WORKSPACE_GRANT, { executable: "agent", argsPrefix: [] }] },
    } },
  }),
});
```

## 3. Test against real git

[packages/telar/tests/git-workspace.test.ts](../../packages/telar/tests/git-workspace.test.ts) exercises [`gitWorkspace`](../reference/git-workspace.md#shape) against real `git` and local origin repos through a `process` power that rejects any `cwd` outside the two granted roots. Copy its `box` helper to test your runner against real worktrees, and combine it with [`checkRunner`](../reference/contract.md#checkrunner) to verify lifecycle and grant handling.

## Complete result

Save `installation.ts` with `codeRunner`, `GIT_WORKSPACE_GRANT`, the granted roots, and the plugin entry points (`declare` and `call`):

```ts
// fold-start
import { defineClass, defineInstallation, defineRunner, installation, protocol, role, RunnerError, step, type StandardSchema, type WorldPowers } from "telar/spec";
import { GIT_WORKSPACE_GRANT, gitWorkspace, type GitWorkspaceRoots } from "telar/std";
const builder = role("builder", { view: "all" });
const ops = defineClass("ops", { authorized: [builder] });
const task = protocol("task", { data: {}, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done" })] });
const emptyOptions: StandardSchema<Record<string, never>> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => (raw === undefined || (typeof raw === "object" && raw !== null && !Array.isArray(raw) && Object.keys(raw).length === 0) ? { value: {} } : { issues: [{ message: "takes no options" }] }) },
};
const rootsFrom = (powers: WorldPowers): GitWorkspaceRoots => {
  const [repos, workspaces] = [powers.roots["repos"], powers.roots["workspaces"]];
  if (repos === undefined || workspaces === undefined) throw new RunnerError("MISSING_ROOT", "grant repos and workspaces roots");
  return { repos, workspaces };
};
// fold-end
export const codeRunner = defineRunner({
  id: "acme/runner/code/1", options: emptyOptions,
  wake({ seat, prompt, ref }, powers) {
    const workspace = gitWorkspace(powers, rootsFrom(powers)).prepare({
      seat: seat.seat, branch: `acme/${seat.seat}`, repos: [{ id: "app", url: "https://github.com/acme/app.git", base: "main" }],
    });
    const repo = workspace.repos[0];
    if (repo === undefined) throw new RunnerError("WORKSPACE_EMPTY", "missing prepared repo");
    const out = powers.process({ executable: "agent", args: ref === undefined ? ["spawn", seat.seat] : ["tell", ref], stdin: prompt, cwd: repo.dir, env: { TELAR_SEAT: `${seat.installation}/${seat.seat}` } });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    const reply = JSON.parse(out.stdout) as { readonly id: string };
    return { ref: reply.id, state: "working", holder: { runner: "code", thread: reply.id } };
  },
  poll({ ref }, powers) {
    const out = powers.process({ executable: "agent", args: ["poll", ref] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    return { ref, state: (JSON.parse(out.stdout) as { readonly state: "working" | "idle" | "ended" }).state };
  },
  end({ seat, ref }, powers) {
    const out = powers.process({ executable: "agent", args: ["end", ref, seat.seat] });
    if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    gitWorkspace(powers, rootsFrom(powers)).remove({ seat: seat.seat, repos: ["app"] });
  },
});
export const acme = defineInstallation({
  name: "acme", capabilities: ["process"], runners: [codeRunner],
  spec: ({ name }) => installation({
    name, roles: [builder], classes: [ops], root: task, protocols: [task],
    roster: { seating: {}, caps: {}, grants: {
      acme: { roots: [{ root: "repos" }, { root: "workspaces" }], process: [...GIT_WORKSPACE_GRANT, { executable: "agent", argsPrefix: [] }] },
    } },
  }),
});
export const { declare, call } = acme;
```

Initialize `telar.config.ts`, check it with [`telar check`](../reference/cli.md#telar-check), and run one pass with [`telar host`](../reference/cli.md#telar-host):

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";
export default installation.config({ name: "acme", seating: { runner: "acme/runner/code/1" } });
EOF
telar check
telar host --once
```
