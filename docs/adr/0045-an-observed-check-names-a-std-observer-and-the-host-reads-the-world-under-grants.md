# ADR 0045: An observed check names a std observer and the host reads the world under grants

## Status

Accepted. 2026-11-30, from [telar-proto#29](https://github.com/aitoroses/telar-proto/issues/29) decisions 2 and 23, [ADR 0010](0010-the-spec-is-data-with-no-expression-language.md), and [ADR 0013](0013-plugins-get-the-four-powers-only-through-grants.md). Amended 2026-11-30 for F3 observer evidence ([telar#205](https://github.com/aitoroses/telar/issues/205)), and 2026-11-30 for W67 (an installation fills the observer seam).

## Context

An observed check ([ADR 0028](0028-a-check-is-observed-from-the-world-or-computed-by-a-named-evaluator.md)) records evidence from outside the engine, such as CI status on a commit or a live production endpoint. Until now, `telar host` routed every awaited check to a single external `checks.command` program, forcing every team to write and maintain a custom script even when `telar/std` already ships the underlying network and process effects.

## Decision

1. **Observed checks declare their observer as data in `telar.spec/1`.** A check declaration may carry an optional `observe: { observer, params }` field, mutually exclusive with `evaluator`. `params` is JSON data and may hold `{"$check": "<arg>"}` references to fields of the check's own `input` schema, checked at admission. There is no expression language ([ADR 0010](0010-the-spec-is-data-with-no-expression-language.md)). A check without `observe` keeps existing manual or scenario-input observation.
2. **`telar/std` ships versioned Rust observers.** Each observer returns `true`, `false`, or `null` ("not yet"):
   - `telar.std/observe/github-checks/1` reads GitHub check runs and commit statuses via `github_check_runs` for required check names (directly or from a `byRepo` table).
   - `telar.std/observe/http-status/1` performs a GET request and checks `expectStatus` and optional `versionField` against `head`.
   - `telar.std/observe/command/1` runs one granted executable with `{check, args}` on stdin and parses `{ok}` from stdout for team-specific checks such as log queries and measures.
3. **The host runs observers as `telar.std` under roster grants.** On each pass, for each awaited check declaring `observe`, the host runs the observer under the roster's `telar.std` grants ([ADR 0013](0013-plugins-get-the-four-powers-only-through-grants.md)), reading any named `secretRef` from the installation home's `secrets.json`, and records the usual `check-observed` fact. A refused grant or missing secret fails the observation with its error code and never falls back to silent `null` or `checks.command`.
4. **Scenarios stub HTTP through `world.network`.** `telar.scenario/1` adds `world.network` stubs (`{method, path, status, body}` with optional `scheme` and `authority`) so scenarios execute real `telar/std` HTTP observers under roster grants without touching the network, recording `check-observed` facts that replay deterministically from the trail.

## Consequences

- Installations compile team configuration directly into `observe` declarations and `telar.std` grants so teams configure world checks instead of writing programs.
- Existing specs without `observe` keep identical canonical JSON and spec hashes.
- Once live installations migrate off `checks.command`, `checks.command` and `observe_check_command` are deleted so only one observation path remains ([ADR 0040](0040-a-change-deletes-what-it-replaces-and-a-second-way-is-a-defect.md)).

## Amendment (2026-11-30, F3 observer evidence)

Std observers answer `{ ok, evidence }` rather than a bare boolean, and `check-observed` in `telar.trail/1` carries an optional additive `evidence` object:

- `refs`: external references `{ kind, id?, url? }` (such as GitHub check-run IDs and URLs or checked HTTP URLs).
- `status`: integer HTTP status code (`100..=599`) for HTTP observations.
- `durationMs`: non-negative integer duration in milliseconds (for `github-checks/1`, the span from earliest required check-run `started_at` to latest `completed_at`).
- `readings`: map of named exact JSON numbers for measure observations (reported by `command/1`).

When an observer answers `ok: null`, no `check-observed` fact is written. Because `evidence` is optional and omitted when empty, `telar.trail/1` keeps its version and existing trails without `evidence` replay identically.

## Amendment (2026-11-30, W67: an installation fills the observer seam)

std is an example, not a privilege (W67). An installation fills the observer seam through the public API, as it fills runners ([ADR 0046](0046-seat-runners-are-world.md)) and sources ([ADR 0047](0047-a-world-event-opens-a-case.md)):

1. **An installation declares observers with `defineObserver`.** `defineObserver({ id, params, observe })` in `telar/spec` declares `<namespace>/observe/<name>/<v>`. `params` is a Standard Schema for the params after `$check` resolution. `observe({ check, args, params }, powers)` answers `{ ok: true | false | null, evidence? }`. `defineInstallation({ observers })` lists them.
2. **A piece's powers are granted under its id's namespace**, for runners, sources and observers. Decision 3 becomes "under the grants of the observer's namespace": `acme/observe/flag/1` runs under `roster.grants.acme`, and `telar.std/...` observers stay under `roster.grants["telar.std"]` whichever installation lists them. The host sets the grantee from the id of the piece it is calling, for the length of that call. A request cannot name one, and a process call outside a piece's call is refused. A process `cwd` is relative and stays inside the checkout (`CWD_OUTSIDE_CHECKOUT`). Amended by [ADR 0051](0051-telar-is-generic-the-boundary-with-installations-and-the-home-repo.md) §7: a cwd may be inside a granted root; the code is `CWD_OUTSIDE_ROOTS`.
3. **One contract for both languages.** `checkObserver(observer, fixture)` in `telar/contract` checks the id, the refusal of invalid params at their path, each case's answer, that `ok: null` carries no evidence, that evidence is well formed, and that an observation is a function of its input and powers. The Rust `http-status` and `github-checks` run the same kind of cases from `docs/design/observers/std-http.json`.
4. **`telar check` refuses an observer nobody declares.** An `observe.observer` that is neither a Rust std observer nor declared by the installation is `UNKNOWN_OBSERVER` at `checks.<id>.observe.observer`, and the fix lists the ids. Params without a `$check` reference are admitted by the observer's schema (`INVALID_OBSERVER_PARAMS` at the path). Params with one are checked per check at host time, since they need the check's input.
5. **The host asks the installation.** For an installation's observer, the host resolves `$check`, calls `observer:observe` on the installation's QuickJS transport, and parses the answer with the trail's evidence rules. `check-observed` and its evidence keep their shape, and replay reads the answer from the trail.
6. **`command` moves to TypeScript; the two HTTP observers stay in Rust until a network power exists.** Scenarios run an installation's observers under `world.process`, a list of process stubs, as decision 4 runs the HTTP observers under `world.network`. When it is present, each awaited check whose observer the installation declares is observed after each step. `powers.process` answers from the first matching stub, under the same grant rule as the host: one process bridge (`telar_std::host::GrantedProcess`) whose executor is the real process power in the host and the stub table in a scenario. A call no stub answers is `PROCESS_UNSTUBBED`. A failure fails the scenario at `world.process.<check>`. Sources polled from a scenario ([ADR 0047](0047-a-world-event-opens-a-case.md) decision 8) get the same stubs.
