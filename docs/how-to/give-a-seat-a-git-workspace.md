# How to give a seat a Git workspace

A seat that writes code needs its own checkout, so that two seats never share one working tree. This guide prepares one in a runner's `wake`, starts the agent inside it, and removes it when the seat is done. See [Git workspaces](../reference/git-workspace.md) for the full contract and [Seat runners](../reference/runners.md) for the runner shape.

## 1. Prepare the workspace on wake

Call `gitWorkspace` with the runner's `powers` and two absolute directories inside roots the host granted to your installation. Pass the seat, a branch name of your choosing and the repos:

```ts
import { defineRunner } from "telar/spec";
import { gitWorkspace } from "telar/std";

export const codeRunner = defineRunner({
  id: "acme/runner/code/1",
  options,
  wake({ seat, prompt, ref }, powers) {
    const workspace = gitWorkspace(powers, roots).prepare({
      seat: seat.seat,
      branch: `acme/${seat.seat}`,
      repos: [{ id: "app", url: "https://github.com/acme/app.git", base: "main" }],
    });
    const out = powers.process({ executable: "agent", args: ["--prompt", prompt], cwd: workspace.repos[0].dir });
    // …build the report from out, as in "How to write a runner"
  },
  poll: ({ ref }) => ({ ref, state: "idle" }),
  end: () => {},
});
```

`prepare` is safe on every wake. The first call creates the bare repo, fetches and adds the worktree. Later calls fetch again and keep the worktree as it is, with the agent's uncommitted work.

## 2. Let a busy repo wait

When another seat is fetching the same repo, `prepare` throws a `GitWorkspaceError` with code `WORKSPACE_BUSY`. Let it propagate from `wake`. The host calls `wake` again on its next pass. Do not end the seat for it.

## 3. Grant git

The helper runs only `git`, one subcommand per grant entry. Spread `GIT_WORKSPACE_GRANT` into the grants of your runner's namespace:

```ts
import { GIT_WORKSPACE_GRANT } from "telar/std";

roster: { grants: { acme: { process: [...GIT_WORKSPACE_GRANT, { executable: "agent", argsPrefix: [] }] } } }
```

## 4. Remove it when the seat is done

Call `remove` where your installation knows the seat is done and which seat it was. A runner's `end` receives only its `ref`, so a runner that keeps no record of the seat behind a `ref` cannot call it from `end` yet.

```ts
gitWorkspace(powers, roots).remove({ seat: seat.seat, repos: ["app"] });
```

The worktree goes, the branch stays. Push or open a PR from the worktree for anything that must outlive the seat.

## 5. Test it

[packages/telar/tests/git-workspace.test.ts](../../packages/telar/tests/git-workspace.test.ts) runs `gitWorkspace` against real `git` and local origin repos, through a `process` power that refuses any `cwd` outside the two roots. Copy its `box` helper to test your own runner the same way.
