# Seat runners

A [runner](../learn/04-world-and-powers.md#runner) executes a [seat](../learn/03-roles-seats-and-views.md#seat)'s turns in the [world](../learn/04-world-and-powers.md#world). `telar` fixes the runner shape, owns the single-wake `Turn` policy (`decide_turn`, prompts, `TELAR_SEAT`), and calls only `wake`, `poll`, and `end` on whichever runner a role selects ([ADR 0046](../adr/0046-seat-runners-are-world.md)). For a walkthrough, see [Write a runner](../guides/write-a-runner.md).

## Shape

```ts
import type { RunnerHolder, SeatKey, StandardSchema, WorkEvidence, WorldPowers } from "telar/spec";
type RunnerId = `${string}/runner/${string}/${number}`;
interface Runner<Id extends RunnerId, Options> {
  readonly id: Id;
  readonly options: StandardSchema<Options>;
  wake(input: { seat: { installation: string; seat: string; role: string; binding: SeatKey }; prompt: string; debts: readonly { case: string; role: string; shape: string; message?: string }[]; ref?: string; continuing: boolean; options: Options }, powers: WorldPowers): RunnerReport;
  poll(input: { ref: string; options: Options }, powers: WorldPowers): RunnerReport;
  end(input: { seat: { installation: string; seat: string; role: string; binding: SeatKey }; ref: string; options: Options }, powers: WorldPowers): void;
}
interface RunnerReport {
  readonly ref: string; readonly state: "working" | "idle" | "ended";
  readonly holder?: RunnerHolder;
  readonly identity?: { readonly env: string; readonly value: string };
  readonly work?: readonly { id: string; startedAt: string; endedAt: string; evidence?: WorkEvidence; cases?: readonly string[] }[];
  readonly answers?: readonly { case: string; payload: Readonly<Record<string, unknown>> }[];
  readonly lastReply?: string | undefined;
}
```

- **`identity`**: how a command in the runner's thread finds its seat without `TELAR_SEAT` ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §6). `env` is an environment variable name that the thread's commands can read, and `value` is its value for this seat, for example `{ env: "BB_THREAD_ID", value: <thread id> }`. The host records it on the seat's `seat-bound` fact. A report without `identity` keeps the last one. When `TELAR_SEAT` is unset, `telar show`, `read` and `answer` act as the one active seat whose declared variable matches their environment. If several match, they refuse with `AMBIGUOUS_SEAT`. `TELAR_SEAT` still wins.
- **`holder` / `evidence`**: well-known identity holder keys (`runner`, `provider`, `model`, `effort`, `account`, `runtime`, `thread`, `rotations`) and reading keys (`tokens.input`, `tokens.output`, `tokens.cacheRead`, `tokens.cacheWrite`, `tokens.cacheWrite1h`, `usd`). `evidence` is a [`WorkEvidence`](observers.md#workevidence): `startedAt` and `endedAt` carry the work's times, so `at`, `durationMs`, and `readings.durationMs` are refused. Unknown values are absent, never `0`. `work.id` is unique per `ref`. The host partitions each report's `holder`: allowlisted identity keys with values up to 128 bytes merge onto the seat's `seat-bound` fact on the trail alongside the reserved `ref` and host-managed `relayRefused` ([Trail](trail.md#seat-labels-and-holder)), while every other key (such as poll cursors or turn caches) and oversized identity values are persisted locally in `$XDG_STATE_HOME/telar/<installation>/seats/<seat>.json` under `runtimeState` (an empty string removes that key) and never written to the trail. The host also enforces a strict `< 1024`-byte budget on the complete encoded `seat-bound` payload, spilling lower-priority optional holder keys to `runtimeState` as needed and refusing with `INVALID_RUNNER_OUTPUT` if `ref` and `identity` alone exceed the budget. A runner may not report `holder.ref` or `holder.relayRefused`. `rotations` counts the thread rotations the runner made for the seat, as a decimal string without leading zeros, from `"0"` to the u64 maximum `"18446744073709551615"`, such as `"3"`. [`telar status`](cli.md#telar-status) shows it, and a report with any other value is refused with `INVALID_RUNNER_OUTPUT`. telar shows only what the runner records and counts nothing itself. Each `work` entry not yet on the trail becomes one `work-recorded` fact ([Trail](trail.md#work-and-its-cost)).
- **`answers`**: answers the seat's session gave, relayed so the session does not run `telar answer` itself ([ADR 0056](../adr/0056-a-runner-relays-its-seats-answers-through-the-answer-path.md)). `case` takes what `telar answer` takes: a case id, or an `f-` message id for an ack. `payload` is the answer object. In report order, the host admits each one as the reporting seat exactly as `telar answer` does: debt, send hook, shape. It then submits it, before it records `holder` and `work`. A refused answer does not stop the others (see [Refusals](#refusals)). When the host ends a seat, it ignores `answers` in its last poll, because an ending seat owes nothing. Relay is at most once, with `telar answer`'s semantics: a repeated answer is admitted against whatever compatible debt is open, such as the case's next step of the same shape, and is refused with `DEBT_NOT_OPEN` only when none is. Report each answer once, and never resend it after the poll that returned it.
- **`lastReply`**: optional last reply text from the runner session. The host caps `lastReply` at 2,000 characters, stores empty strings as absent, keeps it in local host state (`seats/<seat>.json`, `stuck-notices.json`, and `stuck-notice-replies.sqlite`) only, and never writes it to the [trail](../learn/01-why-telar.md#trail). See [Stuck seats](host.md#stuck-seats) for how the host attaches `lastReply` to stuck notices.

## Powers

Runners, sources and observers get the same `WorldPowers`. Each call is granted under `roster.grants[<namespace>]` of the piece the host is calling ([ADR 0051](../adr/0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §7).

- `powers.process(req)` runs a granted executable ([`WorldProcessRequest`](spec-wire-types.md#worldprocessrequest)). A relative `cwd` is relative to the configuration's directory. An absolute `cwd` must be inside one of `powers.roots`. Anything else is `CWD_OUTSIDE_ROOTS`. Each child process timeout defaults to the remaining outer call deadline, and any explicit `timeoutMs` is clamped to that remaining deadline so no child can outlive its enclosing call.
- `powers.files` (`read(root, path)`, `write(root, path, content)`, `remove(root, path)`, `removeDir(root, path)`, `checkWritable(root, path?)`) provides root-scoped containment over granted directories when the installation declares `capabilities: ["files"]` and `roster.grants[<namespace>].files` grants the root (`config` is read-only; every other root must appear in `roster.grants[<namespace>].roots`, defaulting to `"read-write"`). `checkWritable` decides write authority purely from grant metadata with zero filesystem calls before running a non-mutating, no-follow (`openat`/`O_NOFOLLOW`) prefix containment check across existing components; `removeDir` removes a subtree via handle-relative `openat`/`O_NOFOLLOW` traversal, never follows symlinks outside the granted root, and refuses to delete the root itself.
- `powers.roots` maps `config` to the configuration's directory, `artifacts` to the installation's artifacts directory, and each root granted in `roster.grants[<namespace>].roots` (for example `{ root: "workspaces" }`) to its absolute path, `$XDG_STATE_HOME/telar/<installation>/roots/<root>`. Granted roots live under `roots/`, apart from the host's own state (`turns/`, `seats/`, `stuck-notices.json`, `stuck-notice-replies.sqlite`, `check-errors.json`), so no root can reach it. The host creates these directories. A piece passes `powers.roots.workspaces + "/s-1"` as an argument or as `cwd`. Outside a piece's call, `powers.roots` is `{}`.
- `powers.roots.artifacts` is listed for every piece: `$XDG_DATA_HOME/telar/<installation>/artifacts`, under `share/`, not `state/`, for durable deliverables. telar never reads or deletes it. It is a path only, and listing it grants nothing: a runner passes it to its agent as data, and a process `cwd` inside it is `CWD_OUTSIDE_ROOTS`.
- In a scenario, the roots are fixed: `config` is `/scenario/config`, a granted root is `/scenario/state/roots/<root>`, and `artifacts` is `/scenario/share/artifacts`.

## When the host calls `wake`, `poll`, and `end`

Only `telar host` calls these, once per pass, for each active seat:

| When, in a host pass | Call | What the runner does |
|---|---|---|
| Seat has new work (digest changed) and no `ref` | `wake` without `ref` | Creates the thread or session from `seat` context and `options`, sends `prompt` |
| Seat has new work, has a `ref`, and is not `working` | `wake` with `ref` | Tells the same thread or resumes the session |
| Seat is `working` (or has an active `ref`) | `poll` | Reports `state` (`working` / `idle` / `ended`) and completed `work` |
| Seat is closed (case ended) or displaced | `end` | Archives or tears down the thread and whatever it set up for `seat`, and clears `ref` |

When debts are paid and none is added, the smaller set is not new work if every debt left is a standing debt now (its case is in one of its [protocol's `standing`](spec-core.md#protocol) states), every debt left was also standing when the host last woke the seat with it, and the seat has no unread message. The digest changes, but the host makes no `wake`. A seat woken with one real debt and four standing debts that pays the real debt is not woken for the four left. A debt left that is not standing now or was not standing when the seat was woken with it, a new debt, or an unread message is still new work.

When `poll` returns `ended` for a seat that is still active, its thread ended under it, for example because it was archived out of band. The host does not call `end`: the thread is already gone, and `end` is the seat's teardown, which for a workspace runner removes the seat's workspace. The host forgets the seat's turn record (`turns/<seat>.json`) and any active stuck notice, keeps the lost `ref` and the seat's runner route in its own seat state (`lostRef`, never on the trail), only then clears `ref`, and writes `seat <id>: its thread ended under it; waking a new one` to the pass log (stderr for `telar host --once`, `host.log` under `telar host --all`). On the next pass the seat has no `ref` and no turn record, so when its case is actionable the host calls `wake` without `ref` and the seat gets a fresh thread with its work prompt, whatever its turn phase was, `Stuck` included. That `wake` replaces the lost `ref` without `end`. If the seat is closed or displaced before a fresh `wake` replaces it, the host settles the seat with `end` on the lost `ref`, so the runner still tears down what it set up for the seat. The host forgets the lost `ref` only after the settlement's SQLite commit lands, so if the host stops or that commit fails, the next pass calls the idempotent `end` again. If the host stops or the turn record cannot be removed, `ref` stays, so the next pass polls `ended` again and retries the same steps.

Every `wake` is gated by a `Turn` token built only from `CaseProgress::Actionable`, so a waiting seat is never woken. Every `wake` carries `continuing`. On a `wake` with `ref`, the host sets it to `true` exactly when the seat's turn record from before this pass exists and its phase is not `Clear` (`Woken` or `Stuck`), whether or not the seat's turn has ended since that record. It sets `false` when there is no turn record or it is `Clear`, and always on a `wake` without `ref`. A runner uses `continuing: true` to keep the same thread rather than start a fresh one. The SDK refuses a `runner:wake` whose `continuing` is not a boolean with `INVALID_INPUT`.

Every `wake` also carries `debts`: the seat's waiting [debts](../learn/03-roles-seats-and-views.md#debt) at this pass, the same set the prompt names, standing debts included, and `[]` when there are none. Each is a [`RunnerDebt`](#runnerdebt). A runner reads them here and never parses the prompt, `telar show` or `telar status`. The SDK refuses a `runner:wake` whose `debts` is not an array of objects with string `case`, `role` and `shape` with `INVALID_INPUT`.

**Per-operation call budgets and seat teardown:** `wake` and `end` use [`seating.wakeTimeoutMs`](#seating) (default `60_000` ms) and `poll` uses [`seating.pollTimeoutMs`](#seating) (default `30_000` ms); both accept integers from `1_000` to `300_000` ms and invalid values refuse at [`telar check`](cli.md#telar-check) with `INVALID_SEATING`. Non-runner points keep the 10 s default. Every child process spawned via `powers.process` is bounded by the lesser of its requested `timeoutMs` and the remaining outer call deadline; timeouts include the `ran:` child summary ([The host log](host.md#the-host-log)). The host persists every initial-wake cleanup route (`seat-runners.json`) before spawning the runner and retains every prior initial-wake route until its cleanup succeeds, so closing or retiring a seat after failed initial wakes across one or more routes still calls `runner:end` with an empty `ref` (`""`, skipping `poll`) on each route; a failing route does not stop the other routes on that seat and each failing route is retried until it succeeds. On follow-up wakes for a live `ref`, the stored route is updated only after `wake` succeeds so failed follow-ups keep the live teardown route. When a seat settles, the host removes all private per-seat host state (`seats/<seat>.json`, `turns/<seat>.json`, `stuck-notices.json` entries `<seat>` and `runner:<seat>`, `runner-errors.json`, `seat-runners.json`, and `seat-roots/<seat>/`), and sweeps any leftover closed-seat private state and ended seat roots on host startup, every host pass, and `telar retire` ([Seat workspace roots and shared caches](host.md#seat-workspace-roots-and-shared-caches)).

**One seat's failure stays with that seat.** When `wake`, `poll` or `end` throws (including `GRANT_REFUSED` and `RUNNER_NOT_FOUND`, except `RunnerError(RUNNER_ALREADY_ENDED, ...)` from `end`), the host logs the failure to stderr and goes on with the other seats, and `telar host --once` still exits 0. Failed `poll` and `end` calls save nothing and try again on the next pass; a failed `wake` marks the seat stuck immediately with a single stuck notice and no retry loop ([Case status and stuck notices](host.md#stuck-seats)). A seat whose cases have all ended (or that a compatible binding change displaced) is settled per seat: `end` runs first, and only then are its `ref` cleared (`hold_ref(None)`) and the seat closed (`close_seat`) in one SQLite commit. Because `end` runs before that commit, `end` has **at-least-once** delivery: if the host dies or the SQLite commit fails in that window after `end` returns, the next pass invokes `end` again with the same `ref`. Every runner's `end` must therefore complete all remaining runner-owned teardown (such as removing workspaces or local state) before settling an already-ended or vanished `ref` by returning `void` idempotently or throwing `new RunnerError(RUNNER_ALREADY_ENDED, ...)`. Any failure during that remaining cleanup must propagate normally rather than throwing `RUNNER_ALREADY_ENDED`. `checkRunner` (below) checks only that repeated `end` calls return cleanly or throw `RunnerError` with `RUNNER_ALREADY_ENDED`, not that runner-owned cleanup completed. Both `void` and `RUNNER_ALREADY_ENDED` settle the seat cleanly in `telar host` and `telar retire` with no error logged and no further `end` retry; any other `end` failure logs to stderr, keeps the seat open with its `ref`, retries on the next pass, refuses `telar retire` with `RETIRE_SEATS_OPEN`, and lets a non-displaced seat take new work on the same `ref`.

## Reading the trail: `powers.read`

A runner reads what it needs through `powers.read`, limited to the view of the seat it acts for ([ADR 0050](../adr/0050-extensions-read-the-engine-through-their-principals-view.md)). On `wake`, `poll` and `end`, the host sets that view from the trail as it stands before the call. A case out of view reads the same as a case that does not exist.

```ts
import type { InstanceCaseStatus, ReadSeatsFilter, ShowCase, ShowSeat, View, ViewArgInput, ViewArgs } from "telar/spec";
interface PowersRead {
  case(id: string): ShowCase | undefined;
  lineage(id: string): readonly ShowCase[];
  seats(filter?: ReadSeatsFilter): readonly ShowSeat[];
  query<Row, A extends ViewArgs>(view: View<Row, A>, args: ViewArgInput<A>): readonly Row[];
  rules(): unknown;
  instanceCase(instance: string, caseId: string): InstanceCaseStatus;
}
```

- **Declare and grant:** add `capabilities: ["read"]` on `defineInstallation` and set `roster.grants[<namespace>].read: true` for local trail reads, or `roster.grants[<namespace>].instances` (`"*"` or canonical installation identifiers matching `^[a-z][a-z0-9-]*$`) for `read.instanceCase`. Without them, a call fails with `GRANT_REFUSED`.
- **Cross-instance metadata (`read.instanceCase`):** performs a logical read-only lookup on a registered sibling instance's trail and returns `{ exists, phase?, state?, waitingOn? }` with zero trail or case mutations, zero subprocesses, and zero case payload leakage. Because trails use SQLite WAL mode, opening a live or stopped trail with `SQLITE_OPEN_READ_ONLY | NOFOLLOW` may still materialize `-wal`/`-shm` sidecar files on read. Returns `{ exists: false }` only for genuine absence (unregistered instance, no trail file, or case id absent from the trail). Malformed or non-canonical instance names refuse with `INVALID_INSTANCE`; malformed or name-mismatched `host.json` refuses with `INVALID_REGISTRATION`; unreadable roots, rejected symlinks, or trail I/O faults refuse with `TRAIL_ERROR` or `HOME_ERROR`.
- **Seats overlay (`read.seats`):** for each visible seat, `read.seats()` overlays the host's local `runtimeState` from `seats/<seat>.json` underneath the seat's trail `holder`, so runners read their non-identity poll keys across host restarts through the same `seat.holder` object without writing poll state to the trail.
- **Rules:** `read.rules()` returns the adopted `rules` object from the trail ([ADR 0009](../adr/0009-a-version-has-a-cases-part-and-a-roster-part.md)), `{}` before any non-empty rules are adopted. Every piece granted `read` (runners, observers, sources, actions) may call it, and it is not filtered by view.
- **No view:** `end` for a seat the host has already closed has no view, and view-scoped calls (`case`, `lineage`, `seats`, `query`) fail with `READ_NO_VIEW`.
- **Queries:** `read.query` takes the value `defineView` returns and one string per argument. It binds them as `telar query <view>` does (`INVALID_QUERY_ARGS` when an argument is refused), and runs the SQL on the trail as the seat sees it: the same view a seat's `telar query <view>` gets ([Queries and views](queries.md)). It reads the trail as the call's snapshot holds it: a fact committed during the call appears in neither `read.query` nor `read.case`, and the query replays nothing.
- **Tests:** use [`fakeRead`](spec-core.md#fakeread) from `telar/spec` to give unit tests a fixed `Read`.

## Standard runner: `telar.std/runner/claude-code/1`

Exported as [`claudeCodeRunner`](#claudecoderunner) from `telar/std` (`packages/telar/src/std/claude-code.ts`), written on `defineRunner` and `powers.process` like any installation runner. There is no implicit default runner: an installation opts into it by listing `runners: [claudeCodeRunner]` and `capabilities: ["process"]` on `defineInstallation`.

Synchronous: `wake` runs `claude -p <prompt> --output-format json` (adding `--resume <ref>`, `--model`, and `--effort` when set, with `TELAR_SEAT=<installation>/<seat>`) and returns `state: "idle"` with parsed session id, holder, work (`startedAt` and `endedAt` from `WorldProcessResult`), cost/token readings, and `lastReply` extracted from `result` when present. `poll` returns `"idle"`; `end` is a no-op.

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
| `RUNNER_ALREADY_ENDED` | Thrown by `Runner.end` as `new RunnerError(RUNNER_ALREADY_ENDED, ...)` when the external session for `ref` is already ended or gone, only after all remaining runner-owned teardown has succeeded (never masking cleanup failures) | None on `runner:end`: the host and `telar retire` treat it as settled teardown without logging an error and do not retry `end`. On `runner:wake` or `runner:poll` it fails the call as an ordinary runner error |
| `INVALID_RUNNER_OUTPUT` (the seat's error line) | A report's `answers[].payload` is not a JSON object, an `answers[].case` is empty, or `holder` carries `ref`, `relayRefused` or `held`. Nothing in the report is admitted | Report a JSON object payload and a non-empty `case`, and leave the reserved holder keys to the host |
| A relayed answer's own code, such as `DEBT_NOT_OPEN`, `SEND_DENIED` or `INVALID_ANSWER_SHAPE` | `telar answer` would refuse that answer. The host writes `seat <seat> relayed answer on <target> refused: <CODE>: <message>` to stderr, admits the rest, and sets the seat's `holder.relayRefused` to the space-joined `<target>:<CODE>` of the report's refusals. A report with answers and no refusal removes the key, and a report without answers leaves it | Fix the answer as for `telar answer` ([skill](../../skills/telar/SKILL.md#refusals)) and report it again |
| `GRANT_REFUSED` | Binary not granted in `roster.grants[<runner-namespace>].process` or `"process"` not declared, or `read` used without `roster.grants[<runner-namespace>].read` | Add the binary to `roster.grants[<grantee>].process` and declare `"process"`, or set `.read` to true and declare `"read"` |

## Contract suite (`telar/contract`)

`checkRunner(runner, fixture)` checks the runner contract rules listed below and returns `ContractViolation[]` (`[]` on pass):

- `id` and `options`: runner id matches `<installation>/runner/<name>/<v>`, valid options are admitted, and each `invalidOptions` case fails at its path.
- `report`, `holder`, and `work`: unknown report or work keys (such as legacy `labels`) are refused, `holder` maps non-empty strings to non-empty strings, and `work` items carry non-empty `id`/`startedAt`/`endedAt` and finite `readings`.
- `wake` and `resume`: initial `wake` returns a non-empty `ref`; follow-up `wake` with that `ref` resumes it.
- `poll` and `work`: `poll` returns a valid `RunnerReport` and repeated `work.id` values record once.
- `ended` and `end`: `checkRunner` polls `ended`, then calls `end({ seat, ref, options })` twice on that `ref`, with the same `seat` that `wake` received, to check that repeated `end` calls return cleanly or throw [`RunnerError`](#runnererror) with code [`RUNNER_ALREADY_ENDED`](#runner_already_ended) (it checks the accepted outcomes of repeated `end` calls, not completion of runner-owned cleanup). The host relies on that when it settles a closed or displaced seat, because it calls `end` again if it stops between a successful `end` and recording it.
- `grant`: an ungranted `powers.process` call fails with `GRANT_REFUSED`.

Run `checkRunner` directly against `claudeCodeRunner` and against any installation runner built with `defineRunner`.

## Runtime plugins

An installation can also declare runtime plugins (`runtimes: [...]`) behind the `RuntimePlugin` port ([ADR 0071](../adr/0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md)), running alongside legacy `Runner` plugins during migration. A `RuntimePlugin` describes how to prepare and spawn a transport (`start(input, powers)` returning a [`RuntimeStartSpec`](#runtimestartspec) with optional `promptPrefix`), interprets a finished turn (`outcome`, whose input carries `cancelled: true` when the host sent `session/cancel` for a [`telar attach --now`](host.md#holds-and-telar-attach); the host then records outcome `cancelled` whatever `outcome` returns), optionally tears down seat resources on seat close (`end?(input, powers)` via `runtime:end`), and optionally resolves a read-only transcript path (`transcriptPath`); the host owns the ACP JSON-RPC 2.0 stdio transport, live-handle process-group lifetime, session lifecycle, and trail writes (`work-recorded` with `outcome`, `profile`, and `session`).

- **Standard ACP runtime (`telar.std/runtime/acp/1`):** exported as [`acpRuntime`](#acpruntime) from `telar/std`. Configure a role with `mode: "turn"` (or `"live"`, which keeps one adapter open between turns; see [Live-mode runtime seats](host.md#live-mode-runtime-seats)) and either a single `profile: { runtime: ACP_RUNTIME_ID, account, cfg }` or an ordered failover list `profiles: readonly [Profile, ...Profile[]]` (setting both `profile` and `profiles`, `runner` alongside either, an empty `profiles` array, or duplicate `(runtime, account)` pairs within `profiles` is refused with `INVALID_SEATING`, with duplicate entries naming the indexed path `seating.roles.<role>.profiles[i]`). Process execution authority for the adapter itself comes directly from the host-configured adapter in `telar.config.ts`; `acpRuntime` needs no `capabilities: ["process"]` or `roster.grants["telar.std"].process`, while custom runtime plugins that use `powers` in `start` or `end` (such as [`gitWorkspace`](git-workspace.md#gitworkspace)) declare their own installation grants ([ADR 0071](../adr/0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md)).
- **Turn lifecycle, process-group lifetime, and profile failover:** each turn provisions the seat's workspace root (`seat-roots/<seat>/{work,tmp,cache}`), persists the profile route in `seat-runners.json`, calls `runtime:start` with `work` as `workspace`, the seat's waiting [`RunnerDebt`](#runnerdebt)s in `debts` (the set `runner:wake` carries, `[]` when none; the SDK refuses a malformed `debts` with [`RuntimeError`](#runtimeerror) `INVALID_INPUT`), and [`WorldPowers`](spec-wire-types.md#worldpowers) (prepending any non-empty `promptPrefix` to the turn prompt), always sets `TMPDIR`/`TEMP`/`TMP` to `tmp`, sets `XDG_CACHE_HOME` to `cache` unless resolved to a declared capped shared cache whose cap the host enforced (normalizing any undeclared `XDG_CACHE_HOME` override back to `cache`; see [Seat workspace roots and shared caches](host.md#seat-workspace-roots-and-shared-caches)), spawns the ACP adapter in its own process group (`activePgid` persisted in `seats/<seat>.json`), runs `initialize`, opens a fresh `session/new` (or resumes that profile's stored session from `seats/<seat>.json` `profileSessions["<runtime>@<account>"]` with `session/load`, discarding `session/update` replay notifications emitted before `session/load` resolves), runs `session/prompt`, records `work-recorded`, and shuts down the live process group through the unreaped child handle (`SIGTERM` then `SIGKILL` to `-pgid`, then `child.wait()`, then read-only `ESRCH` confirmation before clearing `activePgid`) so zero same-group processes stay alive between turns. After a host restart, the host never signals a persisted `activePgid`: only a read-only `ESRCH` probe clears `activePgid` and lets the seat relaunch or settle; any non-`ESRCH` group signals nothing, preserves `seat-roots/<seat>`, and marks the seat stuck ([Turn-mode runtime seats](host.md#turn-mode-runtime-seats)). On seat close, the host calls `runtime:end` for each stored route with that route's own `SessionRef` from `profileSessions["<runtime>@<account>"]` (`undefined` if never opened); runtimes without `end` short-circuit before `cfg` validation so old seats settle across schema reloads. When a turn returns `outcome: "limited"` (from [`acpRuntime`](#acpruntime) by its [limit classification](#acp-limit-classification), or directly from a custom [`RuntimePlugin`](#runtimeplugin)), the host records that limited turn on the trail, persists the profile's `retryAfter` cooldown in `profileRetryAfterMs`, advances `activeProfileIndex` to the next non-cooled-down profile, and starts the turn on that next profile when it collects the limited turn, with its own `SessionRef` (never loading another profile's session). Each profile is attempted at most once per wake; if every profile is exhausted and all remain in cooldown, runner backoff honors the earliest `retryAfter`, whereas if any profile's cooldown already expired during the wake, the host selects that eligible profile with normal runner backoff. A turn runs off the host pass and is bounded by its profile's deadline and a cancel grace, both enforced by the host pass, which tears down a stalled adapter's process group ([Turn-mode runtime seats](host.md#turn-mode-runtime-seats)).
- **Role-by-role migration alongside `seating.runner`:** an installation may keep top-level `seating.runner` and `seating.options` for unmigrated roles while overriding individual roles with `seating.roles.<role>.profile` or `seating.roles.<role>.profiles`. A role configured with `profile` or `profiles` does not inherit `seating.runner` or `seating.options`. When a role transitions between a legacy runner and a runtime (or a binding change displaces a legacy seat), the host settles the existing seat on its stored route in `seat-runners.json` (calling legacy `runner:end` with its recorded `ref` and options, and retrying on failure without waking the seat on the new runtime) before closing it and binding a fresh seat on the target runtime; if a live migrated seat has no stored cleanup route, both `telar check` and `telar host` refuse with `ADOPTION_REFUSED` without starting the new runtime on that seat. Each ACP turn sets `TELAR_SEAT=<installation>/<seat>`, `TELAR_RELEASE_CACHE` to the host's release cache ([Host release cache](host.md#seat-workspace-roots-and-shared-caches)), and `TELAR_BIN` to the running `telar` executable and preserves `PATH` (prepending `TELAR_BIN`'s directory when absent, and never letting an empty `cfg.env.PATH` clear it) so seats inside `seat-roots/<seat>/work` can run local checks plus `telar show`, `telar case`, `telar answer`, and `telar ask`.
- **Persistent multi-case seats:** roles bound with `by: "all"` or `by: "field"` keep one active seat across sequential cases, shared multi-case turns, and unread messages. Each active profile reuses its stored `SessionRef` via `session/load` while holding zero agent processes between turns. After a turn clears all owed debts and unread messages, the next pass records `clear` in `turns/<seat>.json`, and subsequent unchanged idle passes replay zero facts and spawn zero ACP processes. If a turn exits `done` without acting on its owed work, the next pass marks the seat stuck without re-waking in a loop, and new work or an unread message resumes the same `SessionRef`. Each recorded turn computes `work.cases` after the turn completes from every non-standing owed debt case and actionable unread-message case that woke the turn (falling back to standing cases only for standby turns), unioned with every case on which the seat wrote a seat-authored fact during the turn—leaving untouched standing debts out while including any standing case the turn actually answered or acted on—so [`telar case`](cli.md#telar-case) attributes single-case turns 100% to that case and splits shared multi-case turns evenly across their served cases ([Trail](trail.md#work-and-its-cost)).
- <a id="acp-limit-classification"></a>**Limit classification:** [`acpRuntime`](#acpruntime) returns `limited` for a `stopReason` of `limited`, `rate_limited`, `rate_limit`, `quota_exceeded` or `resource_exhausted`; for a JSON-RPC error with code `429` (or `429` in `data.code`, `data.status` or `data.httpStatus`); for a rate-limit, quota or usage-limit phrase in the error message or in `data.type`, `data.reason` or `data.error`; and for the Claude ACP adapter's two explicit limit errors, matched on the whole `message`:
  - the weekly limit: a `-32003` or `-32603` error whose message is `You've hit your weekly limit · resets <display>`, with any non-blank one-line display, optionally after `Internal error: `;
  - the individual spend limit: a `-32003` error whose message is exactly, or a `-32603` error whose message is `Internal error: ` followed by, `You've hit your individual spend limit · run /usage-credits to raise it, or visit https://claude.ai/admin-settings/usage · your 5-hour limit resets <time> (<zone>)`, where `<time>` is an hour with optional minutes and `am` or `pm` (`5:30am`, `12pm`) and `<zone>` is an IANA zone name (`Europe/Madrid`). The link must be exactly that one, in that place, and the bare text on `-32603` or the prefixed text on `-32003` stays `failed`.

  These matches read only that `message`: model text, `promptResult`, the formatted error string and other `data` fields never count. A quotation, a negated or partial sentence, the reset clause alone, the spend sentence without its 5-hour clause, another link, a vague time such as `soon`, a line break, or the same text on another code stays `failed`, and so does a generic `Internal error`. Neither reset display sets a deadline, so the profile's cooldown is the error's `data.retryAfter` when it is in the future, and otherwise `max(pollIntervalMs, 1000)` ms from when the host settles the turn. The host then fails over to the next eligible profile on the same wake, as described under *Turn lifecycle* above, and retries the limited profile only once its cooldown ends.
- **Pricing:** [`acpRuntime`](#acpruntime) reads `_meta.quota.model_usage` when present and otherwise falls back to `usage` priced at `models.currentModelId` (or `cfg.model`) against `cfg.pricing` (USD per million tokens), preserving token and USD readings on `done`, `asked`, `limited`, and `failed` turns whenever the adapter reports usage in `session/prompt` results or structured JSON-RPC error `data` payloads.
- **Resume command:** a runtime plugin can provide `resumeCmd(profile, session, workspace, context?)`, returning the native [`RuntimeResumeCommand`](#runtimeresumecommand) that resumes `session` interactively, or `undefined` when it has none; [`telar attach`](cli.md#telar-attach) then refuses with `ATTACH_UNSUPPORTED` and starts nothing. [`telar attach`](cli.md#telar-attach) sends the held seat on `runtime:resume-cmd`, and the hook then gets the optional `context`: a frozen `{ seat, powers }` with the seat's [`RunnerSeatRef`](#runnerseatref) and a `powers` view holding only `read` and `roots` of [`WorldPowers`](spec-wire-types.md#worldpowers), under the installation's existing `roster.grants`. `read` reads as that seat, and `roots` holds only the granted roots, read when the hook first reads it. A denied read fails the attach before anything starts. `context` adds no process, files or network power. A request without a seat gets the three-argument call, and a hook that takes three parameters keeps working. A malformed seat is refused with `INVALID_INPUT` before the hook runs. Use `context` to return the `cwd` the seat's background turns use, such as the directory `start` picks from the same binding and roots. Without a `cwd`, the surface's `cwd`, or else `workspace`, applies. [`acpRuntime`](#acpruntime) ignores `context` and builds the command from `cfg.resumeCmd`, replacing `{session}` in each element, and with [`transcriptLayout`](#acpruntimecfg) it adds `transcriptRootEnv: "CLAUDE_CONFIG_DIR"` ([Pricing Claude attaches](#pricing-claude-attaches)).
- **Work since attach:** a runtime plugin can provide `since(profile, session, workspace, afterMs, transcript?, context?)`, wired as `runtime:since`, returning `{ usage?, costUsd? }` for the native transcript's entries at or after `afterMs`, or `undefined`. For a resume command without `transcriptRootEnv`, [`telar attach`](cli.md#telar-attach) asks `runtime:transcript-path` after the native client exits, passes that file's contents as `transcript` with no `context`, and records the result on `work-recorded`. [`acpRuntime`](#acpruntime) without a layout reads the transcript as JSON lines, takes each line's time from `atMs`, `timestamp`, `ts` or `at` (epoch ms or ISO-8601 UTC), and prices its `usage` (camelCase token fields, or Anthropic's `input_tokens`, `output_tokens`, `cache_read_input_tokens` and `cache_creation_input_tokens`) with the profile's `cfg.pricing`. A usage row with Anthropic's per-TTL `cache_creation` (`ephemeral_5m_input_tokens`, `ephemeral_1h_input_tokens`) prices its 1-hour cache writes at [`cacheWrite1h`](#acpmodelprice) and the rest at `cacheWrite`, on the turn and in the transcript alike. When a row has 1-hour writes and its price has no `cacheWrite1h`, the result has no `costUsd` (unknown, never priced at the 5-minute rate), and `usage.cacheWrite1h` records the 1-hour tokens as the `tokens.cacheWrite1h` reading. A row without the breakdown prices every cache write at `cacheWrite`.
- **Transcript interval:** a [`RuntimeResumeCommand`](#runtimeresumecommand) with `transcriptRootEnv` names the environment variable that holds its transcript root ([ADR 0085](../adr/0085-a-claude-attach-prices-the-held-sessions-own-transcript-interval.md)). [`telar attach`](cli.md#telar-attach) removes it before `surface:attach`, resolves the final command's `cwd` (else `workspace`) to one physical directory, launches the client there, and calls `transcriptPath(profile, session, workspace, { cwd })`. It reads that file before launch only when the profile's `cfg.env`, the resume command's `env` and the final command's `env` give the variable the same absolute value and the path lies under it. When the client exits it reads the file again and calls `since` with the whole text and `{ cwd, throughMs, priorLines }`: `throughMs` is the exit time, and `priorLines` counts the lines the file held before launch, which only identify earlier work. A file that was replaced, truncated, not a regular file, not UTF-8 or missing its final LF before launch, an unprovable root, or a hook error records the attach's one work row without readings. `defineRuntime` refuses a `context` with a relative `cwd`, a `throughMs` below `afterMs` or a `priorLines` that is not a non-negative integer with `INVALID_INPUT`, and calls the hooks with three and five arguments when there is no `context`.
- **History projection:** a runtime plugin can provide `history({ session, cwd, transcript, reducer? })`, wired as `runtime:history` ([ADR 0087](../adr/0087-native-conversation-surface-contract.md), [Conversation surfaces](#conversation-surfaces)). The host reads the native text and passes it with a session that is not blank or whitespace and an absolute `cwd` without `.` or `..` segments in `context: { cwd }`. The hook is synchronous and gets no powers. Without `reducer`, it returns a dense list of [`ConversationItem`](#conversationitem)s in rising `order` with distinct ids and valid Unicode strings, as a `snapshot` frame carries them, folding the latest revision per id using local maps over the same sequential reducer. When the host calls with `context: { cwd, reducer }` for a bounded chunk, it runs one fixed bounded sequence over the same pure reducer (`phase: "keys"` extracts deduplicated replay and alias keys and line count; `phase: "items"` resolves chunk-local overlay in physical source order and requests only the touched item keys; `phase: "reduce"` reduces with only the touched metadata and emits `seenDelta`, normalized `aliasDelta`, `itemDelta`, `line`, `nextOrder`, and ordered `changes` only). `defineRuntime` reads each own index and each field once, validates that copy and returns it frozen. A runtime without the hook refuses with `HISTORY_UNSUPPORTED`, and `defineInstallation` checks that before dispatch, so a runtime from an older SDK never answers with another hook. A malformed or asynchronous result refuses with `INVALID_HISTORY`, and a bad `context` or `transcript` with `INVALID_INPUT`. `[]` is verified empty history. `defineInstallation` declares the `runtime:history` fill only when one of its runtimes has the hook. `acpRuntime` from `telar/std` has it for Claude transcripts: it processes rows in physical order without lookahead, keeps visible text of top-level `user` and `assistant` records, and drops thinking, tool calls and results, attachments, sidechain, meta, compact-summary and synthetic records. A hidden UUID alone creates no anchor or restriction; a trustworthy `(uuid, message.id)` association enriches normalized alias-to-anchor lookup without emitting an item or advancing the cursor. At first visibility, an item's anchor freezes to any existing anchor, else `m:<message>` when `message.id` is known, else `u:<uuid>`, and both names index directly to that anchor; subsequent compatible aliases enrich lookup without changing published keys. `order` is where the item first appeared and `revision` is the physical line of its latest change, so equal text under different ids stays distinct and a byte-identical replayed line changes nothing. A record for another session or `cwd`, a role that contradicts its message, a visible block without an identity, contradictory `uuid`/`message.id` mapping, merging two emitted anchors, a block index claimed by two records without an `apiBlockIndex`, or a malformed line refuses with `INVALID_HISTORY`. The host only calls it for the `claude-project` layout.
- **Refusal:** an undeclared `profile.runtime` or `profiles[i].runtime` fails at [`telar check`](cli.md#telar-check) with `UNKNOWN_RUNTIME`, duplicate `(runtime, account)` pairs fail with `INVALID_SEATING` at `seating.roles.<role>.profiles[i]`, and an invalid `cfg` or unsupported `mode` (`"live"` for a runtime whose `modes` omit it) fails with `INVALID_SEATING` at `seating.roles.<role>.profiles[i].cfg`. `mode: "live"` on a role without a runtime profile fails with `INVALID_CONFIG`, and a `seating.roles.<role>.surface` the installation does not declare fails with `UNKNOWN_SURFACE`.

### Pricing Claude attaches

With `transcriptLayout: "claude-project"`, an [`acpRuntime`](#acpruntime) profile prices a [`telar attach`](cli.md#telar-attach) from the Claude session file `<CLAUDE_CONFIG_DIR>/projects/<encoded cwd>/<session>.jsonl` ([ADR 0085](../adr/0085-a-claude-attach-prices-the-held-sessions-own-transcript-interval.md)). The encoded cwd replaces every UTF-16 unit outside `[A-Za-z0-9]` with `-`, and past 200 units keeps the first 200 and appends `-` and a base-36 hash of the cwd. The session id must match `^[A-Za-z0-9][A-Za-z0-9._-]*$`. Admission refuses the layout beside `transcriptDir` and without an absolute `env.CLAUDE_CONFIG_DIR`, so the account's root is explicit even for the default `~/.claude` account.

```ts
import type { AcpRuntimeCfg } from "telar/std";

export const claudePrimary: AcpRuntimeCfg = {
  executable: "claude-code-acp",
  env: { CLAUDE_CONFIG_DIR: "/srv/team/claude-primary" },
  resumeCmd: ["claude", "--resume", "{session}"],
  transcriptLayout: "claude-project",
  pricing: {
    "claude-opus-4-5": { input: 5, output: 25, cacheRead: 0.5, cacheWrite: 6.25, cacheWrite1h: 10 },
  },
};
```

`since` decodes every line of the file before it counts anything. A line that is blank or not a JSON object, a `sessionId` or `cwd` other than the held session and directory, an `assistant` line without a `message`, a UTC `timestamp`, a non-blank `message.id` or `uuid`, one `uuid` beside two message IDs, two models for one message, or a `usage` counter that is `null`, fractional, negative or inconsistent makes the whole interval read nothing. A `null` `cache_creation` or `output_tokens_details` reads as omitted. A message whose model is `<synthetic>` is never billed when each of its records, history included, reports zero for every count; a synthetic record without usage or with any nonzero count makes the interval read nothing. An interval holding only synthetic zero messages has no readings, while an ordinary zero-usage message still counts. Otherwise each message first seen after the snapshot and stamped in `[afterMs, throughMs]` counts its last usage once, skipping lines that repeat an earlier line byte for byte, and a message the snapshot or an earlier time already holds, under its ID or a UUID alias, never counts. USD needs a model named by the message's records inside that window, a `cfg.pricing` entry for it, and a rate for every category the message reports, zero counts included; otherwise the row keeps its tokens without USD. Thinking tokens stay inside output.

To roll the layout out to a Guild installation:

1. Release telar, pin the Guild SDK to the same version, and rebuild and release the Guild bundle.
2. On each Claude profile, set `transcriptLayout: "claude-project"`, set `env.CLAUDE_CONFIG_DIR` to the account's absolute config directory (also for the primary account), keep `resumeCmd: ["claude", "--resume", "{session}"]`, and remove `transcriptDir`. The directory must not be a symlink.
3. Upgrade the host and the installation together with [`telar upgrade`](cli.md#telar-upgrade), then run [`telar check`](cli.md#telar-check).
4. `env.CLAUDE_CONFIG_DIR` also reaches every background turn on the profile, so let one background turn per changed profile finish and confirm with [`telar case`](cli.md#telar-case) that its work row carries USD on the expected account.
5. Only then attach a builder seat and confirm its `attach` work row carries `tokens.*` and `usd` readings.

## Surface plugins

A surface plugin sits behind the surface port ([ADR 0074](../adr/0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md)). It describes and the host executes: `inbox` projects a `telar.status/2` JSON document into [`SurfaceInboxItem`](#surfaceinboxitem) entries, and `attach` opens the seat. The declaration fixes its [`SurfaceMode`](#surfacemode). A terminal surface ([`SurfacePlugin`](#surfaceplugin), `mode: "inherited-tty"`) turns a runtime's [`RuntimeResumeCommand`](#runtimeresumecommand) into a [`SurfaceAttachSpec`](#surfaceattachspec). A conversation surface ([`ConversationSurfacePlugin`](#conversationsurfaceplugin)) opens the existing conversation ([Conversation surfaces](#conversation-surfaces)). A surface plugin holds no power.

- **Terminal surface (`telar.std/surface/terminal/1`):** [`terminalSurface`](#terminalsurface) from `telar/std`. Every installation has it, even one that declares no surfaces, and a `surface:inbox` or `surface:attach` call with no `surface` argument resolves to it. Its `cfg` is the empty object. It projects `yourTurn`, `stuck` and each instance's `heldSeats` (as `held` items) and returns `{ mode: "inherited-tty", command }`, with `command.cwd` defaulting to the seat's workspace.
- **Choosing the mode:** [`defineSurface`](#definesurface) takes `mode: "conversation"` with `conversation: 1` for a conversation surface. Without `mode`, or with `mode: "inherited-tty"`, the surface is a terminal surface, so a declaration that forwards `terminalSurface.attach` keeps working. Any other mode or version throws `INVALID_SURFACE`. The plugin carries `mode`, `install:surface-admit` answers `{ ok: true, surface, mode }`, and [`telar attach`](cli.md#telar-attach) reads an answer without `mode` as `inherited-tty`.
- **Declaring:** `defineInstallation({ surfaces: [...] })` takes surfaces whose id starts with `<installation>/surface/` or `telar.std/surface/`. Another namespace or a duplicate id throws [`SurfaceError`](#surfaceerror) (`INVALID_SURFACE`).
- **Configuring:** `telar.config.ts` takes optional `surfaces: { [<surface id>]: cfg }`.
- **Refusals:** a `surfaces` key the installation does not declare fails [`telar check`](cli.md#telar-check) with `UNKNOWN_SURFACE`, and a `surfaces` value or entry that is not an object (`null` included), or a `cfg` the surface's schema refuses, fails with `INVALID_SURFACE`. Only an omitted `surfaces` or `cfg` defaults to `{}`. At run time a `surface` argument naming no declared surface answers `UNKNOWN_SURFACE`.

### Conversation surfaces

`telar.conversation/1` is the contract between the host and a conversation client, and this section is its one home ([ADR 0087](../adr/0087-native-conversation-surface-contract.md), [ADR 0089](../adr/0089-the-operator-provisions-conversation-keys-and-the-host-authenticates-each-connection.md), amended by [ADR 0091](../adr/0091-a-conversation-shows-a-held-seat-as-held-activity.md) for `held` activity). A long-running host serves the conversation endpoint, registers clients, streams ordered message projections and validated resumes from a seat's `claude-project` transcript, and projects live seat activity (`idle`, `running`, `held`). [`telar attach`](cli.md#telar-attach) still refuses a conversation surface with `ATTACH_UNSUPPORTED` before it takes a hold, sends a cancellation or asks for a resume command, with or without `--now`, and write frames (`submit`, `interrupt`, `request-status`, `reply`) stay gated with `CAPABILITY_UNAVAILABLE`. **Endpoint**, **Keys**, **Authentication**, **Registration**, **Activity** and **Focus** below describe the live read surface; **Interventions** describes the gated write contract.

- **Attach:** a conversation surface's `attach` gets exactly `{ cfg, seat, binding }`: the admitted cfg, exactly the seat's `{ installation, seat, role }`, without the seat key, and a [`ConversationBinding`](#conversationbinding). It returns exactly a [`SurfaceFocusSpec`](#surfacefocusspec), `{ mode: "conversation" }`, a focus intent for that binding. `surface:attach` refuses any other argument, such as `resumeCmd`, `workspace` or `session`, and a binding for another surface, seat or instance with `INVALID_INPUT` before the callback, and any other result with `INVALID_SURFACE`. For any surface not declared conversation, an unmarked plugin from an older SDK included, `defineInstallation` refuses a `binding` with `INVALID_INPUT` before it calls the plugin.
- **Binding:** the instance, the declared surface, the seat and an opaque session `generation`. The host issues it and passes the current one beside each frame, never from the frame. A profile or session change invalidates the generation.
- **Frames:** one UTF-8 JSON object per LF-terminated line, at most 1,048,576 bytes without the LF, each with `format: "telar.conversation/1"`, `kind` and the binding fields. [`ConversationFrame`](#conversationframe) lists the kinds and their fields. Items in one list have rising `order` and distinct ids. A cursor is scoped to its binding.
- **Admission:** [`decodeConversationFrame`](#decodeconversationframe) checks one line against the expected binding and direction. It answers `INVALID_FRAME`, `UNSUPPORTED_VERSION`, `WRONG_DIRECTION` or `STALE_BINDING`, and never echoes the rejected payload.
- **Endpoint:** one Unix socket per instance, `$XDG_STATE_HOME/telar/<name>/conversation/host.sock`, in an owner-only directory. It is published under a staged name and renamed into place, accepts no network peer, and its path holds at most 102 bytes. A dead socket the host owns is reclaimed. A live one, a foreign entry or a directory that is not private is refused, and the probe never waits on a busy peer. No child the host starts or re-executes inherits a conversation socket, on macOS as on Linux. The host serves it on its own worker, so no peer delays a pass, turn collection or another instance. `telar host` and `telar host --all` (never `--once`) open it once the instance admits a configured or role-selected surface as `conversation`, which the host first asks when the instance has an active seat, and a terminal-only instance binds nothing. A host without `TELAR_CONVERSATION_CREDENTIALS` opens no endpoint, and an admitted surface whose key is missing or unusable has its connections refused with `UNAUTHORIZED`. Either one reports `CONVERSATION_UNAVAILABLE` once, and the host keeps working. The host closes every connection and removes the socket before it releases `host.lock`, before a re-exec, when an instance is paused, moved or removed, and when a reload leaves no conversation surface. A held re-exec closes nothing, and a new host starts with no registrations.
- **Keys:** the operator provisions one random 32-byte key for the operator and one per approved conversation surface. A key is a file of 64 hexadecimal digits, mode `0600`, in a directory of mode `0700`, outside the repository and the Telar home, and no key is reused across scopes. Its name is the SHA-256 digest, in hexadecimal, of the instance name, `operator` or `surface`, and the surface id (empty for the operator), joined by NUL bytes, for example `printf 'acme\0surface\0acme/surface/chat/1' | sha256sum`. `TELAR_CONVERSATION_CREDENTIALS` names each process's key directory. A key is read through a nonblocking, symlink-refusing open, only from an owner-only regular file. Telar reads at most 66 bytes and rejects files longer than 65 bytes: 64 hexadecimal digits and an optional final LF. Now: no child the host starts gets `TELAR_CONVERSATION_CREDENTIALS`, even when its request names it.
- **Authentication:** before any frame, a peer sends one line `{ "auth": "telar.conversation-auth/1", "purpose", "surface", "seat", "nonce" }`, with `purpose` `operator` or `surface` and a 64-digit hexadecimal nonce. The host resolves the binding itself from the active seat, its effective profile and its session, as [`telar attach`](cli.md#telar-attach) selects them, and answers `{ "binding", "epoch", "challenge", "proof" }`, the peer answers `{ "proof" }`, and the host answers `{ "accepted": true }`, or `{ "refused": code }` with `INVALID_PREFACE`, `UNKNOWN_BINDING` or `UNAUTHORIZED` and closes. The grant lives only in that connection, and a new connection proves again. A profile or session change, a closed seat or a rotated key ends it. Each proof is HMAC-SHA256 under the scope's key over the length-prefixed (8-byte big-endian) fields `telar.conversation-auth/1`, `host` or `peer`, the purpose, the four binding fields, the epoch, the peer's nonce and the host's challenge. A preface line holds at most 4,096 bytes, and a longer line or one that is not UTF-8 is refused even when its LF has already arrived. Now: the operator-side requester refuses a seat context before it opens a key or connects, refuses its own preface over 4,096 bytes with `CONVERSATION_INVALID_PREFACE` before it connects, refuses a host that does not prove the operator key or answers for another binding, and reports `CONVERSATION_UNAUTHORIZED`, `CONVERSATION_HOST_OFFLINE` (no socket, a closed connection, or a wait that ran out; one wait covers the whole exchange, and once it runs out the requester writes and accepts no further line), `CONVERSATION_PROTOCOL` or `CONVERSATION_<code>` for a refusal or focus result. No verb calls it yet.
- **Registration, streaming and resume:** a `surface` connection registers once and receives a unique internal registration owner scoped to its full binding. A second `register` on it, or one for a binding another live connection already registered, answers `CONFLICT` and keeps the first client; streams are scoped per `(surface, seat)` binding and registration owner so distinct surfaces on one seat keep independent epochs, cursors and disconnects, and a stale release never detaches or mutates a replacement's stream or watcher. On the first registration for a seat, the host resolves the seat's transcript at its next pass, without a hold, a prompt or a workspace: the profile's `claude-project` layout (no other layout is supported yet), the absolute root that the profile and the runtime's resume metadata both name, the existing working directory from `runtime:resume-cmd` with its symlinks resolved, and `runtime:transcript-path` for that directory. Until then `PendingRoute` retains the original `requestId`, resume `cursor` and 10-second deadline. One resumable state machine drives `open`, `focus`, `resume` and `tail`: it arms a producer-coalesced dirty-flag file watcher before reading (watch is a hint only), pins the physical file identity and high-water byte offset without symlink traversal, reads bounded ranges, maintains an incremental SHA-256 prefix digest over complete LF-terminated lines (leaving any incomplete final line or split UTF-8 sequence behind the committed cursor), keeps bounded generic indexes (`seen`, normalized direct `aliases`, `items` metadata and counters) in Rust per owner, and advances in bounded 64-line / 256 KiB chunks through the pure `runtime:history` bounded lookup/delta reducer, charging actual encoded bytes in both directions and yielding `Pending` fairly between seats. It sends the frozen cut in encoded `snapshot` frames of at most 512 KiB (including the JSON envelope and separators) under the `register`'s `requestId`, advancing at most one page per eligible peer turn within the peer's 4 MiB output queue limit and ending with `complete: true`; a single item whose encoded `snapshot` frame exceeds 512 KiB answers a correlated `CAPABILITY_UNAVAILABLE` error and closes. Every output write goes through `Peer`'s one guarded delivery path: every owned frame (registration, activity, unchanged resume, upsert and focus) carries its full binding, incarnation stamps, `StreamOwner`, purpose, request and applicable waiter; preflight validates scoped keys and physical file witness outside the lock, and one short `LivePermissions` lock orders current authority, bounded nonblocking socket probes and one bounded nonblocking write together without disk I/O, JS, waiting or bulk drain under the lock. A blocked or interrupted attempt with zero progress leaves the frame unstarted and rechecks on the next attempt; a zero-length write on nonempty data closes; an invalidated partial cuts immediately at the exact sent byte prefix with no suffix, no error frame and no readiness. Reads are bounded strictly to the remaining 65,536-byte turn budget, first-byte arrival marks are preserved across split lines and the 32-frame cap, and before any write crossing a pending complete-page final LF (including pump and short-write continuation) the locked delivery step performs a fresh nonblocking one-byte input peek (`WouldBlock` alone permits crossing; queued `Data` or inconclusive `Interrupted` holds the boundary so unread input is read and stamped with pre-delivery progress on the next turn; `EOF` or error invalidates the peer). A client becomes caught up (`Ready`) only after it sends an `ack` matching its owner, purpose, `requestId` and complete-page `cursor` whose first byte arrived after that final LF was written; pre-buffered, early, stale, intermediate, duplicate or foreign `ack` frames answer `REFUSED` and keep the pending boundary open. After catch-up, complete appends and revisions stream as `upsert` frames in physical source order; file replacement, truncation, an in-place prefix edit, a contradictory alias or an unreadable or oversized transcript discards staged/queued old output, revokes readiness and answers a correlated `CAPABILITY_UNAVAILABLE` error (on a clean frame boundary) or cuts at the exact sent prefix (mid-frame) and closes. On disconnect (including malformed-frame close and same-turn EOF before a replacement registers), the host detaches the dead same-generation owner before any replacement resumes, drops detached item text, index metadata and queued pages, retains only the bounded checkpoint, prefix digest and 256-entry replay window (capped at 32 detached streams), and clears incompatible detached checkpoints on authority or generation changes. On reconnect with a `cursor`, the host checks epoch, cursor and covered range, verifies the exact processed prefix against the current physical file via bounded hash passes with stable pre/post mutation stamps while rebuilding missing metadata at most once under the same budgets, stages any verified suffix without exposure, and rechecks path, identity, route, owner and validated stamp before returning `Ready` and before sending (any changed stamp invalidates the witness and requires revalidation, including appends beyond the cut; replacement, truncation or changed prefix discards staged output and falls back to a fresh epoch snapshot or explicit gap). A valid same-generation resume whose changed items (looked up directly from the 256-entry window without scanning all items) fit within one 512 KiB encoded `snapshot` frame delivers only those changed items (including an empty delta) in snapshot order in the same epoch; an unknown, evicted, oversized, different-generation or changed-file cursor reconciles from a fresh full snapshot under a new epoch. A missing hook or layout, an unresolved directory, an absent or unreadable transcript or a refused projection answers `CAPABILITY_UNAVAILABLE`, never empty history. `submit`, `interrupt`, `request-status` and `reply` answer `CAPABILITY_UNAVAILABLE`.
- **Activity:** the host publishes current permissions separately from the bounded activity queue. Instance, admitted surface and seat-generation identities carry fresh incarnation tokens retained only across consecutive offers with the same continuously admitted identity; withdrawal, change, reload or shutdown invalidates old tokens before publishing any replacement, and a later re-add receives a fresh token without unbounded tombstones. At worker entry current permissions are installed and stale peers invalidated before any queued activity, queued `ack`, pump or flush, and live tokens are rechecked via short synchronized checks before committing focus or delivering post-read output without holding locks across driver turns, I/O, JS or history reads. The bounded 64-entry activity queue carries only distinct transitions for continuing seat identities, drops superseded transitions on withdrawal or rotation, delivers current initial activity to new owners without replaying older queued events, and on overflow keeps latest permissions, retires staged work and gives affected still-authorized clients a correlated `CAPABILITY_UNAVAILABLE` gap and close while unrelated bindings and host progress survive. An active pool turn reports `{ "state": "running", "attemptId" }` with a fresh opaque 64-hex `attemptId` stable until that turn finishes and distinct on every launch, excluding open-only and idle adapters. When no turn is running, a checked seat hold (including fail-closed unreadable or contradictory hold state) reports `{ "state": "held" }` with no `attemptId`; while a turn drains after a terminal claim, `running` stays visible until the turn finishes and then transitions to `held` until release. Otherwise activity is `{ "state": "idle" }`.
- **Focus:** an `operator` connection is one focus request correlated with one live client owner, full binding, `requestId` and 10-second deadline. The host picks the client in `Ready` with no active subordinate focus, sends `focus` and the snapshot pages under a fresh `requestId` while pausing registration `upsert` delivery, and answers `{ "result": "FOCUSED" }` only when a valid post-delivery `ack` arrives with both client and operator live, non-closing, unexpired, authorized under current tokens and scoped keys, free of client hangup/errors (even with queued bytes), and with zero buffered or readable extra input or EOF on the waiting operator independent of peer iteration order. Only that valid `ack` path promotes the staged cut once via `commit_focus`; every non-ACK terminal outcome (`UI_UNAVAILABLE`, `REFUSED`, `TIMEOUT`, `REVOKED`, `CAPACITY`, client error, extra operator input, operator EOF, client gap/disconnect or host shutdown) retires that focus request immediately and idempotently, aborts its staged cut once, discards unstarted staged output and preserves the client's active registration stream and pending tail (when the client remains authorized) so subsequent operator focus requests proceed and any late `ack` is `REFUSED`. Otherwise the result is `NO_CLIENT`, `CAPABILITY_UNAVAILABLE`, `UI_UNAVAILABLE` (the client answered `CAPABILITY_UNAVAILABLE`), `REFUSED`, `CAPACITY`, `DISCONNECTED`, `REVOKED`, `TIMEOUT` (10 seconds) or `HOST_STOPPED`, and the requester reports it as `CONVERSATION_<result>`, or `CONVERSATION_HOST_OFFLINE` when no host answers. A focus never launches a terminal.
- **Limits:** a line holds at most 1,048,576 bytes before its LF, and a longer one, invalid UTF-8 or any frame the decoder refuses gets one `error` frame and closes the connection. A preface line holds at most 4,096 bytes. Transcript reads are bounded at 64 MiB before allocation, encoded snapshot pages at 512 KiB, per-stream resume checkpoints at 256 entries, and detached stream checkpoints at 32 per host. An instance holds at most 16 connections and 4 unauthenticated ones. A preface not finished in 5 seconds, a `surface` connection not registered 10 seconds after it connected, or a partial line older than 10 seconds, closes the connection. The host stops reading a connection while it holds more than one line's limit of unread input and caps each turn's read strictly at 65,536 bytes. A client whose unsent output passes 4 MiB is disconnected and resumes by registering from its last acknowledged cursor.
- **Authority:** the host serves one installation-private socket under grants. Operator focus and registered client delivery are separate connections, and a seat's context grants no operator authority. The host rechecks the binding, incarnation tokens and scoped keys before it delivers output or completes a focus. A client registers and acknowledges its catch-up before it may compose.
- **Observation:** focus, `snapshot`, `upsert` and `activity` take no hold, send no prompt or cancellation, start no adapter and record no work or charge.
- **Interventions:** a client's `requestId` with the binding and the intent names one intervention. The same intent returns its receipt, and other content under the same id is a `CONFLICT`. A seat has at most one pending request, stored before it is acknowledged and kept when the socket closes. Its states are `pending`, `executing`, `settled`, `refused` and `indeterminate`, and the host never replays one it may have dispatched. `submit` waits for the running turn, only `interrupt` cancels and names the observed `attemptId`, and `reply` answers one open ask. On a conversation surface `--now` cancels nothing. Now: the host keeps each seat's requests in an owner-only journal, `requests/<seat>.json` in the instance's state directory, sealed with a checksum and synced through its directory chain before any receipt is acknowledged or acted on. A request's text is erased once it leaves `pending`, and no text, fingerprint or cursor reaches the trail or a log. Admission refuses with `STALE_BINDING` a binding that is no longer current: an ended seat, a surface no longer admitted, a missing, unset, rotated or cross-scope reused key, or a changed profile or session. A request admitted while a terminal holds the seat is refused with reason `held`, and a second live one with `second-pending`. A `pending`, `executing`, `indeterminate` or unconfirmed `refusing` row reserves its seat: terminal `telar attach` reaching the hold check answers `ATTACH_BLOCKED` (or `REQUESTS_BLOCKED` when the seat's journal is damaged or unreadable; conversation surfaces still answer `ATTACH_UNSUPPORTED` before the hold check, with or without `--now`), background selection defers before profile routing or lease grants, and an `executing` or `indeterminate` journal and seat workspace stay across seat end and restart until reconciliation resolves it. Every confirmed refusal (`held`, `second-pending`, `seat-ended`, `revoked` or `session-changed`) uses one guarded publication path across single host (`telar host`), multi-host (`telar host --all`), both one-shots (`telar host --once` and `telar host --all --once`), pre-launch recheck, admission and seat-end cleanup, whether or not the conversation socket or `TELAR_CONVERSATION_CREDENTIALS` is enabled. Under the seat guard, the host first durably persists a text-free `refusing` decision in `requests/<seat>.json`, then durably publishes one owner-readable report file for the installation operator at the fixed instance-relative path `host-refusals/<seat>.<slot>.log` under `$XDG_STATE_HOME/telar/<name>/` (mode `0700` directory, mode `0600` regular file), and only then durably stores `refused` in the journal; receipts are never acknowledged, reservations are never lifted, and journals are never removed before `refused` is stored. `<seat>` is the canonical seat id and `<slot>` is the row's immutable zero-based decimal position in the append-only seat journal (never a client `requestId`, key, fingerprint or cursor, so two distinct refusals with the same reason occupy distinct slots); only final `<seat>.<slot>.log` files are reports, never staging residue. Each final file holds exactly one LF-terminated sanitized line, `seat <seat>: its conversation request is refused: <reason>`, with no payload, request id, key, fingerprint or cursor. Reports stay in `host-refusals/` for the lifetime of the installation, surviving journal removal and ended-seat workspace cleanup, so the operator can list and read `$XDG_STATE_HOME/telar/<name>/host-refusals/` directly with or without a running host, while the authorized submitter observes its durable `refused` receipt on retry. On interruption before `refused` is stored, the next admission, retry, status check, candidate lookup, reconciliation pass or seat close resumes from the same decision and slot: it publishes on checked absence or confirms identical existing bytes by syncing the file, directory and parent directory without rewriting. An unreadable, unsafe or mismatched report entry, a sync or write failure, or a damaged journal keeps the seat's barrier without acknowledging a receipt, surfaces a fixed sanitized `REQUESTS_BLOCKED` diagnostic for that seat, and lets sibling seats continue. On publication or recovery during host passes, pre-launch rechecks and seat-end cleanup, single-host `stderr` (`telar host`, `telar host --once`) and per-instance `host.log` (`telar host --all`, `telar host --all --once`) emit a best-effort fixed reason-free locator (`seat <seat>: conversation refusal report recorded in host-refusals/`); they carry no refusal reason and cannot acknowledge or block delivery, so a short write or unwritable `stderr` or `host.log` changes nothing about the authoritative report or receipt. On every pass and before a launch, the host rechecks the binding from a single observation of seat state under the same scoped authority decision: inconclusive reads preserve the reservation and text and defer only that seat, while confirmed invalidation publishes `seat-ended`, `revoked` or `session-changed`. When a seat ends with no unresolved send, the host refuses its pending request through the same report path and removes only the journal and seat state, retaining `host-refusals/`. No frame admits a request yet: `submit`, `interrupt`, `request-status` and `reply` still answer `CAPABILITY_UNAVAILABLE`.

#### Binding lifecycle

After authentication proof, each `surface` client connection on one `(surface, seat, generation)` binding occupies one mutually exclusive phase in `{Unregistered, PendingRoute, Paging, AwaitAck, Ready, Closing, DeadBeforeReap, Closed}`. `Ready` owns an active stream (`owner`) and optionally one subordinate focus in `{FocusPending, FocusPaging, FocusAwaitAck}`.

The delivery lifecycle maps directly to the verified `Delivery.tla` safety model:
- `Check` (preflight key and witness validation outside the lock) is speculative and never authorizes bytes on its own.
- `Write` (first byte of an owned frame) and `Finish` (continuing a partially written frame) each acquire the short `LivePermissions` lock, verify current authority (`Current`, plus live `op` for focus) and perform at most one bounded nonblocking write; `Blocked` (`WouldBlock`/`Interrupted` with 0 progress) leaves `sent == 0` and requires a fresh check; zero-length write on nonempty data closes; an invalidated partial cuts at the exact sent byte prefix with no suffix, no error frame and no readiness.
- `Receive`/`Reject`/`Accept` tie catch-up and focus completion strictly to an `ack` arriving after the complete page's final LF was written (`seen >= end`) under current authority and matching owner/waiter.
- `Activity` never authorizes delivery or readiness. `Focus` stages one subordinate cut while the original epoch stays paused. `Abort`/`Withdraw`/`Disconnect`/`Replace`/`ReapOld` clear readiness, discard unstarted frames and keep older owner cleanup isolated from any replacement.

| State | Event (`Delivery.tla`) | Guard | Permitted bytes & ACK boundary | Next state | Action |
|---|---|---|---|---|---|
| `Unregistered` | `Register(r, cursor?)` | Another live peer owns binding | Control `error(CONFLICT, r)` only | `Unregistered` | Emit `error(CONFLICT, r)` |
| `Unregistered` | `Register(r, cursor?)` | No live owner; current tokens and key | Owned snapshot frames gated by single locked `Write`/`Finish`; boundary LF held while input readable | `PendingRoute` / `Paging` / `AwaitAck` / `Closing` | Mint fresh `owner`; detach any dead same-generation owner first; step bounded `source.page(binding, owner, r, cursor?)`; revalidate tokens and file witness before queuing; `Pending` -> `PendingRoute(r, cursor?, deadline)`, incomplete page -> `Paging`, complete page -> `AwaitAck(r, cursor, end)` (setting write boundary), unavailable/oversized -> `error(CAPABILITY_UNAVAILABLE, r)` + release + `Closing` |
| `PendingRoute` | `Pump` | Route/chunk ready within 10 s / pending within 10 s / expired before or after `source.page` or invalidated/unavailable | Zero bytes while `Pending`; on `Ready`, owned snapshot bytes only after witness revalidation | `Paging` / `AwaitAck` / `PendingRoute` / `Closing` | Emit current `activity` changes; check live clock against retained deadline before and after bounded `source.page(binding, owner, r, cursor?)` with retained resume cursor (rejecting late `Ready` and stale prefix/inode after yields); revalidate tokens before queuing; on timeout or unavailable emit `gap(CAPABILITY_UNAVAILABLE, r)` + release -> `Closing` |
| `Paging` | `Pump` | Next page matches epoch and file witness / mismatch or unavailable | Owned snapshot frames (`<= 512 KiB`) under single locked `Write`/`Finish` | `Paging` / `AwaitAck` / `Closing` | Emit `activity` changes; advance at most one page via `source.next(binding, owner, cursor)`; revalidate before queuing; on complete set `AwaitAck` boundary; on fault emit `gap` -> `Closing` |
| `AwaitAck` | `Deliver` (`Check`/`Write`/`Finish`/`Blocked`) crossing `end` | Preflight key+witness ok; locked `LivePermissions` valid; `probe_input() == Empty` / `Data` or `Interrupted` / `Closed` or err | Final LF written only on `Empty` inside locked write; `Data` stops at `rem - 1`; `Interrupted`/`WouldBlock` writes 0 (stays unstarted if `sent == 0`); stale partial cuts at exact sent prefix | `AwaitAck` / `DeadBeforeReap` | Revalidate under `LivePermissions` lock for every write attempt; cross final LF only on `Empty` (recheck on short write); hold boundary on `Data`/`Interrupted` so unread input stamps `< end`; cut immediately on stale partial or `Closed`/zero-write/error |
| `AwaitAck` | `Ack(r, c, seen)` (`Accept`) | Client live, no hangup, current tokens/key, `(owner, r, c)` matches, `seen >= end` | Complete boundary LF already written (`seen >= end`) | `Ready(focus: None)` | Clear catch-up boundary; enable streaming and focus (counted at endpoint guard) |
| `AwaitAck` | `Ack(r, c, seen)` (`Reject`) | Mismatch, foreign owner, or pre-delivery `seen < end` | Control `error(REFUSED, r)` only | `AwaitAck` | Emit `error(REFUSED, r)`; keep boundary open and readiness `false` |
| `Ready(focus: None)` | `Pump` | Stream healthy and file witness valid / fault or output overflow | Owned `upsert`/`activity` frames under single locked `Write`/`Finish` | `Ready(focus: None)` / `Closing` | Emit `activity` changes; drain bounded `source.changes(binding, owner)` after revalidating tokens and file witness, or `gap` -> `Closing` |
| `Ready(focus: None)` | `FocusOpen(op)` (`Focus`) | Operator and client live/current; `source.focus(binding, owner, f)` pending / ready / unavailable / overflow | Zero focus bytes until locked `Write` validates client and operator | `Ready(FocusPending)` / `Ready(FocusPaging)` / `Ready(FocusAwaitAck)` / `Ready(focus: None)` | Stage bounded focus snapshot (pausing `upsert`); on `Pending` wait in `FocusPending`; on `Ready` queue `focus(f)` + first page; bind waiter `(client, owner, f, deadline)`, or abort and reply `CAPABILITY_UNAVAILABLE` / `CAPACITY` |
| `Ready(FocusPending \| FocusPaging)` | `Pump` | Client and operator live/current; chunk/page valid / fault | Owned focus frames gated by locked client+operator validation | `Ready(FocusPending)` / `Ready(FocusPaging)` / `Ready(FocusAwaitAck)` / `Closing` | Advance bounded `source.focus` or `source.next(binding, owner, cursor)`; set `end` on complete; on operator loss abort focus and keep registration; on client fault retire focus + `gap` -> `Closing` |
| `Ready(FocusAwaitAck)` | `Ack(f, c, seen)` (`Accept`) | Client live, no hangup, current tokens/key; `(owner, f, c)` matches; `seen >= end`; matching waiter live, unexpired, current tokens/key, no buffered/readable input or EOF/hangup | Complete focus boundary LF already written (`seen >= end`); control `{"result":"FOCUSED"}` to operator | `Ready(focus: None)` | Under `LivePermissions` lock verify both proofs, tokens, clock, waiter and hangup/probe, then `commit_focus(binding, owner, f)` once; reply `FOCUSED`; stream resumes in focused epoch |
| `Ready(FocusAwaitAck)` | `Ack(f, c, seen)` (`Abort`) | Client valid, but waiter revoked / timed out / EOF / extra input / missing | Control `error(REFUSED, f)` to client; control `REVOKED`/`TIMEOUT` to live operator | `Ready(focus: None)` | `abort_focus(binding, owner, f)` once (keeping prior epoch/stream); reply `REVOKED` / `TIMEOUT` or drop dead operator; emit `error(REFUSED, f)`; zero promotions |
| `Ready(FocusAwaitAck)` | `Ack(r, c, seen)` (`Reject`) | Mismatch or pre-delivery `seen < end` | Control `error(REFUSED, r)` only | `Ready(FocusAwaitAck)` | Emit `error(REFUSED, r)`; keep pending focus boundary |
| `Ready(FocusPending \| FocusPaging \| FocusAwaitAck)` | `ClientError(f, code)` / `OperatorEof` / `OperatorExtraInput` / `OperatorRevoke` / `OperatorTimeout` / `Shutdown` (`LoseOperator`/`Abort`) | Active focus transaction | Unstarted focus frames discarded (0 bytes sent); partial focus frame cuts without suffix/error; operator gets single terminal result | `Ready(focus: None)` | Retire immediately and idempotently (including on `Drop`): `abort_focus(binding, owner, f)` once, discard unstarted focus frames, clear focus boundary/slot, complete operator (`UI_UNAVAILABLE` / `REFUSED` / `TIMEOUT` / `REVOKED` / `HOST_STOPPED` or drop dead operator), keep registration stream |
| Any registered | `Register(r, _)` | Already registered | Control `error(CONFLICT, r)` only | Same | Emit `error(CONFLICT, r)` |
| Any non-`Ready(focus: None)` | `FocusOpen(op)` | Not caught up or focus already in flight | Control `{"result":"NO_CLIENT"}` to operator | Same | Reply `NO_CLIENT` to operator |
| Any non-`AwaitAck` / non-`FocusAwaitAck` | `Ack(r, _, _)` | No matching pending complete boundary | Control `error(REFUSED, r)` only | Same | Emit `error(REFUSED, r)` |
| Any registered | `ActivityOverflow` | Handoff queue exceeded 64 transitions for this continuing seat token | Clean boundary: exact sent prefix + `error(CAPABILITY_UNAVAILABLE, r)` + EOF; mid-frame: exact sent prefix + EOF | `Closing` | Retire staged focus, emit `error(CAPABILITY_UNAVAILABLE, r)` on clean boundary or cut partial, release `owner` (unrelated bindings survive) |
| Any live | `ClientEof` / `ClientRevoke` / `Reload` / `Timeout` (`Withdraw`/`Disconnect`/`Replace`/`ReapOld`) | Peer closed, token/key/incarnation revoked, or timer expired | Revoke: exact recorded sent prefix + bare EOF (zero suffix, zero error frame); unstarted frames send 0 bytes | `DeadBeforeReap` -> `Closed` | Discard all unstarted frames and cut immediately at exact recorded sent prefix; immediately retire any active focus (`DISCONNECTED` / `REVOKED`); detach dead same-generation owner before replacement `Register`; `reap` releases only `owner` (no-op on replacement) |
| Any live | `MalformedFrame` | Decoder/line-length/UTF-8 error | Clean boundary: exact sent prefix + `error(<code>)` + EOF; mid-frame: exact sent prefix + EOF | `Closing` -> `Closed` | Retire any active focus (`DISCONNECTED`), release `owner`, discard unstarted non-control frames (cutting at exact sent prefix if a non-control frame is partially written), queue control `error(<code>)` on clean boundary, flush only control frames, then reap to `Closed` |

**Ordered-pair proof plan:** each pair `(e1, e2)` and its reverse `(e2, e1)` is verified deterministically from its named initial state with recorded observed event order at the endpoint guard, write offsets, completion counts, raw bytes through EOF, and positive/negative oracles (counting unique exercised `(state, e1, e2)` tuples; unreachable pairs list their guard):

| Proof suite | Initial state | Ordered pair | Reverse pair | Oracle (readiness, delivery, ownership) |
|---|---|---|---|---|
| `proof_delivery_reset_before_first_write` | `Ready(FocusAwaitAck)` / `AwaitAck` (unstarted 0-byte frame) | `Preflight` -> `Reset/SameNameReoffer/Withdraw` -> `LockedWrite` (also after `WouldBlock`, on registration, and on short write) | `LockedValidation` -> `Write` -> `ContendingReset` | Forward sends 0 bytes of unstarted frame, 0 promotions, 1 abort, operator `REVOKED` (or client bare EOF); worker stall outside lock does not stall host permission updates. Reverse writes before reset and forbids any subsequent bytes (stale partial cuts at exact sent prefix). |
| `proof_delivery_ack_and_focus` | `Unregistered` & `Ready(FocusAwaitAck)` (both peer-id orders) | `Register(65,536 B) + QueuedAck` -> `Deliver`; `OperatorEof` -> `FocusAck`; `OperatorTimeout` -> `StaleAck` | `Deliver(Empty)` -> `FreshAck`; `FocusAck` -> `OperatorEof`; `FocusAck` -> `ClockAdvance` | Pre-delivery/early/duplicate/wrong-purpose/wrong-request/wrong-cursor/wrong-owner ACKs `REFUSED` (`NO_CLIENT`). Operator EOF first: 0 promotions, 1 abort, no `FOCUSED`, late ACK `REFUSED`, next upsert in A. ACK first: 1 promotion, `FOCUSED`, 0 timeouts after clock advance, next upsert in B. Negative controls fail on omitted or relabeled events. |
| `proof_closing_exact_prefix` | `Ready` under backpressure (clean boundary & mid-frame partial) | `BackpressuredWrite` -> `Revoke` / `MalformedFrame` / `Gap` (blocked & short writes) | Clean boundary delivery -> `MalformedFrame` / `Gap` / `Revoke` | Raw bytes through EOF equal independently encoded frames up to exact recorded sent byte count; clean boundary emits only the correlated error then EOF (`Revoke` emits bare EOF); mid-frame cuts with zero suffix/error; negative controls fail on one leaked frame or truncated error. |
| `proof_history_identity` | `Ready` / SDK `runtime:history` | Chunked single-line & incomplete-byte splits with hidden UUIDs, late `(uuid, msg)` alias, same-text distinct IDs, multi-block revisions | Unsplit single-batch projection | Visible user/assistant text only; hidden reasoning/tools/env/meta/sidechain/synthetic/other-session/cwd excluded; bare visible freezes `u:<uuid>` anchor and keeps it across late association and message-only follow-up; hidden UUID alone creates no anchor; replays suppressed; split and unsplit outputs match identically. |
| `proof_observation_free_and_catchup` | Live & turn mode seat with active transcript | `Subscribe` -> `AppendDuringSnapshot` -> `PartialLine` -> `Register` -> `PreAckFocus` -> `Ack` | Complete file before `Register` -> `Ack` -> `Focus` | Zero `session/load`, `session/prompt`, holds, seat/workspace mutations or work/cost records; subscribe-before-snapshot drains later items in order with no loss/duplicate; partial final line waits; focus stays `NO_CLIENT` until complete-page ACK; both sides of terminal turns preserved. |
| `proof_resume_revalidation` | Detached checkpoint + 1,000 hidden rows + `old-file` | `Resume` -> `FirstPending` -> `AtomicReplace` / `SameInodePrefixEdit` / `ReplaceBeforeSend` | `Resume` -> `Ready` -> `Deliver` -> `Replace`; unchanged resume (`items: []`); append after cut | Replacement or prefix edit after `Pending` or before send exposes 0 `old-file` bytes and reconciles from a fresh epoch snapshot (or explicit gap); unchanged resume stays in same epoch; appends after cut drain in order; CLI and offline turns stay ordered. |
| `proof_bounded_work_bursts` | 2,048 / 4,096 / 8,192 rows + 1,000-row hidden tail; two active seats | Bounded 64-line chunking & burst on seat 1 while seat 2 serves focus/stream | Separate 80-item cadence, >4 MiB sustained stream, and two-block ordering | Per-pump bytes bounded by touched data, linear (~2x) on doubling, hidden-tail state transfer independent of prior item count; seat 2 progresses before seat 1's burst finishes; existing 30 s timeout unchanged. |
| `attach_transcript` & `attach_conversation` | Terminal & conversation surfaces in live and turn modes | Terminal `attach` + `--now` + priced transcript interval | Conversation surface `attach` refusal (`ATTACH_UNSUPPORTED`) before hold | Existing terminal attach, `--now`, and `claude-project` pricing pass unchanged; conversation surface never takes a hold or cancels turns. |

**Invariants:**
- Focus and compose stay unavailable (`NO_CLIENT`) outside `Ready(focus: None)`, and `AwaitAck -> Ready` requires `seen >= end` after a fresh `WouldBlock` input-empty probe immediately before writing the final LF inside the locked delivery transition.
- Every owned frame write executes through `Peer`'s single guarded delivery path under the short `LivePermissions` lock after out-of-lock key and witness preflight; an invalidated partial cuts at the exact recorded sent byte prefix with zero suffix or error frame.
- `commit_focus` executes at most once and only when both client and operator are live, unexpired, current under live incarnation tokens and scoped keys, free of hangup/errors, and the operator has no buffered or readable input or EOF.
- Every native stream operation is scoped by `(surface, seat)` plus unique registration `owner`; retiring or reaping an older owner never detaches, mutates or promotes a replacement's stream or watcher, and resumed pages revalidate physical file identity, mutation stamp and processed prefix before `Ready` and before sending.
- Current permissions (with incarnation tokens) are separate from the bounded 64-entry distinct activity queue; withdrawal is sticky across same-spelling re-add until old connections retire, and overflow closes only affected continuing clients with a correlated `CAPABILITY_UNAVAILABLE` gap.
- Rust owns generic per-owner indexes and counters; `runtime:history` runs a pure bounded-round lookup/delta reducer with per-turn work and transfer bounded by touched data and fair rotation across seats.

## API entries

### `RUNNER_ALREADY_ENDED`
```ts
import { RUNNER_ALREADY_ENDED } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof RUNNER_ALREADY_ENDED, "RUNNER_ALREADY_ENDED"> = true;
```
Constant [`RunnerError`](#runnererror) code `"RUNNER_ALREADY_ENDED"` that `Runner.end` may throw only after completing all remaining runner-owned teardown (such as removing workspaces) when the external session for `ref` is already ended or gone; cleanup failures must propagate normally, because host seat close and `telar retire` treat `RUNNER_ALREADY_ENDED` as settled teardown and do not retry `end`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerError`
```ts
import { RunnerError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof RunnerError>, [code: string, message: string]>, Eq<Flat<RunnerError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "RunnerError"`) thrown by a runner or [`defineRunner`](#definerunner) with `code` (such as `INVALID_RUNNER`, `INVALID_SEATING`, [`RUNNER_ALREADY_ENDED`](#runner_already_ended), or `RUNNER_ERROR`) and `message`. See [Runner](../learn/04-world-and-powers.md#runner).

### `defineRunner`
```ts
import { defineRunner, type DefineRunnerInput, type Runner, type RunnerId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineRunner, <const Id extends RunnerId, Options>(input: DefineRunnerInput<Id, Options>) => Runner<Id, Options>> = true;
```
Declares a frozen [`Runner`](#runner) validating `options` synchronously and dispatching `wake`, `poll`, and `end`; throws [`RunnerError`](#runnererror) (`INVALID_RUNNER`) on a bad id or schema. See [Runner](../learn/04-world-and-powers.md#runner).

### `isValidRunnerId`
```ts
import { isValidRunnerId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidRunnerId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<namespace>/runner/<name>/<v>` (lowercase alphanumeric/hyphens, dotted namespace, positive integer version). See [Runner](../learn/04-world-and-powers.md#runner).

### `validateRunnerOptions`
```ts
import { validateRunnerOptions, type DefineRunnerInput, type RunnerId, type RunnerOptionValidation } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof validateRunnerOptions, <Options>(runner: Pick<DefineRunnerInput<RunnerId, Options>, "id" | "options">, raw: unknown) => RunnerOptionValidation<Options>> = true;
```
Runs `runner.options` synchronously against `raw` (defaulting `undefined` to `{}`), throwing [`RunnerError`](#runnererror) (`INVALID_RUNNER`) if the schema returns a Promise. See [Runner](../learn/04-world-and-powers.md#runner).

### `validateStandard`
```ts
import { validateStandard, type StandardSchema, type StandardValidation } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof validateStandard, <Output>(schema: StandardSchema<Output>, raw: unknown) => StandardValidation<Output>> = true;
```
Validates `raw` against a `StandardSchema` v1 validator, returning `{ ok: true, value }`, `{ ok: false, issues }`, or `{ ok: "async" }`. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `mergeSeating`
```ts
import { mergeSeating, type AnyRunner, type RoleSeatingBase, type Seating } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type RuntimeSeating = { readonly runner?: string | undefined; readonly options?: unknown; readonly onStuckRole?: string | undefined; readonly wakeTimeoutMs?: number | undefined; readonly pollTimeoutMs?: number | undefined; readonly roles?: Readonly<Record<string, RoleSeatingBase & { readonly runner?: string | undefined; readonly options?: unknown }>> | undefined }; export const check: Eq<typeof mergeSeating, { <const Runners extends readonly AnyRunner[] = readonly []>(defaults: Seating<Runners> | undefined, team: Seating<Runners> | undefined): Seating<Runners> | undefined; (defaults: RuntimeSeating | undefined, team: RuntimeSeating | undefined): RuntimeSeating | undefined }> = true;
```
Merges installation default [`Seating`](#seating) under team overrides, combining top-level and per-role `options` objects shallowly and preserving `onStuckRole`, `wakeTimeoutMs`, and `pollTimeoutMs`. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Runner](../learn/04-world-and-powers.md#runner).

### `InstalledRunnerChoice`
```ts
import type { InstalledRunnerChoice, Runner } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<InstalledRunnerChoice<readonly [Runner<"a/runner/r/1", { readonly m: string }>]>, { readonly runner: "a/runner/r/1"; readonly options?: { readonly m: string } | undefined }> = true;
```
Discriminated union of `{ runner, options? }` pairs constrained to the installation's declared runners. See [Runner](../learn/04-world-and-powers.md#runner).

### `RoleSeating`
```ts
import type { Profile, RoleSeating, RoleSeatingBase, Runner, RunnerChoice } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type R = readonly [Runner<"a/runner/r/1", { readonly m: string }>]; type P = { readonly profile?: Profile | undefined; readonly profiles?: never } | { readonly profile?: never; readonly profiles: readonly [Profile, ...Profile[]] }; export const check: Eq<RoleSeating<R>, Omit<RoleSeatingBase, "profile" | "profiles"> & P & RunnerChoice<R>> = true;
```
Per-role seating entry combining `manual?`, mutually exclusive `profile` or ordered `profiles`, `mode?`, and a [`RunnerChoice`](#runnerchoice); omitted fields inherit from top-level [`Seating`](#seating). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RoleSeatingBase`
```ts
import type { Profile, RoleSeatingBase, RuntimeMode } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RoleSeatingBase, { readonly machine?: string | undefined; readonly profileHook?: string | undefined; readonly manual?: boolean | undefined; readonly profile?: Profile | undefined; readonly profiles?: readonly [Profile, ...Profile[]] | undefined; readonly mode?: RuntimeMode | undefined; readonly surface?: string | undefined; readonly onStuckRole?: string | undefined }> = true;
```
Set `machine` to the registered name of a shared [capacity installation](std.md#machine) to require a grant before each runtime attempt. Its host must have recorded a fresh reading for at least one of the role's granted accounts. Omitting `machine` keeps local profile failover.

An installation can set `profileHook` to a declared hook name. The host calls it with the role, binding, active cases, installation configuration and eligible accounts before each shared request. It returns an ordered subset of those account ids. A duplicate or unknown id stops the attempt.

Base interface for [`RoleSeating`](#roleseating) declaring optional `manual?: boolean` to opt a role out of automatic waking, plus optional [`Profile`](#profile) (`profile`), ordered failover list (`profiles`), [`RuntimeMode`](#runtimemode) (`mode`) for runtime-backed roles, `surface`, the declared [surface](#surface-plugins) id where [`telar attach`](cli.md#telar-attach) opens the role's seat when no `--surface` is given ([Live-mode runtime seats](host.md#live-mode-runtime-seats)), and `onStuckRole`, a declared role that receives this role's stuck notices first and overrides the seating's [`onStuckRole`](#seating) for them ([Stuck seats](host.md#stuck-seats), [ADR 0081](../adr/0081-an-idle-seat-that-owes-a-debt-gets-one-host-retry-and-a-role-names-its-stuck-recipient.md)). See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RunnerChoice`
```ts
import type { InstalledRunnerChoice, Runner, RunnerChoice } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type R = readonly [Runner<"a/runner/r/1", { readonly m: string }>]; export const check: Eq<RunnerChoice<R>, InstalledRunnerChoice<R> | { readonly runner?: undefined; readonly options?: { readonly m: string } | undefined }> = true;
```
Either a specific [`InstalledRunnerChoice`](#installedrunnerchoice) or an inherited runner with optional options overrides. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerOptions`
```ts
import type { RunnerOptions } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerOptions, Readonly<Record<string, unknown>>> = true;
```
Untyped readonly record shape representing generic runner option objects. See [Runner](../learn/04-world-and-powers.md#runner).

### `SeatKey`
```ts
import type { SeatKey } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatKey, { readonly kind: "case"; readonly case_id: string } | { readonly kind: "all" } | { readonly kind: "field"; readonly field: string; readonly value: string } | { readonly kind: "ancestor"; readonly protocol: string; readonly case_id: string }> = true;
```
Discriminated union of a seat's binding key (`case`, `all`, `field`, or `ancestor`) as recorded in `seat-bound.binding`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `SeatRunner`
```ts
import type { Runner, SeatRunner } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SeatRunner<readonly [Runner<"a/runner/r/1", { readonly m: string }>]>, "a/runner/r/1"> = true;
```
Union of literal [`RunnerId`](#runnerid) values extracted from a tuple of declared runners. See [Runner](../learn/04-world-and-powers.md#runner).

### `Seating`
```ts
import type { RoleSeating, Runner, RunnerChoice, Seating } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type R = readonly [Runner<"a/runner/r/1", { readonly m: string }>]; export const check: Eq<Seating<R>, RunnerChoice<R> & { readonly roles?: Readonly<Record<string, RoleSeating<R>>> | undefined; readonly onStuckRole?: string | undefined; readonly wakeTimeoutMs?: number | undefined; readonly pollTimeoutMs?: number | undefined }> = true;
```
Top-level team seating configuration pairing default runner/options with per-role [`RoleSeating`](#roleseating) overrides, optional `onStuckRole` (declared role notified once per stuck episode, unless the stuck role sets its own [`onStuckRole`](#roleseatingbase); see [Case status and stuck notices](host.md#stuck-seats)), and optional runner call budgets `wakeTimeoutMs` (default `60_000` ms for `wake`/`end`) and `pollTimeoutMs` (default `30_000` ms for `poll`, each integer `1_000..=300_000`; see [When the host calls `wake`, `poll`, and `end`](#when-the-host-calls-wake-poll-and-end)). See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Runner](../learn/04-world-and-powers.md#runner).

### `AnyRunner`
```ts
import type { AnyRunner, RunnerId, RunnerOptionValidation, RunnerPoint, StandardSchema, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyRunner, { readonly id: RunnerId; readonly options: StandardSchema; readonly admitOptions: (raw: unknown) => RunnerOptionValidation<unknown>; readonly dispatch: (point: RunnerPoint, args: unknown, powers: WorldPowers) => unknown }> = true;
```
Type-erased runner contract interface accepted by `defineInstallation({ runners })`. See [Runner](../learn/04-world-and-powers.md#runner).

### `DefineRunnerInput`
```ts
import type { DefineRunnerInput, RunnerEndInput, RunnerPollInput, RunnerReport, RunnerWakeInput, StandardSchema, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<DefineRunnerInput<"a/runner/r/1", { readonly m: string }>, { readonly id: "a/runner/r/1"; readonly options: StandardSchema<{ readonly m: string }>; readonly wake: (input: RunnerWakeInput<{ readonly m: string }>, powers: WorldPowers) => RunnerReport; readonly poll: (input: RunnerPollInput<{ readonly m: string }>, powers: WorldPowers) => RunnerReport; readonly end: (input: RunnerEndInput<{ readonly m: string }>, powers: WorldPowers) => void }> = true;
```
Declaration input passed to [`defineRunner`](#definerunner) supplying `id`, `options`, `wake`, `poll`, and idempotent `end`. See [Runner](../learn/04-world-and-powers.md#runner).

### `Runner`
```ts
import type { AnyRunner, Runner, RunnerEndInput, RunnerPollInput, RunnerReport, RunnerWakeInput, StandardSchema, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; type O = { readonly m: string }; export const check: Eq<Flat<Runner<"a/runner/r/1", O>>, Flat<Omit<AnyRunner, "id" | "options"> & { readonly id: "a/runner/r/1"; readonly options: StandardSchema<O>; readonly wake: (input: RunnerWakeInput<O>, powers: WorldPowers) => RunnerReport; readonly poll: (input: RunnerPollInput<O>, powers: WorldPowers) => RunnerReport; readonly end: (input: RunnerEndInput<O>, powers: WorldPowers) => void }>> = true;
```
Typed runner object returned by [`defineRunner`](#definerunner), preserving `id` and `options` types alongside [`AnyRunner`](#anyrunner). See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerAnswer`
```ts
import type { RunnerAnswer } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerAnswer, { readonly case: string; readonly payload: Readonly<Record<string, unknown>> }> = true;
```
One answer in a report's `answers`: the `telar answer` target (`case`) and the answer object (`payload`). The host admits it as the seat, exactly as `telar answer`. See [`answers`](#shape) and [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerDebt`
```ts
import type { RunnerDebt } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerDebt, { readonly case: string; readonly role: string; readonly shape: string; readonly message?: string }> = true;
```
One waiting debt of the seat in [`RunnerWakeInput`](#runnerwakeinput)`.debts`: its `case`, `role` and `shape`, and `message` when the debt answers a message. See [Debt](../learn/03-roles-seats-and-views.md#debt).

### `RunnerEndInput`
```ts
import type { RunnerEndInput, RunnerSeatRef } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerEndInput<{ readonly m: string }>, { readonly seat: RunnerSeatRef; readonly ref: string; readonly options: { readonly m: string } }> = true;
```
Input passed to `Runner.end` (`seat`, `ref`, `options`); `ref` may be `""` when closing or retiring a seat whose initial `wake` failed before returning a session ref. `end` has at-least-once delivery and must complete all remaining runner-owned teardown (propagating any cleanup failure normally) before settling an already-ended or vanished `ref` by returning `void` or throwing [`RunnerError`](#runnererror) with [`RUNNER_ALREADY_ENDED`](#runner_already_ended). See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerId`
```ts
import type { RunnerId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerId, `${string}/runner/${string}/${number}`> = true;
```
Template literal string type `<namespace>/runner/<name>/<v>` identifying a declared runner. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerIdOf`
```ts
import type { Runner, RunnerIdOf } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerIdOf<Runner<"a/runner/r/1", { readonly m: string }>>, "a/runner/r/1"> = true;
```
Extracts the literal [`RunnerId`](#runnerid) string type from a [`Runner`](#runner) type. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerHolder`
```ts
import type { RunnerHolder } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerHolder, { readonly runner?: string | undefined; readonly provider?: string | undefined; readonly model?: string | undefined; readonly effort?: string | undefined; readonly account?: string | undefined; readonly runtime?: string | undefined; readonly thread?: string | undefined; readonly rotations?: string | undefined; readonly ref?: never; readonly relayRefused?: never; readonly [key: string]: string | undefined }> = true;
```
Open metadata record reported on [`RunnerReport`](#runnerreport)`.holder`: allowlisted identity keys (`runner`, `provider`, `model`, `effort`, `account`, `runtime`, `thread`, `rotations`; `ref` and `relayRefused` are reserved) merge onto `seat-bound.holder` ([Trail](trail.md#seat-labels-and-holder)), while other keys persist locally in `seats/<seat>.json` and overlay on `powers.read.seats()`. See [Seat](../learn/03-roles-seats-and-views.md#seat) and [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerIdentity`
```ts
import type { RunnerIdentity } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerIdentity, { readonly env: string; readonly value: string }> = true;
```
Environment variable `{ env, value }` pair recorded on `seat-bound` so CLI verbs inside the runner's thread resolve their seat without `TELAR_SEAT`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RunnerOptionIssue`
```ts
import type { RunnerOptionIssue } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerOptionIssue, { readonly path: readonly string[]; readonly message: string }> = true;
```
Single schema validation issue with normalized string `path` segments and `message`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerOptionValidation`
```ts
import type { RunnerOptionIssue, RunnerOptionValidation } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerOptionValidation<string>, { readonly ok: true; readonly value: string } | { readonly ok: false; readonly issues: readonly RunnerOptionIssue[] }> = true;
```
Synchronous validation result returned by [`validateRunnerOptions`](#validaterunneroptions), `admitOptions`, and `admitParams`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerOptionsOf`
```ts
import type { Runner, RunnerOptionsOf } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerOptionsOf<Runner<"a/runner/r/1", { readonly m: string }>>, { readonly m: string }> = true;
```
Extracts the decoded options type from a [`Runner`](#runner)'s `options` `StandardSchema`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerPoint`
```ts
import type { RunnerPoint } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerPoint, "runner:wake" | "runner:poll" | "runner:end"> = true;
```
Union of plugin dispatch fill points (`"runner:wake"`, `"runner:poll"`, `"runner:end"`) handled by [`AnyRunner`](#anyrunner). See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerPollInput`
```ts
import type { RunnerPollInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerPollInput<{ readonly m: string }>, { readonly ref: string; readonly options: { readonly m: string } }> = true;
```
Input passed to `Runner.poll` carrying the active session `ref` and decoded `options`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerReport`
```ts
import type { RunnerAnswer, RunnerHolder, RunnerIdentity, RunnerReport, RunnerState, RunnerWork } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerReport, { readonly ref: string; readonly state: RunnerState; readonly holder?: RunnerHolder; readonly identity?: RunnerIdentity; readonly work?: readonly RunnerWork[]; readonly answers?: readonly RunnerAnswer[]; readonly lastReply?: string | undefined }> = true;
```
Status returned by `wake` and `poll` with `ref`, [`RunnerState`](#runnerstate), optional [`RunnerHolder`](#runnerholder), [`RunnerIdentity`](#runneridentity), completed [`RunnerWork`](#runnerwork) items, relayed [`RunnerAnswer`](#runneranswer)s, and optional local-only `lastReply`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerSeatRef`
```ts
import type { RunnerSeatRef, SeatKey } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerSeatRef, { readonly installation: string; readonly seat: string; readonly role: string; readonly binding: SeatKey }> = true;
```
Seat descriptor (`installation`, `seat`, `role`, [`SeatKey`](#seatkey) `binding`) passed to `wake` and `end`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RunnerState`
```ts
import type { RunnerState } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerState, "working" | "idle" | "ended"> = true;
```
Lifecycle state (`"working" | "idle" | "ended"`) reported in [`RunnerReport`](#runnerreport). See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerWakeInput`
```ts
import type { RunnerDebt, RunnerSeatRef, RunnerWakeInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerWakeInput<{ readonly m: string }>, { readonly seat: RunnerSeatRef; readonly prompt: string; readonly debts: readonly RunnerDebt[]; readonly ref?: string; readonly continuing: boolean; readonly options: { readonly m: string } }> = true;
```
Input passed to `Runner.wake` carrying `seat`, `prompt`, the seat's waiting [`RunnerDebt`](#runnerdebt)s in `debts`, optional existing `ref` (for resume), `continuing` (see [When the host calls `wake`, `poll`, and `end`](#when-the-host-calls-wake-poll-and-end)), and decoded `options`. See [Runner](../learn/04-world-and-powers.md#runner).

### `RunnerWork`
```ts
import type { RunnerWork, WorkEvidence } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RunnerWork, { readonly id: string; readonly startedAt: string; readonly endedAt: string; readonly evidence?: WorkEvidence | undefined; readonly cases?: readonly string[] | undefined }> = true;
```
Completed turn item (`id`, ISO-UTC `startedAt`/`endedAt`, optional `WorkEvidence`, optional attributed `cases`) recorded once per unique `id` as a `work-recorded` fact. See [Runner](../learn/04-world-and-powers.md#runner) and [Trail](../learn/01-why-telar.md#trail).

### `StandardValidation`
```ts
import type { RunnerOptionIssue, StandardValidation } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<StandardValidation<string>, { readonly ok: true; readonly value: string } | { readonly ok: false; readonly issues: readonly RunnerOptionIssue[] } | { readonly ok: "async" }> = true;
```
Tri-state return type of [`validateStandard`](#validatestandard) distinguishing synchronous success, issues, and unsupported async schemas. See [Schema](../learn/02-protocols-and-needs.md#schema).

### `CLAUDE_CODE_RUNNER_ID`
```ts
import { CLAUDE_CODE_RUNNER_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof CLAUDE_CODE_RUNNER_ID, "telar.std/runner/claude-code/1"> = true;
```
Constant runner identifier `"telar.std/runner/claude-code/1"` for [`claudeCodeRunner`](#claudecoderunner). See [Runner](../learn/04-world-and-powers.md#runner).

### `claudeCodeRunner`
```ts
import { claudeCodeRunner, type CLAUDE_CODE_RUNNER_ID, type ClaudeCodeRunnerOptions } from "telar/std"; import type { Runner } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof claudeCodeRunner, Runner<typeof CLAUDE_CODE_RUNNER_ID, ClaudeCodeRunnerOptions>> = true;
```
Standard Claude Code runner exported by `telar/std`; invocation, options, and process grant live in [Standard runner: `telar.std/runner/claude-code/1`](#standard-runner-telarstdrunnerclaude-code1). See [Runner](../learn/04-world-and-powers.md#runner) and [Powers and grants](../learn/04-world-and-powers.md#powers-and-grants).

### `ClaudeCodeRunnerId`
```ts
import type { ClaudeCodeRunnerId } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ClaudeCodeRunnerId, "telar.std/runner/claude-code/1"> = true;
```
Literal string type `"telar.std/runner/claude-code/1"` (`typeof CLAUDE_CODE_RUNNER_ID`). See [Runner](../learn/04-world-and-powers.md#runner).

### `ClaudeCodeRunnerOptions`
```ts
import type { ClaudeCodeRunnerOptions } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ClaudeCodeRunnerOptions, { readonly model?: string | undefined; readonly effort?: string | undefined }> = true;
```
Options interface (`model?`, `effort?`, non-empty strings) accepted by [`claudeCodeRunner`](#claudecoderunner). See [Runner](../learn/04-world-and-powers.md#runner).

### `RuntimeId`
```ts
import type { RuntimeId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RuntimeId, `${string}/runtime/${string}/${number}`> = true;
```
Template literal string type `<namespace>/runtime/<name>/<v>` identifying a declared [`RuntimePlugin`](#runtimeplugin). See [Runner](../learn/04-world-and-powers.md#runner).

### `SessionRef`
```ts
import type { SessionRef } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SessionRef, string> = true;
```
Opaque session identifier owned by the host and recorded per turn on `work-recorded` and `seat-bound`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `RuntimeMode`
```ts
import type { RuntimeMode } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RuntimeMode, "turn" | "live"> = true;
```
Execution mode supported by a [`RuntimePlugin`](#runtimeplugin): `"turn"` spawns one process per turn and exits cleanly between turns; `"live"` reserves persistent sessions for interactive roles. See [Runner](../learn/04-world-and-powers.md#runner).

### `Profile`
```ts
import type { Profile, RuntimeId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<Profile<{ readonly executable: string }>, { readonly runtime: RuntimeId; readonly group?: string | undefined; readonly account: string; readonly cfg: { readonly executable: string } }> = true;
```
When a role uses shared capacity, give each profile a distinct account. Adjacent profiles with the same `group` must have identical runtime and settings. The shared policy can choose among these accounts. An ungrouped profile stands alone. The host tries the groups in list order and checks availability again after a limit. It sets `TELAR_ACCOUNT` to the selected account id for the leased ACP process. The adapter must use that reference to select its authentication context.

Runtime seating profile binding a declared [`RuntimeId`](#runtimeid), an `account` label recorded on each turn, and runtime-specific `cfg`. See [Seat](../learn/03-roles-seats-and-views.md#seat).

### `TokenUsage`
```ts
import type { TokenUsage } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<TokenUsage, { readonly input: number; readonly output: number; readonly cacheRead?: number | undefined; readonly cacheWrite?: number | undefined; readonly thought?: number | undefined; readonly cacheWrite1h?: number | undefined }> = true;
```
Per-turn token counts (`input`, `output`, optional `cacheRead`, `cacheWrite`, `thought`, and `cacheWrite1h`, the 1-hour subset of `cacheWrite`) returned inside [`TurnOutcome`](#turnoutcome) and recorded into `work-recorded` readings. See [Trail](../learn/01-why-telar.md#trail) and [Work and its cost](trail.md#work-and-its-cost).

### `TurnOutcome`
```ts
import type { SessionRef, TokenUsage, TurnOutcome } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type DoneBase = { readonly session: SessionRef; readonly usage: TokenUsage; readonly costUsd?: number | undefined }; export const check: Eq<TurnOutcome, (DoneBase & { readonly kind: "done"; readonly text: string }) | (DoneBase & { readonly kind: "asked"; readonly question: string }) | { readonly kind: "limited"; readonly session?: SessionRef | undefined; readonly retryAfter?: string | undefined; readonly reason?: string | undefined; readonly usage?: TokenUsage | undefined; readonly costUsd?: number | undefined } | { readonly kind: "failed"; readonly session?: SessionRef | undefined; readonly reason: string; readonly usage?: TokenUsage | undefined; readonly costUsd?: number | undefined }> = true;
```
Discriminated outcome (`"done" | "asked" | "limited" | "failed"`) returned by [`RuntimePlugin`](#runtimeplugin)`.outcome` and recorded on `work-recorded`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `RuntimeStartSpec`
```ts
import type { RuntimeStartSpec } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RuntimeStartSpec, { readonly transport: "acp"; readonly executable: string; readonly args?: readonly string[] | undefined; readonly env?: Readonly<Record<string, string>> | undefined; readonly cwd?: string | undefined; readonly timeoutMs?: number | undefined; readonly promptPrefix?: string | undefined }> = true;
```
Declarative process specification returned by [`RuntimePlugin`](#runtimeplugin)`.start` describing the ACP executable, arguments, environment, working directory, timeout, and optional `promptPrefix` prepended to the turn prompt. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `AnyRuntime`
```ts
import type { AnyRuntime, RuntimeId, RuntimePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyRuntime, Pick<RuntimePlugin<RuntimeId, unknown>, "id" | "modes" | "history" | "admitCfg" | "dispatch">> = true;
```
Type-erased runtime plugin contract accepted by `defineInstallation({ runtimes })`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `RuntimeResumeCommand`
```ts
import type { RuntimeResumeCommand } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RuntimeResumeCommand, { readonly executable: string; readonly args?: readonly string[] | undefined; readonly env?: Readonly<Record<string, string>> | undefined; readonly cwd?: string | undefined; readonly transcriptRootEnv?: string | undefined }> = true;
```
Native command returned by [`RuntimePlugin`](#runtimeplugin)`.resumeCmd` that resumes a seat's [`SessionRef`](#sessionref) interactively, and passed to [`SurfacePlugin`](#surfaceplugin)`.attach` without `transcriptRootEnv`, which names the environment variable holding the transcript root ([Transcript interval](#runtime-plugins)). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `RuntimePlugin`
```ts
import type { ConversationItem, Profile, RunnerDebt, RunnerOptionValidation, RunnerSeatRef, RuntimeId, RuntimeMode, RuntimePlugin, RuntimeResumeCommand, RuntimeStartSpec, SessionRef, StandardSchema, TokenUsage, TurnOutcome, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type C = { readonly executable: string }; export const check: Eq<RuntimePlugin<"a/runtime/r/1", C>, { readonly id: "a/runtime/r/1"; readonly modes: readonly [RuntimeMode, ...RuntimeMode[]]; readonly cfg: StandardSchema<C>; readonly start: (input: { readonly session: SessionRef; readonly profile: Profile<C>; readonly workspace: string; readonly prompt: string; readonly seat: RunnerSeatRef; readonly debts: readonly RunnerDebt[] }, powers: WorldPowers) => RuntimeStartSpec; readonly outcome: (input: { readonly profile: Profile<C>; readonly session?: SessionRef | undefined; readonly text: string; readonly currentModel?: string | undefined; readonly asked?: string | undefined; readonly cancelled?: boolean | undefined; readonly promptResult?: unknown; readonly error?: string | undefined; readonly rpcError?: { readonly code?: number | undefined; readonly message?: string | undefined; readonly data?: unknown } | undefined }) => TurnOutcome; end?: (input: { readonly profile: Profile<C>; readonly session?: SessionRef | undefined; readonly workspace: string; readonly seat: RunnerSeatRef }, powers: WorldPowers) => void; readonly transcriptPath?: (profile: Profile<C>, session: SessionRef, workspace: string, context?: { readonly cwd: string }) => string | undefined; readonly resumeCmd?: (p: Profile<C>, s: SessionRef, ws: string, context?: { readonly seat: RunnerSeatRef; readonly powers: Pick<WorldPowers, "read" | "roots"> }) => RuntimeResumeCommand | undefined; readonly since?: (p: Profile<C>, s: SessionRef, ws: string, afterMs: number, transcript?: string, context?: { readonly cwd: string; readonly throughMs: number; readonly priorLines: number }) => { readonly usage?: TokenUsage | undefined; readonly costUsd?: number | undefined } | undefined; readonly history?: (input: { readonly session: SessionRef; readonly cwd: string; readonly transcript: string; readonly reducer?: { readonly phase: "keys"; readonly line: number } | { readonly phase: "items"; readonly line: number; readonly seen: readonly string[]; readonly aliases: Readonly<Record<string, string>> } | { readonly phase: "reduce"; readonly line: number; readonly nextOrder: number; readonly seen: readonly string[]; readonly aliases: Readonly<Record<string, string>>; readonly items: Readonly<Record<string, { readonly order: number; readonly hash: string; readonly owner: string }>> } | undefined }) => readonly ConversationItem[] | { readonly phase: "keys"; readonly lines: number; readonly hasVisible: boolean; readonly replayKeys: readonly string[]; readonly aliasKeys: readonly string[] } | { readonly phase: "items"; readonly itemKeys: readonly string[] } | { readonly phase: "reduce"; readonly line: number; readonly nextOrder: number; readonly seenDelta: readonly string[]; readonly aliasDelta: Readonly<Record<string, string>>; readonly itemDelta: Readonly<Record<string, { readonly order: number; readonly hash: string; readonly owner: string }>>; readonly changes: readonly ConversationItem[] }; readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>; readonly dispatch: (point: "runtime:start" | "runtime:outcome" | "runtime:transcript-path" | "runtime:resume-cmd" | "runtime:since" | "runtime:history" | "runtime:end", args: unknown, powers?: WorldPowers) => unknown }> = true;
```
Typed runtime plugin returned by [`defineRuntime`](#defineruntime) describing ACP process startup (`start(input, powers)`), per-turn outcome and pricing (`outcome`, classifying [`telar ask`](cli.md#telar-ask) turns as `"asked"`), optional seat teardown (`end?(input, powers)`), optional read-only `transcriptPath` (with an optional `{ cwd }` context), optional [`resumeCmd`](#runtimeresumecommand) (with an optional seat `context` holding `read` and `roots`), optional `since` (with an optional `{ cwd, throughMs, priorLines }` context; [Runtime plugins](#runtime-plugins)), optional pure `history` ([History projection](#runtime-plugins)), synchronous config admission (`admitCfg`), and host dispatch. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `RuntimeError`
```ts
import { RuntimeError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof RuntimeError>, [code: string, message: string]>, Eq<Flat<RuntimeError>, Flat<Omit<Error, "name"> & { readonly name: "RuntimeError"; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "RuntimeError"`) thrown by [`defineRuntime`](#defineruntime) or a runtime plugin with `code` (such as `INVALID_RUNTIME`, `INVALID_SEATING`, `INVALID_INPUT`, `HISTORY_UNSUPPORTED`, or `INVALID_HISTORY`) and `message`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `isValidRuntimeId`
```ts
import { isValidRuntimeId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidRuntimeId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<namespace>/runtime/<name>/<v>` (lowercase alphanumeric/hyphens, dotted namespace, positive integer version). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `defineRuntime`
```ts
import { defineRuntime, type RuntimeId, type RuntimePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineRuntime, <const Id extends RuntimeId, C>(input: Omit<RuntimePlugin<Id, C>, "admitCfg" | "dispatch">) => RuntimePlugin<Id, C>> = true;
```
Declares a frozen [`RuntimePlugin`](#runtimeplugin) with synchronous `cfg` validation and dispatch for `runtime:start`, `runtime:outcome`, `runtime:transcript-path`, `runtime:resume-cmd`, `runtime:since`, `runtime:history`, and `runtime:end` (short-circuiting absent `end` before `cfg` validation); throws [`RuntimeError`](#runtimeerror) (`INVALID_RUNTIME`) on a bad id or async schema. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `ACP_RUNTIME_ID`
```ts
import { ACP_RUNTIME_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof ACP_RUNTIME_ID, "telar.std/runtime/acp/1"> = true;
```
Constant runtime identifier `"telar.std/runtime/acp/1"` for [`acpRuntime`](#acpruntime). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `acpRuntime`
```ts
import { acpRuntime, type ACP_RUNTIME_ID, type AcpRuntimeCfg } from "telar/std"; import type { RuntimePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof acpRuntime, RuntimePlugin<typeof ACP_RUNTIME_ID, AcpRuntimeCfg>> = true;
```
Standard ACP [`RuntimePlugin`](#runtimeplugin) exported by `telar/std`; supports `"turn"` mode with table-priced token/cost accounting, [`limited` outcome classification](#acp-limit-classification) (preserving `retryAfter`), and an optional fixed `transcriptDir` or the `"claude-project"` transcript layout ([Pricing Claude attaches](#pricing-claude-attaches)). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `AcpModelPrice`
```ts
import type { AcpModelPrice } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AcpModelPrice, { readonly input: number; readonly output: number; readonly cacheRead?: number | undefined; readonly cacheWrite?: number | undefined; readonly cacheWrite1h?: number | undefined }> = true;
```
Per-model USD-per-million-tokens pricing entry (`input`, `output`, optional `cacheRead`, `cacheWrite`, and `cacheWrite1h` for 1-hour cache writes) inside [`AcpRuntimeCfg`](#acpruntimecfg)`.pricing`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `AcpRuntimeCfg`
```ts
import type { AcpModelPrice, AcpRuntimeCfg } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AcpRuntimeCfg, { readonly executable: string; readonly args?: readonly string[] | undefined; readonly env?: Readonly<Record<string, string>> | undefined; readonly model?: string | undefined; readonly pricing?: Readonly<Record<string, AcpModelPrice>> | undefined; readonly transcriptDir?: string | undefined; readonly transcriptLayout?: "claude-project" | undefined; readonly resumeCmd?: readonly string[] | undefined; readonly timeoutMs?: number | undefined }> = true;
```
Configuration schema accepted by [`acpRuntime`](#acpruntime): adapter `executable`, optional `args`, `env`, fallback `model`, per-model `pricing` table, optional `transcriptDir`, optional `transcriptLayout` (`"claude-project"`, refused beside `transcriptDir` and without an absolute `env.CLAUDE_CONFIG_DIR`; see [Pricing Claude attaches](#pricing-claude-attaches)), optional `resumeCmd` (a non-empty command template whose `{session}` becomes the session id), and optional `timeoutMs`, the turn deadline for this profile (an integer from `1_000` to `86_400_000` ms, returned by `start` as [`RuntimeStartSpec`](#runtimestartspec)`.timeoutMs`; without it a turn is bounded by [`seating.wakeTimeoutMs`](#seating)). Any other `timeoutMs` is refused at [`telar check`](cli.md#telar-check). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `SurfaceId`
```ts
import type { SurfaceId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SurfaceId, `${string}/surface/${string}/${number}`> = true;
```
Template literal type `<namespace>/surface/<name>/<v>` naming a [`SurfacePlugin`](#surfaceplugin). See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `SurfaceInboxItem`
```ts
import type { SurfaceInboxItem } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SurfaceInboxItem, { readonly kind: "yourTurn" | "stuck" | "held"; readonly case?: string | undefined; readonly instance?: string | undefined; readonly state?: string | undefined; readonly title?: string | undefined; readonly roles: readonly string[]; readonly question?: string | undefined; readonly surface?: string | undefined } | { readonly kind: "ask"; readonly instance: string; readonly id: string; readonly seat: string; readonly roles: readonly string[]; readonly question: string; readonly askedAtMs: number; readonly cases?: readonly string[] | undefined }> = true;
```
One inbox entry projected by [`SurfacePlugin`](#surfaceplugin)`.inbox` from a `telar.status/2` document: a `yourTurn` or `stuck` row, a `heldSeats` row (`kind: "held"`, with its `surface`), or an open question from `instances[].inbox` (`kind: 'ask'`, with its fact `id`, asking `seat`, `question`, `askedAtMs` and any `cases`). `terminalSurface` lists asks after the other rows, in instance and inbox order. [`telar status --surface`](cli.md#telar-status) prints these entries in the order the surface returns them. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `SurfaceAttachSpec`
```ts
import type { RuntimeResumeCommand, SurfaceAttachSpec } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SurfaceAttachSpec, { readonly mode: "inherited-tty"; readonly command: RuntimeResumeCommand }> = true;
```
Interactive handoff returned by [`SurfacePlugin`](#surfaceplugin)`.attach`: the host runs `command` with the terminal inherited. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `AnySurface`
```ts
import type { AnySurface, ConversationSurfacePlugin, SurfaceId, SurfacePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnySurface, Pick<SurfacePlugin<SurfaceId, unknown>, "id" | "mode" | "admitCfg" | "dispatch"> | Pick<ConversationSurfacePlugin<SurfaceId, unknown>, "id" | "mode" | "admitCfg" | "dispatch">> = true;
```
Type-erased terminal or conversation surface plugin accepted by `defineInstallation({ surfaces })`, with its `mode`. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `SurfacePlugin`
```ts
import type { RunnerOptionValidation, RunnerSeatRef, RuntimeResumeCommand, SessionRef, StandardSchema, SurfaceAttachSpec, SurfaceInboxItem, SurfacePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type C = Readonly<Record<string, never>>; export const check: Eq<SurfacePlugin<"a/surface/s/1", C>, { readonly id: "a/surface/s/1"; readonly cfg: StandardSchema<C>; readonly inbox: (i: { readonly cfg: C; readonly status: unknown }) => readonly SurfaceInboxItem[]; readonly mode: "inherited-tty"; readonly attach: (i: { readonly cfg: C; readonly seat: RunnerSeatRef; readonly session: SessionRef; readonly workspace: string; readonly resumeCmd: RuntimeResumeCommand }) => SurfaceAttachSpec; readonly notify?: (i: { readonly cfg: C; readonly seat: RunnerSeatRef; readonly text: string }) => void; readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>; readonly dispatch: (point: "surface:inbox" | "surface:attach", args: unknown) => unknown }> = true;
```
Typed terminal surface plugin returned by [`defineSurface`](#definesurface) for a declaration without `mode`: inbox projection (`inbox`), `mode: "inherited-tty"`, interactive handoff (`attach`), optional `notify`, synchronous config admission (`admitCfg`), and host dispatch. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `SurfaceError`
```ts
import { SurfaceError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof SurfaceError>, [code: string, message: string]>, Eq<Flat<SurfaceError>, Flat<Omit<Error, "name"> & { readonly name: "SurfaceError"; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "SurfaceError"`) with `code` (`INVALID_SURFACE`, `UNKNOWN_SURFACE`, or `INVALID_INPUT`) and `message`. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `isValidSurfaceId`
```ts
import { isValidSurfaceId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidSurfaceId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<namespace>/surface/<name>/<v>` (lowercase alphanumeric/hyphens, dotted namespace, positive integer version). See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `defineSurface`
```ts
import { defineSurface, type ConversationSurfacePlugin, type SurfaceId, type SurfacePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type T<Id extends SurfaceId, C> = Omit<SurfacePlugin<Id, C>, "mode" | "admitCfg" | "dispatch"> & { readonly mode?: "inherited-tty" }; type V<Id extends SurfaceId, C> = Omit<ConversationSurfacePlugin<Id, C>, "admitCfg" | "dispatch">; export const check: Eq<typeof defineSurface, { <const Id extends SurfaceId, C>(input: V<Id, C>): ConversationSurfacePlugin<Id, C>; <const Id extends SurfaceId, C>(input: T<Id, C>): SurfacePlugin<Id, C> }> = true;
```
Declares a frozen [`ConversationSurfacePlugin`](#conversationsurfaceplugin) for `mode: "conversation"` with `conversation: 1`, else a frozen terminal [`SurfacePlugin`](#surfaceplugin), with synchronous `cfg` validation and dispatch for `surface:inbox` and `surface:attach`; throws [`SurfaceError`](#surfaceerror) (`INVALID_SURFACE`) on a bad id, an unsupported mode or version, or an async schema. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `SurfaceMode`
```ts
import type { SurfaceMode } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SurfaceMode, "inherited-tty" | "conversation"> = true;
```
How a surface opens a seat, fixed by its declaration: `inherited-tty` hands the terminal to the native session, and `conversation` opens the existing conversation. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `SurfaceFocusSpec`
```ts
import type { SurfaceFocusSpec } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SurfaceFocusSpec, { readonly mode: "conversation" }> = true;
```
Focus intent returned by [`ConversationSurfacePlugin`](#conversationsurfaceplugin)`.attach` for the binding it was given. See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationSurfacePlugin`
```ts
import type { ConversationBinding, ConversationSurfacePlugin, RunnerOptionValidation, RunnerSeatRef, StandardSchema, SurfaceFocusSpec, SurfaceInboxItem } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type C = Readonly<Record<string, never>>; export const check: Eq<ConversationSurfacePlugin<"a/surface/s/1", C>, { readonly id: "a/surface/s/1"; readonly cfg: StandardSchema<C>; readonly inbox: (i: { readonly cfg: C; readonly status: unknown }) => readonly SurfaceInboxItem[]; readonly notify?: (i: { readonly cfg: C; readonly seat: RunnerSeatRef; readonly text: string }) => void; readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>; readonly dispatch: (point: "surface:inbox" | "surface:attach", args: unknown) => unknown; readonly mode: "conversation"; readonly conversation: 1; readonly attach: (i: { readonly cfg: C; readonly seat: Pick<RunnerSeatRef, "installation" | "seat" | "role">; readonly binding: ConversationBinding }) => SurfaceFocusSpec }> = true;
```
Conversation surface plugin returned by [`defineSurface`](#definesurface) for `mode: "conversation"` with `conversation: 1`. `attach` gets only the admitted cfg, the seat identity and the binding, and returns a [`SurfaceFocusSpec`](#surfacefocusspec). See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `CONVERSATION_FORMAT`
```ts
import { CONVERSATION_FORMAT } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof CONVERSATION_FORMAT, "telar.conversation/1"> = true;
```
The `format` of every [`ConversationFrame`](#conversationframe). See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationBinding`
```ts
import type { ConversationBinding } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConversationBinding, { readonly instance: string; readonly surface: string; readonly seat: string; readonly generation: string }> = true;
```
The host-issued routing key of one conversation: instance, declared surface, seat and opaque session generation. It grants no authority. See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationCursor`
```ts
import type { ConversationCursor } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConversationCursor, { readonly epoch: string; readonly offset: number }> = true;
```
A position in one binding's item stream: an opaque non-blank `epoch` and a non-negative safe integer `offset`. See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationItem`
```ts
import type { ConversationItem } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConversationItem, { readonly id: string; readonly order: number; readonly revision: number; readonly role: "user" | "assistant"; readonly text: string }> = true;
```
One visible message: a stable `id`, its source `order`, a `revision`, the `user` or `assistant` role and its text. Returned by `runtime:history` and carried by `snapshot` and `upsert` frames. See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationDirection`
```ts
import type { ConversationDirection } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConversationDirection, "host-to-client" | "client-to-host"> = true;
```
Which way a frame travels. The receiver passes its own expectation to [`decodeConversationFrame`](#decodeconversationframe). See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationErrorCode`
```ts
import type { ConversationErrorCode } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConversationErrorCode, "INVALID_FRAME" | "UNSUPPORTED_VERSION" | "WRONG_DIRECTION" | "STALE_BINDING" | "CAPABILITY_UNAVAILABLE" | "CONFLICT" | "REFUSED"> = true;
```
The `code` of an `error` frame: the four decoder refusals, an unavailable capability, a `requestId` reused with other content, or a refused focus or request. See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationFrame`
```ts
import type { ConversationFrame } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConversationFrame["kind"], "focus" | "snapshot" | "upsert" | "activity" | "status" | "inbox" | "error" | "register" | "ack" | "submit" | "interrupt" | "request-status" | "reply"> = true;
```
One `telar.conversation/1` frame. Every frame has `format`, `kind` and the [`ConversationBinding`](#conversationbinding) fields. Host to client: `focus` (`requestId`), `snapshot` (`requestId`, `cursor`, `items`, `complete`), `upsert` (`cursor`, `item`), `activity` (`state: "idle"` or `"held"`, or `"running"` with `attemptId`), `status` (`requestId`, `state` of `pending`, `executing`, `refused` or `indeterminate`, or `settled` with `workId`) and `inbox` (`questions` of `{ id, question }`). Client to host: `register` (`requestId`, optional `cursor`), `ack` (`requestId`, `cursor`), `submit` (`requestId`, `text`), `interrupt` (`requestId`, `attemptId`), `request-status` (`requestId`) and `reply` (`requestId`, `askId`, `text`). Both ways: `error` (`code`, and `requestId`, which the host may omit and a client must name), so a client refuses a `focus` with a correlated `error`. Counts are plain non-negative integer tokens. See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `ConversationDecoded`
```ts
import type { ConversationDecoded, ConversationFrame } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ConversationDecoded, { readonly ok: true; readonly frame: ConversationFrame } | { readonly ok: false; readonly code: "INVALID_FRAME" | "UNSUPPORTED_VERSION" | "WRONG_DIRECTION" | "STALE_BINDING"; readonly message: string }> = true;
```
Result of [`decodeConversationFrame`](#decodeconversationframe): the admitted frame, or a refusal code with a message that never repeats the payload. See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `decodeConversationFrame`
```ts
import { decodeConversationFrame, type ConversationBinding, type ConversationDecoded, type ConversationDirection } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof decodeConversationFrame, (line: string, expected: { readonly binding: ConversationBinding; readonly direction: ConversationDirection }) => ConversationDecoded> = true;
```
Admits one frame line, without its LF, and returns it deeply frozen, against the current binding and the expected direction. It refuses an empty, multiline, oversized or non-UTF-8 line, a lone surrogate written as an escape, a repeated key at any depth, a number token other than a plain non-negative integer (before parsing rounds it), anything but one JSON object, an unknown kind or field, a blank id, a negative or unsafe counter, an invalid role or state, or unordered items (`INVALID_FRAME`), another `telar.conversation/<n>` (`UNSUPPORTED_VERSION`), a frame for the other direction (`WRONG_DIRECTION`), and a frame for another binding or with a binding field missing (`STALE_BINDING`, checked before the body). See [Runner](../learn/04-world-and-powers.md#runner) and [Conversation surfaces](#conversation-surfaces).

### `TERMINAL_SURFACE_ID`
```ts
import { TERMINAL_SURFACE_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof TERMINAL_SURFACE_ID, "telar.std/surface/terminal/1"> = true;
```
Constant surface id `"telar.std/surface/terminal/1"` of [`terminalSurface`](#terminalsurface). See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `terminalSurface`
```ts
import { terminalSurface, type TERMINAL_SURFACE_ID, type TerminalSurfaceCfg } from "telar/std"; import type { SurfacePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof terminalSurface, SurfacePlugin<typeof TERMINAL_SURFACE_ID, TerminalSurfaceCfg>> = true;
```
Default terminal [`SurfacePlugin`](#surfaceplugin) exported by `telar/std`, present in every installation. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `TerminalSurfaceCfg`
```ts
import type { TerminalSurfaceCfg } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<TerminalSurfaceCfg, Readonly<Record<string, never>>> = true;
```
Configuration accepted by [`terminalSurface`](#terminalsurface): the empty object `{}`. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

## Reviewing a quiet turn

An installation with a leased role can set `rules.turnReview` on its specification. For example, `{protocol:"task", state:"working", role:"worker", suspendTag:"Suspend", warnAfterMs:900000, reviewAfterMs:1800000}` warns after 15 minutes without a new turn or state transition. The review threshold is 30 minutes. Use `telar status` to check the warning and `telar case` to inspect the work.

Before submitting a suspension answer, confirm the work has stopped and pause supervision. A running host, unknown exit or live lease blocks the change. The installation declares the authorized answering role and the path back through slot admission. See [ADR 0077](../adr/0077-review-inactive-turns-before-suspending-work.md).
