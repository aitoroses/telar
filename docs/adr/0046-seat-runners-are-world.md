# ADR 0046: Seat runners are world, and readings live in the trail

## Status

Amended. 2026-11-30, from the User's decisions on seat runners and readings storage, amending [ADR 0007](0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md) and following [ADR 0013](0013-plugins-get-the-four-powers-only-through-grants.md).

## Context

Previously, `telar` hardcoded a closed `SeatRunnerKind` enum (`bb` and `claude-code`) inside `telar-std` and `telar-cli`. An installation could not supply its own runner without editing telar's Rust, `bb` (a non-standard tool) lived inside `telar`, and runner outputs such as model labels and cost readings never crossed a uniform boundary. Meanwhile, [ADR 0007](0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md) described measures as living in their own store, while later decisions made the trail the single source of truth queried by named SQL queries ([ADR 0038](0038-telar-runs-the-queries-an-installation-declares.md)).

## Decision

### 1. Three principles

- **Config is the lever.** A team changes how it works only through its `telar.config.ts`.
- **The trail is the record.** Everything that happened is a fact, including who worked, what it cost and what the world said.
- **Queries are the sensors.** Every measure is a named query over the trail.

### 2. Four homes and the record

| Home | Holds | Never holds |
|---|---|---|
| **telar core** | the shapes and the engine | a tool, model, provider, person or way of working |
| **telar std** | the default for each shape, and the `telar` CLI | a non-standard tool, a way of working, a team's values |
| **installation** (e.g. guild) | a way of working and adapters for tools std does not ship (such as `bb`) | a person, company, account, machine, repo or path |
| **team config** | one team's values: projects, repos, seating, accounts, targets, `initialCases` | logic |
| *the trail* | what ran | anything a query can compute |

### 3. One rule for every seam

Every seam where `telar` meets the world follows one pattern:

1. **Core fixes the shape**, as typed data.
2. **std ships defaults**, with ids `telar.std/<seam>/<name>/<v>`.
3. **An installation may fill the same shape**, with ids `<installation>/<seam>/<name>/<v>`, through `defineInstallation`. It runs in QuickJS with only the powers it declares and the roster grants.
4. **The team config picks an implementation by id** and passes its options. `telar check` admits both and refuses with a code, a path and a fix.

### 4. Seat runners are world

- A runner exposes three operations (`wake`, `poll`, `end`) plus a Standard Schema v1 `options` schema admitted by `telar check`:
  - `wake({ seat, prompt, ref?, options }) -> Report`
  - `poll({ ref, options }) -> Report`
  - `end({ ref, options }) -> void`
  - `Report` carries `{ ref, state: "working" | "idle" | "ended", holder?, work? }`, where each `Work` entry is `{ id, startedAt, endedAt, readings }` and `id` is unique per `ref` so reporting the same work twice is a no-op.
- Synchronous runners (Claude Code) return their `work` from `wake`. Asynchronous runners (such as `bb`) return `state: "working"` from `wake` and report their `work` on a later `poll`.
- The host owns the waking policy (`decide_pass`, prompts, `TELAR_SEAT`) and calls only the runner shape.
- `telar/std` ships `telar.std/runner/claude-code/1` as the default runner, with options `{ model?, effort? }`, running `claude` under the `telar.std` process grant.
- Installations fill `runner:wake`, `runner:poll` and `runner:end` via `defineRunner` and `defineInstallation`, running in QuickJS under declared capabilities and roster grants for the installation namespace.
- Refusals are `UNKNOWN_RUNNER` (fix lists known runner ids), `INVALID_SEATING` (names the failing option path), `RUNNER_NOT_FOUND` and `GRANT_REFUSED`.
- The `bb` projection leaves `telar` and lives in the guild installation as `guild/runner/bb/1`.

### 5. Readings live in the trail

- Readings live in the trail, as readings on facts; measures are queries over the trail.
- The trail keeps every number a measure uses.
- Detail no measure uses (transcripts, tool calls) stays in Claude Code's and `bb`'s own stores, reached on demand through the `thread` label and `Report.ref` and never copied.
- A new reading enters the trail only when a catalog measure reads it.

## Consequences

- Teams configure runners by id and typed options in `telar.config.ts`, admitted before `telar host` runs.
- `telar` stays tool-agnostic beyond its standard defaults; non-standard adapters live in installations under explicit process grants.
- Every runner produces the same `Report` shape, so downstream trail recording of holder and readings is built once.

## Amended

[ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) adds `identity: { env, value }` to the runner's report, so a command inside a runner's thread finds its seat.

2026-12-12, [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) introduces the declarative `RuntimePlugin` port with ACP JSON-RPC 2.0 as the default turn-mode transport (`telar.std/runtime/acp/1`), additive per-turn `outcome`, `profile`, and `session` fields on `work-recorded`, and one uniform table-priced usage accounting path, running side by side with legacy runners until migration completes.
