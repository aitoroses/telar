# ADR 0071: Runtimes and surfaces sit behind ports, with ACP as the default runtime

## Status

Amended. 2026-12-12. Amends [ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md) and [ADR 0046](0046-seat-runners-are-world.md).

## Context

Under [ADR 0046](0046-seat-runners-are-world.md), seat execution lives behind the legacy `Runner` (`wake`, `poll`, `end`) seam where an external orchestrator (such as `bb`) is both the user surface and the process runner. When that server is unreachable, seats stop even though the host and agents run on the same machine. Cost is reconstructed post hoc from thread snapshots and transcripts rather than recorded directly per turn, and runner options mix tool-specific logic with orchestration.

The [Part 0 ACP adapter probe](../design/acp-adapter-probe.md) proved that the maintained Claude, Codex, and `agy` ACP adapters all support cross-process `session/load`, report per-turn wire token usage (with native transcripts on disk), and support native CLI resume on the same session id. No CLI per-turn fallback is needed for Part 2.

## Decision

### 1. Plugins describe, the host executes

- Runtime, surface, and workspace plugins return descriptive data (command, environment, cwd, outcome interpretation, and optional native transcript path); the host alone starts processes, touches the disk, speaks ACP, and writes the trail.
- Runtime plugins in QuickJS require no process power of their own ([ADR 0013](0013-plugins-get-the-four-powers-only-through-grants.md)).
- Core types (`telar-core`) remain completely tool-free: runtimes, accounts, profiles, and session references are opaque strings, and plugin settings (`cfg`) are opaque to the core.

### 2. The `RuntimePlugin` port

- `Profile<C>` identifies how a role runs a turn: `{ runtime: RuntimeId; account: string; cfg: C }`.
- `SessionRef` is an opaque native session identifier returned by the runtime on the first turn (`session/new`) and passed back on subsequent turns (`session/load`).
- `TokenUsage` captures per-turn token counts (`input`, `output`, optional `cacheRead`, `cacheWrite`, `thought`).
- `TurnOutcome` is a four-variant discriminated union:
  - `{ kind: "done"; session: SessionRef; text: string; usage: TokenUsage; costUsd?: number }`
  - `{ kind: "asked"; session: SessionRef; question: string; usage: TokenUsage; costUsd?: number }`
  - `{ kind: "limited"; session?: SessionRef; retryAfter?: string; reason?: string }`
  - `{ kind: "failed"; session?: SessionRef; reason: string }`
- `RuntimePlugin<Id, C>` defines:
  - `id` (`<namespace>/runtime/<name>/<v>`), `modes` (`("turn" | "live")[]`), and `cfg` (`StandardSchema<C>`)
  - `start(input)` returning a declarative `RuntimeStartSpec` (`transport: "acp"`, `executable`, `args`, `env`, `cwd`, optional `timeoutMs`)
  - `outcome(input)` mapping raw turn execution output into `TurnOutcome`
  - Optional `cancel`, `events` (in ACP `session/update` vocabulary), `resumeCmd(profile, session)`, `since`, and read-only `transcriptPath(profile, session, workspace)` for primary-source transcript inspection without copying transcripts into the trail.
- `telar/std` ships `acpRuntime` (`telar.std/runtime/acp/1`), parametrized by `{ executable, args?, env?, model?, pricing?, transcriptDir?, timeoutMs? }` (`timeoutMs` added by the amendment below).
- `defineInstallation` accepts `runtimes: [...]`, exposing `install:runtimes`, `install:runtime-admit`, `runtime:start`, `runtime:outcome`, and `runtime:transcript-path` alongside legacy `runners` until Part 9 removes the legacy runner path.

### 3. Seat states, modes, and turn lifecycle

- A seat has three states: `idle`, `running`, and `held` (when attached on a surface; `asked`, `limited`, and `failed` are turn outcomes, not states).
- Each role configures `mode: "turn" | "live"` (`"turn"` by default) and `profile` in `seating.roles.<role>`.
- In `turn` mode:
  1. Before spawning an adapter process, the host persists the seat's running-turn marker so a host restart mid-turn relaunches on the persisted `SessionRef`.
  2. The host invokes `runtime:start`, merges `TELAR_SEAT=<installation>/<seat>`, and runs one ACP JSON-RPC 2.0 session over `ProcessPower::spawn_stdio_with`: `initialize` -> `session/new` (recording `SessionRef` immediately) or `session/load` -> `session/prompt` -> clean child shutdown.
  3. All `session/update` notifications emitted during `session/load` before `session/load` resolves are history replay and are discarded; only `agent_message_chunk` updates emitted during `session/prompt` form the turn's output text.
  4. Between turns, zero agent processes exist for that seat.
  5. The host invokes `runtime:outcome`, records `seat-bound` (`holder.ref = session`) and `work-recorded` in the trail, and marks the seat `idle`. `failed` outcomes record a `work-recorded` fact with `outcome: "failed"` and route into the existing backoff and stuck-notice path.

