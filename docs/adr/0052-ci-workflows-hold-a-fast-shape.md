# ADR 0052: CI workflows hold a fast shape, checked by hygiene

## Status

Accepted. User, 2026-11-28 ("CI excepcionalmente rápido": a typical PR's CI under 60 s, with the same `just` recipes locally and in CI).

## Context

Some CI waste is visible in a workflow file without measuring a run: a push run that repeats a PR's run, a cancelled main run, a job that can hang for an hour, a job that installs tools its recipe never runs, a Rust build for a change to Markdown that no code reads.

## Decision

`just hygiene` runs `scripts/ci-lint.sh`, which checks every file in `.github/workflows`:

1. A `push` trigger is exactly `branches: [main]`. A branch is checked by its `pull_request` run.
2. A workflow on `push` or `pull_request` has `concurrency`. When it cancels runs in progress, its group keys main by commit (`github.ref == 'refs/heads/main' && github.sha`), so every main commit keeps its own run.
3. Every job has `timeout-minutes`. In a workflow that runs on every pull request (a `pull_request` trigger with no paths or branches filter), it is at most 10. A release build may need longer. The formal gate (`formal.yml`) filters `pull_request` to `branches: [main]` on purpose: it must report its required check on every pull request, it works only when a core path changed and costs seconds otherwise, and a mutant shard cannot fit in 10 minutes. Its jobs take ceil(1.3 x a measured cold run) instead.
4. Every `jdx/mise-action` step sets `install_args` to the tools its job's recipe uses.
5. In a workflow that runs on every pull request, a job that builds Rust has a step `id: affected` and a step named `docs only`, so a change to Markdown that no code reads skips it. Jobs that check docs (`hygiene`) keep running.

## Consequences

- A workflow change that breaks one of these fails `just hygiene` with a message that names the fix.
- The first run after a job's `install_args` changes misses the mise cache, because `install_args` is part of its cache key.
