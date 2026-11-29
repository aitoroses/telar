# ADR 0038: Telar runs the queries an installation declares

## Status

Accepted. User, 2026-11-29 (Q8).

## Decision

An installation such as guild declares named queries. Each declaration supplies
SQL and an Effect schema for the rows, following
[telar-proto#30](https://github.com/aitoroses/telar-proto/issues/30). Telar runs
the queries read-only through the files power
([ADR 0017](0017-the-trail-store-is-its-own-crate-reached-through-the-files-power.md)).

Implementation is tracked in [telar#131](https://github.com/aitoroses/telar/issues/131).
