import { describe, expect, it } from "vitest";
import { checkSource } from "../src/contract.js";
import { hostWorldPowers, type SourceLast } from "../src/spec.js";
import { schedule } from "../src/std.js";

function walk(options: unknown, clock: readonly string[]): string[] {
  const keys: string[] = [];
  let last: SourceLast | undefined;
  for (const now of clock) {
    const args = { source: schedule.id, now, options, ...(last ? { last } : {}) };
    for (const event of schedule.dispatch(args, hostWorldPowers("telar.std")).events) {
      keys.push(event.key);
      last = { key: event.key, at: event.at };
    }
  }
  return keys;
}

const mondayMadrid = { at: "09:00", tz: "Europe/Madrid", on: ["mon"] };

const spring = [
  "2026-03-23T07:59:00.000Z",
  "2026-03-23T08:00:00.000Z",
  "2026-03-29T12:00:00.000Z",
  "2026-03-30T06:59:00.000Z",
  "2026-03-30T07:00:00.000Z",
];

const autumn = [
  "2026-10-19T07:00:00.000Z",
  "2026-10-25T12:00:00.000Z",
  "2026-10-26T07:30:00.000Z",
  "2026-10-26T08:00:00.000Z",
];

describe("std schedule", () => {
  it("passes the source contract across a DST change", () => {
    expect(
      checkSource(schedule, {
        options: mondayMadrid,
        invalidOptions: [
          { options: { every: "1d" }, path: ["every"] },
          { options: { at: "25:00", tz: "UTC" }, path: ["at"] },
          { options: { at: "09:00", tz: "Mars/Olympus" }, path: ["tz"] },
          { options: { at: "09:00", tz: "UTC", on: [] }, path: ["on"] },
          { options: { every: "1h", tz: "UTC" }, path: ["tz"] },
        ],
        clock: spring,
        events: 3,
      }),
    ).toEqual([]);
  });

  it("fires Monday 09:00 Madrid at 08:00Z before and 07:00Z after the spring change", () => {
    expect(walk(mondayMadrid, spring)).toEqual([
      "2026-03-16T08:00:00.000Z",
      "2026-03-23T08:00:00.000Z",
      "2026-03-30T07:00:00.000Z",
    ]);
  });

  it("fires Monday 09:00 Madrid at 07:00Z before and 08:00Z after the autumn change", () => {
    expect(walk(mondayMadrid, autumn)).toEqual([
      "2026-10-19T07:00:00.000Z",
      "2026-10-26T08:00:00.000Z",
    ]);
  });

  it("maps a wall time in the spring gap later and in the autumn fold earlier", () => {
    const daily = { at: "02:30", tz: "Europe/Madrid" };
    expect(walk(daily, ["2026-03-29T02:00:00.000Z"])).toEqual(["2026-03-29T01:30:00.000Z"]);
    expect(walk(daily, ["2026-10-25T02:00:00.000Z"])).toEqual(["2026-10-25T00:30:00.000Z"]);
  });

  it("collapses missed slots to the latest, and polls on a minute or hour cadence", () => {
    expect(
      walk({ every: "15m" }, ["2026-12-01T10:07:00.000Z", "2026-12-01T13:44:00.000Z"]),
    ).toEqual(["2026-12-01T10:00:00.000Z", "2026-12-01T13:30:00.000Z"]);
  });
});
