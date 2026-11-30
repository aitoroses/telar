# ADR 0047: A world event opens a case

## Status

Accepted. 2026-11-30, from [guild ADR 0017](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0017-alerts-and-automations-are-reactions.md) ([telar-proto#29](https://github.com/aitoroses/telar-proto/issues/29) decisions 16 and 30–32), the seam rule of [ADR 0007](0007-the-core-fixes-each-interfaces-shape-and-the-installation-fills-it.md) and [ADR 0046](0046-seat-runners-are-world.md) §3, and the User's decision of 2026-11-30 that std is an example of extending, not a privilege (register W67).

## Context

A case opened only from `initialCases` or from a seat. Work that starts on its own (a ritual on a calendar, a CI failure, a vital sign past its target) had no way in. Guild ADR 0017 chose one mechanism for all of them: a world event starts a case. W67 requires every seam, this one included, to be fillable by an installation through the same public API std uses.

## Decision

1. **Sources are the fourth seam.** A source has an id `<installation>/source/<name>/<v>`, a Standard Schema for its options, one Standard Schema per field of its event data, and one operation, `poll({ now, last?, options }, powers) -> SourceEvent[]`, where `SourceEvent` is `{ key, at, data }`. An installation fills it with `defineSource` and lists it in `defineInstallation({ sources })`. std's sources are written in TypeScript on the same API and reach the host the same way: the installation lists them. The host has no built-in source table.
2. **The event is the `case-opened` fact.** `case-opened.origin` gains `{ kind: "source", instance, source, key, at }`. No new fact kind and no case-less fact. The addition keeps `telar.trail/1` at its version, and older trails replay unchanged. Replay treats a source opening as an external one.
3. **The team config picks a source by id**, under `sources.<instance>`, with `options` and `opens: { protocol, data? }`. Each event opens a root case of `opens.protocol` with `opens.data` merged with the event's data. `telar check` refuses an undeclared id (`UNKNOWN_SOURCE`, the fix lists the declared ids), options the source refuses (`INVALID_SOURCE` at the option's path), an unknown protocol (`UNKNOWN_PROTOCOL`), and a key of `opens.data` that the source's event also sets (`INVALID_SOURCE` at `opens.data.<key>`).
4. **The trail is the cursor.** `(instance, key)` opens at most one case on a trail. The engine's table knows the keys each instance has opened and its newest event: opening a known key writes nothing, and replay refuses a second `case-opened` for the same pair, as for `work-recorded` ([ADR 0048](0048-the-trail-records-who-worked-what-it-cost-and-only-what-changed.md)). On each pass the host passes that newest event as `last` and the engine clock as `now`, and opens each returned event in order. A rerun pass converges to the same trail.
5. **A failure belongs to its instance.** An error from a source, an event that does not decode (`SOURCE_EVENT_INVALID`) or an opening the engine refuses (`SOURCE_OPEN_REFUSED`) never fails the pass. The host reports each once per instance, key and message per process. Backoff is W62's; turning these errors into the same failure fact as runner errors is W63's.
6. **One contract per seam.** `telar/contract` exports `checkSource(source, fixture)`. It walks the fixture's clock as the host does and checks the id, option refusals at their path, that every event has a key, an `at` no later than `now` and data that decodes, that no key repeats across the walk, that a poll is a function of its input, and that the walk fires the expected number of events. It runs against std's sources and a JS fake.
7. **Reserved, not built:** `opens.parent` and `opens.predecessor: "previous"`. A ritual opens a conversation as the child of a long-lived case, with the previous ritual as its predecessor ([guild ADR 0008](https://github.com/aitoroses/telar-guild/blob/main/docs/adr/0008-the-user-talks-to-guild-through-conversations-with-the-chief-of-staff.md)). Config cannot name a case id, so `parent` will be a lookup written as data ([ADR 0010](0010-the-spec-is-data-with-no-expression-language.md)): `{ protocol, data: { <field>: <value> } }`, which names the one open case of that protocol whose data has those values, and is refused when none or several match. `telar check` refuses both fields until they are built.

## Amendment (2026-11-30, scenarios poll a source)

8. **A scenario polls a source with a step.** `telar.scenario/1`'s `world-event` takes `{ kind: "source", instance }`. The step polls that one instance of `config.sources` once, as decision 4 says, at the scenario clock. Its entries are the `case-opened` facts it caused, so `bind` and `expect` read them like an `open`. The loader refuses an instance that `config.sources` does not name (`UNKNOWN_SOURCE` at the step's `event.instance`). A source's error, `SOURCE_EVENT_INVALID` or `SOURCE_OPEN_REFUSED` fails the step with that code. The host and the scenario runner call one source pass (`telar_std::host::poll_source`). Polling is a step, not part of every step, so a scenario opens a case only where it says so. The earlier `{ kind: "source", source, name, payload }` shape never ran and is removed.

## Consequences

- Reactions are a std protocol named in `opens`; the seam needs nothing more for them.
- An alert is a std `query-condition` source with `opens.unique: "while-open"`, so that at most one case per rule is open.
- `RunnerPowers` becomes `WorldPowers`, the one powers type for runners and sources.
