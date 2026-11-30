# ADR 0038: Telar runs the queries an installation declares

## Status

Accepted. User, 2026-11-29 (Q8); amended 2026-11-30 ([telar#205](https://github.com/aitoroses/telar/issues/205)); amended 2026-11-30 (W67 step 3, queries take arguments); amended 2026-11-30 (W67.1, the read model is readable as SQL); amended 2026-11-30 (ADR 0050 D4, a seat's query reads its view).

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
ships `judgmentAccuracy`. `telar show <query> [<arg>...]` runs one
([ADR 0043](0043-the-cli-has-one-verb-per-act-and-takes-its-context-from-the-configuration.md)).
Built in [telar#131](https://github.com/aitoroses/telar/issues/131).

### Queries take typed arguments (W67 step 3, 2026-11-30)

`defineQuery({ name, args, sql, row })` declares its arguments in order. Each
is `{ schema, description? }`: the schema decodes the string a caller gives
into a value SQLite binds (a string, a finite number or `null`). One function,
`bindQuery` in `telar/spec`, decodes them for every caller: `telar show <query>
<arg>...` and the read power's `read.query(query, args)`
([ADR 0050](0050-extensions-read-the-engine-through-their-principals-view.md)),
which takes the query value and one string per argument. The SQL names each argument as `:<name>`, and telar binds them by
name where the SQL runs, refusing `INVALID_QUERY` when the SQL's parameters and
the declared arguments differ. A refused call prints the query's call shape
built from the argument names and descriptions.
A trail proof in `telar test` names a declared query and its args
(`{ query, args, rows }`) and runs it the same way, so its `rows` are the
decoded rows. It no longer copies the query's SQL.

### The read model is readable as SQL (W67.1, 2026-11-30)

Some answers are the engine's, not the trail's: a case's phase and the debts
that keep it waiting come from replaying the trail against its spec. A query
reads them as three read-only tables beside `facts` and `spec_artifacts`:
`cases` and `debts`, which mirror `telar.show/1`'s `case` and `debt`, and
`clock` (`now_ms`). They are not part of `telar.trail/1`, which is what the
trail records. Telar fills them from a replay only when the query's SQL names
one of them, which SQLite's authorizer reports when the statement is
prepared, so queries that do not name them cost what they cost before.
They are filled through the reader's `ReadScope`, so a case out of view stays
absent (ADR 0050 D2). Every word a person reads is composed by the query, in TypeScript. See
[Queries](../reference/queries.md#the-read-model).

### Std queries are queries an installation lists (W67.1, 2026-11-30)

`cases` and `case-story <case>` are TypeScript queries in `telar/std`
(`cases`, `caseStory`), declared with `defineQuery` on the read model and
`facts`. An installation that wants them lists them in
`defineInstallation({ queries })`, like `judgmentAccuracy`. Telar reserves no
query name and runs no query an installation does not list, so std is an
example of a declared query, not a privilege. This replaces the built-in std
queries added earlier the same day, which telar ran in Rust for every
installation. A malformed case id is now refused by the argument's schema as
`INVALID_QUERY_ARGS`, not `INVALID_CASE`.

### A seat's query reads its view (ADR 0050 D4, 2026-11-30)

`QUERY_NEEDS_HOST` is deleted. A query run under `TELAR_SEAT` reads that seat's
view, with the same view rule as every other read
([ADR 0050](0050-extensions-read-the-engine-through-their-principals-view.md)).
Its SQL runs on an in-memory copy of the trail; the home trail is not
attached. The copy holds:

- every spec artifact;
- the facts of the cases in the view, except a `child-ended` fact whose child
  is out of view (it is stored under the parent and names the child);
- of the message facts, only those of messages delivered or withheld to this
  seat, which are the messages `telar show` gives it (`read.case` gives none);
- the case-less `seat-bound` and `seat-closed` facts of the seat and of the
  seats eligible for a case in its view.

Every other fact of a visible case (answers, steps, data, checks, actions) is
copied, as a seat sees the case's progress. The columns are read from the
source table, so a column added to the trail reaches seat queries. The read-model tables hold only
the cases in the view, so the std `cases` and `caseStory` queries do too. A seat reads its area's decisions
with the same rows an extension gets, and a host query is unchanged.
