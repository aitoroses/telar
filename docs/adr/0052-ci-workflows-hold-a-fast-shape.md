# ADR 0052: CI workflows hold a fast shape, checked by hygiene

## Status

Accepted. User, 2026-11-28 ("CI excepcionalmente rápido": a typical PR's CI under 60 s, with the same `just` recipes locally and in CI).

## Context

Some CI waste is visible in a workflow file without measuring a run: a push run that repeats a PR's run, a cancelled main run, a job that can hang for an hour, a job that installs tools its recipe never runs, a Rust build for a change to Markdown that no code reads.

## Decision

`just hygiene` runs `scripts/ci-lint.sh`, which checks every file in `.github/workflows`:

1. A `push` trigger is exactly `branches: [main]`. A branch is checked by its `pull_request` run.
2. A workflow on `push` or `pull_request` has `concurrency`. When it cancels runs in progress, its group keys main by commit (`github.ref == 'refs/heads/main' && github.sha`), so every main commit keeps its own run.
3. Every job has `timeout-minutes`. In a workflow that runs on every pull request (a `pull_request` trigger with no paths or branches filter), it is at most 10. A release build may need longer.
4. Every `jdx/mise-action` step sets `install_args` to the tools its job's recipe uses.
5. In a workflow that runs on every pull request, a job that builds Rust has a step `id: affected` and a step named `docs only`, so a change to Markdown that no code reads skips it. Jobs that check docs (`hygiene`) keep running.

## Consequences

- A workflow change that breaks one of these fails `just hygiene` with a message that names the fix.
- The first run after a job's `install_args` changes misses the mise cache, because `install_args` is part of its cache key.

## Amended

[ADR 0070](0070-gates-fail-to-a-named-seat-and-prove-on-real-work-before-blocking.md) adds bounded-red inner step timeouts strictly below the job `timeout-minutes` on per-PR compatibility and integration jobs, enforced by `scripts/ci-lint.sh`.

## Feedback on slow checks

2026-12-16. The same [runner](../../scripts/check.sh) times the complete local
`just check` and each CI recipe, including its flags. At 60 seconds it names the
active recipe and the cost of waiting on every edit. The final line reports
elapsed time by recipe even on failure. CI jobs run in parallel, so compare
their durations separately. Runner setup and queueing are outside this timer.

Treat a notice as optimization work. Check the selected scope, profile the
longest step and remove repeated work before changing scheduling. Compare
the same selection and cache state. Keep every proof and its timeout.
Under [ADR 0070](0070-gates-fail-to-a-named-seat-and-prove-on-real-work-before-blocking.md),
this signal is advisory during rollout. It preserves the recipe exit code.

On macOS, run filesystem watcher proofs, live attach and live host replacement
exclusively before bulk writes. The [Nextest schedule](../../.config/nextest.toml)
reserves separate limits for other attach tests (one at a time), conversation
fixtures (two) and the remaining CLI tests including ACP hosts (four).
The [SDK test configuration](../../packages/telar/vitest.config.ts) defaults to
four workers on macOS for both direct and full checks. Concurrent host launches
delayed short tests.

A test waiting for a committed seat hold first observes the hold file, then
takes and rolls back an empty write transaction. The claim writes the file
inside its transaction, so acquiring the writer lock means the claim has
finished. The test still checks the recorded holder and file. Tests waiting
for host passes recheck their original predicate after subscribing and on
each wakeup. Keep the real filesystem tests on the production watcher.

Script proofs can run alongside SDK and example checks after
Rust tests finish. Script-only edits still run just the affected scripts.
