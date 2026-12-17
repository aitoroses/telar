# ADR 0057: Explore runs scenarios on parallel workers

## Status

Accepted. 2026-12-05, explore performance design, step 5 (c-000234). Keeps the search of [ADR 0054](0054-explore-starts-from-every-batch-of-the-seed.md).

Amended 2026-12-05 (c-000250): point 2 no longer adds `--jobs` to `telar explore` ([ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)). The flag never shipped in a release.

Clarified 2026-12-17 for the User's request to reduce full-suite work. The admission cache introduced in [#560](https://github.com/aitoroses/telar/pull/560) shares immutable definitions within one run.

## Context

`telar explore` ran its scenarios one after another, on one core. `telar test` already ran its suite on one worker per core with its own pool. Each scenario's search is independent: it has its own seed, its own frontier and its own plugin host. Explore's memory grows with the worlds a search holds, so every worker adds a frontier.

## Decision

1. **One in-order pool.** `telar test` and `telar explore` run their scenarios on the same worker pool. Each worker takes the next scenario, runs it with its own plugin host, and keeps its output. The verb prints every scenario's output in test order after all workers end, so the output does not depend on the number of workers. `explore` exits with the highest code any scenario returned.
2. **Explore uses the machine's available parallelism, as `telar test` does.** Neither verb takes a worker flag.
3. **Each scenario owns its execution state.** Workers can share an immutable inline specification after admission. The first worker for a content hash admits it while workers with different hashes can proceed. A failed admission leaves the next worker free to retry with its own diagnostic path. Each scenario still validates its own steps and starts with its own world, plugin state and search frontier.

## Consequences

- The report of `telar explore` is byte-identical at any number of workers. Its wall time falls with cores, down to the time of the slowest scenario.
- Peak memory grows with the number of workers.
