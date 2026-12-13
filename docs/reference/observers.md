# Observers

An observed [check](../learn/02-protocols-and-needs.md#check) in `telar.spec/1` may declare an [observer](../learn/04-world-and-powers.md#observer) describing how `telar host` (and `world.network` or `world.process` in scenarios) reads the [world](../learn/04-world-and-powers.md#world) for it ([ADR 0045](../adr/0045-an-observed-check-names-a-std-observer-and-the-host-reads-the-world-under-grants.md), [telar.trail/1](../design/telar.trail.v1.schema.json)). For a walkthrough, see [Write an observer](../guides/write-an-observer.md).

## Contract

On a check declaration (`telar.spec/1`), `observe` is optional and mutually exclusive with `evaluator`:

```ts
interface CheckObserve { observe?: { observer: string; params: Record<string, unknown> } } // params may hold { "$check": "<arg>" }
interface Observed { ok: boolean | null; evidence?: Evidence; unobservable?: string; waiting?: string } // null means "not yet"
interface Evidence { refs?: Ref[]; status?: number; durationMs?: number; readings?: Readings }
interface Ref { kind: string; id?: string; url?: string }
type Readings = Record<string, number>
```

- `{"$check": "<arg>"}` inside `params` resolves to the check's own input arg `<arg>`, verified against the check's `input` schema at spec admission.
- `observe.observer` names a std observer or one the installation declares with `defineObserver`. `telar check` refuses any other id with `UNKNOWN_OBSERVER`.
- An observer's powers are granted under its id's namespace: `telar.std/...` observers under `roster.grants["telar.std"]`, `acme/observe/<name>/<v>` under `roster.grants.acme`. The host sets the grantee from the observer it calls.
- When an observer answers `ok: null` with no `unobservable` reason (optionally carrying `waiting: "<why>"`), no `check-observed` fact is written and the check stays pending ("not yet", `stuck: false`, passing `telar status --check` with zero stuck notices). The host rewrites `check-waiting.json` (`{ why, since }`, keeping `since` while the waiting reason holds and dropping it once the check observes cleanly, drops the reason, errors, becomes unobservable, or stops being awaited) strictly outside `GateFault`, and appends `(<why>)` to the waiting need in [`telar status`](cli.md#telar-status), [`telar cases`](cli.md#telar-cases), [`telar case`](cli.md#telar-case), and [`telar show`](cli.md#telar-show). When `check-waiting.json` cannot be read, `telar status`, `telar cases`, and `telar host` read it as empty and print a `NOTE` on stderr; `telar check` does not read `check-waiting.json` because waiting is not a fault. `waiting` is refused with `INVALID_OBSERVER_RESPONSE` beside `ok: true | false`, beside `evidence`, alongside `unobservable`, or when it is not a non-empty string.
- Every gate follows the three-state contract ([ADR 0070](../adr/0070-gates-fail-to-a-named-seat-and-prove-on-real-work-before-blocking.md)): pending (`ok: null`, with or without `waiting`, or a single first-pass observer/command error), decided (`ok: true | false`), or broken (an explicit `unobservable: "<why>"` answer on Pass 1, or an observer/command error that fails again on the next consecutive host pass). The host writes no `check-observed` fact for unobservable or errored checks; each pass rewrites `check-unobservable.json` (`{ why, since }`, keeping `since` while the answer holds) and `check-errors.json` (`{ code, message, fix, consecutiveFailures }`) per awaited check (check, args, observer, and params). Any clean observation omits the check from `check-errors.json` and resets `consecutiveFailures` to `0`. When either `check-unobservable.json` or `check-errors.json` cannot be read, `telar status` and `telar check` read it as empty and print a `NOTE` on stderr. On a first-pass observer error (`consecutiveFailures: 1`), `telar status --json` keeps the error in `instances[].checkErrors` while affected cases stay `waiting` (`stuck: false`, `rows[].gateBroken: false`, zero `stuck-notice` messages) with `(retrying after <SAFE_CODE>)` appended in [`telar status`](cli.md#telar-status), [`telar show`](cli.md#telar-show), and [`telar case`](cli.md#telar-case) waiting text. `check-unobservable.json` entries (immediately) and `check-errors.json` entries with `consecutiveFailures >= 2` unify into one `GateFault` set that marks affected open cases stuck, delivers a deduplicated `stuck-notice` message on the trail (carrying only the safe fault category or code, never raw observer or command output; for observer errors, the episode is keyed by the check and its uninterrupted failure run so a code change while still failing updates the safe diagnostic code without sending another notice or wake, and only a clean observation ends the episode) to a named escalation seat in that pass ([Stuck seats](host.md#stuck-seats)), and renders `[gate broken]` distinctly from `waiting`: `gate broken (<check> <args>): <reason>` in host views ([`telar status`](cli.md#telar-status), [`telar case`](cli.md#telar-case), `STUCK <case> gate broken (<check> <args>): <reason>` in [`telar check`](cli.md#telar-check)) and `gate broken (<check>): <reason-or-code>` in seat-scoped views ([`telar show`](cli.md#telar-show)). `telar status --json` keeps `instances[].unobservable` and `instances[].checkErrors`. `unobservable` is refused with `INVALID_OBSERVER_RESPONSE` beside `ok: true | false`, `evidence`, or `waiting`, or when it is not a non-empty string.
- When an observer answers `ok: true | false`, `telar` writes `check-observed` with optional `evidence` (omitted when empty).
- A scenario can also stand in for any observer: a `world-event` check step may carry `evidence` in the same `Evidence` shape, and `telar test` writes it on the `check-observed` fact. The step takes `hint` or `evidence`, not both.
- Observer failures are isolated per awaited check: the pass continues for other checks, and the failed check carries `{ check, args, code, message, fix }` in `instances[].checkErrors` of `telar.status/2`.
- Advisory checks (`advisory: true` on [`check`](spec-core.md#check)) are observed once per state visit until a boolean verdict is recorded, then stop polling even on `ok: false`. When an advisory check's resolved args fail input validation, the host records one failed non-gating `check-observed` verdict with `method: { kind: "observed", invalid_args: true }` without invoking the observer. Their verdict is recorded on the trail and marked advisory in views, but they never gate the step, never suppress actionable debts, and never write observer errors or `unobservable` replies into `check-errors.json`, `check-unobservable.json`, `GateFault`, or `stuck-notice`. In scenarios, an observer error on an advisory check does not fail the scenario. Promoting an advisory check to gating (`advisory: false` or omitted) changes the spec hash and appears in [`telar case`](cli.md#telar-case) spec history.

## An installation's observers

An installation fills the observer seam with `defineObserver` from `telar/spec` and lists it in `defineInstallation({ observers })`:

```ts
import { defineObserver, type StandardSchema } from "telar/spec"; declare const flagParams: StandardSchema<{ readonly executable: string }>;
const flag = defineObserver({
  id: "acme/observe/flag/1",                    // <namespace>/observe/<name>/<v>
  params: flagParams,                           // Standard Schema, after $check resolution
  observe: ({ check, args, params }, powers) => {
    const out = powers.process({ executable: params.executable, args: [], stdin: JSON.stringify({ check, args }) });
    return { ok: out.stdout.trim() === "on", evidence: { refs: [{ kind: "flag", id: check }] } };
  },
});
```

- `telar check` admits `observe.params` that hold no `$check` reference with the observer's schema, and refuses bad params with `INVALID_OBSERVER_PARAMS` at `checks.<id>.observe.params.<path>`. Params with a `$check` reference are checked per check at host time.
- `telar check` (whenever the trail exists), [`telar update`](cli.md#telar-update), and the host (before adopting a changed spec) also admit every open case's awaited `observe` declaration, from the spec the case is pinned to, with `$check` resolved from the case's check args, against the new bundle's observers. A declaration the new observers do not accept refuses with `OBSERVER_BREAKS_OPEN_CASE`, naming the case, the check and the spec. Keep the observer accepting those params until the case ends. `telar update` and the host refuse a breaking bundle only when adopting a spec change. An observer-only change (the spec, roster and rules are unchanged) is caught only by `telar check`, so run it after `telar update`. The host does not stop its pass for such a change: it records `INVALID_OBSERVER_PARAMS` under `instances[].checkErrors` in `telar status --json` and goes on observing the other cases.
- `telar host` observes each awaited check with the `observe` declaration of the spec its case is pinned to, never a newer spec's. It resolves `$check`, calls the observer through the installation's QuickJS transport, and records its answer as for a std observer. An answer that breaks the shape below fails the check with `INVALID_OBSERVER_RESPONSE`.
- A thrown `ObserverError(code, message)` fails the check with that code. A refused power fails it with `GRANT_REFUSED`.
- A scenario runs the installation's observers when its world has `network` stubs or `process`, a list of process stubs (an empty list counts). After each step, every awaited check is observed as the host does. `powers.process` answers from the first stub matching `executable` (and `args` and `stdin` when the stub gives them), with `startedAt` and `endedAt` fixed at `1970-01-01T00:00:00Z`, as network stubs are. The grant rule is the host's own, shared code: the grantee is the namespace of the observer called, and an ungranted call is `GRANT_REFUSED`. An unmatched call is `PROCESS_UNSTUBBED`, and a `cwd` outside the roots is `CWD_OUTSIDE_ROOTS` ([Seat runners](runners.md#powers)), with the fixed scenario roots. A failure names the world key of the stubs that refused (`world.process.<check>` or `world.network.<check>`), or `world.<check>` when the observer failed by itself. Without either, checks wait for `world-event` steps.

```ts
import { scenario } from "telar/scenario"; import type { TelarSpecV1 } from "telar/spec"; declare const id: string, title: string, spec: TelarSpecV1;
scenario({ id, title, spec, world: { process: [
  { executable: "health", stdout: '{"ok":true}' },   // commandObserver, granted under telar.std
  { executable: "flags", stdout: "on" },              // acme/observe/flag/1, granted under acme
] } })
```

### The contract: `checkObserver`

`checkObserver(observer, fixture)` from `telar/contract` returns the rules an observer breaks, or `[]`:

```ts
import { checkObserver } from "telar/contract"; import type { AnyObserver, WorldPowers } from "telar/spec"; declare const flag: AnyObserver, world: (s: string) => WorldPowers;
checkObserver(flag, {
  params: { executable: "flags" },
  invalidParams: [{ params: { executable: "" }, path: ["executable"] }],
  cases: [
    { check: "launch", args: { env: "prod" }, powers: world("on"), ok: true },
    { check: "launch", args: { env: "prod" }, powers: world("pending"), ok: null },
  ],
});
```

| Rule | Holds when |
|---|---|
| `id` | the id is `<namespace>/observe/<name>/<v>`. |
| `params` | `params` is admitted and each `invalidParams` entry is refused at its `path`. |
| `answer` | each case answers its `ok`. |
| `evidence` | `ok: null` carries no evidence; `refs[].kind` is non-empty, `status` an integer 100–599, `durationMs` a non-negative integer, `readings` finite numbers. |
| `pure` | the same input and powers give the same answer. |
| `grant` | when cases supply powers, running with ungranted powers throws `GRANT_REFUSED`. |

All six standard observers (`commandObserver`, `httpStatusObserver`, `githubChecksObserver`, `githubPullObserver`, `githubUnstartedObserver`, `instanceCaseObserver`) are TypeScript `defineObserver` pieces in `telar/std` and pass `checkObserver` (with `http-status/1` and `github-checks/1` proven against [`docs/design/observers/std-http.json`](../design/observers/std-http.json)).

## Standard observers

### telar.std/observe/github-checks/1

Exported as `githubChecksObserver` from `telar/std` ([packages/telar/src/std/observe-github-checks.ts](../../packages/telar/src/std/observe-github-checks.ts)). An installation lists it in `defineInstallation({ observers: [githubChecksObserver], capabilities: ["network"] })`. Reads GitHub check runs (`/repos/{owner}/{name}/commits/{sha}/check-runs`) and commit statuses (`/repos/{owner}/{name}/commits/{sha}/status`) for a commit SHA: `head` itself, or with `at: "merge-commit"` the merge commit of the latest merged pull request whose head is `head`.

- **Params:**
  - Direct: `{ owner, name, required?, requiredPrefixes?, allReported?, minChecks?, exclude?, after?, at?, failOnMergeConflict?, startupRetries?, head?, base?, apiScheme?, apiAuthority? }`
  - Table lookup: `{ repo: { "$check": "repo" }, head: { "$check": "head" }, after?, at?, failOnMergeConflict?, startupRetries?, byRepo: { "<repo>": { owner, name, required?, requiredPrefixes?, allReported?, minChecks?, exclude?, after?, at?, failOnMergeConflict?, startupRetries?, base?, apiScheme?, apiAuthority? } } }`
  - Selectors: each entry must specify at least one of non-empty `required` (exact check names), non-empty `requiredPrefixes` (every prefix must match at least one non-excluded check), or `allReported: true` (every non-excluded reported check and commit status). `minChecks` (positive safe integer `>= 1`, default `1`) is valid only when `allReported: true`. `exclude` lists exact names ignored by `allReported` and `requiredPrefixes`, and workflow names or paths ignored by the [startup failure read](#startup-failures). `after` is an optional ISO-8601 timestamp with explicit timezone (`Z` or `±HH:MM`) downgrading stale failures at or before that time to pending. `failOnMergeConflict` is an optional boolean that enables pull-request merge-conflict inspection while commit checks are pending; a per-entry value overrides a top-level value on `byRepo`. `at` is `"head"` or `"merge-commit"` and picks the commit whose checks are read; a per-entry value overrides a top-level value on `byRepo`, which overrides an `at` check argument, and `"head"` applies only when none is present. Any other value, including `null`, is refused at its `path` on admission, and an `at` check argument with such a value is refused with `INVALID_OBSERVER_PARAMS` at run time even when a configured `at` overrides it. `startupRetries` is an optional non-negative safe integer: how many startup failures of one workflow at the commit are restarted before CI counts as failed; a per-entry value overrides a top-level value on `byRepo`. `base` is an optional non-empty branch name set per entry only (no top-level or check-argument form). With `base`, every pull request lookup (the merged pull request for `at: "merge-commit"` and merge-conflict inspection) keeps only pull requests whose `base.ref` equals it. Any other value is refused at its `path` on admission.
  - Defaults: `apiScheme = "https"`, `apiAuthority = "api.github.com"`, `minChecks = 1` (when `allReported: true`), `at = "head"`, `failOnMergeConflict = false`, `startupRetries = 0`.
- **Grants:** `capabilities: ["network"]` and `network` GET to `{apiScheme}://{apiAuthority}/repos/...` on `roster.grants["telar.std"]`.
- **Credentials:** Resolved in Rust for `https://api.github.com` only (`GH_TOKEN`, then `GITHUB_TOKEN`, then `gh auth token --hostname github.com` probing `/opt/homebrew/bin/gh`, `/usr/local/bin/gh`, `/usr/bin/gh` before non-shim `PATH` entries with working directory `/`, caching only non-empty tokens, otherwise anonymous). No `secretRef` or `secrets` grant entry is needed; a 401, 403, or 404 with no credential refuses with `GITHUB_AUTH_MISSING`.
- **Result:**
  - `ok: false` when any matched check failed (fails immediately even while another prefix is missing or `minChecks` is not yet met), when a workflow at the commit never started more than `startupRetries` times, or when merge-conflict inspection finds a conflict.
  - `ok: true` when every selector requirement is met (`allReported` meets `minChecks`, every prefix in `requiredPrefixes` matches at least one non-excluded check, every name in `required` is present) and every matched check succeeded (`success`, `neutral`, or `skipped`).
  - `ok: null` otherwise (pending, not yet reported, or below `minChecks`).
  - With `at: "merge-commit"` the observer picks the merged pull request by the same rule as [`github-pull/1`](#telarstdobservegithub-pull1), so for the same `head` and `base` both checks name the same pull request and merge commit. Any non-2xx status on `/commits/{head}/pulls` refuses with `GITHUB_API_ERROR`. When no merged pull request is picked, or the picked one has no 40-hex `merge_commit_sha`, it returns `ok: null` and reads no checks. Otherwise it evaluates the selectors and `after` on that `merge_commit_sha`. Merge-conflict inspection does not run in this mode.
  - <a id="startup-failures"></a>Startup failures: a workflow that never starts creates no check runs, so its checks stay pending. When the checks are `ok: null` and the commit is a full 40-hex sha, the observer reads every page of `/actions/runs?head_sha={sha}` (no request for a green or failed verdict or a short sha). It keeps runs whose `head_sha` is the commit and whose `name` or `path` is not in `exclude`, and groups them by `workflow_id` and `event`. A run never started when its `conclusion` is `startup_failure` or `action_required`, or its `status` is `action_required`. With `after`, a run or attempt last updated (`updated_at`, else `run_started_at`) at or before it is stale and is not counted, as a stale failed check is pending. A group counts when its latest run (by id) never started, and its count is its runs that never started plus, for a rerun run (`run_attempt` above 1), its earlier attempts that never started (read from `/actions/runs/{id}/attempts/{n}`). A group whose count is above `startupRetries` makes the result `ok: false`. With the default `0`, the first startup failure is failed CI. With `startupRetries: 1`, the first one stays `ok: null` while [`github-unstarted/1`](#telarstdobservegithub-unstarted1) owes a restart, and the next one is failed CI.
  - Merge-conflict inspection runs only when commit checks are `ok: null` and `failOnMergeConflict` is `true` (zero extra requests when `false` or when checks already returned `ok: true` or `ok: false`). It reads `/commits/{head}/pulls` (treating HTTP `422` as `ok: null`) and, for each open pull request whose `head.sha` matches `head` (and whose `base.ref` equals `base` when set), reads `/pulls/{number}`. It returns `ok: false` on the first pull request whose detail response still has `state: "open"`, has `head.sha` matching the full `head.sha` from `/commits/{head}/pulls` (case-insensitively), has `base.ref` equal to `base` when `base` is set, and reports `mergeable: false` or `mergeable_state: "dirty"`. Either conflict signal takes precedence even if the other field is `null` or `"unknown"`. Pull requests whose detail response is closed, lacks `head.sha`, advanced to a different `head.sha`, was retargeted away from `base`, or reports neither conflict signal (for example `mergeable: null` with `mergeable_state: "unknown"`, or `mergeable: true`) do not fail and leave the result `ok: null` unless another matching open pull request conflicts.
  - `/check-runs`, `/status` and `/actions/runs` are paginated with bounded pages (`per_page=100`, up to 10 pages); non-array payloads, contradictory empty pages, or pagination beyond 10 pages refuse with `GITHUB_API_ERROR`.
- **Evidence (when `ok` is boolean):**
  - `refs`: `{ kind: "check-run", id, url? }` for each matched run (using the run's numeric/string `id` or check name, and `html_url` / `details_url` / `target_url`), `{ kind: "workflow-run", id, url? }` for every run and earlier attempt that never started when failing on startup failures (an attempt's `id` is `<run id>/attempts/<n>`), or `[{ kind: "pull-request", id, url? }]` when failing on a merge conflict. With `at: "merge-commit"`, `{ kind: "commit", id: <merge_commit_sha> }` and `{ kind: "pull-request", id, url? }` come before the check-run refs.
  - `durationMs`: span in milliseconds from the earliest `started_at` to the latest `completed_at` across matched runs (omitted when timestamps are absent).

### telar.std/observe/github-pull/1

Exported as `githubPullObserver` from `telar/std` ([packages/telar/src/std/observe-github-pull.ts](../../packages/telar/src/std/observe-github-pull.ts)). An installation lists it in `defineInstallation({ observers: [githubPullObserver], capabilities: ["network"] })`. Reads pull requests associated with a commit SHA (`/repos/{owner}/{name}/commits/{head}/pulls`) to observe whether a pull request with that head merged.

- **Params:**
  - Direct: `{ owner, name, head?, base?, apiScheme?, apiAuthority? }`
  - Table lookup: `{ repo: { "$check": "repo" }, head: { "$check": "head" }, byRepo: { "<repo>": { owner, name, base?, apiScheme?, apiAuthority? } } }`
  - `base` is an optional non-empty branch name set per entry only. Any other value is refused at its `path` on admission.
  - Merged pull rule, shared with [`github-checks/1`](#telarstdobservegithub-checks1) at `at: "merge-commit"`: the observer reads every page of `/commits/{head}/pulls` (`per_page=100`, up to 10 pages; a full tenth page refuses with `GITHUB_API_ERROR`) and keeps pull requests whose `head.sha` matches `head` (and whose `base.ref` equals `base` when set). Among those with `merged_at`, it prefers the ones with a 40-hex `merge_commit_sha` when any exist, then picks the latest `merged_at`, then the larger pull request number. That pull request supplies the evidence.
  - Defaults: `apiScheme = "https"`, `apiAuthority = "api.github.com"`.
- **Grants:** `capabilities: ["network"]` and `network` GET to `{apiScheme}://{apiAuthority}/repos/...` on `roster.grants["telar.std"]`.
- **Credentials:** Resolved in Rust for `https://api.github.com` only, through the same `GITHUB_PIECES` rule as [`github-checks/1`](#telarstdobservegithub-checks1). No `secretRef` or `secrets` grant entry is needed; a 401, 403, or 404 with no credential refuses with `GITHUB_AUTH_MISSING`.
- **Result:**
  - `ok: true` when any pull request with `head.sha == head` has `merged_at` set. With several merged pull requests on one head, the [merged pull rule](#telarstdobservegithub-pull1) above picks one.
  - `ok: null` when an open pull request matches `head` and none merged.
  - `ok: null` with `unobservable: "no pull request has head <head> in <owner>/<name>"` (ending ` into <base>` when the entry names `base`) when GitHub returns an empty list (`[]`) or no pull request with that head.
  - `ok: false` when every pull request matching `head` is closed without a merge.
  - HTTP `422` refuses with `GITHUB_UNKNOWN_COMMIT`.
- **Evidence (when `ok` is boolean):**
  - When `ok: true`: `at` is `merged_at` formatted as canonical UTC (`YYYY-MM-DDTHH:MM:SS.sssZ`), and `refs` holds `{ kind: "pull-request", id: String(number), url: html_url }` and `{ kind: "commit", id: merge_commit_sha }`.
  - When `ok: false`: `refs` holds `{ kind: "pull-request", id: String(number), url: html_url }` for each closed unmerged pull request.

### telar.std/observe/github-unstarted/1

Exported as `githubUnstartedObserver` from `telar/std` ([packages/telar/src/std/observe-github-unstarted.ts](../../packages/telar/src/std/observe-github-unstarted.ts)). An installation lists it in `defineInstallation({ observers: [githubUnstartedObserver], capabilities: ["network"] })`. It tells a step when a workflow at the commit never started and a restart is still owed, so the step can call [`github-restart-runs/1`](actions.md#telarstdactiongithub-restart-runs1).

- **Params:** The same as [`github-checks/1`](#telarstdobservegithub-checks1), so one params object serves both checks. It reads `at`, `base`, `exclude`, `after` and `startupRetries` and ignores the selectors.
- **Grants and credentials:** The same as `github-checks/1`.
- **Result:**
  - `ok: true` when some workflow at the commit has a startup failure count of at least 1 and at most `startupRetries`, by the [startup failure read](#startup-failures) of `github-checks/1`.
  - `ok: null` otherwise: no workflow is waiting to start, the count is above `startupRetries` (then `github-checks/1` answers `ok: false`), `head` is a short sha, or with `at: "merge-commit"` no merged pull request is picked. With the default `startupRetries = 0` it never answers `ok: true`.
- **Evidence (when `ok: true`):** `refs` holds `{ kind: "workflow-run", id, url? }` for each run and earlier attempt that never started.

### telar.std/observe/http-status/1

Exported as `httpStatusObserver` from `telar/std` ([packages/telar/src/std/observe-http-status.ts](../../packages/telar/src/std/observe-http-status.ts)). An installation lists it in `defineInstallation({ observers: [httpStatusObserver], capabilities: ["network"] })`. Performs an HTTP GET against a configured endpoint and optionally verifies a JSON body field against `head`.

- **Params:**
  - Direct: `{ url, expectStatus, versionField?, head?, secretRef? }`
  - Table lookup: `{ project: { "$check": "project" }, head?: { "$check": "head" }, byProject: { ... } }` or `byRepo` with `repo`.
- **Grants:** `capabilities: ["network"]` and `network` GET to the endpoint URL's scheme, authority, and path prefix on `roster.grants["telar.std"]` (with `secrets: ["env:NAME"]` or `secrets: ["github:token"]` on the matching `(method, pathPrefixes)` grant entry when `secretRef` is set).
- **Secrets:** Optional `secretRef` (`"env:NAME"` for HTTPS or loopback HTTP, or `"github:token"` for `https://api.github.com` only; see [Grants and secrets](actions.md#grants-and-secrets)) resolved in Rust and sent as `Authorization: Bearer <token>`.
- **Result:**
  - `ok: false` when the HTTP status differs from `expectStatus`.
  - `ok: true` when the status matches and either `versionField` is unset or the dot-path string field in the JSON body equals `head`.
  - `ok: null` when the status matches and `versionField` is set but missing or not yet equal to `head`.
- **Evidence (when `ok` is boolean):**
  - `refs`: `[{ kind: "http", url }]` for the checked URL.
  - `status`: observed HTTP status code (`100..=599`).

### telar.std/observe/command/1

Written in TypeScript on `defineObserver`, as `commandObserver` in `telar/std` ([packages/telar/src/std/observe-command.ts](../../packages/telar/src/std/observe-command.ts)). An installation lists it: `defineInstallation({ observers: [commandObserver] })`. It runs one granted executable with `{ "check": "<id>", "args": { ... }, "roots": { ... } }` on stdin (`roots` carries `powers.roots`, mapping `config` and each root granted to `telar.std` to its absolute path), and parses `{ "ok": true | false | null, "evidence"?: ... }` from stdout.

- **Params:**
  - Direct: `{ executable, args?: string[], cwd? }`
  - Table lookup: `byRepo` (keyed by `repo`) or `byProject` (keyed by `project`), each a table of direct entries. A top-level `cwd` applies to an entry that has none.
  - A relative `cwd` is relative to the configuration's directory and must stay inside it. An absolute `cwd` must be inside a root granted to `telar.std` ([Seat runners](runners.md#powers)). Anything else is `CWD_OUTSIDE_ROOTS`. Without `cwd`, the command runs in the configuration's directory.
- **Grants:** `process` under `roster.grants["telar.std"]`, matching `executable` and `args`.
- **Result:**
  - `ok`: parsed from stdout JSON (`true`, `false`, or `null`; empty stdout is `null`).
  - Non-zero exit code fails the check with `OBSERVER_COMMAND_FAILED`.
- **Evidence (when `ok` is boolean):**
  - Optional `evidence` object from stdout JSON, validated against the `Evidence` shape (`refs`, `status`, `durationMs`, `readings`). Malformed evidence fails with `INVALID_OBSERVER_RESPONSE`.

### telar.std/observe/instance-case/1

Exported as `instanceCaseObserver` (`INSTANCE_CASE_OBSERVER_ID`) from `telar/std` ([packages/telar/src/std/observe-instance-case.ts](../../packages/telar/src/std/observe-instance-case.ts)). Written on `defineObserver` over `powers.read.instanceCase` ([Reading the trail](runners.md#reading-the-trail-powersread)) for [check](../learn/02-protocols-and-needs.md#check) observations. Observes a case's phase and state in another registered `telar` instance on the same machine without reading case payloads.

- **Params (or check `args`):** `{ instance, case, donePhases?: ("closed" | "cancelled")[], failStates?: string[] }`. `instance` must match the canonical installation identifier `^[a-z][a-z0-9-]*$`.
- **Grants:** `capabilities: ["read"]` on `defineInstallation` and `instances` (`"*"` or canonical installation names) on `roster.grants["telar.std"]`.
- **Result:**
  - `ok: true` when the case exists and `phase` is in `donePhases` (default `["closed", "cancelled"]`).
  - `ok: false` when the case exists, `phase === "open"`, and `state` is in `failStates`.
  - `ok: null` when the instance is unregistered, has no trail, the case does not exist, or the case is open in any other state.
  - Registration, path, symlink, or trail access faults (`INVALID_REGISTRATION`, `TRAIL_ERROR`, `HOME_ERROR`, `INVALID_INSTANCE`) surface as failing check probes rather than `ok: null` ([Reading the trail](runners.md#reading-the-trail-powersread)).
- **Evidence (when `ok` is boolean):**
  - `refs`: `[{ kind: "instance-case", id: "<instance>/<case>" }, { kind: "case-phase", id: "<phase>" }, { kind: "case-state", id: "<state>" }]`.

## Refusal codes

| Code | Meaning |
|---|---|
| `GRANT_REFUSED` | The observer's namespace lacks the required `network`, `process`, `read`, or `instances` grant in `roster.grants`. |
| `INVALID_INSTANCE` | `instance` does not match the canonical installation identifier `^[a-z][a-z0-9-]*$`. |
| `INVALID_REGISTRATION` | Target instance `host.json` is malformed, unreadable, or declares a different `name`. |
| `TRAIL_ERROR` | Target instance trail directory or `trail.sqlite` cannot be probed or read. |
| `UNKNOWN_OBSERVER` | `observe.observer` is not declared by the installation (at `telar check`). |
| `OBSERVER_BREAKS_OPEN_CASE` | The new bundle's observers refuse an open case's awaited `observe` declaration (at `telar check` and host adoption). |
| `SECRET_NOT_GRANTED` | Named `secretRef` is not listed in `secrets` on the matching `(method, pathPrefixes)` grant entry in `roster.grants`. |
| `SECRET_NOT_FOUND` | Environment variable named by `env:NAME` is unset or empty, or no GitHub token is available for `"github:token"`. |
| `SECRET_ERROR` | Environment variable named by `env:NAME` contains invalid control characters. |
| `GITHUB_AUTH_MISSING` | GitHub API returned 401, 403, or 404 with no credential (`gh auth login`, or set `GH_TOKEN`). |
| `GITHUB_UNKNOWN_COMMIT` | GitHub API returned 422 because `head` is not in `owner/name`. |
| `INVALID_OBSERVER_PARAMS` | `observe.params` is missing a required field or lookup key. |
| `INVALID_OBSERVER_RESPONSE` | Endpoint or command returned invalid JSON or malformed `evidence`. |
| `OBSERVER_COMMAND_FAILED` | Command observer exited non-zero. |
| `GITHUB_API_ERROR` / `NETWORK_ERROR` | Transport or upstream error. |

## Evidence and readings vocabulary

`check-observed` stores `evidence` on `telar.trail/1` as an additive optional field (old trails without `evidence` replay identically):

| Field | Type | Meaning |
|---|---|---|
| `refs` | `Array<{ kind, id?, url? }>` | External references backing the observation (for example `check-run` with run `id` and `url`, or `http` with `url`). |
| `status` | integer (`100..=599`) | Observed HTTP status code. |
| `durationMs` | integer (`>= 0`) | Observed duration in milliseconds (for example CI wall-clock duration). |
| `readings` | `Record<string, number>` | Named exact JSON numbers for measures. Unknown values are absent, never `0`. Shared trail reading keys: `tokens.input`, `tokens.output`, `tokens.cacheRead`, `tokens.cacheWrite`, `tokens.cacheWrite1h`, `usd`, `durationMs`, plus installation-defined measure names. |

## API entries

### `ObserverError`
```ts
import { ObserverError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof ObserverError>, [code: string, message: string]>, Eq<Flat<ObserverError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "ObserverError"`) thrown by an observer or [`defineObserver`](#defineobserver) with `code` and `message`. See [Observer](../learn/04-world-and-powers.md#observer).

### `defineObserver`
```ts
import { defineObserver, type DefineObserverInput, type Observer, type ObserverId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineObserver, <const Id extends ObserverId, Params>(input: DefineObserverInput<Id, Params>) => Observer<Id, Params>> = true;
```
Declares a frozen [`Observer`](#observer) validating `params` synchronously; throws [`ObserverError`](#observererror) (`INVALID_OBSERVER`, `INVALID_INPUT`, or `INVALID_OBSERVER_PARAMS`). See [Observer](../learn/04-world-and-powers.md#observer).

### `isValidObserverId`
```ts
import { isValidObserverId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidObserverId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<namespace>/observe/<name>/<v>` (lowercase alphanumeric/hyphens, dotted namespace, positive integer version). See [Observer](../learn/04-world-and-powers.md#observer).

### `evidenceProblems`
```ts
import { evidenceProblems } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof evidenceProblems, (raw: unknown) => string[]> = true;
```
Validates a raw [`Evidence`](#evidence) payload (keys, canonical UTC `at`, `refs`, HTTP `status`, `durationMs`, finite `readings`) and returns problem descriptions (`[]` when valid). See [Observer](../learn/04-world-and-powers.md#observer).

### `workEvidenceProblems`
```ts
import { workEvidenceProblems } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof workEvidenceProblems, (raw: unknown) => string[]> = true;
```
Validates a raw [`WorkEvidence`](#workevidence) payload, additionally refusing `at` and `durationMs` because work records carry `startedAt`/`endedAt`. See [Runner](../learn/04-world-and-powers.md#runner).

### `AnyObserver`
```ts
import type { AnyObserver, Observed, ObserverId, RunnerOptionValidation, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyObserver, { readonly id: ObserverId; readonly admitParams: (raw: unknown) => RunnerOptionValidation<unknown>; readonly dispatch: (args: unknown, powers: WorldPowers) => Observed }> = true;
```
Type-erased observer contract interface accepted by `defineInstallation({ observers })` and `checkObserver`. See [Observer](../learn/04-world-and-powers.md#observer).

### `DefineObserverInput`
```ts
import type { DefineObserverInput, Observed, ObserveInput, StandardSchema, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DefineObserverInput<"acme/observe/o/1", string>, { readonly id: "acme/observe/o/1"; readonly params: StandardSchema<string>; readonly observe: (input: ObserveInput<string>, powers: WorldPowers) => Observed }> = true;
```
Declaration input passed to [`defineObserver`](#defineobserver), pairing `id`, `params` schema, and `observe`. See [Observer](../learn/04-world-and-powers.md#observer).

### `ObserveInput`
```ts
import type { ObserveInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ObserveInput<string>, { readonly check: string; readonly args: Readonly<Record<string, unknown>>; readonly params: string }> = true;
```
Argument object passed to `Observer.observe` with the check id, resolved check `args`, and decoded `params`. See [Observer](../learn/04-world-and-powers.md#observer) and [Check](../learn/02-protocols-and-needs.md#check).

### `Observed`
```ts
import type { Evidence, Observed } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Observed, { readonly ok: boolean | null; readonly evidence?: Evidence; readonly unobservable?: string; readonly waiting?: string }> = true;
```
Observation verdict returned by an observer: `ok: true | false` with optional [`Evidence`](#evidence), or `ok: null` for "not yet", with mutually exclusive optional `waiting` (non-fault waiting reason) or `unobservable` (nothing to observe; [Contract](#contract)). See [Observer](../learn/04-world-and-powers.md#observer).

### `Observer`
```ts
import type { AnyObserver, DefineObserverInput, Observer, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<Observer<"acme/observe/o/1", string>>, Flat<Omit<AnyObserver, "id"> & { readonly id: "acme/observe/o/1"; readonly params: StandardSchema<string>; readonly observe: DefineObserverInput<"acme/observe/o/1", string>["observe"] }>> = true;
```
Typed observer object returned by [`defineObserver`](#defineobserver), preserving `id`, `params`, and `observe` alongside [`AnyObserver`](#anyobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `ObserverId`
```ts
import type { ObserverId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ObserverId, `${string}/observe/${string}/${number}`> = true;
```
Template literal string type `<namespace>/observe/<name>/<v>` identifying a declared observer. See [Observer](../learn/04-world-and-powers.md#observer).

### `Evidence`
```ts
import type { Evidence, EvidenceRef, Readings } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Evidence, { readonly at?: string | undefined; readonly refs?: readonly EvidenceRef[] | undefined; readonly status?: number | undefined; readonly durationMs?: number | undefined; readonly readings?: Readings | undefined }> = true;
```
Structured observation evidence recorded on `check-observed` (`at`, `refs`, `status`, `durationMs`, `readings`). See [Observer](../learn/04-world-and-powers.md#observer) and [Trail](../learn/01-why-telar.md#trail).

### `EvidenceRef`
```ts
import type { EvidenceRef } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<EvidenceRef, { readonly kind: string; readonly id?: string | undefined; readonly url?: string | undefined }> = true;
```
External reference backing an observation (`kind`, optional `id` and `url`, such as a check run or pull request). See [Observer](../learn/04-world-and-powers.md#observer).

### `Readings`
```ts
import type { Readings } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Readings, { readonly "tokens.input"?: number | undefined; readonly "tokens.output"?: number | undefined; readonly "tokens.cacheRead"?: number | undefined; readonly "tokens.cacheWrite"?: number | undefined; readonly "tokens.cacheWrite1h"?: number | undefined; readonly usd?: number | undefined; readonly [key: string]: number | undefined }> = true;
```
Open map of finite numeric measure readings (`tokens.*`, `usd`, and custom installation measures). See [Observer](../learn/04-world-and-powers.md#observer).

### `WorkEvidence`
```ts
import type { Evidence, WorkEvidence } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<WorkEvidence, Omit<Evidence, "at" | "durationMs"> & { readonly readingsScope?: "turn" | undefined }> = true;
```
Subset of [`Evidence`](#evidence) attached to runner work records, omitting `at` and `durationMs`, with an optional [`readingsScope: "turn"`](trail.md#world-evidence-and-readings). See [Runner](../learn/04-world-and-powers.md#runner).

### `COMMAND_OBSERVER_ID`
```ts
import { COMMAND_OBSERVER_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof COMMAND_OBSERVER_ID, "telar.std/observe/command/1"> = true;
```
Constant observer identifier `"telar.std/observe/command/1"` for [`commandObserver`](#commandobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `commandObserver`
```ts
import { commandObserver, type COMMAND_OBSERVER_ID, type CommandParams } from "telar/std"; import type { Observer } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof commandObserver, Observer<typeof COMMAND_OBSERVER_ID, CommandParams>> = true;
```
Standard command observer running a granted executable with `{ check, args, roots }` on stdin and parsing `{ ok, evidence? }` from stdout. See [Observer](../learn/04-world-and-powers.md#observer) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `CommandEntry`
```ts
import type { CommandEntry } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CommandEntry, { readonly executable: string; readonly args?: readonly string[]; readonly cwd?: string }> = true;
```
Direct command specification (`executable`, optional `args` and `cwd`) for [`commandObserver`](#commandobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `CommandParams`
```ts
import type { CommandEntry, CommandParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<CommandParams, CommandEntry | { readonly byRepo: Readonly<Record<string, CommandEntry>>; readonly repo?: string; readonly cwd?: string } | { readonly byProject: Readonly<Record<string, CommandEntry>>; readonly project?: string; readonly cwd?: string }> = true;
```
Direct [`CommandEntry`](#commandentry) or `byRepo`/`byProject` lookup table accepted by [`commandObserver`](#commandobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `GITHUB_CHECKS_OBSERVER_ID`
```ts
import { GITHUB_CHECKS_OBSERVER_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof GITHUB_CHECKS_OBSERVER_ID, "telar.std/observe/github-checks/1"> = true;
```
Constant observer identifier `"telar.std/observe/github-checks/1"` for [`githubChecksObserver`](#githubchecksobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `githubChecksObserver`
```ts
import { githubChecksObserver, type GITHUB_CHECKS_OBSERVER_ID, type GithubChecksParams } from "telar/std"; import type { Observer } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof githubChecksObserver, Observer<typeof GITHUB_CHECKS_OBSERVER_ID, GithubChecksParams>> = true;
```
Standard observer reading GitHub commit check-runs and statuses under `powers.network` against `required`, `requiredPrefixes`, or `allReported`. See [Observer](../learn/04-world-and-powers.md#observer) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `GithubChecksEntry`
```ts
import type { GithubChecksEntry } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: Eq<Flat<GithubChecksEntry>, { readonly owner: string; readonly name: string; readonly head?: string; readonly base?: string; readonly apiScheme?: "http" | "https"; readonly apiAuthority?: string; readonly required?: readonly string[]; readonly requiredPrefixes?: readonly string[]; readonly allReported?: boolean; readonly minChecks?: number; readonly exclude?: readonly string[]; readonly after?: string; readonly at?: "head" | "merge-commit"; readonly failOnMergeConflict?: boolean; readonly startupRetries?: number }> = true;
```
Direct repository configuration for [`githubChecksObserver`](#githubchecksobserver), requiring at least one of `required`, `requiredPrefixes`, or `allReported: true`, with an optional `base` branch that filters pull request lookups. See [Observer](../learn/04-world-and-powers.md#observer).

### `GithubChecksParams`
```ts
import type { GithubChecksEntry, GithubChecksParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GithubChecksParams, GithubChecksEntry | { readonly byRepo: Readonly<Record<string, GithubChecksEntry>>; readonly repo?: string; readonly head?: string; readonly after?: string; readonly at?: "head" | "merge-commit"; readonly failOnMergeConflict?: boolean; readonly startupRetries?: number; readonly apiScheme?: "http" | "https"; readonly apiAuthority?: string }> = true;
```
Direct [`GithubChecksEntry`](#githubchecksentry) or `byRepo` lookup table accepted by [`githubChecksObserver`](#githubchecksobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `GITHUB_PULL_OBSERVER_ID`
```ts
import { GITHUB_PULL_OBSERVER_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof GITHUB_PULL_OBSERVER_ID, "telar.std/observe/github-pull/1"> = true;
```
Constant observer identifier `"telar.std/observe/github-pull/1"` for [`githubPullObserver`](#githubpullobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `githubPullObserver`
```ts
import { githubPullObserver, type GITHUB_PULL_OBSERVER_ID, type GithubPullParams } from "telar/std"; import type { Observer } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof githubPullObserver, Observer<typeof GITHUB_PULL_OBSERVER_ID, GithubPullParams>> = true;
```
Standard observer checking GitHub pull requests for a commit SHA (`ok: true` when merged, `ok: false` when closed unmerged, `ok: null` while open or absent). See [Observer](../learn/04-world-and-powers.md#observer).

### `GithubPullEntry`
```ts
import type { GithubPullEntry } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GithubPullEntry, { readonly owner: string; readonly name: string; readonly head?: string; readonly base?: string; readonly apiScheme?: "http" | "https"; readonly apiAuthority?: string }> = true;
```
Direct repository configuration (`owner`, `name`, optional `head`, `base`, `apiScheme`, `apiAuthority`) for [`githubPullObserver`](#githubpullobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `GithubPullParams`
```ts
import type { GithubPullEntry, GithubPullParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<GithubPullParams, GithubPullEntry | { readonly byRepo: Readonly<Record<string, GithubPullEntry>>; readonly repo?: string; readonly head?: string; readonly apiScheme?: "http" | "https"; readonly apiAuthority?: string }> = true;
```
Direct [`GithubPullEntry`](#githubpullentry) or `byRepo` lookup table accepted by [`githubPullObserver`](#githubpullobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `GITHUB_UNSTARTED_OBSERVER_ID`
```ts
import { GITHUB_UNSTARTED_OBSERVER_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof GITHUB_UNSTARTED_OBSERVER_ID, "telar.std/observe/github-unstarted/1"> = true;
```
Constant observer identifier `"telar.std/observe/github-unstarted/1"` for [`githubUnstartedObserver`](#githubunstartedobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `githubUnstartedObserver`
```ts
import { githubUnstartedObserver, type GITHUB_UNSTARTED_OBSERVER_ID, type GithubChecksParams } from "telar/std"; import type { Observer } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof githubUnstartedObserver, Observer<typeof GITHUB_UNSTARTED_OBSERVER_ID, GithubChecksParams>> = true;
```
Standard observer that answers `ok: true` while a workflow at a commit never started and a restart is owed within `startupRetries`, as specified in [github-unstarted/1](#telarstdobservegithub-unstarted1). See [Observer](../learn/04-world-and-powers.md#observer).

### `HTTP_STATUS_OBSERVER_ID`
```ts
import { HTTP_STATUS_OBSERVER_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof HTTP_STATUS_OBSERVER_ID, "telar.std/observe/http-status/1"> = true;
```
Constant observer identifier `"telar.std/observe/http-status/1"` for [`httpStatusObserver`](#httpstatusobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `httpStatusObserver`
```ts
import { httpStatusObserver, type HTTP_STATUS_OBSERVER_ID, type HttpStatusParams } from "telar/std"; import type { Observer } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof httpStatusObserver, Observer<typeof HTTP_STATUS_OBSERVER_ID, HttpStatusParams>> = true;
```
Standard observer performing an HTTP GET under `powers.network`, checking `expectStatus` and optionally matching a JSON `versionField` against `head`. See [Observer](../learn/04-world-and-powers.md#observer) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `HttpStatusEntry`
```ts
import type { HttpStatusEntry } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<HttpStatusEntry, { readonly url: string; readonly expectStatus: number; readonly versionField?: string; readonly head?: string; readonly secretRef?: string }> = true;
```
Direct endpoint specification (`url`, `expectStatus`, optional `versionField`, `head`, `secretRef`) for [`httpStatusObserver`](#httpstatusobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `HttpStatusParams`
```ts
import type { HttpStatusEntry, HttpStatusParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<HttpStatusParams, HttpStatusEntry | { readonly byProject: Readonly<Record<string, HttpStatusEntry>>; readonly project?: string; readonly head?: string; readonly secretRef?: string } | { readonly byRepo: Readonly<Record<string, HttpStatusEntry>>; readonly repo?: string; readonly head?: string; readonly secretRef?: string }> = true;
```
Direct [`HttpStatusEntry`](#httpstatusentry) or `byProject`/`byRepo` lookup table accepted by [`httpStatusObserver`](#httpstatusobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `INSTANCE_CASE_OBSERVER_ID`
```ts
import { INSTANCE_CASE_OBSERVER_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof INSTANCE_CASE_OBSERVER_ID, "telar.std/observe/instance-case/1"> = true;
```
Constant observer identifier `"telar.std/observe/instance-case/1"` for [`instanceCaseObserver`](#instancecaseobserver). See [Observer](../learn/04-world-and-powers.md#observer).

### `instanceCaseObserver`
```ts
import type { Observer } from "telar/spec"; import { INSTANCE_CASE_OBSERVER_ID, instanceCaseObserver, type InstanceCaseParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof instanceCaseObserver, Observer<typeof INSTANCE_CASE_OBSERVER_ID, InstanceCaseParams>> = true;
```
Standard cross-instance observer over `powers.read.instanceCase` (see [`telar.std/observe/instance-case/1`](#telarstdobserveinstance-case1) for params, grants, result rules, and evidence). See [Observer](../learn/04-world-and-powers.md#observer) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `InstanceCaseDonePhase`
```ts
import type { InstanceCaseDonePhase } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InstanceCaseDonePhase, "closed" | "cancelled"> = true;
```
Terminal case phases (`"closed" | "cancelled"`) accepted in [`InstanceCaseParams`](#instancecaseparams)`.donePhases`. See [Observer](../learn/04-world-and-powers.md#observer).

### `InstanceCaseParams`
```ts
import type { InstanceCaseDonePhase, InstanceCaseParams } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InstanceCaseParams, { readonly instance?: string; readonly case?: string; readonly donePhases?: readonly InstanceCaseDonePhase[]; readonly failStates?: readonly string[] }> = true;
```
Optional parameters (`instance`, `case`, `donePhases`, `failStates`) accepted by [`instanceCaseObserver`](#instancecaseobserver) via check `params` or check `args`. See [Observer](../learn/04-world-and-powers.md#observer).
