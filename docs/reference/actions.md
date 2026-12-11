# Actions

An [action](../learn/02-protocols-and-needs.md#action) is a declared world effect that a [step](../learn/01-why-telar.md#step) calls after its [needs](../learn/02-protocols-and-needs.md#need) hold ([ADR 0007](../adr/0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md), [ADR 0013](../adr/0013-plugins-get-the-four-powers-only-through-grants.md)). The core defines the action declaration shape and records every request and outcome on the [trail](../learn/01-why-telar.md#trail); `telar host` runs each requested action under [powers and grants](../learn/04-world-and-powers.md#powers-and-grants) through `action:run`. For a walkthrough, see [Write an action](../guides/write-an-action.md).

## Declare an action

Declare an action with `defineAction` from `telar/spec`. The piece is both the handle a step calls and the implementation the host runs, so a declared action always has something that runs it. List it in `defineInstallation({ actions })`:

```ts
import { ActionError, contract, defineAction, defineInstallation, t, type Installation } from "telar/spec";
const deploy = defineAction({
  id: "acme/action/deploy/1",
  input: contract("deploy-in", { service: t.string({ nonEmpty: true }) }),
  output: contract("deployed", { stdout: t.string() }),
  run: ({ service }, powers) => {
    const out = powers.process({ executable: "/usr/local/bin/deploy", args: [service] });
    if (out.exitCode !== 0) throw new ActionError("DEPLOY_FAILED", out.stderr.trim());
    return { stdout: out.stdout };
  },
});

declare const spec: () => Installation;
export const acme = defineInstallation({ name: "acme", actions: [deploy], capabilities: ["process"], spec });
```

`telar` compiles each action into an `actionDecl` object inside `telar.spec/1`. `run` stays in the installation.

| Field | Type | Required | Purpose |
| --- | --- | --- | --- |
| `id` | `<installation>/action/<name>/<version>` | Yes | The namespace is the installation's name. std actions are `telar.std/action/<name>/1` |
| `input` | struct contract | Yes | Validates arguments passed when a step calls the action |
| `output` | contract | Yes | The shape `run` returns. The host checks it before recording |
| `run` | `(input, powers) => output` | Yes | Does the effect. Refuse with `throw new ActionError(code, message)` |
| `class` | authorization class | No | Names the risk or authorization class governing the action |
| `revert` | action | No | Names the compensating action for rollback |
| `release` | action | No | Names the cleanup action on cancel or close |
| `reversible` | boolean | No | Marks whether the action can be reverted (defaults to `false`) |
| `guide` | guide template | No | Renders context text for the action |

A protocol step invokes an action inside `then` by calling the handle (`deploy({ ... })`). When the step runs, the engine validates the evaluated arguments against `input` and appends an `action-requested` fact. `telar host` runs each pending action and appends an `action-completed` fact. See [Trail](trail.md) for both fact payloads. A host that stops between the effect and the record runs the action again, so `run` must give the same kind of outcome for the same input. `checkAction` from `telar/contract` tests that, and the rest of what the host relies on. See [Write an action](../guides/write-an-action.md).

In scenarios (`telar check`, `telar test`, and `telar explore` seed playback), `world.actions` supplies stub return values for matching actions instead of running them. When `world.actions` does not stub a called action and the installation fills `action:run`, the runner calls the action handler with the requesting case's read view under `roster.grants` and checks its output against `output`, matching `telar host`.

## Admission

`telar check` and `telar host` refuse a spec whose actions cannot run.

| Code | When | Fix |
| --- | --- | --- |
| `ACTION_ID_RENAMED` | The id is a retired std id, such as `telar.process` | Rename it to the id the refusal names, such as `telar.std/action/process/1` |
| `INVALID_ACTION_ID` | The id does not have the form `<installation>/action/<name>/<version>` | Rename the action to that form |
| `UNKNOWN_ACTION` | The installation's `actions` does not run the id | Declare it with `defineAction` and list it in `defineInstallation({ actions })`; list std actions such as `stdActions.gitFetch` the same way |
| `INVALID_ACTION` | `defineAction` gets a malformed id, or `defineInstallation` gets an action outside its namespace or the same id twice | Use an id in the installation's namespace, once |

## Grants and secrets

`telar host` grants each action's powers from `roster.grants[<namespace>]`, where the namespace is the part of the action id before `/action/`. `acme/action/deploy/1` runs under `roster.grants.acme`, and every std action runs under `roster.grants["telar.std"]`. Missing or narrow grants record `action-completed` with `ok: false` and code `GRANT_REFUSED`. A process call whose `cwd` is outside the action's roots records `CWD_OUTSIDE_ROOTS` ([Seat runners](runners.md#powers)).

| Grant key | Shape | Matching rule |
| --- | --- | --- |
| `process` | `{ executable, args? \| argsPrefix? }[]` | Exact argv match with `args`, prefix match with `argsPrefix`, or empty argv when both are omitted. Setting both fails admission. |
| `roots` | `{ root }[]` | A relative path under the installation's `state/<installation>/roots/` directory, without `..` segments; `config` and `artifacts` are reserved. The grantee's pieces see it in `powers.roots` ([Seat runners](runners.md#powers)). |
| `network` | `{ scheme?, authority, methods?, pathPrefixes?, secrets? }[]` | Defaults `scheme` to `"https"`, `methods` to `["GET"]`, and `pathPrefixes` to `["/"]`. Allowed methods are `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, and `HEAD`. `secrets` lists `"env:NAME"` or `"github:token"` references allowed on that exact `(method, pathPrefixes)` entry (`"github:token"` requires `https://api.github.com`, a grantee owning at least one declared observer or action at admission, and an observer, action, or `install:warn` caller at runtime). |
| `clock` | boolean | Grants access to the wall clock. |
| `read` | boolean | Grants read-only trail access through `powers.read` (`case`, `lineage`, `seats`, `query`, and `rules`), scoped to the requesting case's lineage [view](../learn/03-roles-seats-and-views.md#view) (the case, its ancestors, all descendants including blind children, and eligible active seats; [ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)). Requires `"read"` in `defineInstallation({ capabilities })`. |

`telar host` commits facts recorded earlier in the pass before calling `action:run`, so `powers.read.query` sees the triggering step and `action-requested` fact without holding the trail write lock across the call. `telar test` and `telar explore` enforce `roster.grants[<namespace>].read` and clear the read view after every call identically, and [`checkAction`](contract.md#checkaction) checks the same `grant` rule for `powers.read`.

A `powers.network` request's optional `bearerSecret` accepts `"env:NAME"` (HTTPS or loopback HTTP) or `"github:token"` (`https://api.github.com` only, observers, actions, and `install:warn` only), resolved in Rust after checking that the matching `(method, pathPrefixes)` grant entry lists it. `"github:token"` resolves through the host's cached GitHub token lookup (`GH_TOKEN`, then `GITHUB_TOKEN`, then `gh auth token --hostname github.com`). A missing secret records `SECRET_NOT_FOUND` (fix `export NAME` for `"env:NAME"`, or `run \`gh auth login\`, or set GH_TOKEN` for `"github:token"`). Runners, sources, and hooks requesting `"github:token"` are refused with `GRANT_REFUSED`.

## std actions

[`stdActions`](#stdactions) from `telar/std` holds the three std actions (`process`, `gitFetch`, and `gitGrepCount`). All three run in the installation, so list each one a step calls in `defineInstallation({ actions })`.

`gitFetch` and `gitGrepCount` run `git` in `repoDir`, which the checkout contains, so their `process` grant pins the subcommand, not the directory: `{ executable: "git", argsPrefix: ["fetch"] }` or `["grep"]`, no longer `["-C", <dir>]`.

### telar.std/action/process/1

`stdActions.process`, run in the installation. Runs an OS command under a `process` grant.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `executable` | string | Yes | none | Command name or path |
| `args` | string[] | No | `[]` | Command arguments |
| `cwd` | string | No | the checkout | Working directory, relative to the checkout |

Returns `{ exitCode: number, stdout: string, stderr: string }`.

### telar.std/action/git-fetch/1

`stdActions.gitFetch`, run in the installation. Runs `git fetch -q <remote> <rev>` in `repoDir` under a `process` grant for `git`. It refuses a `remote` or `rev` that is empty, starts with `-` or `+`, or holds a space or control character, with `INVALID_INPUT`.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repoDir` | string | Yes | none | Repository directory, relative to the checkout |
| `rev` | string | Yes | none | Revision or ref to fetch |
| `remote` | string | No | `"origin"` | Git remote name |

Returns `{ fetched: string, stdout: string }`.

### telar.std/action/git-grep-count/1

`stdActions.gitGrepCount`, run in the installation. Runs `git grep -c -F -- <pattern> [paths...]` in `repoDir` under a `process` grant for `git`. No match returns `[]`.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repoDir` | string | Yes | none | Repository directory, relative to the checkout |
| `pattern` | string | Yes | none | Fixed-string search pattern |
| `paths` | string[] | No | `[]` | Optional path filters |

Returns an array of `{ file: string, count: number }`.

### telar.std/action/github-restart-runs/1

`githubRestartRuns(params?)` from `telar/std` makes this action, run in the installation; list what it returns in `defineInstallation({ actions })`. It restarts exactly the workflows [`github-unstarted/1`](observers.md#telarstdobservegithub-unstarted1) owes a restart at `head`: by the [startup failure read](observers.md#startup-failures), their latest run never started, at most `startupRetries` times, and not at or before `after`. A workflow past its budget is never restarted, since `github-checks/1` already answers `ok: false` for it. Give the action the same `exclude` and `startupRetries` as the step's checks, and the same `after`.

For each owed workflow it sends `POST /repos/{repo}/actions/runs/{id}/rerun`. When GitHub refuses that rerun with `403` or `422` and the run's event is `pull_request` or `pull_request_target`, it closes and reopens the pull request the run names in its `pull_requests` (`PATCH /repos/{repo}/pulls/{number}` to `closed`, then `open`), once per pull request. It first reads `/pulls/{number}` and needs it open with its head at the commit. When the run names no pull request (as for a pull request from a fork), several, or one that is closed or has moved on, it refuses with `PULL_REQUEST_UNRESOLVED` and touches no pull request. It sends every rerun first and resolves the pull request of every refused one before it closes any, so one unresolved fallback leaves every pull request as it was.

Once a run is rerun, its latest attempt has started, so a second call returns `restarted: []` and writes nothing. A reopen has a gap: the old run stays the latest until GitHub lists the run the reopen starts, and a call in that gap reopens the pull request again. Bound the step that calls the action, so a repeat reaches someone instead of looping.

| Param | Type | Default | Notes |
| --- | --- | --- | --- |
| `apiScheme` | `"http"` or `"https"` | `"https"` | GitHub API scheme |
| `apiAuthority` | string | `"api.github.com"` | GitHub API host and port |
| `exclude` | string[] | `[]` | Workflow names or paths never restarted, as in `github-checks/1`'s `exclude` |
| `startupRetries` | non-negative integer | `1` | Restarts per workflow at a commit, as in `github-checks/1`'s `startupRetries` |

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repo` | string | Yes | none | `owner/name`; anything else refuses with `INVALID_INPUT` |
| `head` | string | Yes | none | Hex commit sha; a short sha restarts nothing |
| `at` | `"head"` or `"merge-commit"` | No | `"head"` | With `"merge-commit"`, restarts the runs at the merge commit of the merged pull request with that head, and nothing before it merges |
| `after` | string | No | none | ISO-8601 timestamp; a run last updated at or before it is stale and not restarted. An invalid one refuses with `INVALID_INPUT` |

Returns `{ restarted: { runId: string, how: "rerun" \| "reopen", pull?: string }[] }`. Invalid params throw `INVALID_ACTION` when `githubRestartRuns` is called. A GitHub error status other than a refused `pull_request` rerun records `GITHUB_API_ERROR`.

It needs `network` grants on `roster.grants["telar.std"]` for `GET` and for `POST` and `PATCH` under `/repos/{owner}/{name}/`. On `https://api.github.com` the host sends the same token as `github-checks/1` (`GH_TOKEN`, then `GITHUB_TOKEN`, then `gh auth token`), which needs the `actions: write` and `pull_requests: write` permissions.

## Error codes

When an action fails or is refused, `telar host` records `action-completed` with `ok: false`, a `code`, and `{ message }` in `output`. The code an installation action throws with `ActionError` is recorded as it is.

| Code | Meaning |
| --- | --- |
| `UNKNOWN_ACTION` | The installation runs no action with this id |
| `INVALID_OUTPUT` | The action returned output that does not match its declared `output` |
| `ACTION_ERROR` | The installation did not answer the `action:run` call |
| `HANDLER_ERROR` | `run` threw an error without a code; throw `ActionError(code, message)` instead |
| `CWD_OUTSIDE_ROOTS` | A process call's `cwd` is outside the configuration's directory and the namespace's granted roots |
| `INVALID_INPUT` | Action argument failed domain validation |
| `GRANT_REFUSED` | Roster lacks a matching grant for the requested power, or a runner, source, hook, or other disallowed piece requested `"github:token"` |
| `SECRET_NOT_GRANTED` | `bearerSecret` is not listed in `secrets` on the matching `(method, pathPrefixes)` grant entry |
| `SECRET_NOT_FOUND` | Environment variable named by `env:NAME` is unset or empty, or no GitHub token is available for `"github:token"` |
| `SECRET_ERROR` | Environment variable named by `env:NAME` contains invalid control characters |
| `NETWORK_ERROR` | HTTP transport failed |
| `GIT_COMMAND_FAILED` | `git` exited non-zero or returned unexpected output |
| `GITHUB_API_ERROR` | GitHub answered a request of `github-restart-runs/1` with an error status |
| `PULL_REQUEST_UNRESOLVED` | GitHub refused a `pull_request` rerun and the run names no single open pull request at the commit to reopen |

## Example

Save an installation that lists `stdActions.process` and grants `echo hello` to `telar.std`:

```ts
import { scenario } from "telar/scenario";
import {
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";
import { stdActions } from "telar/std";

const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const taskData = fields({
  message: t.string({ nonEmpty: true }),
});
const task = protocol("task", {
  data: taskData,
  states: ["open", "done"],
  start: "open",
  final: ["done"],
  steps: [
    step("run", {
      from: "open",
      to: "done",
      then: [stdActions.process({ executable: "echo", args: ["hello"] })],
    }),
  ],
});

export const demo = defineInstallation({
  name: "demo",
  actions: [stdActions.process],
  capabilities: ["process"],
  spec: ({ name }) =>
    installation({
      name,
      roles: [lead],
      classes: [ops],
      root: task,
      protocols: [task],
      roster: {
        seating: {},
        caps: {},
        grants: {
          "telar.std": {
            process: [{ executable: "echo", args: ["hello"] }],
          },
        },
      },
    }),
  pack: (_cfg, spec) => [
    scenario({
      id: "demo/action-requested",
      title: "step records an action-requested fact",
      stories: ["story-1"],
      spec,
      world: {
        clockStart: "2026-01-01T00:00:00Z",
        actions: {
          "telar.std/action/process/1": {
            returns: { exitCode: 0, stdout: "hello\n", stderr: "" },
          },
        },
      },
    })
      .open("$t", { protocol: task, data: { message: "ping" } }, {
        expect: {
          states: { $t: "done" },
          phases: { $t: "closed" },
          trail: {
            scope: "step",
            contains: [
              { kind: "action-requested", case: "$t" },
              { kind: "action-completed", case: "$t" },
            ],
          },
        },
      })
      .build(),
  ],
});

export const { declare, call } = demo;
```

Initialize the config directory and add one initial case in `telar.config.ts`:

```sh
telar init ./installation.ts
```

```text
INITIALIZED telar.config.ts
```

```sh
cat <<'EOF' > telar.config.ts
import { demo as installation } from "./installation.ts";

export default {
  ...installation.config({ name: "action-demo" }),
  initialCases: [{ kind: "open", protocol: "task", data: { message: "ping" } }],
};
EOF
```

Check the configuration and run one host pass:

```sh
telar check
```

```text
CHECKED action-demo (1 scenarios, replay ok, cases 5289bdcdc9d7bc2554022c85e653726c0e6e732c7e98e32f7755434cf60faa8b)
```

```sh
telar host --once
```

Inspect the action facts in the trail:

```sh
sqlite3 -readonly -list "$HOME/.local/share/telar/action-demo/trail.sqlite" \
  "SELECT seq, id, kind, payload FROM facts WHERE kind IN ('action-requested', 'action-completed') ORDER BY seq;"
```

```text
3|f-000003|action-requested|{"action":"telar.std/action/process/1","args":{"args":["hello"],"executable":"echo"},"case_id":"c-000001","step":"run"}
5|f-000005|action-completed|{"action":"telar.std/action/process/1","case_id":"c-000001","ok":true,"output":{"exitCode":0,"stderr":"","stdout":"hello\n"},"request":"f-000003"}
```

## API entries

### `ActionError`
```ts
import { ActionError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof ActionError>, [code: string, detail: string]>, Eq<Flat<ActionError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "ActionError"`) thrown by an action's `run` handler or [`defineAction`](#defineaction) with an `UPPER_SNAKE` `code` and message. See [Action](../learn/02-protocols-and-needs.md#action).

### `defineAction`
```ts
import { defineAction, type ActionId, type AnyAuthClass, type AnyAction, type AnyContract, type FieldHandlesOf, type FieldSchemaMap, type Guide, type Infer, type RunnableAction, type StructContract, type WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineAction, <const Id extends ActionId, InName extends string, F extends FieldSchemaMap, Out extends AnyContract>(def: { readonly id: Id; readonly input: StructContract<InName, F>; readonly output: Out; readonly class?: AnyAuthClass | undefined; readonly revert?: AnyAction | undefined; readonly release?: AnyAction | undefined; readonly reversible?: boolean | undefined; readonly guide?: Guide | ((input: FieldHandlesOf<F>) => Guide) | undefined } & { readonly run: (input: Infer<StructContract<InName, F>>, powers: WorldPowers) => Infer<Out> }) => RunnableAction<Id, StructContract<InName, F>, Out>> = true;
```
Declares a frozen callable [`RunnableAction`](#runnableaction) with `input`/`output` contracts, optional `class`/`revert`/`release`/`reversible`/`guide`, and `run`; throws [`ActionError`](#actionerror) (`INVALID_ACTION`) on a bad id. See [Action](../learn/02-protocols-and-needs.md#action).

### `isValidActionId`
```ts
import { isValidActionId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidActionId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<namespace>/action/<name>/<version>` (lowercase alphanumeric/hyphens, dotted namespace segments, positive integer version). See [Action](../learn/02-protocols-and-needs.md#action).

### `Action`
```ts
import type { Action, AnyAction, AnyAuthClass, ArgsForContract, CallActionEffectNode, Contract, Infer, StructContract, TypeDef, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type In = StructContract<"in", { readonly a: TypeDef<string> }>; type Out = Contract<"out", TypeDef<number>, number>; export const check: Eq<Action<"a/action/x/1", In, Out>, { readonly kind: "action"; readonly id: "a/action/x/1"; readonly input: In; readonly output: Out; readonly class?: AnyAuthClass; readonly revert?: AnyAction; readonly release?: AnyAction; readonly reversible?: boolean; readonly guide?: string; run?(input: Infer<In>, powers: WorldPowers): number; (args: ArgsForContract<In>): CallActionEffectNode }> = true;
```
Callable action handle type carrying metadata, optional `revert`/`release` hooks, optional `run`, and call signature producing a [`CallActionEffectNode`](#callactioneffectnode). See [Action](../learn/02-protocols-and-needs.md#action), [Revert](../learn/04-world-and-powers.md#revert), and [Release](../learn/04-world-and-powers.md#release).

### `ActionId`
```ts
import type { ActionId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ActionId, `${string}/action/${string}/${number}`> = true;
```
Template literal string type `<namespace>/action/<name>/<version>` identifying a declared action. See [Action](../learn/02-protocols-and-needs.md#action).

### `AnyAction`
```ts
import type { Action, AnyAction } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyAction, Action> = true;
```
Type-erased alias for `Action` used in heterogeneous action lists and `revert`/`release` references. See [Action](../learn/02-protocols-and-needs.md#action).

### `CallActionEffectNode`
```ts
import type { AnyAction, CallActionEffectNode } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CallActionEffectNode, { readonly kind: "call-action-effect"; readonly action: AnyAction; readonly args: Readonly<Record<string, unknown>> }> = true;
```
AST effect node returned when calling an [`Action`](#action) handle inside a step's `then` array. See [Effect](../learn/02-protocols-and-needs.md#effect) and [Action](../learn/02-protocols-and-needs.md#action).

### `RunnableAction`
```ts
import type { AnyAction, AnyAuthClass, ArgsForContract, CallActionEffectNode, Contract, Infer, RunnableAction, StructContract, TypeDef, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type In = StructContract<"in", { readonly a: TypeDef<string> }>; type Out = Contract<"out", TypeDef<number>, number>; export const check: Eq<RunnableAction<"a/action/x/1", In, Out>, { readonly kind: "action"; readonly id: "a/action/x/1"; readonly input: In; readonly output: Out; readonly class?: AnyAuthClass; readonly revert?: AnyAction; readonly release?: AnyAction; readonly reversible?: boolean; readonly guide?: string; run(input: Infer<In>, powers: WorldPowers): number; (args: ArgsForContract<In>): CallActionEffectNode }> = true;
```
Narrowed [`Action`](#action) with a required `run` implementation, returned by [`defineAction`](#defineaction) and accepted by `defineInstallation({ actions })` and `checkAction`. See [Action](../learn/02-protocols-and-needs.md#action).

### `stdActions`
```ts
import { stdActions, type StdActions } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof stdActions, StdActions> = true;
```
Frozen `telar/std` bundle exposing the standard actions specified in [std actions](#std-actions). See [Action](../learn/02-protocols-and-needs.md#action) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `githubRestartRuns`
```ts
import { githubRestartRuns, type GithubRestartRunsAction, type GithubRestartRunsParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof githubRestartRuns, (params?: GithubRestartRunsParams) => GithubRestartRunsAction> = true;
```
Makes the [`github-restart-runs/1`](#telarstdactiongithub-restart-runs1) action for one GitHub API location. See [Action](../learn/02-protocols-and-needs.md#action).

### `GITHUB_RESTART_RUNS_ACTION_ID`
```ts
import { GITHUB_RESTART_RUNS_ACTION_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof GITHUB_RESTART_RUNS_ACTION_ID, "telar.std/action/github-restart-runs/1"> = true;
```
Constant action identifier `"telar.std/action/github-restart-runs/1"` for [`githubRestartRuns`](#githubrestartruns). See [Action](../learn/02-protocols-and-needs.md#action).

### `GithubRestartRunsAction`
```ts
import type { GITHUB_RESTART_RUNS_ACTION_ID, GithubRestartRunsAction, RestartedRun } from "telar/std"; import type { Infer, RunnableAction } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const id: Eq<GithubRestartRunsAction["id"], typeof GITHUB_RESTART_RUNS_ACTION_ID> = true; export const input: Eq<Flat<Infer<GithubRestartRunsAction["input"]>>, { readonly repo: string; readonly head: string; readonly at?: "head" | "merge-commit"; readonly after?: string }> = true; export const output: Eq<Infer<GithubRestartRunsAction["output"]>["restarted"], readonly RestartedRun[]> = true; export const runnable: GithubRestartRunsAction extends RunnableAction ? true : never = true;
```
The [`RunnableAction`](#runnableaction) [`githubRestartRuns`](#githubrestartruns) returns: input `{ repo, head, at?, after? }`, output `{ restarted }`. See [Action](../learn/02-protocols-and-needs.md#action).

### `GithubRestartRunsParams`
```ts
import type { GithubRestartRunsParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GithubRestartRunsParams, { readonly apiScheme?: "http" | "https"; readonly apiAuthority?: string; readonly exclude?: readonly string[]; readonly startupRetries?: number }> = true;
```
Params of [`githubRestartRuns`](#githubrestartruns): where the GitHub API is, which workflows are never restarted, and the retry budget per workflow. See [Action](../learn/02-protocols-and-needs.md#action).

### `RestartedRun`
```ts
import type { RestartedRun } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RestartedRun, { readonly runId: string; readonly how: "rerun" | "reopen"; readonly pull?: string }> = true;
```
One workflow [`githubRestartRuns`](#githubrestartruns) restarted: its run rerun, or its pull request `pull` closed and reopened. See [Action](../learn/02-protocols-and-needs.md#action).
