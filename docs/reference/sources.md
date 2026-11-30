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
- **`now`**: the engine clock of the pass. **`last`**: the newest event this instance opened, as the engine's table knows it from the trail.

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

1. Ask the engine for the newest event this instance opened, as `last`.
2. Call `poll` with `now`, `last` and the instance's options.
3. Open each returned event whose key is new, in order, with origin `{ kind: "source", instance, source, key, at }`.

A failure belongs to its instance and never fails the pass. The host writes each to stderr once per instance, key and message per process.

## In a scenario

A scenario polls an instance with a step, `{ kind: "world-event", event: { kind: "source", instance } }`, or `.worldEvent({ kind: "source", instance })` in `telar/scenario`. The step runs the same pass as the host, for that instance only, at the scenario clock. The builder types `instance` against an inline `config.sources`. A ritual reads:

```ts
scenario({ id, title, spec, config: { sources: { standup: { source: schedule.id, options: { at: "09:00", tz: "Europe/Madrid" }, opens: { protocol: "standup" } } } },
           world: { clockStart: "2026-03-28T08:00:00Z" } })
  .worldEvent({ kind: "source", instance: "standup" }, { bind: { $first: { kind: "case", protocol: standup } } }) // opens the 28th
  .worldEvent({ kind: "source", instance: "standup" })                    // nothing: the trail is the cursor
  .clock({ at: "2026-03-29T07:00:00Z" })                                  // 09:00 in Madrid after the spring change
  .worldEvent({ kind: "source", instance: "standup" })                    // opens the 29th
```

An instance that `config.sources` does not name is refused when the scenario loads (`UNKNOWN_SOURCE`). A failure fails the step with its code, so a scenario that means to show one expects `result: { ok: false, code }`.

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

## std source: `telar.std/source/schedule/1`

Written in TypeScript on the public SDK, like any installation's source. List it with `defineInstallation({ sources: [schedule] })` (`import { schedule } from "telar/std"`).

| Options | Fires at |
|---|---|
| `{ every: "<n>m" \| "<n>h" }` | every slot `k · every` since the epoch: a polling cadence |
| `{ at: "HH:MM", tz: "<IANA zone>", on?: ["mon", …] }` | the wall time `at` in `tz`, on the days in `on` (every day when absent): a ritual |

- **Event:** `{ slot }`, the slot's ISO-UTC instant, which is also its key. "Monday 09:00 Europe/Madrid" fires at `2026-03-23T08:00:00.000Z` before the spring change and `2026-03-30T07:00:00.000Z` after it.
- **Missed slots** collapse to the latest one: a host down for three days opens one case, not three.
- **Wall times that do not exist or repeat** follow the "compatible" disambiguation of Temporal and RFC 5545: a time in the spring gap maps to the later side (02:30 becomes 03:30), and a time in the autumn fold to the earlier one.
- **Refusals** at `telar check`: `every` other than minutes or hours (use the calendar form for daily and weekly rituals), `at` not `HH:MM`, `tz` not an IANA zone, `on` empty or with an unknown day, or a key from the other form.

## Time helpers

QuickJS in telar has no `Date` and no `Intl`. `telar/spec` exports what std's sources use, so an installation's own source gets the same answers:

| Function | Returns |
|---|---|
| `parseIsoUtc(text)` | milliseconds since the epoch of an ISO-UTC instant, or `undefined` |
| `formatIsoUtc(ms)` | the canonical ISO-UTC form, with milliseconds |
| `zoneOffset(zone, ms)` | the UTC offset of an IANA zone at an instant, in minutes, or `undefined` for an unknown zone |

`zoneOffset` is answered by the host from the tzdb bundled in the telar release, so a host and its CI agree. A telar release can carry a newer tzdb. That changes only slots polled after the upgrade, never replay, because the trail keeps every opened key.
