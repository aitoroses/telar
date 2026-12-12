# ADR 0078. A host pass never waits on a running turn

## Status

Accepted. 2026-12-12. Amends §6 of [ADR 0071](0071-runtimes-and-surfaces-sit-behind-ports-with-acp-as-the-default-runtime.md) for #544.

## Context

ADR 0071 §6 reloads the configuration only on a pass that starts with no turn in flight. While turns run, a changed configuration made every pass only collect. A configuration change during a 12-minute builder turn left the host with no completed pass, so no other seat was woken, no check was observed and no case moved until that turn ended. Separately, the host wrote a seat's woken turn record before the turn pool admitted the start, so a refused start could leave a seat woken with no adapter.

## Decision

1. **The reload is per seat.** The host reloads `telar.config.ts`, `telar.lock` and watched locals on the next pass, whether or not turns are in flight. A seat whose turn is in flight is settled, rebound or ended only after its turn is collected. Every other seat is served by the reloaded configuration in the same pass. The pass re-checks the configuration fingerprint before it settles displaced seats and before each seat it wakes or starts, including a failover profile, and again after a runtime's `runtime:start` hook returns and before the seat's runner, wake or turn is recorded. It stops on a change, so a save that lands after the reload, even inside a seat's own start hook, starts no seat under the old settings. Turn workers never touch the trail, the engine or the plugin session, so the host may reopen them mid-turn.
2. **A running turn keeps what it started with.** It keeps its profile and `cfg`, and the host collects it under the reloaded configuration. When the reload removed the turn's runtime, collection records the work `failed` with reason `RUNTIME_UNDECLARED`.
3. **Admission comes before any write.** The host checks that the turn pool admits a seat before it writes the seat's turn record or marks it `Working`. A start that still fails is recorded as a failed wake in the same pass.
4. **The pass holds no wait across a turn.** It touches a turn's process group only through a non-blocking kill and its group id. Its only blocking wait is bounded by the pass interval. Only `telar host --once` joins turns.

The detach and fail-closed teardown rules of #616 and #619 are unchanged. Re-exec on upgrade still holds new turns until in-flight turns are collected.

## Consequences

Passes keep their cadence for the whole length of a turn, across a configuration change. An invalid configuration saved while turns run fails the host on the next pass, as it does when no turn runs, and the failing pass cancels and collects those turns.