### 4. Trail `work-recorded` additive fields and single table-priced accounting

- `Work` in `telar-core::trail` gains three optional additive fields, omitted from JSON when absent so existing trails replay unchanged:
  - `outcome?: "done" | "asked" | "limited" | "failed"`
  - `profile?: NonEmptyString` (opaque profile identifier recorded per turn so multi-session seats keep full ordered history across failover or reconfiguration)
  - `session?: NonEmptyString` (opaque `SessionRef` recorded per turn)
- Per-turn token and USD cost readings are written under `evidence` with `readingsScope: "turn"` (`tokens.input`, `tokens.output`, `tokens.cacheRead`, `tokens.cacheWrite`, `tokens.thought`, and `usd`).
- All adapters share one uniform table-priced accounting rule from the [Part 0 probe](../design/acp-adapter-probe.md):
  - When `session/prompt` carries `_meta.quota.model_usage`, iterate every entry, price each model's `token_count` against the configured pricing table, and sum tokens and USD cost across all entries (never double-counting with top-level `usage`).
  - When `_meta.quota.model_usage` is absent, price top-level `usage` using the active model id from `session/new` or `session/load` (`models.currentModelId`, falling back to `cfg.model`).
  - Never mix cumulative session cost (`usage_update.cost.amount`) with per-turn table-priced costs.

### 5. CLI and configuration context

- `telar.config.ts` gains `seating.roles.<role>.profile` and `seating.roles.<role>.mode` alongside legacy `seating.runner` and `seating.roles.<role>.runner`.
- `telar check` validates declared runtime ids (`UNKNOWN_RUNTIME`), profile `cfg` schemas, and supported modes (`INVALID_SEATING`) before `telar host` runs.
- Legacy runners and `RuntimePlugin` runtimes coexist side by side within one installation until every role migrates.

## Amendment (2026-12-12, turns run off the host pass)

6. **A turn runs beside the pass, not inside it.** A reading or build runs for minutes to hours, beyond the 300 s cap on `seating.wakeTimeoutMs`, and an inline turn kept every other seat waiting. The host pass now only starts and collects turns: each turn's adapter process and ACP session run beside the pass, while `runtime:start`, `runtime:outcome` and every trail write stay on the pass. At most one turn is in flight per seat, and the pass neither starts a turn for that seat nor writes its seat state until it collects the turn. The host owns every in-flight turn until it collects it: settling, rebinding, sweeping the state of an ended seat and `runtime:end` of that seat wait for the collection. A pause under `telar host --all` or a configuration change keeps the turns and `host.lock`, starts nothing new, and collects under the configuration the turns started with; the configuration is reloaded only on a pass that starts with no turn in flight. A fatal pass error cancels every turn and waits for its worker before the host exits. A cancelled turn gets a fixed 2 s grace in every phase of its session, then the live teardown of its adapter's process group, so an adapter that stalls in `initialize` or session setup, or ignores `session/cancel`, cannot hold the host and its lock until its deadline. While a replaced binary drains, no installation starts a turn and a limited turn starts no failover. `telar host --once` collects every turn it started before it exits. The process-lifetime rules of §3 hold across passes: the launch marker is persisted before spawn and replaced by the group id after it, and after a host restart a turn whose exit is unproven leaves its seat stuck and is never relaunched.
7. **A profile sets its own turn deadline.** `AcpRuntimeCfg` gains optional `timeoutMs`, an integer from `1_000` to `86_400_000` ms, which `acpRuntime.start` returns as `RuntimeStartSpec.timeoutMs`. A turn is bounded by that value, else by `seating.wakeTimeoutMs`, so a reviewer and a builder can have different limits. `telar check` refuses any other value. The rule's one home is [Turn-mode runtime seats](../reference/host.md#turn-mode-runtime-seats).
8. **The host pass enforces the deadline and the grace.** A worker blocked on a pipe cannot check a clock, so an adapter that closed stdout but stayed alive, or stopped reading stdin mid-prompt, held its turn past the grace. The host holds a shared handle to each turn's live, unreaped adapter process, and both host loops wake at the next deadline or grace expiry. A turn past its deadline is cancelled, and when its grace ends the host kills the group through that handle without waiting on it, which closes the adapter's pipes and returns every pending ACP read or write. The worker reaps the adapter and confirms its exit, and no longer checks either limit per call. A worker that has not reaped its adapter one second after the grace ends, on monotonic time and whether or not the kill could be sent through a handle the worker holds while it reaps, sits outside the process-group boundary of §3: the host stops waiting for it, keeps its `activePgid`, takes no further seat state from it, and its seat is stuck for the User. A fatal pass error releases `host.lock` only after every worker has ended or been detached.

## Amendment (2026-12-12, live mode)

