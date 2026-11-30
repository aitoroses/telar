# Actions

An action is a declared world effect that a protocol step calls after its needs hold ([ADR 0007](../adr/0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md), [ADR 0013](../adr/0013-plugins-get-the-four-powers-only-through-grants.md)). The core defines the action declaration shape and records every request and outcome on the trail. `telar host` executes built-in std actions under the roster's grants.

## Action declaration shape

Declare an action with `action(id, def)` from `telar/spec`. `telar` compiles each declaration into an `actionDecl` object inside `telar.spec/1`.

An action id has the form `<installation>/action/<name>/<version>`, the same form as runner and source ids. std actions are `telar.std/action/<name>/1`. `telar check` and `telar host` refuse any other id:

| Code | When | Fix |
| --- | --- | --- |
| `ACTION_ID_RENAMED` | The id is a retired std id, such as `telar.process` | Rename it to the id the refusal names, such as `telar.std/action/process/1` |
| `INVALID_ACTION_ID` | The id does not have the form `<installation>/action/<name>/<version>` | Rename the action to that form |

| Field | Type | Required | Purpose |
| --- | --- | --- | --- |
| `input` | struct contract | Yes | Validates arguments passed when a step calls the action |
| `output` | contract | Yes | Declares the action's result shape |
| `class` | authorization class | No | Names the risk or authorization class governing the action |
| `revert` | action | No | Names the compensating action for rollback |
| `release` | action | No | Names the cleanup action on cancel or close |
| `reversible` | boolean | No | Marks whether the action can be reverted (defaults to `false`) |
| `guide` | guide template | No | Renders context text for the action |

A protocol step invokes an action inside `then` by calling the handle (`runCmd({ ... })`). When the step runs, the engine validates the evaluated arguments against `input` and appends an `action-requested` fact. `telar host` executes each pending action and appends an `action-completed` fact. See [Trail](trail.md) for both fact payloads.

In scenarios (`telar check` and `telar test`), `world.actions` supplies stub return values for called actions instead of running host commands.

## Grants and secrets

`telar host` issues grants from `roster.grants[grantee]`. Every built-in std action accepts an optional string argument `grantee` that defaults to `"telar.std"`. Missing or narrow grants record `action-completed` with `ok: false` and code `GRANT_REFUSED`.

