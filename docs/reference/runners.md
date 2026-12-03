# Seat runners

A [runner](../learn/04-world-and-powers.md#runner) executes a [seat](../learn/03-roles-seats-and-views.md#seat)'s turns in the [world](../learn/04-world-and-powers.md#world). `telar` fixes the runner shape, owns the waking policy (`decide_pass`, prompts, `TELAR_SEAT`), and calls only `wake`, `poll`, and `end` on whichever runner a role selects ([ADR 0046](../adr/0046-seat-runners-are-world.md)). For a walkthrough, see [Write a runner](../guides/write-a-runner.md).

## Shape

```ts
import type { RunnerHolder, SeatKey, StandardSchema, WorkEvidence, WorldPowers } from "telar/spec";
type RunnerId = `${string}/runner/${string}/${number}`;
interface Runner<Id extends RunnerId, Options> {
  readonly id: Id;
  readonly options: StandardSchema<Options>;
  wake(input: { seat: { installation: string; seat: string; role: string; binding: SeatKey }; prompt: string; ref?: string; options: Options }, powers: WorldPowers): RunnerReport;
  poll(input: { ref: string; options: Options }, powers: WorldPowers): RunnerReport;
  end(input: { seat: { installation: string; seat: string; role: string; binding: SeatKey }; ref: string; options: Options }, powers: WorldPowers): void;
}
interface RunnerReport {
  readonly ref: string; readonly state: "working" | "idle" | "ended";
  readonly holder?: RunnerHolder;
  readonly identity?: { readonly env: string; readonly value: string };
  readonly work?: readonly { id: string; startedAt: string; endedAt: string; evidence?: WorkEvidence }[];
}
```

- **`identity`**: how a command in the runner's thread finds its seat without `TELAR_SEAT` ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §6). `env` is an environment variable name that the thread's commands can read, and `value` is its value for this seat, for example `{ env: "BB_THREAD_ID", value: <thread id> }`. The host records it on the seat's `seat-bound` fact. A report without `identity` keeps the last one. When `TELAR_SEAT` is unset, `telar show`, `read` and `answer` act as the one active seat whose declared variable matches their environment. If several match, they refuse with `AMBIGUOUS_SEAT`. `TELAR_SEAT` still wins.
- **`holder` / `evidence`**: well-known holder keys (`runner`, `model`, `effort`, `account`, `runtime`, `thread`) and reading keys (`tokens.input`, `tokens.output`, `tokens.cacheRead`, `tokens.cacheWrite`, `usd`). `WorkEvidence` is `Omit<Evidence, "at" | "durationMs">` because `startedAt` and `endedAt` carry the work's times; `at`, `durationMs`, and `readings.durationMs` are refused. Unknown values are absent, never `0`. `work.id` is unique per `ref`. The host merges each report's `holder` into the seat's holder on the trail, with the report's `ref` under the reserved key `ref` ([Trail](trail.md#seat-labels-and-holder)). A runner may not report `holder.ref`. Each `work` entry not yet on the trail becomes one `work-recorded` fact ([Trail](trail.md#work-and-its-cost)).

## Powers

Runners, sources and observers get the same `WorldPowers`. Each call is granted under `roster.grants[<namespace>]` of the piece the host is calling ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §7).

- `powers.process(req)` runs a granted executable. A relative `cwd` is relative to the configuration's directory. An absolute `cwd` must be inside one of `powers.roots`. Anything else is `CWD_OUTSIDE_ROOTS`.
- `powers.files` (`read(root, path)`, `write(root, path, content)`, `remove(root, path)`) provides root-scoped pathname containment over granted directories when the installation declares `capabilities: ["files"]` and `roster.grants[<namespace>].files` grants the root (`config` is read-only; every other root must appear in `roster.grants[<namespace>].roots`, defaulting to `"read-write"`). Containment rejects lexical escapes (`..`, absolute paths, control characters) and performs pre-operation symlink checks across the root base, named root components, and descendant path components via `std::fs` pathname operations. It is designed for trusted local single-host state directories, not as an fd-anchored (`openat`/`O_NOFOLLOW`) kernel sandbox against concurrent adversarial local filesystem mutations.
- `powers.roots` maps `config` to the configuration's directory, `artifacts` to the installation's artifacts directory, and each root granted in `roster.grants[<namespace>].roots` (for example `{ root: "workspaces" }`) to its absolute path, `$XDG_STATE_HOME/telar/<installation>/roots/<root>`. Granted roots live under `roots/`, apart from the host's own state (`told/`, `seats/`, `check-errors.json`), so no root can reach it. The host creates these directories. A piece passes `powers.roots.workspaces + "/s-1"` as an argument or as `cwd`. Outside a piece's call, `powers.roots` is `{}`.
- `powers.roots.artifacts` is listed for every piece: `$XDG_DATA_HOME/telar/<installation>/artifacts`, under `share/`, not `state/`, for durable deliverables. telar never reads or deletes it. It is a path only, and listing it grants nothing: a runner passes it to its agent as data, and a process `cwd` inside it is `CWD_OUTSIDE_ROOTS`.
- In a scenario, the roots are fixed: `config` is `/scenario/config`, a granted root is `/scenario/state/roots/<root>`, and `artifacts` is `/scenario/share/artifacts`.

## When the host calls `wake`, `poll`, and `end`

Only `telar host` calls these, once per pass, for each active seat:

| When, in a host pass | Call | What the runner does |
|---|---|---|
| Seat has new work (digest changed) and no `ref` | `wake` without `ref` | Creates the thread or session from `seat` context and `options`, sends `prompt` |
| Seat has new work, has a `ref`, and is not `working` | `wake` with `ref` | Tells the same thread or resumes the session |
| Seat is `working` (or has an active `ref`) | `poll` | Reports `state` (`working` / `idle` / `ended`) and completed `work` |
| Seat is closed (case ended) or `poll` returns `ended` | `end` | Archives or tears down the thread and whatever it set up for `seat`, and clears `ref` |

**One seat's failure stays with that seat.** When `wake`, `poll` or `end` throws (including `GRANT_REFUSED` and `RUNNER_NOT_FOUND`), the host writes `seat <id> (tried again on the next pass): <error>` to stderr and goes on with the other seats, and `telar host --once` still exits 0. Nothing is saved for the failed call, so the next pass makes it again: a failed `wake` wakes the seat again. A seat whose cases have all ended (or that a compatible binding change displaced) is settled per seat: `end` runs first, and only then are its `ref` cleared (`hold_ref(None)`) and the seat closed (`close_seat`) in one SQLite commit. Because `end` runs before that commit, `end` has **at-least-once** delivery: if the host dies or the SQLite commit fails in that window after `end` returns, the next pass invokes `end` again with the same `ref`. Every runner's `end` must therefore be idempotent on an already-ended `ref` (verified by `checkRunner` below). If `end` fails, the seat stays open with its `ref`, `end` runs again on the next pass, and for a non-displaced seat new work that reaches it meanwhile wakes it on the same `ref`. A runner that cannot work yet, such as one waiting for a lock, throws and is called again on the next pass.

## Reading the trail: `powers.read`

A runner reads what it needs through `powers.read`, limited to the view of the seat it acts for ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)). On `wake`, `poll` and `end`, the host sets that view from the trail as it stands before the call. A case out of view reads the same as a case that does not exist.

