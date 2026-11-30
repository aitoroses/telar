# ADR 0038: Telar runs the queries an installation declares

## Status

Accepted. User, 2026-11-29 (Q8).

## Decision

An installation declares named queries. Each declaration supplies SQL and an
Effect schema for the returned rows, following
[telar-proto#30](https://github.com/aitoroses/telar-proto/issues/30). Telar runs
the SQL read-only through the files power
([ADR 0017](0017-the-trail-store-is-its-own-crate-reached-through-the-files-power.md)).
The installation's query module decodes the returned rows with its Effect
schema in QuickJS. A renamed fact field that produces an invalid row fails
at decode.

Telar publishes the queryable trail schema as `telar.trail/1`
([schema](../design/telar.trail.v1.schema.json)). Installations
write SQL against that contract. As with `telar.show/1` in
[ADR 0036](0036-a-trail-shows-each-seat-and-its-host-only-what-the-engine-queries-return.md),
additions keep the current version. Removing or renaming a published table
or field requires a new version.

An installation lists its queries in `defineInstallation({ queries })`, each made
by `defineQuery({ name, sql, row })` from `telar/spec`. `row` is a Standard
Schema; an Effect schema passes through `Schema.toStandardSchemaV1`. `telar/std`
ships `judgmentAccuracy`. `telar show <query>` runs one
([ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)).
Built in [telar#131](https://github.com/aitoroses/telar/issues/131).