| Grant key | Shape | Matching rule |
| --- | --- | --- |
| `process` | `{ executable, args? \| argsPrefix? }[]` | Exact argv match with `args`, prefix match with `argsPrefix`, or empty argv when both are omitted. Setting both fails admission. |
| `roots` | `{ root }[]` | A relative path under the installation's state directory, without `..` segments; `config` is reserved, and `artifacts` names `share/<installation>/artifacts`. The grantee's pieces see it in `powers.roots` ([Seat runners](runners.md#powers)). |
| `network` | `{ scheme?, authority, methods?, pathPrefixes? }[]` | Defaults `scheme` to `"https"`, `methods` to `["GET"]`, and `pathPrefixes` to `["/"]`. Allowed methods are `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, and `HEAD`. |
| `clock` | boolean | Grants access to the wall clock. |
| `git` | `{ repos, pushBranches }` | Allows `telar.std/action/git-push/1` only for listed `owner/name` repos and branches. |

Actions that accept `secretRef` read the named key from `$XDG_CONFIG_HOME/telar/<name>/secrets.json` (default `~/.config/telar/<name>/secrets.json`). A missing secret records `SECRET_NOT_FOUND`.

## Built-in std actions

`telar host` dispatches seven built-in std actions.

### `telar.std/action/process/1`

Runs an OS command under a `process` grant.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `executable` | string | Yes | none | Command name or path |
| `args` | string[] | No | `[]` | Command arguments |
| `cwd` | string | No | none | Working directory |
| `grantee` | string | No | `"telar.std"` | Roster grant key |

Returns `{ exitCode: number, stdout: string, stderr: string }`.

### `telar.std/action/network/1`

Sends an HTTP or HTTPS request under a `network` grant.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `authority` | string | Yes | none | Host or `host:port` |
| `path` | string | Yes | none | Request path starting with `/` |
| `scheme` | `"http" \| "https"` | No | `"https"` | URL scheme |
| `method` | HTTP method | No | `"GET"` | `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, or `DELETE` |
| `body` | string | No | none | Request body |
| `secretRef` | string | No | none | Secret sent as `Authorization: Bearer <token>` |
| `grantee` | string | No | `"telar.std"` | Roster grant key |

Returns `{ status: number, body: string }`.

### `telar.std/action/git-push/1`

Pushes `HEAD` of a local repository to a granted remote branch under `process` (`git`) and `git` grants. It refuses force pushes, refspecs starting with `+` or `:`, branches pinned in `openReadingHeads`, and non-fast-forward updates.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repoDir` | string | Yes | none | Local git repository path |
| `repo` | string | Yes | none | Repo identifier checked against `git.repos` |
| `branch` | string | Yes | none | Target branch checked against `git.pushBranches` |
| `remote` | string | No | `"origin"` | Git remote name |
| `refspec` | string | No | none | Checked for history-rewriting prefixes |
| `force` | boolean | No | `false` | `true` is always refused |
| `openReadingHeads` | `{ branch, head }[] \| Record<string, string>` | No | `{}` | Pins listed branches against pushes |
| `grantee` | string | No | `"telar.std"` | Roster grant key |

Returns `{ repo: string, remote: string, branch: string, localHead: string, stdout: string, stderr: string }`.

### `telar.std/action/git-fetch/1`

Runs `git -C <repoDir> fetch -q <remote> <rev>` under a `process` grant.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repoDir` | string | Yes | none | Local git repository path |
| `rev` | string | Yes | none | Revision or ref to fetch |
| `remote` | string | No | `"origin"` | Git remote name |
| `grantee` | string | No | `"telar.std"` | Roster grant key |

Returns `{ fetched: string, stdout: string }`.

### `telar.std/action/git-grep-count/1`

Runs `git -C <repoDir> grep -c -F -- <pattern> [paths...]` under a `process` grant.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repoDir` | string | Yes | none | Local git repository path |
| `pattern` | string | Yes | none | Fixed-string search pattern |
| `paths` | string[] | No | `[]` | Optional path filters |
| `grantee` | string | No | `"telar.std"` | Roster grant key |

Returns an array of `{ file: string, count: number }`.

### `telar.std/action/github-checks/1`

Reads GitHub check runs and commit statuses for a commit under a `network` grant.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repo` | string | Yes | none | `owner/name` repository slug |
| `head` | string | Yes | none | Hex commit SHA |
| `apiScheme` | `"http" \| "https"` | No | `"https"` | GitHub API scheme |
| `apiAuthority` | string | No | `"api.github.com"` | GitHub API host or `host:port` |
| `secretRef` | string | No | none | Secret sent as a Bearer token |
| `grantee` | string | No | `"telar.std"` | Roster grant key |

Returns an object mapping each check name to `"green"`, `"pending"`, or `"failed"`.

### `telar.std/action/github-merge/1`

Verifies the merge gate and merges a GitHub pull request under a `network` grant. The merge gate checks that the pull request is open, its head SHA equals `head`, every name in `requiredChecks` is `"green"`, and `readingHeads` contains at least `requiredReadings` entries that all match `head`.

| Argument | Type | Required | Default | Notes |
| --- | --- | --- | --- | --- |
| `repo` | string | Yes | none | `owner/name` repository slug |
| `pr` | integer | Yes | none | Pull request number (`>= 1`) |
| `head` | string | Yes | none | Expected head commit SHA |
| `method` | `"merge" \| "squash" \| "rebase"` | No | `"merge"` | GitHub merge method |
| `requiredChecks` | string[] | No | `[]` | Check names that must be `"green"` |
| `requiredReadings` | integer | No | `0` | Minimum matching entries in `readingHeads` |
| `readingHeads` | string[] | No | `[]` | Head SHAs recorded by blind readings |
| `apiScheme` | `"http" \| "https"` | No | `"https"` | GitHub API scheme |
| `apiAuthority` | string | No | `"api.github.com"` | GitHub API host or `host:port` |
| `secretRef` | string | No | none | Secret sent as a Bearer token |
| `grantee` | string | No | `"telar.std"` | Roster grant key |

Returns `{ merged: boolean, sha: string, message: string }`.

## Error codes

When an action fails or is refused, `telar host` records `action-completed` with `ok: false`, a `code`, and `{ message }` in `output`.

| Code | Meaning |
| --- | --- |
| `UNSUPPORTED_ACTION` | Action id has no host handler |
| `INVALID_ARGS` | Missing or wrong-typed argument in `action-requested` |
| `INVALID_INPUT` | Action argument failed domain validation (such as an invalid repo slug or SHA) |
| `GRANT_REFUSED` | Roster lacks a matching grant for the requested power |
| `SECRET_NOT_FOUND` | `secretRef` is missing from `secrets.json` |
| `SECRET_ERROR` | `secrets.json` could not be read or parsed |
| `PROCESS_EFFECT_FAILED` | OS process failed to spawn or complete |
| `NETWORK_ERROR` | HTTP transport failed |
| `HISTORY_REWRITE_REFUSED` | `telar.std/action/git-push/1` refused `force: true` or a rewriting refspec |
| `PUSH_NOT_GRANTED` | Repo or branch is absent from the `git` grant |
| `HEAD_PINNED_BY_READINGS` | Target branch is listed in `openReadingHeads` |
| `NON_FAST_FORWARD_REFUSED` | Remote branch head is not an ancestor of local `HEAD` |
| `GIT_COMMAND_FAILED` | `git` exited non-zero or returned unexpected output |
| `MERGE_GATE_REFUSED` | Pull request is closed, head drifted, a required check is not green, or readings are not on `head` |
| `GITHUB_API_ERROR` | GitHub API returned a non-2xx status or transport error |
| `GITHUB_INVALID_RESPONSE` | GitHub API response JSON was malformed |

## Example

Save an installation that declares `telar.std/action/process/1` and grants `echo hello` to `telar.std`:

```ts
import { scenario } from "telar/scenario";
import {
  action,
  contract,
  defineClass,
  defineInstallation,
  fields,
  installation,
  protocol,
  role,
  step,
  t,
} from "telar/spec";

const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const runCmd = action("telar.std/action/process/1", {
  input: contract("proc-in", {
    executable: t.string({ nonEmpty: true }),
    args: t.array(t.string()),
  }),
  output: contract("proc-out", {
    exitCode: t.int(),
    stdout: t.string(),
    stderr: t.string(),
  }),
});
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
      then: [runCmd({ executable: "echo", args: ["hello"] })],
    }),
  ],
});

export const demo = defineInstallation({
  name: "demo",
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
CHECKED action-demo (1 scenarios, replay ok, cases 9eeb9610408c31b186a603a157b3e03552492b15629aab1235be528d1a4d5074)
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