```ts
import type { InstanceCaseStatus, Query, QueryArgInput, QueryArgs, ReadSeatsFilter, ShowCase, ShowSeat } from "telar/spec";
interface PowersRead {
  case(id: string): ShowCase | undefined;
  lineage(id: string): readonly ShowCase[];
  seats(filter?: ReadSeatsFilter): readonly ShowSeat[];
  query<Row, A extends QueryArgs>(query: Query<Row, A>, args: QueryArgInput<A>): readonly Row[];
  rules(): unknown;
  instanceCase(instance: string, caseId: string): InstanceCaseStatus;
}
```

- **Declare and grant:** add `capabilities: ["read"]` on `defineInstallation` and set `roster.grants[<namespace>].read: true` for local trail reads, or `roster.grants[<namespace>].instances` (`"*"` or canonical installation identifiers matching `^[a-z][a-z0-9-]*$`) for `read.instanceCase`. Without them, a call fails with `GRANT_REFUSED`.
- **Cross-instance metadata (`read.instanceCase`):** performs a logical read-only lookup on a registered sibling instance's trail and returns `{ exists, phase?, state?, waitingOn? }` with zero trail or case mutations, zero subprocesses, and zero case payload leakage. Because trails use SQLite WAL mode, opening a live or stopped trail with `SQLITE_OPEN_READ_ONLY | NOFOLLOW` may still materialize `-wal`/`-shm` sidecar files on read. Returns `{ exists: false }` only for genuine absence (unregistered instance, no trail file, or case id absent from the trail). Malformed or non-canonical instance names refuse with `INVALID_INSTANCE`; malformed or name-mismatched `host.json` refuses with `INVALID_REGISTRATION`; unreadable roots, rejected symlinks, or trail I/O faults refuse with `TRAIL_ERROR` or `HOME_ERROR`.
- **Rules:** `read.rules()` returns the adopted `rules` object from the trail ([ADR 0009](../adr/0009-a-version-has-a-cases-part-and-a-roster-part.md)), `{}` before any non-empty rules are adopted. Every piece granted `read` (runners, observers, sources, actions) may call it, and it is not filtered by view.
- **No view:** `end` for a seat the host has already closed has no view, and view-scoped calls (`case`, `lineage`, `seats`, `query`) fail with `READ_NO_VIEW`.
- **Queries:** `read.query` takes the value `defineQuery` returns and one string per argument. It binds them as `telar show <query>` does (`INVALID_QUERY_ARGS` when an argument is refused), and runs the SQL on the trail as the seat sees it: the same view a seat's `telar show <query>` gets ([Queries](queries.md)). It reads the trail as the call's snapshot holds it: a fact committed during the call appears in neither `read.query` nor `read.case`, and the query replays nothing.
- **Tests:** `fakeRead({ cases, seats, rows, rules, instanceCases })` from `telar/spec` gives an installation's unit tests a fixed `Read`; `rows` maps a query's name to its raw rows, `rules` defaults to `{}`, and `instanceCases` maps instance name and case id to `InstanceCaseStatus` (defaulting to `{ exists: false }`). It enforces no view.

