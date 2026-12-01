# Actions

An action is a declared world effect that a protocol step calls after its needs hold ([ADR 0007](../adr/0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md), [ADR 0013](../adr/0013-plugins-get-the-four-powers-only-through-grants.md)). The core defines the action declaration shape and records every request and outcome on the trail. `telar host` runs each requested action in the installation's QuickJS through the `action:run` fill point.

## Declare an action

Declare an action with `defineAction` from `telar/spec`. The piece is both the handle a step calls and the implementation the host runs, so a declared action always has something that runs it. List it in `defineInstallation({ actions })`:

```ts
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

export const acme = defineInstallation({ name: "acme", actions: [deploy], capabilities: ["process"], spec: … });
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

A protocol step invokes an action inside `then` by calling the handle (`deploy({ ... })`). When the step runs, the engine validates the evaluated arguments against `input` and appends an `action-requested` fact. `telar host` runs each pending action and appends an `action-completed` fact. See [Trail](trail.md) for both fact payloads. A host that stops between the effect and the record runs the action again, so `run` must give the same kind of outcome for the same input. `checkAction` from `telar/contract` tests that, and the rest of what the host relies on. See [Write an action](../how-to/write-an-action.md).

In scenarios (`telar check` and `telar test`), `world.actions` supplies stub return values for called actions instead of running them.

## Admission

`telar check` and `telar host` refuse a spec whose actions cannot run. `telar adopt` refuses the id forms.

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
| `network` | `{ scheme?, authority, methods?, pathPrefixes?, secrets? }[]` | Defaults `scheme` to `"https"`, `methods` to `["GET"]`, and `pathPrefixes` to `["/"]`. Allowed methods are `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, and `HEAD`. `secrets` lists `"env:NAME"` references allowed on that exact `(method, pathPrefixes)` entry. |
| `clock` | boolean | Grants access to the wall clock. |

A `powers.network` request's optional `bearerSecret` uses `"env:NAME"`, resolved in Rust after checking that the matching `(method, pathPrefixes)` grant entry lists it (HTTPS or loopback HTTP only). An unset variable records `SECRET_NOT_FOUND` with fix `export NAME`.

## std actions

`stdActions` from `telar/std` holds the three std actions (`process`, `gitFetch`, and `gitGrepCount`). All three run in the installation, so list each one a step calls in `defineInstallation({ actions })`.

`gitFetch` and `gitGrepCount` run `git` in `repoDir`, which the checkout contains, so their `process` grant pins the subcommand, not the directory: `{ executable: "git", argsPrefix: ["fetch"] }` or `["grep"]`, no longer `["-C", <dir>]`.

### `telar.std/action/process/1`

`stdActions.process`, run in the installation. Runs an OS command under a `process` grant.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `executable` | string | Yes | none | Command name or path |
| `args` | string[] | No | `[]` | Command arguments |
| `cwd` | string | No | the checkout | Working directory, relative to the checkout |

Returns `{ exitCode: number, stdout: string, stderr: string }`.

### `telar.std/action/git-fetch/1`

`stdActions.gitFetch`, run in the installation. Runs `git fetch -q <remote> <rev>` in `repoDir` under a `process` grant for `git`. It refuses a `remote` or `rev` that is empty, starts with `-` or `+`, or holds a space or control character, with `INVALID_INPUT`.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repoDir` | string | Yes | none | Repository directory, relative to the checkout |
| `rev` | string | Yes | none | Revision or ref to fetch |
| `remote` | string | No | `"origin"` | Git remote name |

Returns `{ fetched: string, stdout: string }`.

### `telar.std/action/git-grep-count/1`

`stdActions.gitGrepCount`, run in the installation. Runs `git grep -c -F -- <pattern> [paths...]` in `repoDir` under a `process` grant for `git`. No match returns `[]`.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repoDir` | string | Yes | none | Repository directory, relative to the checkout |
| `pattern` | string | Yes | none | Fixed-string search pattern |
| `paths` | string[] | No | `[]` | Optional path filters |

Returns an array of `{ file: string, count: number }`.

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
| `GRANT_REFUSED` | Roster lacks a matching grant for the requested power |
| `SECRET_NOT_GRANTED` | `bearerSecret` is not listed in `secrets` on the matching `(method, pathPrefixes)` grant entry |
| `SECRET_NOT_FOUND` | Environment variable named by `env:NAME` is unset or empty |
| `SECRET_ERROR` | Environment variable named by `env:NAME` contains invalid control characters |
| `NETWORK_ERROR` | HTTP transport failed |
| `GIT_COMMAND_FAILED` | `git` exited non-zero or returned unexpected output |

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
      governedBy: ops,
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

```ts
import { demo as installation } from "./installation.ts";

export default {
  ...installation.config({ name: "action-demo" }),
  initialCases: [{ kind: "open", protocol: "task", data: { message: "ping" } }],
};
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

```json
{"awaitedChecks":[],"endedSeats":[],"format":"telar.show/1","nextDeadline":null,"openReceipts":[],"seats":[],"stuckSeats":[],"unreadSeats":[],"unseatedDebts":[],"view":"host"}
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
