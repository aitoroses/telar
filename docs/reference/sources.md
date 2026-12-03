# Sources

A [source](../learn/04-world-and-powers.md#source) turns events in the [world](../learn/04-world-and-powers.md#world) into [cases](../learn/01-why-telar.md#case). `telar` fixes the source shape, polls each configured instance once per host pass, and records each event as the `case-opened` fact it causes ([ADR 0047](../adr/0047-a-world-event-opens-a-case.md)). For a walkthrough, see [Write a source](../guides/write-a-source.md).

## Shape

```ts
import { defineSource, type Source, type SourceEvent, type SourceEventData, type SourcePollInput, type StandardSchema, type WorldPowers } from "telar/spec";

const nonEmpty: StandardSchema<string> = {
  "~standard": { version: 1, vendor: "acme", validate: (v) => (typeof v === "string" && v.length > 0 ? { value: v } : { issues: [{ message: "non-empty" }] }) },
};
const event = { title: nonEmpty } as const;

export const feed: Source<"acme/source/feed/1", string, typeof event> = defineSource({
  id: "acme/source/feed/1",
  options: nonEmpty,
  event,
  poll({ now, last, options }: SourcePollInput<string>, _powers: WorldPowers): readonly SourceEvent<SourceEventData<typeof event>>[] {
    return last?.key === options ? [] : [{ key: options, at: now, data: { title: options } }];
  },
});
```

- **`key`**: unique per instance, forever. The host opens at most one case per key.
- **`at`**: an ISO-UTC instant no later than `now`. The host stores it in canonical form (`toISOString()`).
- **`data`**: exactly the declared fields, each decoded by its schema. An event that does not decode is reported as `SOURCE_EVENT_INVALID` and opens nothing.
- **`now`**: the engine clock of the pass. **`last`**: the newest event this instance opened, as the engine's table knows it from the trail.

Fill the seam with [`defineSource`](#definesource) from `telar/spec` and list the source in `defineInstallation({ sources: [...] })`. For the full signatures, see [`Source`](#source), [`SourceId`](#sourceid), [`SourcePollInput`](#sourcepollinput), [`SourceEvent`](#sourceevent), and [`SourceEventData`](#sourceeventdata). std's sources are listed the same way.

## Team config

```ts
export const teamConfig = {
sources: {
  "daily-round": {
    source: "acme/source/feed/1",
    options: { /* the source's options */ },
    opens: { protocol: "round", data: { team: "core" } },
  },
},
};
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
import { scenario } from "telar/scenario"; import type { AnyProtocol, TelarSpecV1 } from "telar/spec"; import { schedule } from "telar/std";
declare const id: string, title: string, spec: TelarSpecV1, standup: AnyProtocol;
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
import assert from "node:assert/strict"; import { checkSource } from "telar/contract"; import type { AnySource } from "telar/spec";
declare const feed: AnySource;
assert.deepEqual(checkSource(feed, {
  options: { feed: ["a"] },
  invalidOptions: [{ options: { feed: 3 }, path: ["feed"] }],
  clock: ["2026-12-01T10:00:00Z", "2026-12-03T00:00:00Z"],
  events: 2,
}), []);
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

QuickJS in `telar` has no `Date` and no `Intl`; use [`parseIsoUtc`](spec-core.md#parseisoutc), [`formatIsoUtc`](spec-core.md#formatisoutc), and [`zoneOffset`](spec-core.md#zoneoffset) from `telar/spec` ([Spec core](spec-core.md#send-hooks-powers-read-and-iso-utc)).

## API entries

### `SourceError`
```ts
import { SourceError } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; export const check: [Eq<ConstructorParameters<typeof SourceError>, [code: string, message: string]>, Eq<Flat<SourceError>, Flat<Omit<Error, "name"> & { readonly name: string; readonly code: string }>>] = [true, true];
```
Typed refusal (`name: "SourceError"`) thrown by a source or [`defineSource`](#definesource) with `code` (such as `INVALID_SOURCE` or `INVALID_INPUT`) and `message`. See [Source](../learn/04-world-and-powers.md#source).

### `defineSource`
```ts
import { defineSource, type DefineSourceInput, type Source, type SourceEventFields, type SourceId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof defineSource, <const Id extends SourceId, Options, const Fields extends SourceEventFields>(input: DefineSourceInput<Id, Options, Fields>) => Source<Id, Options, Fields>> = true;
```
Declares a frozen [`Source`](#source) validating `options`, event fields, and ISO-UTC timestamps synchronously; throws [`SourceError`](#sourceerror) (`INVALID_SOURCE`) on a bad id or async schema. See [Source](../learn/04-world-and-powers.md#source).

### `isValidSourceId`
```ts
import { isValidSourceId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof isValidSourceId, (id: string) => boolean> = true;
```
Returns `true` when `id` matches `<namespace>/source/<name>/<v>` (lowercase alphanumeric/hyphens, dotted namespace, positive integer version). See [Source](../learn/04-world-and-powers.md#source).

### `AnySource`
```ts
import type { AnySource, RunnerOptionValidation, SourceId, SourcePollReply, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<AnySource, { readonly id: SourceId; readonly eventFields: readonly string[]; readonly admitOptions: (raw: unknown) => RunnerOptionValidation<unknown>; readonly dispatch: (args: unknown, powers: WorldPowers) => SourcePollReply }> = true;
```
Type-erased source contract interface accepted by `defineInstallation({ sources })` and `checkSource`. See [Source](../learn/04-world-and-powers.md#source).

### `DefineSourceInput`
```ts
import type { DefineSourceInput, SourceEvent, SourceEventData, SourcePollInput, StandardSchema, WorldPowers } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type F = { readonly title: StandardSchema<string> }; export const check: Eq<DefineSourceInput<"a/source/s/1", { readonly n: number }, F>, { readonly id: "a/source/s/1"; readonly options: StandardSchema<{ readonly n: number }>; readonly event: F; readonly poll: (input: SourcePollInput<{ readonly n: number }>, powers: WorldPowers) => readonly SourceEvent<SourceEventData<F>>[] }> = true;
```
Declaration input passed to [`defineSource`](#definesource), pairing `id`, `options` schema, `event` field schemas, and `poll`. See [Source](../learn/04-world-and-powers.md#source).

### `Source`
```ts
import type { AnySource, DefineSourceInput, Source, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type Flat<T> = { [K in keyof T]: T[K] }; type F = { readonly title: StandardSchema<string> }; export const check: Eq<Flat<Source<"a/source/s/1", { readonly n: number }, F>>, Flat<Omit<AnySource, "id"> & { readonly id: "a/source/s/1"; readonly options: StandardSchema<{ readonly n: number }>; readonly event: F; readonly poll: DefineSourceInput<"a/source/s/1", { readonly n: number }, F>["poll"] }>> = true;
```
Typed source object returned by [`defineSource`](#definesource), preserving `id`, `options`, `event`, and `poll` types alongside [`AnySource`](#anysource) dispatch helpers. See [Source](../learn/04-world-and-powers.md#source).

### `SourceEvent`
```ts
import type { SourceEvent } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceEvent<{ readonly title: string }>, { readonly key: string; readonly at: string; readonly data: { readonly title: string } }> = true;
```
Single event returned by `poll`, holding its unique deduplication `key`, ISO-UTC instant `at` (`<= now`), and typed `data`. See [Source](../learn/04-world-and-powers.md#source) and [Case](../learn/01-why-telar.md#case).

### `SourceEventData`
```ts
import type { SourceEventData, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceEventData<{ readonly title: StandardSchema<string> }>, { readonly title: string }> = true;
```
Mapped output type inferring each field's decoded TypeScript type from a [`SourceEventFields`](#sourceeventfields) map. See [Source](../learn/04-world-and-powers.md#source).

### `SourceEventFields`
```ts
import type { SourceEventFields, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceEventFields, Readonly<Record<string, StandardSchema>>> = true;
```
Map of event field names to their `StandardSchema` v1 validators merged into opened case data. See [Source](../learn/04-world-and-powers.md#source) and [Schema](../learn/02-protocols-and-needs.md#schema).

### `SourceChoice`
```ts
import type { Source, SourceChoice, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceChoice<readonly [Source<"a/source/s/1", { readonly n: number }, { readonly title: StandardSchema<string> }>]>, { readonly source: "a/source/s/1"; readonly options?: { readonly n: number } | undefined; readonly opens: { readonly protocol: string; readonly data?: (Readonly<Record<string, unknown>> & { readonly title?: never }) | undefined } }> = true;
```
Discriminated union over an installation's declared sources for one `sources.<instance>` entry in `telar.config.ts`, forbidding `opens.data` keys owned by event fields. See [Source](../learn/04-world-and-powers.md#source).

### `SourceEventIssue`
```ts
import type { SourceEventIssue } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceEventIssue, { readonly key: string; readonly message: string }> = true;
```
Validation error entry inside [`SourcePollReply`](#sourcepollreply) identifying an invalid polled event by `key` and `message`. See [Source](../learn/04-world-and-powers.md#source).

### `SourceFieldsOf`
```ts
import type { Source, SourceFieldsOf, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceFieldsOf<Source<"a/source/s/1", { readonly n: number }, { readonly title: StandardSchema<string> }>>, "title"> = true;
```
Extracts the string union of declared event field keys from a [`Source`](#source) type. See [Source](../learn/04-world-and-powers.md#source).

### `SourceIdOf`
```ts
import type { Source, SourceIdOf, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceIdOf<Source<"a/source/s/1", { readonly n: number }, { readonly title: StandardSchema<string> }>>, "a/source/s/1"> = true;
```
Extracts the literal [`SourceId`](#sourceid) string type from a [`Source`](#source) type. See [Source](../learn/04-world-and-powers.md#source).

### `SourceOptionsOf`
```ts
import type { Source, SourceOptionsOf, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceOptionsOf<Source<"a/source/s/1", { readonly n: number }, { readonly title: StandardSchema<string> }>>, { readonly n: number }> = true;
```
Extracts the decoded options type from a [`Source`](#source)'s `options` `StandardSchema`. See [Source](../learn/04-world-and-powers.md#source).

### `SourcesConfig`
```ts
import type { Source, SourceChoice, SourcesConfig, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; type S = readonly [Source<"a/source/s/1", { readonly n: number }, { readonly title: StandardSchema<string> }>]; export const check: Eq<SourcesConfig<S>, Readonly<Record<string, SourceChoice<S>>>> = true;
```
Readonly map of named source instances to [`SourceChoice`](#sourcechoice) entries in team configuration. See [Source](../learn/04-world-and-powers.md#source) and [Instance](../learn/05-versions-and-queries.md#instance).

### `SourceId`
```ts
import type { SourceId } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceId, `${string}/source/${string}/${number}`> = true;
```
Template literal string type `<namespace>/source/<name>/<v>` identifying a declared source. See [Source](../learn/04-world-and-powers.md#source).

### `SourceLast`
```ts
import type { SourceLast } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourceLast, { readonly key: string; readonly at: string }> = true;
```
Cursor pointing to the newest event (`key` and canonical ISO-UTC `at`) already opened on the trail for a source instance. See [Source](../learn/04-world-and-powers.md#source) and [Trail](../learn/01-why-telar.md#trail).

### `SourcePollInput`
```ts
import type { SourceLast, SourcePollInput } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourcePollInput<{ readonly n: number }>, { readonly now: string; readonly last?: SourceLast; readonly options: { readonly n: number } }> = true;
```
Argument object passed to `Source.poll` with the pass clock `now`, optional [`SourceLast`](#sourcelast) cursor, and decoded `options`. See [Source](../learn/04-world-and-powers.md#source).

### `SourcePollReply`
```ts
import type { SourceEvent, SourceEventIssue, SourcePollReply } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<SourcePollReply, { readonly events: readonly SourceEvent<Readonly<Record<string, unknown>>>[]; readonly invalid: readonly SourceEventIssue[] }> = true;
```
Validated output of `AnySource.dispatch`, separating canonical valid `events` from rejected `invalid` event issues. See [Source](../learn/04-world-and-powers.md#source).

### `SCHEDULE_SOURCE_ID`
```ts
import { SCHEDULE_SOURCE_ID } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof SCHEDULE_SOURCE_ID, "telar.std/source/schedule/1"> = true;
```
Constant source identifier `"telar.std/source/schedule/1"` for [`schedule`](#schedule). See [Source](../learn/04-world-and-powers.md#source).

### `schedule`
```ts
import { schedule, type SCHEDULE_SOURCE_ID, type ScheduleOptions } from "telar/std"; import type { Source, StandardSchema } from "telar/spec"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<typeof schedule, Source<typeof SCHEDULE_SOURCE_ID, ScheduleOptions, { readonly slot: StandardSchema<string> }>> = true;
```
Standard polling-cadence and IANA calendar-ritual source emitting `{ slot }` events; collapses missed slots to the latest one. See [Source](../learn/04-world-and-powers.md#source).

### `ScheduleDay`
```ts
import type { ScheduleDay } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScheduleDay, "sun" | "mon" | "tue" | "wed" | "thu" | "fri" | "sat"> = true;
```
Three-letter lowercase weekday union accepted in [`ScheduleOptions`](#scheduleoptions)'s `on` array. See [Source](../learn/04-world-and-powers.md#source).

### `ScheduleOptions`
```ts
import type { ScheduleDay, ScheduleOptions } from "telar/std"; type Eq<A, B> = (<T>() => T extends A ? 1 : 2) extends <T>() => T extends B ? 1 : 2 ? true : never; export const check: Eq<ScheduleOptions, { readonly every: string } | { readonly at: string; readonly tz: string; readonly on?: readonly ScheduleDay[] }> = true;
```
Options union for [`schedule`](#schedule): either `{ every: "<n>m" | "<n>h" }` or `{ at: "HH:MM", tz, on? }`. See [Source](../learn/04-world-and-powers.md#source).
