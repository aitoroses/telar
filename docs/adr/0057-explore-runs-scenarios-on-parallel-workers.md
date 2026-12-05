# ADR 0057: Explore runs scenarios on parallel workers

## Status

Accepted. 2026-12-05, explore performance design, step 5 (c-000234). Adds `--jobs` to `telar explore` ([ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)). Keeps the search of [ADR 0054](0054-explore-starts-from-every-batch-of-the-seed.md).

## Context

`telar explore` ran its scenarios one after another, on one core. `telar test` already ran its suite on one worker per core with its own pool. Each scenario's search is independent: it has its own seed, its own frontier and its own plugin host. Explore's memory grows with the worlds a search holds, so every worker adds a frontier.

## Decision

1. **One in-order pool.** `telar test` and `telar explore` run their scenarios on the same worker pool. Each worker takes the next scenario, runs it with its own plugin host, and keeps its output. The verb prints every scenario's output in test order after all workers end, so the output does not depend on the number of workers. `explore` exits with the highest code any scenario returned.
2. **`--jobs <n>` bounds explore's workers.** `n` is at least 1. The default is the machine's available parallelism. `telar test` takes no flag and keeps one worker per core.
3. **No state is shared across scenarios.** A worker reuses no spec, plugin context or world from another scenario.

## Consequences

- The report of `telar explore` is byte-identical at any `--jobs`. Its wall time falls with cores, down to the time of the slowest scenario.
- Peak memory grows with the number of workers. `--jobs 1` gives the memory of a sequential run.
