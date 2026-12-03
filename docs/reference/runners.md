# Seat runners

A seat runner executes a seat's turns in the outside world. `telar` fixes the runner shape, owns the waking policy (`decide_pass`, prompts, `TELAR_SEAT`), and calls only `wake`, `poll`, and `end` on whichever runner a role selects ([ADR 0046](../adr/0046-seat-runners-are-world.md)).

## Shape

```ts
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
powers.read.case(id): ShowCase | undefined;
powers.read.lineage(id): readonly ShowCase[];            // the case, then its parent, up to the first case out of view
powers.read.seats({ role?, eligibleFor? }): readonly ShowSeat[];   // active seats eligible for a visible case, with `holder`
powers.read.query(query, args): readonly Row[];          // a declared query's rows on the seat's view, decoded by its `row`
powers.read.rules(): unknown;                            // the adopted live rules object from the trail (not filtered by view)
powers.read.instanceCase(instance, caseId): InstanceCaseStatus; // read-only metadata { exists, phase?, state?, waitingOn? } from a granted sibling instance
```

- **Declare and grant:** add `capabilities: ["read"]` on `defineInstallation` and set `roster.grants[<namespace>].read: true` for local trail reads, or `roster.grants[<namespace>].instances` (`"*"` or canonical installation identifiers matching `^[a-z][a-z0-9-]*$`) for `read.instanceCase`. Without them, a call fails with `GRANT_REFUSED`.
- **Cross-instance metadata (`read.instanceCase`):** performs a logical read-only lookup on a registered sibling instance's trail and returns `{ exists, phase?, state?, waitingOn? }` with zero trail or case mutations, zero subprocesses, and zero case payload leakage. Because trails use SQLite WAL mode, opening a live or stopped trail with `SQLITE_OPEN_READ_ONLY | NOFOLLOW` may still materialize `-wal`/`-shm` sidecar files on read. Returns `{ exists: false }` only for genuine absence (unregistered instance, no trail file, or case id absent from the trail). Malformed or non-canonical instance names refuse with `INVALID_INSTANCE`; malformed or name-mismatched `host.json` refuses with `INVALID_REGISTRATION`; unreadable roots, rejected symlinks, or trail I/O faults refuse with `TRAIL_ERROR` or `HOME_ERROR`.
- **Rules:** `read.rules()` returns the adopted `rules` object from the trail ([ADR 0009](../adr/0009-a-version-has-a-cases-part-and-a-roster-part.md)), `{}` before any non-empty rules are adopted. Every piece granted `read` (runners, observers, sources, actions) may call it, and it is not filtered by view.
- **No view:** `end` for a seat the host has already closed has no view, and view-scoped calls (`case`, `lineage`, `seats`, `query`) fail with `READ_NO_VIEW`.
- **Queries:** `read.query` takes the value `defineQuery` returns and one string per argument. It binds them as `telar show <query>` does (`INVALID_QUERY_ARGS` when an argument is refused), and runs the SQL on the trail as the seat sees it: the same view a seat's `telar show <query>` gets ([Queries](queries.md)). It reads the trail as the call's snapshot holds it: a fact committed during the call appears in neither `read.query` nor `read.case`, and the query replays nothing.
- **Tests:** `fakeRead({ cases, seats, rows, rules, instanceCases })` from `telar/spec` gives an installation's unit tests a fixed `Read`; `rows` maps a query's name to its raw rows, `rules` defaults to `{}`, and `instanceCases` maps instance name and case id to `InstanceCaseStatus` (defaulting to `{ exists: false }`). It enforces no view.

## Standard runner: `telar.std/runner/claude-code/1`

Exported as `claudeCodeRunner` from `telar/std` (`packages/telar/src/std/claude-code.ts`), written on `defineRunner` and `powers.process` like any installation runner. There is no implicit default runner: an installation opts into it by listing `runners: [claudeCodeRunner]` and `capabilities: ["process"]` on `defineInstallation`.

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
