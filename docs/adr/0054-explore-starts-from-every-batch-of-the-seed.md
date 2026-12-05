# ADR 0054: Explore starts from every batch of the seed

## Status

Accepted. 2026-12-05, production-ready design F3, outcome 2 (c-000178). Amends decision 1 of [ADR 0035](0035-an-installation-proves-its-protocols-can-move-by-exploring-from-its-scenarios.md). Keeps its decisions 2-4.

## Context

`telar explore` started from one world, the one a scenario reaches at its end ([ADR 0035](0035-an-installation-proves-its-protocols-can-move-by-exploring-from-its-scenarios.md) decision 1). A stranding that lies between two batches of the seed is out of reach at any depth when the scenario moves past it. Guild #67 is one: after the `still-open` verdict in story-21, `reading` can strand in `resolving-ready`, and the scenario ends after that point.

Two paths that write the same trail also reached the same world twice, and the explorer expanded it twice.

## Decision

1. **Every committed batch of the seed is a root.** Each root is the seed's trail up to the end of one batch, with the clock at that batch's time. The last root keeps the seed's clock. The empty trail is not a root. Roots are explored oldest first.
2. **Depth is per root.** `--depth` counts steps from the root a path starts at. `--max-states` bounds the whole search across every root. The answer bank stays one bank built from every seed entry.
3. **A world is counted and expanded once.** Equal trail and equal clock are one world ([ADR 0035](0035-an-installation-proves-its-protocols-can-move-by-exploring-from-its-scenarios.md) decision 3). The search is breadth-first across all roots, so the visit it keeps is the shallowest one. Every step still counts as an edge.
4. **A violation names its root.** The `telar.explore.v1` report adds `roots`, the number of roots, and `root` on each violation, the id of the batch its path starts after. Both fields are additive, so the format keeps its name. A root that does not replay is a P3 `REPLAY_REFUSED` world.

## Consequences

- A stranding reachable from any point of a scenario is in reach, including a world the seed itself passes through. A scenario that strands a case and then rescues it with a host act, such as `cancel`, now reports that world.
- `worlds` counts distinct worlds. Adding roots costs only the worlds they reach that no other root reached.
- Explore still writes no trail outside memory, and plugins still run live only on new edges.
