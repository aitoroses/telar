import { describe, expect, it } from "vitest";
import { checkSource } from "../src/contract.js";
import {
  defineInstallation,
  defineSource,
  type SourcesFor,
  type StandardSchema,
} from "../src/spec.js";

interface FeedItem {
  readonly id: string;
  readonly at: string;
  readonly title: string;
}

interface FeedOptions {
  readonly feed: readonly FeedItem[];
}

const title: StandardSchema<string> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate: (raw) =>
      typeof raw === "string" && raw.length > 0
        ? { value: raw }
        : { issues: [{ message: "title must be a non-empty string" }] },
  },
};

function isFeed(raw: unknown): raw is readonly FeedItem[] {
  return Array.isArray(raw);
}

const feedOptions: StandardSchema<FeedOptions> = {
  "~standard": {
    version: 1,
    vendor: "acme",
    validate: (raw) => {
      const feed: unknown =
        typeof raw === "object" && raw !== null ? Reflect.get(raw, "feed") : undefined;
      return isFeed(feed)
        ? { value: { feed } }
        : { issues: [{ path: ["feed"], message: "feed must be an array" }] };
    },
  },
};

const fakeFeed = defineSource({
  id: "acme/source/feed/1",
  options: feedOptions,
  event: { title },
  poll: ({ now, last, options }) =>
    options.feed
      .filter((item) => item.at <= now && (last === undefined || item.at > last.at))
      .map((item) => ({ key: item.id, at: item.at, data: { title: item.title } })),
});

const feed = [
  { id: "a", at: "2026-12-01T09:00:00.000Z", title: "first" },
  { id: "b", at: "2026-12-02T09:00:00.000Z", title: "second" },
];

const fixture = {
  options: { feed },
  invalidOptions: [{ options: { feed: 3 }, path: ["feed"] }],
  clock: ["2026-12-01T10:00:00.000Z", "2026-12-01T11:00:00.000Z", "2026-12-03T00:00:00.000Z"],
  events: 2,
};

const withExtra = { title: "x", extra: 1 };

describe("the source contract", () => {
  it("holds for a JS fake", () => {
    expect(checkSource(fakeFeed, fixture)).toEqual([]);
  });

  it("catches a source that fires the same event twice", () => {
    const repeating = defineSource({
      ...fakeFeed,
      id: "acme/source/repeat/1",
      poll: ({ options }) =>
        options.feed.map((item) => ({ key: item.id, at: item.at, data: { title: item.title } })),
    });
    const rules = checkSource(repeating, {
      ...fixture,
      clock: ["2026-12-03T00:00:00.000Z", "2026-12-04T00:00:00.000Z"],
    }).map((v) => v.rule);
    expect(rules).toContain("once");
  });

  it("catches an event from the future and data outside the event fields", () => {
    const wrong = defineSource({
      ...fakeFeed,
      id: "acme/source/wrong/1",
      poll: ({ now }) => [
        { key: "late", at: "2099-01-01T00:00:00.000Z", data: { title: "x" } },
        { key: "odd", at: now, data: withExtra },
      ],
    });
    const messages = checkSource(wrong, { ...fixture, events: 0 }).map((v) => v.message);
    expect(messages.some((m) => m.includes('"late"'))).toBe(true);
    expect(messages.some((m) => m.includes("data.extra"))).toBe(true);
  });
});

describe("an installation's sources", () => {
  const install = defineInstallation({
    name: "acme",
    spec: () => {
      throw new Error("unused");
    },
    sources: [fakeFeed],
  });

  it("are declared with their event fields, and polled through source:poll", () => {
    expect(install.declare.fills).toContain("source:poll");
    expect(install.call({ type: "call", id: "1", point: "install:sources" })).toEqual({
      type: "answer",
      id: "1",
      value: [{ id: "acme/source/feed/1", eventFields: ["title"] }],
    });
    const reply = install.call({
      type: "call",
      id: "2",
      point: "source:poll",
      args: { source: "acme/source/feed/1", now: "2026-12-01T10:00:00Z", options: { feed } },
    });
    expect(reply).toEqual({
      type: "answer",
      id: "2",
      value: {
        events: [{ key: "a", at: "2026-12-01T09:00:00.000Z", data: { title: "first" } }],
        invalid: [],
      },
    });
  });

  it("refuse options at their path, and an unknown source by name", () => {
    const admit = install.call({
      type: "call",
      id: "3",
      point: "install:source-admit",
      args: { source: "acme/source/feed/1", options: { feed: 1 } },
    });
    expect(admit).toEqual({
      type: "answer",
      id: "3",
      value: { ok: false, issues: [{ path: ["feed"], message: "feed must be an array" }] },
    });
    const unknown = install.call({
      type: "call",
      id: "4",
      point: "source:poll",
      args: { source: "x/source/y/1" },
    });
    expect(unknown).toMatchObject({ type: "error", code: "UNKNOWN_SOURCE" });
  });

  it("type the team config's sources from the installation's sources", () => {
    const sources: SourcesFor<typeof install> = {
      nightly: {
        source: "acme/source/feed/1",
        options: { feed },
        opens: { protocol: "work", data: { team: "core" } },
      },
    };
    expect(Object.keys(sources)).toEqual(["nightly"]);
    const negativeCases = (): void => {
      install.config({
        name: "acme",
        // @ts-expect-error an undeclared source id is refused at compile time
        sources: { nightly: { source: "acme/source/nope/1", opens: { protocol: "work" } } },
      });
      install.config({
        name: "acme",
        sources: {
          nightly: {
            source: "acme/source/feed/1",
            // @ts-expect-error options must match the source's options schema
            options: { feed: 3 },
            opens: { protocol: "work" },
          },
        },
      });
      install.config({
        name: "acme",
        sources: {
          nightly: {
            source: "acme/source/feed/1",
            // @ts-expect-error opens.data must not set a field the event sets
            opens: { protocol: "work", data: { title: "clash" } },
          },
        },
      });
    };
    expect(typeof negativeCases).toBe("function");
  });
});
