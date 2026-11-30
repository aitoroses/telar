# How to write a source

A source turns events in the world into cases. This guide reads std's `schedule` as the example, runs it, then writes a source of your own on the same API and proves it with the source contract. See [Sources](../reference/sources.md) for the full contract and [ADR 0047](../adr/0047-a-world-event-opens-a-case.md) for the decision.

## 1. Read std's schedule

`schedule` has no privilege: it is written with `defineSource` from `telar/spec`, as yours will be ([packages/telar/src/std/schedule.ts](../../packages/telar/src/std/schedule.ts)). Its shape:

```ts
export const schedule = defineSource({
  id: "telar.std/source/schedule/1",
  options: optionsSchema,                    // a Standard Schema: { every } or { at, tz, on? }
  event: { slot: slotSchema },               // one Standard Schema per event field
  poll: ({ now, last, options }) => {
    const slot = latestSlot(now, options);   // in ms; zoneOffset gives the zone's rules
    return last !== undefined && slot <= parseIsoUtc(last.at)
      ? []
      : [{ key: formatIsoUtc(slot), at: formatIsoUtc(slot), data: { slot: formatIsoUtc(slot) } }];
  },
});
```

Three rules make it a good source:
- **The key is forever.** The host opens at most one case per key, so a slot's instant is its key.
- **`poll` is a function of its input.** It reads only `now`, `last` and `options`, and its powers. QuickJS has no `Date`; use `parseIsoUtc`, `formatIsoUtc` and `zoneOffset` from `telar/spec`.
- **Each event field has a schema.** The host decodes the data with them, and `telar check` uses the field names to refuse an `opens.data` key the event already sets.

## 2. Run it

List it in your installation:

```ts
import { defineInstallation } from "telar/spec";
import { cases, schedule } from "telar/std";

export const acme = defineInstallation({ name: "acme", sources: [schedule], queries: [cases], spec: … });
```

Configure an instance in `telar.config.ts`. `sources` is typed from the installation (`SourcesFor<typeof acme>`), so a wrong id, a wrong option or a clashing `opens.data` key fails in the editor:

```ts
export default acme.config({
  name: "acme",
  sources: {
    "weekly-health": {
      source: "telar.std/source/schedule/1",
      options: { at: "09:00", tz: "Europe/Madrid", on: ["mon"] },
      opens: { protocol: "health-round", data: { area: "telar" } },
    },
  },
});
```

The protocol `health-round` must accept `slot` and `area` in its data. Then:

```sh
telar check          # admits the instance, or refuses it with a code, a path and a fix
telar host --once    # opens the latest due round, once
telar query cases
```

## 3. Write your own

A source that opens a case per item of a feed, read with the process power:

```ts
import { defineSource, type StandardSchema } from "telar/spec";

export const feed = defineSource({
  id: "acme/source/feed/1",
  options: feedOptions,                            // StandardSchema<{ url: string }>
  event: { title: text },                          // text: StandardSchema<string>
  poll: ({ now, last, options }, powers) => {
    const out = powers.process({ executable: "acme-feed", args: [options.url] });
    const items = JSON.parse(out.stdout) as { id: string; at: string; title: string }[];
    return items
      .filter((i) => i.at <= now && (last === undefined || i.at > last.at))
      .map((i) => ({ key: i.id, at: i.at, data: { title: i.title } }));
  },
});
```

Declare `capabilities: ["process"]` on `defineInstallation` and grant `acme-feed` under `roster.grants.acme.process`.

## 4. Prove it with the source contract

`checkSource` from `telar/contract` checks what the host relies on. Run it in your tests, as std runs it on `schedule`:

```ts
import { checkSource } from "telar/contract";

expect(
  checkSource(feed, {
    options: { url: "https://example.test/feed" },
    invalidOptions: [{ options: { url: 3 }, path: ["url"] }],
    clock: ["2026-12-01T10:00:00Z", "2026-12-03T00:00:00Z"],
    events: 2,
    powers: fakePowers,                             // a WorldPowers that answers acme-feed
  }),
).toEqual([]);
```

An empty list means the id is well formed, bad options are refused at their path, every event decodes with an `at` no later than `now`, no key repeats, a poll is a function of its input, and the walk fires the events you expect.

To prove what the host does with the events (which cases open, and that a second poll opens nothing), poll the source from a scenario step: see [Sources: in a scenario](../reference/sources.md#in-a-scenario).
