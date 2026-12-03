<a id="how-to-write-a-source"></a>
# Write a source

Wire std's [`schedule`](../reference/sources.md#schedule) source, write a custom source with [`defineSource`](../reference/sources.md#definesource), and prove it with [`checkSource`](../reference/contract.md#checksource).

## What it assumes

- [01. Why telar](../learn/01-why-telar.md) — installations, trails, cases, and protocols.
- [02. Protocols and needs](../learn/02-protocols-and-needs.md) — schemas and contracts.
- [Build an installation](../quickstart/build-an-installation.md#4-build-a-release-bundle) — the `telar` SDK alias installed and Node 22.18+ (or 24+) to run TypeScript contract proofs.

<a id="1-read-stds-schedule"></a><a id="2-run-it"></a>
## 1. Wire std's schedule source

List [`schedule`](../reference/sources.md#schedule) in `installation.ts` with the plugin entry points (`declare` and `call`), then configure an instance in `telar.config.ts` with a default export. The configuration's `sources` map is typed by [`SourcesFor`](../reference/spec-types.md#sourcesfor) so invalid options or clashing `opens.data` keys fail typechecking ([Team config](../reference/sources.md#team-config)).

```ts
// fold-start
import { defineClass, defineInstallation, installation, protocol, role, step, t } from "telar/spec";
import { cases, schedule } from "telar/std";
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const healthRound = protocol("health-round", { data: { slot: t.string({ nonEmpty: true }), area: t.string({ nonEmpty: true }) }, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done" })] });
// fold-end
export const acme = defineInstallation({
  name: "acme", sources: [schedule], queries: [cases],
  spec: ({ name }) => installation({ name, roles: [lead], classes: [ops], root: healthRound, protocols: [healthRound], roster: { seating: {}, caps: {}, grants: {} } }),
});
export const { declare, call } = acme;
```

Initialize, write `telar.config.ts`, check the configuration, poll once, and inspect opened [cases](../learn/01-why-telar.md#case):

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";

export default installation.config({
  name: "acme",
  sources: {
    "weekly-health": {
      source: "telar.std/source/schedule/1",
      options: { at: "09:00", tz: "Europe/Madrid", on: ["mon"] },
      opens: { protocol: "health-round", data: { area: "telar" } },
    },
  },
});
EOF
telar check
telar host --once
telar query cases
```

<a id="3-write-your-own"></a>
## 2. Write a custom source

Declare Standard Schemas for `options` and each `event` field, and pass them to [`defineSource`](../reference/sources.md#definesource). Return stable `key` values, ISO-UTC `at` timestamps no later than `now`, and decoded `data`, throwing [`SourceError`](../reference/sources.md#sourceerror) on unrecoverable failures. In QuickJS (which has no `Date`), use [`parseIsoUtc`](../reference/spec-core.md#parseisoutc), [`formatIsoUtc`](../reference/spec-core.md#formatisoutc), and [`zoneOffset`](../reference/spec-core.md#zoneoffset).

```ts
import { defineSource, formatIsoUtc, parseIsoUtc, SourceError, type StandardSchema } from "telar/spec";

const schema = <T>(validate: StandardSchema<T>["~standard"]["validate"]): StandardSchema<T> => ({ "~standard": { version: 1, vendor: "acme", validate } });
const feedOptions = schema<{ readonly url: string }>((raw) => {
  const url: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "url") : undefined;
  return typeof url === "string" && url.length > 0 ? { value: { url } } : { issues: [{ path: ["url"], message: "url required" }] };
});
const titleSchema = schema<string>((raw) => (typeof raw === "string" && raw.length > 0 ? { value: raw } : { issues: [{ message: "title required" }] }));

export const feed = defineSource({
  id: "acme/source/feed/1", options: feedOptions, event: { title: titleSchema },
  poll: ({ now, last, options }, powers) => {
    const [nowMs, lastMs] = [parseIsoUtc(now), last === undefined ? undefined : parseIsoUtc(last.at)];
    if (nowMs === undefined || (last !== undefined && lastMs === undefined)) throw new SourceError("INVALID_CLOCK", "invalid ISO-UTC timestamp");
    const out = powers.process({ executable: "acme-feed", args: [options.url] });
    if (out.exitCode !== 0) throw new SourceError("FEED_UNREADABLE", out.stderr.trim());
    const parsed: unknown = JSON.parse(out.stdout);
    const items = (Array.isArray(parsed) ? parsed : []).flatMap((entry: unknown) => {
      if (typeof entry !== "object" || entry === null) return [];
      const [id, at, title] = [Reflect.get(entry, "id"), Reflect.get(entry, "at"), Reflect.get(entry, "title")];
      const atMs = typeof at === "string" ? parseIsoUtc(at) : undefined;
      if (typeof id !== "string" || atMs === undefined || typeof title !== "string" || atMs > nowMs) return [];
      if (last !== undefined && lastMs !== undefined && !(atMs > lastMs || (atMs === lastMs && id > last.key))) return [];
      return [{ atMs, key: id, at: formatIsoUtc(atMs), data: { title } }];
    });
    items.sort((a, b) => a.atMs - b.atMs || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
    return items.map(({ key, at, data }) => ({ key, at, data }));
  },
});
```

This `(at, key)` cursor requires the upstream feed to publish newly visible events in strictly increasing `(at, key)` order: every event becoming visible after a poll must satisfy `(atMs, id) > (lastMs, last.key)`. Events arriving late at or below `last` (for example, key `"a"` appearing on a later poll after `"b"` at the same timestamp) are skipped; if an upstream feed can deliver late equal- or earlier-timestamp items out of order, use a monotonic upstream cursor or a lookback strategy instead of a single `(at, key)` watermark.

Declare `capabilities: ["process"]` on the installation and grant `acme-feed` under `roster.grants.acme.process`. Process grants compare whole `argv` elements rather than string prefixes, so passing `options.url` as one argument requires granting the exact configured URL.

<a id="4-prove-it-with-the-source-contract"></a>
## 3. Prove it with the source contract

Save a Node test module (`source.test.ts`), separate from the QuickJS installation module, and run [`checkSource`](../reference/contract.md#checksource) across 3 clock ticks with 3 equal-timestamp events arriving in key order (`a`, `b`, `c`, including mixed millisecond precision), `invalidOptions`, and fake powers ([The contract](../reference/sources.md#the-contract)). Under that upstream ordering guarantee, sorting each poll by `(atMs, id)` and filtering with `atMs > lastMs || (atMs === lastMs && id > last.key)` advances the cursor monotonically so each equal-timestamp sibling is emitted once. To verify case opening and cursor deduplication in a scenario, see [In a scenario](../reference/sources.md#in-a-scenario).

```ts
// fold-start
import assert from "node:assert/strict";
import { checkSource } from "telar/contract";
import { fakeFiles, fakeRead, type AnySource, type WorldPowers } from "telar/spec";
const tick1 = JSON.stringify([{ id: "a", at: "2026-12-01T09:00:00Z", title: "first" }]);
const tick2 = JSON.stringify([
  { id: "b", at: "2026-12-01T09:00:00.000Z", title: "second" },
  { id: "a", at: "2026-12-01T09:00:00Z", title: "first" },
]);
const tick3 = JSON.stringify([
  { id: "c", at: "2026-12-01T09:00:00Z", title: "third" },
  { id: "a", at: "2026-12-01T09:00:00Z", title: "first" },
  { id: "b", at: "2026-12-01T09:00:00.000Z", title: "second" },
]);
const makePowers = (): WorldPowers => {
  let calls = 0;
  return {
    roots: {}, files: fakeFiles(), read: fakeRead(), network: () => { throw new Error("unused"); },
    process: () => {
      calls += 1;
      const stdout = calls <= 2 ? tick1 : calls <= 4 ? tick2 : tick3;
      return { exitCode: 0, stdout, stderr: "", startedAt: "2026-12-01T00:00:00Z", endedAt: "2026-12-01T00:00:01Z" };
    },
  };
};
// fold-end
export function proveFeed(source: AnySource): void {
  assert.deepEqual(checkSource(source, {
    options: { url: "https://example.test/feed" }, invalidOptions: [{ options: { url: 3 }, path: ["url"] }],
    clock: ["2026-12-01T09:00:00.100Z", "2026-12-01T09:00:00.500Z", "2026-12-01T09:00:01.000Z"],
    events: 3, powers: makePowers(),
  }), []);
}
```

## Complete result

Save `installation.ts` with the plugin entry points (`declare` and `call`), the exact URL grant, a `pack` scenario, and no Node-only imports:

```ts
// fold-start
import { scenario } from "telar/scenario";
import { defineClass, defineInstallation, defineSource, formatIsoUtc, installation, parseIsoUtc, protocol, role, SourceError, step, t, type StandardSchema } from "telar/spec";
import { cases } from "telar/std";
const schema = <T>(validate: StandardSchema<T>["~standard"]["validate"]): StandardSchema<T> => ({ "~standard": { version: 1, vendor: "acme", validate } });
const feedOptions = schema<{ readonly url: string }>((raw) => {
  const url: unknown = typeof raw === "object" && raw !== null ? Reflect.get(raw, "url") : undefined;
  return typeof url === "string" && url.length > 0 ? { value: { url } } : { issues: [{ path: ["url"], message: "url required" }] };
});
const titleSchema = schema<string>((raw) => (typeof raw === "string" && raw.length > 0 ? { value: raw } : { issues: [{ message: "title required" }] }));
const lead = role("lead", { view: "all" });
const ops = defineClass("ops", { authorized: [lead] });
const item = protocol("item", { data: { title: t.string({ nonEmpty: true }) }, states: ["open", "done"], start: "open", final: ["done"], steps: [step("close", { from: "open", to: "done" })] });
const feedUrl = "https://example.test/feed";
const feedJson = JSON.stringify([{ id: "a", at: "2026-12-01T09:00:00Z", title: "first" }]);
// fold-end
export const feed = defineSource({
  id: "acme/source/feed/1", options: feedOptions, event: { title: titleSchema },
  poll: ({ now, last, options }, powers) => {
    const [nowMs, lastMs] = [parseIsoUtc(now), last === undefined ? undefined : parseIsoUtc(last.at)];
    if (nowMs === undefined || (last !== undefined && lastMs === undefined)) throw new SourceError("INVALID_CLOCK", "invalid ISO-UTC timestamp");
    const out = powers.process({ executable: "acme-feed", args: [options.url] });
    if (out.exitCode !== 0) throw new SourceError("FEED_UNREADABLE", out.stderr.trim());
    const parsed: unknown = JSON.parse(out.stdout);
    const items = (Array.isArray(parsed) ? parsed : []).flatMap((entry: unknown) => {
      if (typeof entry !== "object" || entry === null) return [];
      const [id, at, title] = [Reflect.get(entry, "id"), Reflect.get(entry, "at"), Reflect.get(entry, "title")];
      const atMs = typeof at === "string" ? parseIsoUtc(at) : undefined;
      if (typeof id !== "string" || atMs === undefined || typeof title !== "string" || atMs > nowMs) return [];
      if (last !== undefined && lastMs !== undefined && !(atMs > lastMs || (atMs === lastMs && id > last.key))) return [];
      return [{ atMs, key: id, at: formatIsoUtc(atMs), data: { title } }];
    });
    items.sort((a, b) => a.atMs - b.atMs || (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
    return items.map(({ key, at, data }) => ({ key, at, data }));
  },
});
export const acme = defineInstallation({
  name: "acme", sources: [feed], queries: [cases], capabilities: ["process"],
  spec: ({ name }) => installation({
    name, roles: [lead], classes: [ops], root: item, protocols: [item],
    roster: { seating: {}, caps: {}, grants: { acme: { process: [{ executable: "acme-feed", args: [feedUrl] }] } } },
  }),
  pack: (_cfg, spec) => [
    scenario({
      id: "acme/feed", title: "the feed opens an item", spec,
      config: { sources: { feed: { source: feed.id, options: { url: feedUrl }, opens: { protocol: "item" } } } },
      world: { clockStart: "2026-12-01T09:00:00.100Z", process: [{ executable: "acme-feed", stdout: feedJson }] },
    }).worldEvent({ kind: "source", instance: "feed" }, { bind: { $first: { kind: "case", protocol: item } }, expect: { states: { $first: "done" } } }).build(),
  ],
});
export const { declare, call } = acme;
```

Initialize, write `telar.config.ts`, check the installation and scenario, poll once with `acme-feed` on `PATH`, and run the Node contract proof (`source.test.ts` from step 3) separately:

```sh
telar init ./installation.ts
cat <<'EOF' > telar.config.ts
import { "acme" as installation } from "./installation.ts";

export default installation.config({
  name: "acme",
  sources: {
    feed: {
      source: "acme/source/feed/1",
      options: { url: "https://example.test/feed" },
      opens: { protocol: "item" },
    },
  },
});
EOF
telar check
telar host --once
telar query cases
node --input-type=module -e 'import { feed } from "./installation.ts"; import { proveFeed } from "./source.test.ts"; proveFeed(feed);'
```
