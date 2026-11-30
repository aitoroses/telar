# ADR 0045: An observed check names a std observer and the host reads the world under grants

## Status

Accepted. 2026-11-30, from [telar-proto#29](https://github.com/aitoroses/telar-proto/issues/29) decisions 2 and 23, [ADR 0010](0010-the-spec-is-data-with-no-expression-language.md), and [ADR 0013](0013-plugins-get-the-four-powers-only-through-grants.md).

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