## Standard runner: `telar.std/runner/claude-code/1`

Exported as [`claudeCodeRunner`](#claudecoderunner) from `telar/std` (`packages/telar/src/std/claude-code.ts`), written on `defineRunner` and `powers.process` like any installation runner. There is no implicit default runner: an installation opts into it by listing `runners: [claudeCodeRunner]` and `capabilities: ["process"]` on `defineInstallation`.

Synchronous: `wake` runs `claude -p <prompt> --output-format json` (adding `--resume <ref>`, `--model`, and `--effort` when set, with `TELAR_SEAT=<installation>/<seat>`) and returns `state: "idle"` with parsed session id, holder, work (`startedAt` and `endedAt` from `WorldProcessResult`), and cost/token readings. `poll` returns `"idle"`; `end` is a no-op.

- **Options:** `{ model?: string; effort?: string }` (non-empty strings; unknown keys refused).
- **Grant:** `roster.grants["telar.std"].process` must allow `{ executable: "claude", argsPrefix: [] }`.

## Installation runners and typing chain

Declare `runners: [...]` (any mix of `telar/std` runners such as `claudeCodeRunner` and installation runners `<installation>/runner/<name>/<v>` built with `defineRunner`) and `capabilities: ["process"]` on `defineInstallation` (which fills `runner:wake`, `runner:poll`, `runner:end`). Process grants are checked against the runner id's namespace, which the host sets from the runner it calls (`"telar.std"` for `telar.std/runner/...`, `<installation>` for `<installation>/runner/...`). Mistakes fail in the editor first and at `telar check` second, never at `telar host`:

| Link | Type |
|---|---|
| runner id | `RunnerId = \`${string}/runner/${string}/${number}\`` (compile-time and run-time check) |
| runner | `defineRunner<const Id extends RunnerId, O>(...) -> Runner<Id, O>` |
| installation | `defineInstallation({ runners: [...] })` keeps `runners` as a `const` tuple |
| team config | `Seating<Runners>` / `SeatingFor<typeof installation>` is a discriminated union on `runner` over the declared `runners` only |
| report | `RunnerHolder` and `RunnerReadings` type the well-known keys over open records |

## Refusals

| Code | When | Fix |
|---|---|---|
| `UNKNOWN_RUNNER` | `seating.runner` / `seating.roles.<role>.runner` is unknown, or any role that owes debts in the spec is not `manual: true` and has no effective runner (naming each uncovered `seating.roles.<role>.runner` path, sorted) | Tells you to seat it with a runner or set `manual: true`, lists declared runner ids, and shows `runners: [claudeCodeRunner]` from `telar/std` with the `process` grant |
| `INVALID_SEATING` | An option fails the runner's schema or seating shape is invalid | Names the failing option path (e.g. `seating.roles.reviewer.options.model`) |
| `RUNNER_NOT_FOUND` | The runner executable is missing from `PATH` | Install the executable on `PATH` or pick another runner |
| `GRANT_REFUSED` | Binary not granted in `roster.grants[<runner-namespace>].process` or `"process"` not declared, or `read` used without `roster.grants[<runner-namespace>].read` | Add the binary to `roster.grants[<grantee>].process` and declare `"process"`, or set `.read` to true and declare `"read"` |

## Contract suite (`telar/contract`)

`checkRunner(runner, fixture)` verifies every rule of the runner contract and returns `ContractViolation[]` (`[]` on pass):

- `id` and `options`: runner id matches `<installation>/runner/<name>/<v>`, valid options are admitted, and each `invalidOptions` case fails at its path.
- `report`, `holder`, and `work`: unknown report or work keys (such as legacy `labels`) are refused, `holder` maps non-empty strings to non-empty strings, and `work` items carry non-empty `id`/`startedAt`/`endedAt` and finite `readings`.
- `wake` and `resume`: initial `wake` returns a non-empty `ref`; follow-up `wake` with that `ref` resumes it.
- `poll` and `work`: `poll` returns a valid `RunnerReport` and repeated `work.id` values record once.
- `ended` → `end`: reaching `ended` leads to `end({ seat, ref, options })`, with the same `seat` that `wake` received. `end` is idempotent: a second `end` on the same `ref` must not throw, because the host calls `end` again if it stops between a successful `end` and recording it.
- `grant`: an ungranted `powers.process` call fails with `GRANT_REFUSED`.

Run `checkRunner` directly against `claudeCodeRunner` and against any installation runner built with `defineRunner`.

## API entries

### `RunnerError`
```ts
import { RunnerError } from "telar/spec"; RunnerError satisfies new (code: string, message: string) => Error & { readonly name: string; readonly code: string };
```
Typed refusal (`name: "RunnerError"`) thrown by a runner or [`defineRunner`](#definerunner) with `code` (such as `INVALID_RUNNER`, `INVALID_SEATING`, or `RUNNER_ERROR`) and `message`. See [Runner](../learn/04-world-and-powers.md#runner).

### `defineRunner`
```ts
import { defineRunner, type DefineRunnerInput, type Runner, type RunnerId } from "telar/spec"; defineRunner satisfies <const Id extends RunnerId, Options>(input: DefineRunnerInput<Id, Options>) => Runner<Id, Options>;
```
Declares a frozen [`Runner`](#runner) validating `options` synchronously and dispatching `wake`, `poll`, and `end`; throws [`RunnerError`](#runnererror) (`INVALID_RUNNER`) on a bad id or schema. See [Runner](../learn/04-world-and-powers.md#runner).

### `isValidRunnerId`
```ts
import { isValidRunnerId } from "telar/spec"; isValidRunnerId satisfies (id: string) => boolean;
```
Returns `true` when `id` matches `<namespace>/runner/<name>/<v>` (lowercase alphanumeric/hyphens, dotted namespace, positive integer version). See [Runner](../learn/04-world-and-powers.md#runner).

### `validateRunnerOptions`
```ts
import { validateRunnerOptions, type DefineRunnerInput, type RunnerId, type RunnerOptionValidation } from "telar/spec"; validateRunnerOptions satisfies <Options>(runner: Pick<DefineRunnerInput<RunnerId, Options>, "id" | "options">, raw: unknown) => RunnerOptionValidation<Options>;
```
Runs `runner.options` synchronously against `raw` (defaulting `undefined` to `{}`), throwing [`RunnerError`](#runnererror) (`INVALID_RUNNER`) if the schema returns a Promise. See [Runner](../learn/04-world-and-powers.md#runner).

### `validateStandard`
```ts
import { validateStandard, type StandardSchema, type StandardValidation } from "telar/spec"; validateStandard satisfies <Output>(schema: StandardSchema<Output>, raw: unknown) => StandardValidation<Output>;
```
Validates `raw` against a `StandardSchema` v1 validator, returning `{ ok: true, value }`, `{ ok: false, issues }`, or `{ ok: "async" }`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `mergeSeating`
```ts
import { mergeSeating, type AnyRunner, type Seating } from "telar/spec"; mergeSeating satisfies <const Runners extends readonly AnyRunner[] = readonly []>(defaults: Seating<Runners> | undefined, team: Seating<Runners> | undefined) => Seating<Runners> | undefined;
```
Merges installation default [`Seating`](#seating) under team overrides, combining top-level and per-role `options` objects shallowly. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Runner](../learn/04-world-and-powers.md#runner).

### `InstalledRunnerChoice`
```ts
import type { AnyRunner, InstalledRunnerChoice } from "telar/spec"; export type AsInstalledChoice<R extends readonly AnyRunner[]> = InstalledRunnerChoice<R>;
```
Discriminated union of `{ runner, options? }` pairs constrained to the installation's declared runners. See [Runner](../learn/04-world-and-powers.md#runner).

### `RoleSeating`
```ts
import type { AnyRunner, RoleSeating, RoleSeatingBase, RunnerChoice } from "telar/spec"; export const asRoleSeating = <R extends readonly AnyRunner[]>(s: RoleSeating<R>): RoleSeatingBase & RunnerChoice<R> => s;
```
Per-role seating entry combining `manual?` with a [`RunnerChoice`](#runnerchoice); omitted fields inherit from top-level [`Seating`](#seating). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RoleSeatingBase`
```ts
import type { RoleSeatingBase } from "telar/spec"; export const asRoleSeatingBase = (b: RoleSeatingBase): { readonly manual?: boolean | undefined } => b;
```
Base interface for [`RoleSeating`](#roleseating) declaring optional `manual?: boolean` to opt a role out of automatic runner waking. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RunnerChoice`
```ts
import type { AnyRunner, InstalledRunnerChoice, RunnerChoice, RunnerOptionsOf } from "telar/spec"; export const asRunnerChoice = <R extends readonly AnyRunner[]>(c: RunnerChoice<R>): InstalledRunnerChoice<R> | { readonly runner?: undefined; readonly options?: RunnerOptionsOf<R[number]> | undefined } => c;
```
Either a specific [`InstalledRunnerChoice`](#installedrunnerchoice) or an inherited runner with optional options overrides. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerOptions`
```ts
import type { RunnerOptions } from "telar/spec"; export const asRunnerOpts = (o: RunnerOptions): Readonly<Record<string, unknown>> => o;
```
Untyped readonly record shape representing generic runner option objects. See [Runner](../learn/04-world-and-powers.md#runner).

### `SeatKey`
```ts
import type { SeatKey } from "telar/spec"; export const asSeatKey = (k: SeatKey): { readonly kind: "case"; readonly case_id: string } | { readonly kind: "all" } | { readonly kind: "field"; readonly field: string; readonly value: string } | { readonly kind: "ancestor"; readonly protocol: string; readonly case_id: string } => k;
```
Discriminated union of a seat's binding key (`case`, `all`, `field`, or `ancestor`) as recorded in `seat-bound.binding`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `SeatRunner`
```ts
import type { AnyRunner, RunnerIdOf, SeatRunner } from "telar/spec"; export const asSeatRunner = <R extends readonly AnyRunner[]>(id: SeatRunner<R>): RunnerIdOf<R[number]> => id;
```
Union of literal [`RunnerId`](#runnerid) values extracted from a tuple of declared runners. See [Runner](../learn/04-world-and-powers.md#runner).

### `Seating`
```ts
import type { AnyRunner, RoleSeating, RunnerChoice, Seating } from "telar/spec"; export const asSeating = <R extends readonly AnyRunner[]>(s: Seating<R>): RunnerChoice<R> & { readonly roles?: Readonly<Record<string, RoleSeating<R>>> | undefined } => s;
```
Top-level team seating configuration pairing default runner/options with per-role [`RoleSeating`](#roleseating) overrides. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Runner](../learn/04-world-and-powers.md#runner).

### `AnyRunner`
```ts
import type { AnyRunner, RunnerId, RunnerOptionValidation, RunnerPoint, StandardSchema, WorldPowers } from "telar/spec"; export const asAnyRunner = (r: AnyRunner): { readonly id: RunnerId; readonly options: StandardSchema; readonly admitOptions: (raw: unknown) => RunnerOptionValidation<unknown>; readonly dispatch: (point: RunnerPoint, args: unknown, powers: WorldPowers) => unknown } => r;
```
Type-erased runner contract interface accepted by `defineInstallation({ runners })`. See [Runner](../learn/04-world-and-powers.md#runner).

### `DefineRunnerInput`
```ts
import type { DefineRunnerInput, RunnerEndInput, RunnerId, RunnerPollInput, RunnerReport, RunnerWakeInput, StandardSchema, WorldPowers } from "telar/spec"; export const asDefRunner = <Id extends RunnerId, O>(i: DefineRunnerInput<Id, O>): { readonly id: Id; readonly options: StandardSchema<O>; readonly wake: (input: RunnerWakeInput<O>, powers: WorldPowers) => RunnerReport; readonly poll: (input: RunnerPollInput<O>, powers: WorldPowers) => RunnerReport; readonly end: (input: RunnerEndInput<O>, powers: WorldPowers) => void } => i;
```
Declaration input passed to [`defineRunner`](#definerunner) supplying `id`, `options`, `wake`, `poll`, and idempotent `end`. See [Runner](../learn/04-world-and-powers.md#runner).

### `Runner`
```ts
import type { AnyRunner, Runner, RunnerEndInput, RunnerId, RunnerPollInput, RunnerReport, RunnerWakeInput, StandardSchema, WorldPowers } from "telar/spec"; export const asRunner = <Id extends RunnerId, O>(r: Runner<Id, O>): AnyRunner & { readonly id: Id; readonly options: StandardSchema<O>; readonly wake: (input: RunnerWakeInput<O>, powers: WorldPowers) => RunnerReport; readonly poll: (input: RunnerPollInput<O>, powers: WorldPowers) => RunnerReport; readonly end: (input: RunnerEndInput<O>, powers: WorldPowers) => void } => r;
```
Typed runner object returned by [`defineRunner`](#definerunner), preserving `id` and `options` types alongside [`AnyRunner`](#anyrunner). See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerEndInput`
```ts
import type { RunnerEndInput, RunnerSeatRef } from "telar/spec"; export const asEndIn = <O>(i: RunnerEndInput<O>): { readonly seat: RunnerSeatRef; readonly ref: string; readonly options: O } => i;
```
Input passed to `Runner.end` (`seat`, `ref`, `options`); `end` has at-least-once delivery and must be idempotent on `ref`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerId`
```ts
import type { RunnerId } from "telar/spec"; export const asRunnerId = (id: RunnerId): `${string}/runner/${string}/${number}` => id;
```
Template literal string type `<namespace>/runner/<name>/<v>` identifying a declared runner. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerIdOf`
```ts
import type { RunnerIdOf } from "telar/spec"; export type AsRunnerIdOf<R> = RunnerIdOf<R>;
```
Extracts the literal [`RunnerId`](#runnerid) string type from a [`Runner`](#runner) type. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerHolder`
```ts
import type { RunnerHolder } from "telar/spec"; export const asHolder = (h: RunnerHolder): { readonly runner?: string | undefined; readonly model?: string | undefined; readonly effort?: string | undefined; readonly account?: string | undefined; readonly runtime?: string | undefined; readonly thread?: string | undefined; readonly ref?: never; readonly [key: string]: string | undefined } => h;
```
Open metadata record merged onto a seat's `seat-bound.holder` (`runner`, `model`, `effort`, `account`, `runtime`, `thread`; `ref` is reserved). See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerIdentity`
```ts
import type { RunnerIdentity } from "telar/spec"; export const asIdentity = (i: RunnerIdentity): { readonly env: string; readonly value: string } => i;
```
Environment variable `{ env, value }` pair recorded on `seat-bound` so CLI verbs inside the runner's thread resolve their seat without `TELAR_SEAT`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RunnerOptionIssue`
```ts
import type { RunnerOptionIssue } from "telar/spec"; export const asOptIssue = (i: RunnerOptionIssue): { readonly path: readonly string[]; readonly message: string } => i;
```
Single schema validation issue with normalized string `path` segments and `message`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerOptionValidation`
```ts
import type { RunnerOptionIssue, RunnerOptionValidation } from "telar/spec"; export const asOptVal = <O>(v: RunnerOptionValidation<O>): { readonly ok: true; readonly value: O } | { readonly ok: false; readonly issues: readonly RunnerOptionIssue[] } => v;
```
Synchronous validation result returned by [`validateRunnerOptions`](#validaterunneroptions), `admitOptions`, and `admitParams`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerOptionsOf`
```ts
import type { RunnerOptionsOf } from "telar/spec"; export type AsRunnerOptsOf<R> = RunnerOptionsOf<R>;
```
Extracts the decoded options type from a [`Runner`](#runner)'s `options` `StandardSchema`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerPoint`
```ts
import type { RunnerPoint } from "telar/spec"; export const asPoint = (p: RunnerPoint): "runner:wake" | "runner:poll" | "runner:end" => p;
```
Union of plugin dispatch fill points (`"runner:wake"`, `"runner:poll"`, `"runner:end"`) handled by [`AnyRunner`](#anyrunner). See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerPollInput`
```ts
import type { RunnerPollInput } from "telar/spec"; export const asPollIn = <O>(i: RunnerPollInput<O>): { readonly ref: string; readonly options: O } => i;
```
Input passed to `Runner.poll` carrying the active session `ref` and decoded `options`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerReport`
```ts
import type { RunnerHolder, RunnerIdentity, RunnerReport, RunnerState, RunnerWork } from "telar/spec"; export const asReport = (r: RunnerReport): { readonly ref: string; readonly state: RunnerState; readonly holder?: RunnerHolder; readonly identity?: RunnerIdentity; readonly work?: readonly RunnerWork[] } => r;
```
Status returned by `wake` and `poll` with `ref`, [`RunnerState`](#runnerstate), optional [`RunnerHolder`](#runnerholder), [`RunnerIdentity`](#runneridentity), and completed [`RunnerWork`](#runnerwork) items. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerSeatRef`
```ts
import type { RunnerSeatRef, SeatKey } from "telar/spec"; export const asSeatRef = (s: RunnerSeatRef): { readonly installation: string; readonly seat: string; readonly role: string; readonly binding: SeatKey } => s;
```
Seat descriptor (`installation`, `seat`, `role`, [`SeatKey`](#seatkey) `binding`) passed to `wake` and `end`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RunnerState`
```ts
import type { RunnerState } from "telar/spec"; export const asState = (s: RunnerState): "working" | "idle" | "ended" => s;
```
Lifecycle state (`"working" | "idle" | "ended"`) reported in [`RunnerReport`](#runnerreport). See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerWakeInput`
```ts
import type { RunnerSeatRef, RunnerWakeInput } from "telar/spec"; export const asWakeIn = <O>(i: RunnerWakeInput<O>): { readonly seat: RunnerSeatRef; readonly prompt: string; readonly ref?: string; readonly options: O } => i;
```
Input passed to `Runner.wake` carrying `seat`, `prompt`, optional existing `ref` (for resume), and decoded `options`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerWork`
```ts
import type { RunnerWork, WorkEvidence } from "telar/spec"; export const asWork = (w: RunnerWork): { readonly id: string; readonly startedAt: string; readonly endedAt: string; readonly evidence?: WorkEvidence | undefined } => w;
```
Completed turn item (`id`, ISO-UTC `startedAt`/`endedAt`, optional `WorkEvidence`) recorded once per unique `id` as a `work-recorded` fact. See [Runner](../learn/04-world-and-powers.md#runner) and [Trail](../learn/01-why-telar.md#trail).

### `StandardValidation`
```ts
import type { RunnerOptionIssue, StandardValidation } from "telar/spec"; export const asStdVal = <O>(v: StandardValidation<O>): { readonly ok: true; readonly value: O } | { readonly ok: false; readonly issues: readonly RunnerOptionIssue[] } | { readonly ok: "async" } => v;
```
Tri-state return type of [`validateStandard`](#validatestandard) distinguishing synchronous success, issues, and unsupported async schemas. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `CLAUDE_CODE_RUNNER_ID`
```ts
import { CLAUDE_CODE_RUNNER_ID } from "telar/std"; CLAUDE_CODE_RUNNER_ID satisfies "telar.std/runner/claude-code/1";
```
Constant runner identifier `"telar.std/runner/claude-code/1"` for [`claudeCodeRunner`](#claudecoderunner). See [Runner](../learn/04-world-and-powers.md#runner).

### `claudeCodeRunner`
```ts
import { claudeCodeRunner, type CLAUDE_CODE_RUNNER_ID, type ClaudeCodeRunnerOptions } from "telar/std"; import type { Runner } from "telar/spec"; claudeCodeRunner satisfies Runner<typeof CLAUDE_CODE_RUNNER_ID, ClaudeCodeRunnerOptions>;
```
Standard Claude Code runner exported by `telar/std`; invocation, options, and process grant live in [Standard runner: `telar.std/runner/claude-code/1`](#standard-runner-telarstdrunnerclaude-code1). See [Runner](../learn/04-world-and-powers.md#runner) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `ClaudeCodeRunnerId`
```ts
import type { ClaudeCodeRunnerId } from "telar/std"; export const asCcId = (id: ClaudeCodeRunnerId): "telar.std/runner/claude-code/1" => id;
```
Literal string type `"telar.std/runner/claude-code/1"` (`typeof CLAUDE_CODE_RUNNER_ID`). See [Runner](../learn/04-world-and-powers.md#runner).

### `ClaudeCodeRunnerOptions`
```ts
import type { ClaudeCodeRunnerOptions } from "telar/std"; export const asCcOpts = (o: ClaudeCodeRunnerOptions): { readonly model?: string | undefined; readonly effort?: string | undefined } => o;
```
Options interface (`model?`, `effort?`, non-empty strings) accepted by [`claudeCodeRunner`](#claudecoderunner). See [Runner](../learn/04-world-and-powers.md#runner).
