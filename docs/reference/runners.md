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

An installation can also declare runtime plugins (`runtimes: [...]`) behind the `RuntimePlugin` port ([ADR 0071](../adr/0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md)), running alongside legacy `Runner` plugins during migration. A `RuntimePlugin` describes how to prepare and spawn a transport (`start(input, powers)` returning a [`RuntimeStartSpec`](#runtimestartspec) with optional `promptPrefix`), interprets a finished turn (`outcome`, whose input carries `cancelled: true` when the host sent `session/cancel` for a [`telar attach --now`](host.md#holds-and-telar-attach); the host then records outcome `cancelled` whatever `outcome` returns), optionally tears down seat resources on seat close (`end?(input, powers)` via `runtime:end`), and optionally locates the native transcript read-only (`transcriptPath`, a path or a [`TranscriptSelector`](#transcriptselector)); the host owns the ACP JSON-RPC 2.0 stdio transport, live-handle process-group lifetime, session lifecycle, and trail writes (`work-recorded` with `outcome`, `profile`, and `session`).

- **Standard ACP runtime (`telar.std/runtime/acp/1`):** exported as [`acpRuntime`](#acpruntime) from `telar/std`. Configure a role with `mode: "turn"` (or `"live"`, which keeps one adapter open between turns; see [Live-mode runtime seats](host.md#live-mode-runtime-seats)) and either a single `profile: { runtime: ACP_RUNTIME_ID, account, cfg }` or an ordered failover list `profiles: readonly [Profile, ...Profile[]]` (setting both `profile` and `profiles`, `runner` alongside either, an empty `profiles` array, or duplicate `(runtime, account)` pairs within `profiles` is refused with `INVALID_SEATING`, with duplicate entries naming the indexed path `seating.roles.<role>.profiles[i]`). Process execution authority for the adapter itself comes directly from the host-configured adapter in `telar.config.ts`; `acpRuntime` needs no `capabilities: ["process"]` or `roster.grants["telar.std"].process`, while custom runtime plugins that use `powers` in `start` or `end` (such as [`gitWorkspace`](git-workspace.md#gitworkspace)) declare their own installation grants ([ADR 0071](../adr/0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md)).
- **Turn lifecycle, process-group lifetime, and profile failover:** each turn provisions the seat's workspace root (`seat-roots/<seat>/{work,tmp,cache}`), persists the profile route in `seat-runners.json`, calls `runtime:start` with `work` as `workspace`, the seat's waiting [`RunnerDebt`](#runnerdebt)s in `debts` (the set `runner:wake` carries, `[]` when none; the SDK refuses a malformed `debts` with [`RuntimeError`](#runtimeerror) `INVALID_INPUT`), and [`WorldPowers`](spec-wire-types.md#worldpowers) (prepending any non-empty `promptPrefix` to the turn prompt), always sets `TMPDIR`/`TEMP`/`TMP` to `tmp`, sets `XDG_CACHE_HOME` to `cache` unless resolved to a declared capped shared cache whose cap the host enforced (normalizing any undeclared `XDG_CACHE_HOME` override back to `cache`; see [Seat workspace roots and shared caches](host.md#seat-workspace-roots-and-shared-caches)), spawns the ACP adapter in its own process group (`activePgid` persisted in `seats/<seat>.json`), runs `initialize`, opens a fresh `session/new` (or resumes that profile's stored session from `seats/<seat>.json` `profileSessions["<runtime>@<account>"]` with `session/load`, discarding `session/update` replay notifications emitted before `session/load` resolves), runs `session/prompt`, records `work-recorded`, and shuts down the live process group through the unreaped child handle (`SIGTERM` then `SIGKILL` to `-pgid`, then `child.wait()`, then read-only `ESRCH` confirmation before clearing `activePgid`) so zero same-group processes stay alive between turns. After a host restart, the host never signals a persisted `activePgid`: only a read-only `ESRCH` probe clears `activePgid` and lets the seat relaunch or settle; any non-`ESRCH` group signals nothing, preserves `seat-roots/<seat>`, and marks the seat stuck ([Turn-mode runtime seats](host.md#turn-mode-runtime-seats)). On seat close, the host calls `runtime:end` for each stored route with that route's own `SessionRef` from `profileSessions["<runtime>@<account>"]` (`undefined` if never opened); runtimes without `end` short-circuit before `cfg` validation so old seats settle across schema reloads. When a turn returns `outcome: "limited"` (from an explicit rate-limit `stopReason`, a structured JSON-RPC `429` error with optional `data.retryAfter`, a rate-limit error in [`acpRuntime`](#acpruntime), or directly from a custom [`RuntimePlugin`](#runtimeplugin)), the host records that limited turn on the trail, persists the profile's `retryAfter` cooldown in `profileRetryAfterMs`, advances `activeProfileIndex` to the next non-cooled-down profile, and starts the turn on that next profile when it collects the limited turn, with its own `SessionRef` (never loading another profile's session). Each profile is attempted at most once per wake; if every profile is exhausted and all remain in cooldown, runner backoff honors the earliest `retryAfter`, whereas if any profile's cooldown already expired during the wake, the host selects that eligible profile with normal runner backoff. A turn runs off the host pass and is bounded by its profile's deadline and a cancel grace, both enforced by the host pass, which tears down a stalled adapter's process group ([Turn-mode runtime seats](host.md#turn-mode-runtime-seats)).
- **Role-by-role migration alongside `seating.runner`:** an installation may keep top-level `seating.runner` and `seating.options` for unmigrated roles while overriding individual roles with `seating.roles.<role>.profile` or `seating.roles.<role>.profiles`. A role configured with `profile` or `profiles` does not inherit `seating.runner` or `seating.options`. When a role transitions between a legacy runner and a runtime (or a binding change displaces a legacy seat), the host settles the existing seat on its stored route in `seat-runners.json` (calling legacy `runner:end` with its recorded `ref` and options, and retrying on failure without waking the seat on the new runtime) before closing it and binding a fresh seat on the target runtime; if a live migrated seat has no stored cleanup route, both `telar check` and `telar host` refuse with `ADOPTION_REFUSED` without starting the new runtime on that seat. Each ACP turn sets `TELAR_SEAT=<installation>/<seat>`, `TELAR_RELEASE_CACHE` to the host's release cache ([Host release cache](host.md#seat-workspace-roots-and-shared-caches)), and `TELAR_BIN` to the running `telar` executable and preserves `PATH` (prepending `TELAR_BIN`'s directory when absent, and never letting an empty `cfg.env.PATH` clear it) so seats inside `seat-roots/<seat>/work` can run local checks plus `telar show`, `telar case`, `telar answer`, and `telar ask`.
- **Persistent multi-case seats:** roles bound with `by: "all"` or `by: "field"` keep one active seat across sequential cases, shared multi-case turns, and unread messages. Each active profile reuses its stored `SessionRef` via `session/load` while holding zero agent processes between turns. After a turn clears all owed debts and unread messages, the next pass records `clear` in `turns/<seat>.json`, and subsequent unchanged idle passes replay zero facts and spawn zero ACP processes. If a turn exits `done` without acting on its owed work, the next pass marks the seat stuck without re-waking in a loop, and new work or an unread message resumes the same `SessionRef`. Each recorded turn computes `work.cases` after the turn completes from every non-standing owed debt case and actionable unread-message case that woke the turn (falling back to standing cases only for standby turns), unioned with every case on which the seat wrote a seat-authored fact during the turn—leaving untouched standing debts out while including any standing case the turn actually answered or acted on—so [`telar case`](cli.md#telar-case) attributes single-case turns 100% to that case and splits shared multi-case turns evenly across their served cases ([Trail](trail.md#work-and-its-cost)).
- **Pricing:** [`acpRuntime`](#acpruntime) reads `_meta.quota.model_usage` when present and otherwise falls back to `usage` priced at `models.currentModelId` (or `cfg.model`) against `cfg.pricing` (USD per million tokens), preserving token and USD readings on `done`, `asked`, `limited`, and `failed` turns whenever the adapter reports usage in `session/prompt` results or structured JSON-RPC error `data` payloads.
- **Resume command:** a runtime plugin can provide `resumeCmd(profile, session, workspace, context?)`, returning the native [`RuntimeResumeCommand`](#runtimeresumecommand) that resumes `session` interactively, or `undefined` when it has none; [`telar attach`](cli.md#telar-attach) then refuses with `ATTACH_UNSUPPORTED` and starts nothing. [`telar attach`](cli.md#telar-attach) sends the held seat on `runtime:resume-cmd`, and the hook then gets the optional `context`: a frozen `{ seat, powers }` with the seat's [`RunnerSeatRef`](#runnerseatref) and a `powers` view holding only `read` and `roots` of [`WorldPowers`](spec-wire-types.md#worldpowers), under the installation's existing `roster.grants`. `read` reads as that seat, and `roots` holds only the granted roots, read when the hook first reads it. A denied read fails the attach before anything starts. `context` adds no process, files or network power. A request without a seat gets the three-argument call, and a hook that takes three parameters keeps working. A malformed seat is refused with `INVALID_INPUT` before the hook runs. Use `context` to return the `cwd` the seat's background turns use, such as the directory `start` picks from the same binding and roots. Without a `cwd`, the surface's `cwd`, or else `workspace`, applies. [`acpRuntime`](#acpruntime) ignores `context` and builds the command from `cfg.resumeCmd`, replacing `{session}` in each element.
- **Work since attach:** a runtime plugin can provide `since(profile, session, workspace, afterMs, transcript?, context?)`, wired as `runtime:since`, returning `{ usage?, costUsd? }` for the work the native session did after `afterMs`, or `undefined`. [`telar attach`](cli.md#telar-attach) resolves the native command first and calls `runtime:transcript-path` with `context: { cwd }`, the physical directory the command runs in (its `cwd`, else `workspace`, with symlinks resolved). A string names a fixed file: the host reads it at exit and passes its contents as `transcript`, with no `context`, as before. A [`TranscriptSelector`](#transcriptselector) makes the host prove the interval ([ADR 0085](../adr/0085-an-attach-prices-one-proven-transcript-interval-for-dynamic-layouts.md)). Before launch it finds the one matching file under `root`, or proves there is none, and records its identity and its complete lines. At exit it finds the file again and passes it only when it is the same file and still starts with those bytes, or, after proven absence, the one new file. Then `context` is `{ cwd, throughMs, priorLines }`: `throughMs` is the exit time and `priorLines` counts the lines that were there before launch, which a runtime reads only for identity, duplicates and baselines. Anything else (two candidates, a symlink, a replaced or truncated file, a last line without a newline, a `root` other than the absolute value of `rootEnv` in both the profile's `cfg.env` and the command's `env`) passes no transcript, so the attach records its one work row without readings. The SDK refuses a malformed `context` with [`RuntimeError`](#runtimeerror) `INVALID_INPUT`, and a hook that takes five parameters keeps working. [`acpRuntime`](#acpruntime) with `transcriptDir` reads the transcript as JSON lines, takes each line's time from `atMs`, `timestamp`, `ts` or `at` (epoch ms or ISO-8601 UTC), and prices its `usage` (camelCase token fields, or Anthropic's `input_tokens`, `output_tokens`, `cache_read_input_tokens` and `cache_creation_input_tokens`) with the profile's `cfg.pricing`. A usage row with Anthropic's per-TTL `cache_creation` (`ephemeral_5m_input_tokens`, `ephemeral_1h_input_tokens`) prices its 1-hour cache writes at [`cacheWrite1h`](#acpmodelprice) and the rest at `cacheWrite`, on the turn and in the transcript alike. When a row has 1-hour writes and its price has no `cacheWrite1h`, the result has no `costUsd` (unknown, never priced at the 5-minute rate), and `usage.cacheWrite1h` records the 1-hour tokens as the `tokens.cacheWrite1h` reading. A row without the breakdown prices every cache write at `cacheWrite`.
- **Transcript layouts:** set [`AcpRuntimeCfg`](#acpruntimecfg)`.transcriptLayout` when a profile's native CLI keeps transcripts per working directory or per date, which a fixed `transcriptDir` cannot name. Each layout needs its account root as an absolute path in `cfg.env`, even for the CLI's default root, and refuses `transcriptDir` beside it. That `env` also reaches the profile's background turns.

  | `transcriptLayout` | `cfg.env` | File |
  |---|---|---|
  | `"claude-project"` | `CLAUDE_CONFIG_DIR` | `projects/<cwd>/<session>.jsonl`, where `<cwd>` replaces every character outside `[A-Za-z0-9]` with `-`; past 200 characters, the first 200, `-`, and the base-36 hash the Claude SDK uses |
  | `"codex-rollout"` | `CODEX_HOME` | `sessions/YYYY/MM/DD/rollout-YYYY-MM-DDTHH-MM-SS-<session>.jsonl` on any date |

  Every line of the file must parse as a JSON object and pass its checks, before the attach or after, or the attach records its work row with neither token nor USD readings, even beside valid rows. For `"claude-project"`, a line written after the attach began fails when it names another `sessionId` or `cwd`. Such an `assistant` line also fails when it has no ISO-8601 UTC `timestamp` or no message ID or UUID, when it names a different `message.model` than another line of its ID, or when its `message.usage` lacks numeric `input_tokens` and `output_tokens`, has a non-numeric cache counter, has `cache_creation` subsets above `cache_creation_input_tokens`, or has `output_tokens_details.thinking_tokens` above `output_tokens`. Each message ID stamped in the interval counts its last usage once, at its model, and an ID seen before the attach never counts. `thinking_tokens` is the `tokens.thought` reading, already inside output. For `"codex-rollout"`, every `session_meta` must carry the session's `id` and the attach `cwd`, and a file without one reads nothing. Each new `turn_context` needs a `timestamp` and that `cwd`, and each `turn_context` sets the model to its `model`, else `cfg.model`. Every `token_count` snapshot needs the five numeric counters `input_tokens`, `cached_input_tokens`, `cache_write_input_tokens`, `output_tokens` and `reasoning_output_tokens` in `total_token_usage` and any `last_token_usage`, with cached and cache-write tokens within input and reasoning within output in each vector, in the total before it, and in each advance, and a new snapshot needs a `timestamp`. Snapshots are checked in file order: a decrease fails, a `last_token_usage` must equal the advance it reports, and a repeated total adds nothing but fails when its `last_token_usage` differs from the advance that reached it. Each advance stamped in the interval counts once. Input is `input_tokens` minus `cached_input_tokens`, cache reads are `cached_input_tokens`, cache writes are `cache_write_input_tokens`, and `reasoning_output_tokens` is the `tokens.thought` reading, already inside `output_tokens`. Valid usage keeps its tokens but reports `costUsd` only when every counted row has a model whose `cfg.pricing` entry rates each kind of token it carries; an explicit `0` is a rate. A profile that switches to a layout sets `env`, `transcriptLayout` and `resumeCmd`; the resumed command must keep that `env`, which [`terminalSurface`](#terminalsurface) does. For example (synthetic paths):

  ```json
  { "executable": "claude-code-acp", "env": { "CLAUDE_CONFIG_DIR": "/srv/agent/claude" }, "transcriptLayout": "claude-project", "resumeCmd": ["claude", "--resume", "{session}"], "pricing": { "claude-sonnet-4-5": { "input": 3, "output": 15, "cacheRead": 0.3, "cacheWrite": 3.75 } } }
  ```

- **Refusal:** an undeclared `profile.runtime` or `profiles[i].runtime` fails at [`telar check`](cli.md#telar-check) with `UNKNOWN_RUNTIME`, duplicate `(runtime, account)` pairs fail with `INVALID_SEATING` at `seating.roles.<role>.profiles[i]`, and an invalid `cfg` or unsupported `mode` (`"live"` for a runtime whose `modes` omit it) fails with `INVALID_SEATING` at `seating.roles.<role>.profiles[i].cfg`. `mode: "live"` on a role without a runtime profile fails with `INVALID_CONFIG`, and a `seating.roles.<role>.surface` the installation does not declare fails with `UNKNOWN_SURFACE`.

## Surface plugins

A surface plugin sits behind the [`SurfacePlugin`](#surfaceplugin) port ([ADR 0074](../adr/0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md)). It describes and the host executes: `inbox` projects a `telar.status/2` JSON document into [`SurfaceInboxItem`](#surfaceinboxitem) entries, and `attach` turns a runtime's [`RuntimeResumeCommand`](#runtimeresumecommand) into a [`SurfaceAttachSpec`](#surfaceattachspec). A surface plugin holds no power.

- **Terminal surface (`telar.std/surface/terminal/1`):** [`terminalSurface`](#terminalsurface) from `telar/std`. Every installation has it, even one that declares no surfaces, and a `surface:inbox` or `surface:attach` call with no `surface` argument resolves to it. Its `cfg` is the empty object. It projects `yourTurn`, `stuck` and each instance's `heldSeats` (as `held` items) and returns `{ mode: "inherited-tty", command }`, with `command.cwd` defaulting to the seat's workspace.
- **Declaring:** `defineInstallation({ surfaces: [...] })` takes surfaces whose id starts with `<installation>/surface/` or `telar.std/surface/`. Another namespace or a duplicate id throws [`SurfaceError`](#surfaceerror) (`INVALID_SURFACE`).
- **Configuring:** `telar.config.ts` takes optional `surfaces: { [<surface id>]: cfg }`.
- **Refusals:** a `surfaces` key the installation does not declare fails [`telar check`](cli.md#telar-check) with `UNKNOWN_SURFACE`, and a `surfaces` value or entry that is not an object (`null` included), or a `cfg` the surface's schema refuses, fails with `INVALID_SURFACE`. Only an omitted `surfaces` or `cfg` defaults to `{}`. At run time a `surface` argument naming no declared surface answers `UNKNOWN_SURFACE`.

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
import type { AnyRuntime, RuntimeId, RuntimePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnyRuntime, Pick<RuntimePlugin<RuntimeId, unknown>, "id" | "modes" | "admitCfg" | "dispatch">> = true;
```
Type-erased runtime plugin contract accepted by `defineInstallation({ runtimes })`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `RuntimeResumeCommand`
```ts
import type { RuntimeResumeCommand } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<RuntimeResumeCommand, { readonly executable: string; readonly args?: readonly string[] | undefined; readonly env?: Readonly<Record<string, string>> | undefined; readonly cwd?: string | undefined }> = true;
```
Native command returned by [`RuntimePlugin`](#runtimeplugin)`.resumeCmd` that resumes a seat's [`SessionRef`](#sessionref) interactively, and passed to [`SurfacePlugin`](#surfaceplugin)`.attach`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `TranscriptSelector`
```ts
import type { TranscriptSelector } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<TranscriptSelector, { readonly kind: "exact"; readonly root: string; readonly rootEnv: string; readonly relative: string } | { readonly kind: "dated"; readonly root: string; readonly rootEnv: string; readonly dir: string; readonly prefix: string; readonly suffix: string }> = true;
```
Native transcript a [`RuntimePlugin`](#runtimeplugin)`.transcriptPath` names for the host to find under `root`, which must be the absolute value of `rootEnv` in both the profile's `cfg.env` and the attach command's `env`. `"exact"` is the file `root/relative`. `"dated"` is the one file `root/dir/YYYY/MM/DD/<prefix>YYYY-MM-DDTHH-MM-SS<suffix>` across every numeric date directory. Every component is a plain name: no `..`, no glob, no symlink. See [Runner](../learn/04-world-and-powers.md#runner) and [Work since attach](#runtime-plugins).

### `RuntimePlugin`
```ts
import type { Profile, RunnerDebt, RunnerOptionValidation, RunnerSeatRef, RuntimeId, RuntimeMode, RuntimePlugin, RuntimeResumeCommand, RuntimeStartSpec, SessionRef, StandardSchema, TokenUsage, TranscriptSelector, TurnOutcome, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type C = { readonly executable: string }; export const check: Eq<RuntimePlugin<"a/runtime/r/1", C>, { readonly id: "a/runtime/r/1"; readonly modes: readonly [RuntimeMode, ...RuntimeMode[]]; readonly cfg: StandardSchema<C>; readonly start: (input: { readonly session: SessionRef; readonly profile: Profile<C>; readonly workspace: string; readonly prompt: string; readonly seat: RunnerSeatRef; readonly debts: readonly RunnerDebt[] }, powers: WorldPowers) => RuntimeStartSpec; readonly outcome: (input: { readonly profile: Profile<C>; readonly session?: SessionRef | undefined; readonly text: string; readonly currentModel?: string | undefined; readonly asked?: string | undefined; readonly cancelled?: boolean | undefined; readonly promptResult?: unknown; readonly error?: string | undefined; readonly rpcError?: { readonly code?: number | undefined; readonly message?: string | undefined; readonly data?: unknown } | undefined }) => TurnOutcome; end?: (input: { readonly profile: Profile<C>; readonly session?: SessionRef | undefined; readonly workspace: string; readonly seat: RunnerSeatRef }, powers: WorldPowers) => void; readonly transcriptPath?: (profile: Profile<C>, session: SessionRef, workspace: string, context?: { readonly cwd: string }) => string | TranscriptSelector | undefined; readonly resumeCmd?: (p: Profile<C>, s: SessionRef, ws: string, context?: { readonly seat: RunnerSeatRef; readonly powers: Pick<WorldPowers, "read" | "roots"> }) => RuntimeResumeCommand | undefined; readonly since?: (p: Profile<C>, s: SessionRef, ws: string, afterMs: number, transcript?: string, context?: { readonly cwd: string; readonly throughMs: number; readonly priorLines: number }) => { readonly usage?: TokenUsage | undefined; readonly costUsd?: number | undefined } | undefined; readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>; readonly dispatch: (point: "runtime:start" | "runtime:outcome" | "runtime:transcript-path" | "runtime:resume-cmd" | "runtime:since" | "runtime:end", args: unknown, powers?: WorldPowers) => unknown }> = true;
```
Typed runtime plugin returned by [`defineRuntime`](#defineruntime) describing ACP process startup (`start(input, powers)`), per-turn outcome and pricing (`outcome`, classifying [`telar ask`](cli.md#telar-ask) turns as `"asked"`), optional seat teardown (`end?(input, powers)`), optional read-only `transcriptPath` (a path or a [`TranscriptSelector`](#transcriptselector), with an optional `context` holding the attach's physical `cwd`), optional [`resumeCmd`](#runtimeresumecommand) (with an optional seat `context` holding `read` and `roots`), optional `since` (with an optional interval `context`, [Work since attach](#runtime-plugins)), synchronous config admission (`admitCfg`), and host dispatch. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `RuntimeError`
```ts
import { RuntimeError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof RuntimeError>, [code: string, message: string]>, Eq<Flat<RuntimeError>, Flat<Omit<Error, "name"> & { readonly name: "RuntimeError"; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "RuntimeError"`) thrown by [`defineRuntime`](#defineruntime) or a runtime plugin with `code` (such as `INVALID_RUNTIME`, `INVALID_SEATING`, or `INVALID_INPUT`) and `message`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `isValidRuntimeId`
```ts
import { isValidRuntimeId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidRuntimeId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<namespace>/runtime/<name>/<v>` (lowercase alphanumeric/hyphens, dotted namespace, positive integer version). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `defineRuntime`
```ts
import { defineRuntime, type RuntimeId, type RuntimePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineRuntime, <const Id extends RuntimeId, C>(input: Omit<RuntimePlugin<Id, C>, "admitCfg" | "dispatch">) => RuntimePlugin<Id, C>> = true;
```
Declares a frozen [`RuntimePlugin`](#runtimeplugin) with synchronous `cfg` validation and dispatch for `runtime:start`, `runtime:outcome`, `runtime:transcript-path` (`{ path }` for a string, `{ selector }` for a [`TranscriptSelector`](#transcriptselector)), `runtime:resume-cmd`, `runtime:since`, and `runtime:end` (short-circuiting absent `end` before `cfg` validation); throws [`RuntimeError`](#runtimeerror) (`INVALID_RUNTIME`) on a bad id or async schema. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `ACP_RUNTIME_ID`
```ts
import { ACP_RUNTIME_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof ACP_RUNTIME_ID, "telar.std/runtime/acp/1"> = true;
```
Constant runtime identifier `"telar.std/runtime/acp/1"` for [`acpRuntime`](#acpruntime). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `acpRuntime`
```ts
import { acpRuntime, type ACP_RUNTIME_ID, type AcpRuntimeCfg } from "telar/std"; import type { RuntimePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof acpRuntime, RuntimePlugin<typeof ACP_RUNTIME_ID, AcpRuntimeCfg>> = true;
```
Standard ACP [`RuntimePlugin`](#runtimeplugin) exported by `telar/std`; supports `"turn"` mode with table-priced token/cost accounting, rate-limit `limited` outcome classification (preserving `retryAfter`), and an optional `transcriptDir` or [`transcriptLayout`](#runtime-plugins). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `AcpModelPrice`
```ts
import type { AcpModelPrice } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AcpModelPrice, { readonly input: number; readonly output: number; readonly cacheRead?: number | undefined; readonly cacheWrite?: number | undefined; readonly cacheWrite1h?: number | undefined }> = true;
```
Per-model USD-per-million-tokens pricing entry (`input`, `output`, optional `cacheRead`, `cacheWrite`, and `cacheWrite1h` for 1-hour cache writes) inside [`AcpRuntimeCfg`](#acpruntimecfg)`.pricing`. See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

### `AcpRuntimeCfg`
```ts
import type { AcpModelPrice, AcpRuntimeCfg } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AcpRuntimeCfg, { readonly executable: string; readonly args?: readonly string[] | undefined; readonly env?: Readonly<Record<string, string>> | undefined; readonly model?: string | undefined; readonly pricing?: Readonly<Record<string, AcpModelPrice>> | undefined; readonly transcriptDir?: string | undefined; readonly transcriptLayout?: "claude-project" | "codex-rollout" | undefined; readonly resumeCmd?: readonly string[] | undefined; readonly timeoutMs?: number | undefined }> = true;
```
Configuration schema accepted by [`acpRuntime`](#acpruntime): adapter `executable`, optional `args`, `env`, fallback `model`, per-model `pricing` table, optional `transcriptDir` or `transcriptLayout` (`"claude-project"` or `"codex-rollout"`, which needs the absolute `env.CLAUDE_CONFIG_DIR` or `env.CODEX_HOME`; see [Transcript layouts](#runtime-plugins)), optional `resumeCmd` (a non-empty command template whose `{session}` becomes the session id), and optional `timeoutMs`, the turn deadline for this profile (an integer from `1_000` to `86_400_000` ms, returned by `start` as [`RuntimeStartSpec`](#runtimestartspec)`.timeoutMs`; without it a turn is bounded by [`seating.wakeTimeoutMs`](#seating)). Any other `timeoutMs` is refused at [`telar check`](cli.md#telar-check). See [Runner](../learn/04-world-and-powers.md#runner) and [Runtime plugins](#runtime-plugins).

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
import type { AnySurface, SurfaceId, SurfacePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnySurface, Pick<SurfacePlugin<SurfaceId, unknown>, "id" | "admitCfg" | "dispatch">> = true;
```
Type-erased surface plugin accepted by `defineInstallation({ surfaces })`. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

### `SurfacePlugin`
```ts
import type { RunnerOptionValidation, RunnerSeatRef, RuntimeResumeCommand, SessionRef, StandardSchema, SurfaceAttachSpec, SurfaceInboxItem, SurfacePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type C = Readonly<Record<string, never>>; export const check: Eq<SurfacePlugin<"a/surface/s/1", C>, { readonly id: "a/surface/s/1"; readonly cfg: StandardSchema<C>; readonly inbox: (i: { readonly cfg: C; readonly status: unknown }) => readonly SurfaceInboxItem[]; readonly attach: (i: { readonly cfg: C; readonly seat: RunnerSeatRef; readonly session: SessionRef; readonly workspace: string; readonly resumeCmd: RuntimeResumeCommand }) => SurfaceAttachSpec; readonly notify?: (i: { readonly cfg: C; readonly seat: RunnerSeatRef; readonly text: string }) => void; readonly admitCfg: (raw: unknown) => RunnerOptionValidation<C>; readonly dispatch: (point: "surface:inbox" | "surface:attach", args: unknown) => unknown }> = true;
```
Typed surface plugin returned by [`defineSurface`](#definesurface): inbox projection (`inbox`), interactive handoff (`attach`), optional `notify`, synchronous config admission (`admitCfg`), and host dispatch. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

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
import { defineSurface, type SurfaceId, type SurfacePlugin } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineSurface, <const Id extends SurfaceId, C>(input: Omit<SurfacePlugin<Id, C>, "admitCfg" | "dispatch">) => SurfacePlugin<Id, C>> = true;
```
Declares a frozen [`SurfacePlugin`](#surfaceplugin) with synchronous `cfg` validation and dispatch for `surface:inbox` and `surface:attach`; throws [`SurfaceError`](#surfaceerror) (`INVALID_SURFACE`) on a bad id or an async schema. See [Runner](../learn/04-world-and-powers.md#runner) and [Surface plugins](#surface-plugins).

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
