# Sources

A source turns events in the world into cases. `telar` fixes the source shape, polls each configured instance once per host pass, and records each event as the `case-opened` fact it causes ([ADR 0047](../adr/0047-a-world-event-opens-a-case.md)).

## Shape

```ts
type SourceId = `${string}/source/${string}/${number}`;
interface Source<Id extends SourceId, Options, Fields extends Record<string, StandardSchema>> {
  readonly id: Id;
  readonly options: StandardSchema<Options>;
  readonly event: Fields;                    // one schema per field of the event data
  poll(input: { now: string; last?: { key: string; at: string }; options: Options }, powers: WorldPowers): SourceEvent[];
}
interface SourceEvent { readonly key: string; readonly at: string; readonly data: { [field in keyof Fields]: … } }
```

- **`key`**: unique per instance, forever. The host opens at most one case per key.
- **`at`**: an ISO-UTC instant no later than `now`. The host stores it in canonical form (`toISOString()`).
- **`data`**: exactly the declared fields, each decoded by its schema. An event that does not decode is reported as `SOURCE_EVENT_INVALID` and opens nothing.
- **`now`**: the engine clock of the pass. **`last`**: the newest event this instance opened, read from the trail.

Fill the seam with `defineSource` from `telar/spec` and list the source in `defineInstallation({ sources: [...] })`. std's sources are listed the same way.

## Team config

```ts
sources: {
  "daily-round": {
    source: "acme/source/feed/1",
    options: { /* the source's options */ },
    opens: { protocol: "round", data: { team: "core" } },
  },
},
```

`sources` is typed from the installation: `SourcesFor<typeof installation>` is, for each instance, a union discriminated on `source` over the installation's sources, with that source's options. An undeclared id, wrong options, or an `opens.data` key the event sets fail in the editor, and `telar check` refuses them again.

Each event opens a root case of `opens.protocol`. Its data is `opens.data` plus the event's data. `opens.parent` and `opens.predecessor` are reserved and refused.

## When the host polls

On every pass, after `initialCases` and before observing checks, for each instance in `sources`:

1. Read the keys this instance has opened, and the newest as `last`.
2. Call `poll` with `now`, `last` and the instance's options.
3. Open each returned event whose key is new, in order, with origin `{ kind: "source", instance, source, key, at }`.

A failure belongs to its instance and never fails the pass. The host writes each to stderr once per instance, key and message per process.

## Refusals

| Code | When | Where |
|---|---|---|
| `UNKNOWN_SOURCE` | `sources.<i>.source` is not declared by the installation. The fix lists the declared ids. | `telar check` |
| `INVALID_SOURCE` | the options fail the source's schema (at `sources.<i>.options.<path>`), `opens.data` sets a field the event sets (at `sources.<i>.opens.data.<key>`), or the instance is malformed | `telar check` |
| `UNKNOWN_PROTOCOL` | `opens.protocol` is not in the spec | `telar check` |
| `SOURCE_ERROR` | `poll` throws or the installation cannot be loaded | `telar host`, stderr |
| `SOURCE_EVENT_INVALID` | an event has no key, an `at` after `now`, or data that does not decode | `telar host`, stderr |
| `SOURCE_OPEN_REFUSED` | the engine refuses the opening, with its code | `telar host`, stderr |

## The contract

`checkSource(source, fixture)` from `telar/contract` returns the violations of the source contract, empty when it holds. Run it in your installation's tests against each source you ship.

```ts
import { checkSource } from "telar/contract";
expect(checkSource(feed, {
  options: { feed: [...] },
  invalidOptions: [{ options: { feed: 3 }, path: ["feed"] }],
  clock: ["2026-12-01T10:00:00Z", "2026-12-03T00:00:00Z"],
  events: 2,
})).toEqual([]);
```

| Rule | Holds when |
|---|---|
| `id` | the id matches `<installation>/source/<name>/<v>` |
| `options` | the fixture's options are admitted, and each `invalidOptions` entry is refused at its `path` |
| `event` | every event has a key, an `at` no later than `now`, and data that decodes |
| `once` | no key repeats across the walk, with each poll's newest event fed back as `last` |
| `pure` | two polls with the same input give the same events |
| `fires` | the walk yields exactly `events` distinct events |
