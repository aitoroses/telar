<a id="how-to-give-a-seat-a-git-workspace"></a>
# Give a seat a Git workspace

Give each [seat](../learn/03-roles-seats-and-views.md#seat) an isolated [Git workspace](../learn/06-std-patterns.md#git-workspace) in a [runner](../learn/04-world-and-powers.md#runner)'s `wake`, grant its commands and [granted roots](../learn/05-versions-and-queries.md#granted-root), and remove the worktree in `end`.

## What it assumes

- [03. Roles, seats, and views](../learn/03-roles-seats-and-views.md#seat) — seats and bindings.
- [04. World and powers](../learn/04-world-and-powers.md#runner) — powers, grants, and runners.
- [05. Versions and queries](../learn/05-versions-and-queries.md#granted-root) — granted roots.
- [06. Standard patterns](../learn/06-std-patterns.md#git-workspace) — Git workspaces.
- [Write a seat runner](write-a-runner.md) — custom runner structure and process grants.

<a id="1-prepare-the-workspace-on-wake"></a><a id="2-let-a-busy-repo-wait"></a><a id="4-remove-it-when-the-seat-is-done"></a>
## 1. Prepare the workspace in wake and remove it in end

Read the granted `repos` and `workspaces` paths from `powers.roots` ([Powers](../reference/runners.md#powers)), call [`gitWorkspace`](../reference/git-workspace.md#gitworkspace)'s [`prepare`](../reference/git-workspace.md#prepare) in `wake`, start the agent inside the worktree directory, and call [`remove`](../reference/git-workspace.md#remove) in `end`. Guard the agent `end` call on `ref.length > 0` because the host also calls `end` with `ref: ""` when a seat closes after a failed initial `wake` that ran `prepare` before producing a session ref. Let `WORKSPACE_BUSY` ([`GitWorkspaceError`](../reference/git-workspace.md#gitworkspaceerror)) propagate from `wake` so the host retries on the next pass ([The lock](../reference/git-workspace.md#the-lock)).

```ts
// fold-start
import { defineRunner, RunnerError, type StandardSchema, type WorldPowers } from "telar/spec";
import { gitWorkspace, type GitWorkspaceRoots } from "telar/std";
const codeOptions: StandardSchema<{ readonly repoUrl: string }> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => {
    const repoUrl: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "repoUrl") : undefined;
    return typeof repoUrl === "string" && repoUrl.length > 0 ? { value: { repoUrl } } : { issues: [{ path: ["repoUrl"], message: "repoUrl required" }] };
  } },
};
// fold-end
function rootsFrom(powers: WorldPowers): GitWorkspaceRoots {
  const [repos, workspaces] = [powers.roots["repos"], powers.roots["workspaces"]];
  if (repos === undefined || workspaces === undefined) throw new RunnerError("MISSING_ROOT", "grant repos and workspaces roots");
  return { repos, workspaces };
}
export const codeRunner = defineRunner({
  id: "acme/runner/code/1", options: codeOptions,
  wake({ seat, prompt, ref, options }, powers) {
    const workspace = gitWorkspace(powers, rootsFrom(powers)).prepare({
      seat: seat.seat, branch: `acme/${seat.seat}`, repos: [{ id: "app", url: options.repoUrl, base: "main" }],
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
    if (ref.length > 0) {
      const out = powers.process({ executable: "agent", args: ["end", ref, seat.seat] });
      if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    }
    gitWorkspace(powers, rootsFrom(powers)).remove({ seat: seat.seat, repos: ["app"] });
  },
});
```

<a id="3-grant-git"></a>
## 2. Grant git commands and roots

Declare `capabilities: ["process", "files"]`, spread [`GIT_WORKSPACE_GRANT`](../reference/git-workspace.md#git_workspace_grant) into `roster.grants.acme.process` alongside the agent executable, grant `repos` and `workspaces` under `roster.grants.acme.roots`, and grant `workspaces` under `roster.grants.acme.files` so `remove` can wipe `<workspaces>/<seat>` via `powers.files.removeDir` ([Grant](../reference/git-workspace.md#grant), [Powers](../reference/runners.md#powers)).

```ts
// fold-start
import { answer, contract, defineClass, defineInstallation, installation, protocol, role, step, t, type AnyRunner } from "telar/spec";
import { GIT_WORKSPACE_GRANT } from "telar/std";
const builder = role("builder", { view: "all" });
const ops = defineClass("ops", { authorized: [builder] });
const done = contract("done", { note: t.string({ nonEmpty: true }) });
const task = protocol("task", { data: {}, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done", needs: [answer(builder, done)] })] });
// fold-end
export const wireAcme = (runner: AnyRunner) => defineInstallation({
  name: "acme", capabilities: ["process", "files"], runners: [runner],
  spec: ({ name }) => installation({
    name, roles: [builder], classes: [ops], root: task, protocols: [task],
    roster: { seating: {}, caps: {}, grants: {
      acme: { roots: [{ root: "repos" }, { root: "workspaces" }], files: [{ root: "workspaces" }], process: [...GIT_WORKSPACE_GRANT, { executable: "agent", argsPrefix: [] }] },
    } },
  }),
});
```

<a id="5-test-it"></a>
## 3. Test against real git

[packages/telar/tests/git-workspace.test.ts](../../packages/telar/tests/git-workspace.test.ts) exercises [`gitWorkspace`](../reference/git-workspace.md#gitworkspace) against real `git` and local origin repos through a `process` power that rejects any `cwd` outside the two granted roots. Copy its `box` helper to test your runner against real worktrees, and combine it with [`checkRunner`](../reference/contract.md#checkrunner) to verify lifecycle and grant handling.

## Complete result

Save `installation.ts` with `codeRunner`, [`GIT_WORKSPACE_GRANT`](../reference/git-workspace.md#git_workspace_grant), the granted roots, and the plugin entry points (`declare` and `call`):

```ts
// fold-start
import { answer, contract, defineClass, defineInstallation, defineRunner, installation, protocol, role, RunnerError, step, t, type StandardSchema, type WorldPowers } from "telar/spec";
import { GIT_WORKSPACE_GRANT, gitWorkspace, type GitWorkspaceRoots } from "telar/std";
const builder = role("builder", { view: "all" });
const ops = defineClass("ops", { authorized: [builder] });
const done = contract("done", { note: t.string({ nonEmpty: true }) });
const task = protocol("task", { data: {}, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done", needs: [answer(builder, done)] })] });
const codeOptions: StandardSchema<{ readonly repoUrl: string }> = {
  "~standard": { version: 1, vendor: "acme", validate: (raw) => {
    const repoUrl: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "repoUrl") : undefined;
    return typeof repoUrl === "string" && repoUrl.length > 0 ? { value: { repoUrl } } : { issues: [{ path: ["repoUrl"], message: "repoUrl required" }] };
  } },
};
const rootsFrom = (powers: WorldPowers): GitWorkspaceRoots => {
  const [repos, workspaces] = [powers.roots["repos"], powers.roots["workspaces"]];
  if (repos === undefined || workspaces === undefined) throw new RunnerError("MISSING_ROOT", "grant repos and workspaces roots");
  return { repos, workspaces };
};
// fold-end
export const codeRunner = defineRunner({
  id: "acme/runner/code/1", options: codeOptions,
  wake({ seat, prompt, ref, options }, powers) {
    const workspace = gitWorkspace(powers, rootsFrom(powers)).prepare({
      seat: seat.seat, branch: `acme/${seat.seat}`, repos: [{ id: "app", url: options.repoUrl, base: "main" }],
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
    if (ref.length > 0) {
      const out = powers.process({ executable: "agent", args: ["end", ref, seat.seat] });
      if (out.exitCode !== 0) throw new RunnerError("RUNNER_FAILED", out.stderr.trim());
    }
    gitWorkspace(powers, rootsFrom(powers)).remove({ seat: seat.seat, repos: ["app"] });
  },
});
export const acme = defineInstallation({
  name: "acme", capabilities: ["process", "files"], runners: [codeRunner],
  spec: ({ name }) => installation({
    name, roles: [builder], classes: [ops], root: task, protocols: [task],
    roster: { seating: {}, caps: {}, grants: {
      acme: { roots: [{ root: "repos" }, { root: "workspaces" }], files: [{ root: "workspaces" }], process: [...GIT_WORKSPACE_GRANT, { executable: "agent", argsPrefix: [] }] },
    } },
  }),
});
export const { declare, call } = acme;
```

Create a local `origin` repo and `bin/agent` stub, configure `telar.config.ts` with an initial `task`, validate with [`telar check`](../reference/cli.md#telar-check), wake the seat with [`telar host`](../reference/cli.md#telar-host), and verify both the active seat (`waitingOn[0].seat`) with [`telar case c-000001 --json`](../reference/cli.md#telar-case) and the checked-out worktree branch (`acme/s-000001`):

```sh
git init -q -b main origin
git -C origin -c user.name=demo -c user.email=demo@example.test commit -q --allow-empty -m init
mkdir -p bin
cat <<'EOF' > bin/agent
#!/bin/sh
case "$1" in
  spawn) printf '{"id":"thread-1"}\n' ;;
  tell) printf '{"id":"%s"}\n' "$2" ;;
  poll) printf '{"state":"idle"}\n' ;;
esac
EOF
chmod +x bin/agent
telar init ./installation.ts
cat <<EOF > telar.config.ts
import { "acme" as installation } from "./installation.ts";
export default {
  ...installation.config({ name: "acme", seating: { runner: "acme/runner/code/1", options: { repoUrl: "$PWD/origin" } } }),
  initialCases: [{ kind: "open", protocol: "task", data: {} }],
};
EOF
telar check
PATH="$PWD/bin:$PATH" telar host --once
telar case c-000001 --json
git -C "${XDG_STATE_HOME:-$HOME/.local/state}/telar/acme/roots/workspaces/s-000001/app" branch --show-current
```
