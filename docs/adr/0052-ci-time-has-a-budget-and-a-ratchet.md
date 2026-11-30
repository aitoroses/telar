# ADR 0052: CI time has a budget and a ratchet

## Status

Accepted. User, 2026-11-28 ("CI excepcionalmente rápido") and 2026-11-30 (the ratchet). Amends [ADR 0040](0040-a-change-deletes-what-it-replaces-and-a-second-way-is-a-defect.md): `budget-ci` is the one recipe outside `just check`.

## Context

A typical PR's CI ran in 50 s on 2026-11-28 and in 258 s two days later. Nothing measured it, so it eroded one change at a time.

## Decision

1. **Two numbers per run.** `wall_s` is the first job's start to the last job's end. `runner_s` is the sum of every job's duration. Both leave out the `budget` job and skipped jobs. A run is warm when no job ran its `cold cache` step, which runs when a cache step missed. A run is docs only when a job ran its `docs only` step. A run is a rerun when its jobs come from more than one attempt, because its wall time then spans both. Cold, docs-only and rerun runs are recorded, not gated.
2. **The budget is committed.** [`ci-budget.json`](../../ci-budget.json) holds `target` (the User's rule: 60 s wall), `budget` (the current best, from the median of warm green PR runs) and `tolerance` (runner noise, 0.2).
3. **A PR cannot make CI slower.** The last job of [`ci.yml`](../../.github/workflows/ci.yml), `budget`, runs `just budget-ci <run-id>` after every other job. On a warm `pull_request` run it fails when either number is over `budget × (1 + tolerance)`, and names the slowest job and its slowest step. Push runs on main only print, so runner noise never blocks a merge.
4. **A raise needs a reason.** A PR that raises `budget` or `tolerance` above its base, or changes `target`, fails unless its body has a line starting `CI budget:` under `## Tradeoffs`. Review judges the reason.
5. **The budget only goes down on its own.** A daily workflow lowers `budget` to `ceil(median × 1.1)` of the last 10 warm green PR runs when the median is under `budget × 0.85`. `target` moves only with the User.
6. **Waste that is visible without measuring fails `hygiene`.** `scripts/ci-lint.sh` checks every workflow: `push` only on main; concurrency that cancels branch runs keys main by commit, so every main commit keeps its run; every job has `timeout-minutes` of at most 10; every `jdx/mise-action` step installs only its job's tools (`install_args`); in a workflow with a `budget` job, every other job that builds Rust has a docs-only skip (`affected`, `docs only`), and every other job that restores a cache has a `cold cache` step.
7. **`budget-ci` is the one recipe outside `just check`.** It reads a run that already ended, so it cannot be a step of a recipe the run itself executes. `scripts/just-recipes.sh` lets exactly that name join the allowed list.

## Tradeoffs

- The rerun class is a way around the gate. Re-running any one non-budget job of an over-budget run turns it into a rerun, which passes. merge-on-green's re-run of a flaky job does this by accident. What still catches a regression it hides is the numbers main's push runs print, and the ratchet's medians of warm runs, which a rerun never enters.

## Consequences

- Every speed change lowers `budget` in its own PR, and the gate holds what it gained.
- Anyone can read any run with `just budget-ci <run-id>`, with the same result CI prints.