9. **A live seat keeps one adapter open between turns.** A role with `mode: "live"` and a runtime whose `modes` list `"live"` keeps one host-owned ACP adapter and session open between pieces of work. Each piece of work is one `session/prompt` on that adapter and runs through the same start, deadline, cancel grace, teardown and collection as a turn, so it records `work-recorded` with `outcome`, `profile`, `session` and usage the same way. The seat is `running` only while a prompt is in flight, and at most one prompt is in flight. Between prompts the adapter's `activePgid` stays in the seat's state, and a host recognizes only the group it holds itself. A failed or limited outcome, a cancel, a teardown or an adapter exit closes the adapter, and the next piece of work opens one again with `session/load`. A turn on another profile closes the adapter of the profile it leaves. `telar check` refuses `mode: "live"` without a runtime profile, and `install:runtime-admit` refuses it for a runtime that does not list `"live"`. `acpRuntime` lists both modes. Legacy runners have no live mode.
10. **The role's surface is where a live seat opens by default.** `seating.roles.<role>.surface` names a declared surface (`UNKNOWN_SURFACE` otherwise). `telar attach` without `--surface` uses it, and any declared surface can still be chosen. Taking the hold parks the open adapter after any in-flight prompt is collected: stdin closed, group gone, `activePgid` cleared, before the host writes the ready mark. A park whose exit is unproven leaves `activePgid`, writes no ready mark, and leaves the seat to the `turn-exit-unproven` stuck path of §3. The native CLI and the adapter never hold the session at once. After the release, the next pass opens the adapter again with `session/load` on the same `SessionRef`.
11. **A graceful stop parks every live adapter, and the next host reopens it.** `SIGTERM` or `SIGINT` to `telar host`, a failing pass, a re-exec on upgrade (by `telar host` or `telar host --all`), and `telar host --once` all park every open adapter, with its exit proven, before the host releases `host.lock`. A re-exec waits, pass after pass, until every group a park left unproven is gone; the host process keeps that record, so it survives a paused or removed instance. A stop that parked such a group holds `host.lock` until the group is gone. A seat that is no longer active or no longer live after a pass, including after a configuration reload, is parked too. A host opens every bound live seat that holds a session and has no work with `session/load`, so the conversation stays open across restarts. A crash leaves the adapter's `activePgid`, and the next host keeps §3: it signals nothing and the seat is stuck for the User.

## Consequences

- Installations adopt ACP runtimes role by role through `telar.config.ts` without touching `telar-core`.
- Idle `turn`-mode seats hold zero OS processes and record exact per-turn session, profile, outcome, token, and USD cost facts directly in the trail.
- Multi-profile failover, seat workspaces, `telar ask`, interactive attach, `SurfacePlugin`, `live` mode, and removal of the legacy runner build incrementally on this port in subsequent parts. A live seat holds exactly one adapter process between turns, and a turn seat still holds none.

## Amended

2026-12-12, [ADR 0074](0074-surface-plugins-and-interactive-seats-amend-the-verb-set.md): adds the `SurfacePlugin` port and default `terminalSurface`, the optional `RuntimePlugin` `resumeCmd` and `since` hooks, trail-recorded held state with dead-holder recovery, the `cancelled` work outcome, and `telar attach <seat> [--now] [--surface <id>]` with automatic release on exit.

2026-12-12, [ADR 0078](0078-a-host-pass-never-waits-on-a-running-turn.md): the configuration reloads on the next pass even with turns in flight, and only the seats whose own turn is in flight wait for its collection. This replaces §6's reload only on a pass with no turn in flight.

2026-12-13, [ADR 0079](0079-telar-status-surface-prints-one-instance-inbox-through-a-surface-plugin.md): `telar status --surface <id>` is the first CLI caller of the surface port's `inbox`, on one instance's `telar.status/2` document.

2026-12-12, [ADR 0080](0080-a-paid-acp-turn-is-identified-by-seat-and-ordinal-and-recovered-exactly-once.md): a paid turn is identified by its seat and checked ordinal, the host refuses a launch whose ordinal or work ID the trail already holds, and a restart repairs a half-saved seat only from its exact committed `work-recorded` fact. This amends the launch and record order of §3 and the work ID of §4.

2026-12-13, [ADR 0081](0081-an-idle-seat-that-owes-a-debt-gets-one-host-retry-and-a-role-names-its-stuck-recipient.md): an ACP turn that ends idle while its seat owes a non-standing debt gets one host retry after 300,000 ms before the stuck notice, and `seating.roles.<role>.onStuckRole` names the first recipient of that role's stuck notices.

2026-12-13, [ADR 0085](0085-a-claude-attach-prices-the-held-sessions-own-transcript-interval.md): `transcriptPath` takes an optional `{ cwd }`, `RuntimeResumeCommand` gains `transcriptRootEnv`, and `acpRuntime` gains `transcriptLayout: "claude-project"`, which derives one session path under `env.CLAUDE_CONFIG_DIR`.

2026-12-13, [ADR 0087](0087-native-conversation-surface-contract.md): `RuntimePlugin` gains an optional pure `history({ session, cwd, transcript })` that projects host-read native text into ordered conversation items, with no powers. A runtime without it refuses with `HISTORY_UNSUPPORTED`.
