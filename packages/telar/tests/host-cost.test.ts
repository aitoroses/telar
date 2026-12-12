import { DatabaseSync } from "node:sqlite";
import { describe, expect, it } from "vitest";
import { checkView, type ViewFixture } from "../src/contract.js";
import { admitView, decodeViewRows } from "../src/spec.js";
import { hostCost, type HostCostRow } from "../src/std.js";

interface HostPass {
  readonly at_ms: number;
  readonly duration_ms: number;
  readonly facts_replayed: number;
  readonly runner_spawns: number;
  readonly trail_head_seq: number;
}

function hostPassesDb(rows: readonly HostPass[]): ViewFixture["select"] {
  const db = new DatabaseSync(":memory:");
  db.exec(`CREATE TABLE host_passes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    at_ms INTEGER NOT NULL,
    duration_ms INTEGER NOT NULL,
    facts_replayed INTEGER NOT NULL,
    runner_spawns INTEGER NOT NULL,
    trail_head_seq INTEGER NOT NULL
  ) STRICT`);
  const insert = db.prepare(`INSERT INTO host_passes (
    at_ms, duration_ms, facts_replayed, runner_spawns, trail_head_seq
  ) VALUES (:at_ms, :duration_ms, :facts_replayed, :runner_spawns, :trail_head_seq)`);
  for (const row of rows) {
    insert.run({
      at_ms: row.at_ms,
      duration_ms: row.duration_ms,
      facts_replayed: row.facts_replayed,
      runner_spawns: row.runner_spawns,
      trail_head_seq: row.trail_head_seq,
    });
  }
  return (sql, params) => db.prepare(sql).all(params);
}

describe("hostCost std view", () => {
  it("passes checkView contract with pass count, idle passes, facts_replayed, runner_spawns, and durations", () => {
    const h1 = Date.UTC(2026, 11, 11, 10, 5, 0);
    const h2a = Date.UTC(2026, 11, 11, 11, 10, 0);
    const h2b = Date.UTC(2026, 11, 11, 11, 25, 0);
    const passes: readonly HostPass[] = [
      {
        at_ms: h1,
        duration_ms: 40,
        facts_replayed: 12,
        runner_spawns: 1,
        trail_head_seq: 12,
      },
      {
        at_ms: h2a,
        duration_ms: 120,
        facts_replayed: 5,
        runner_spawns: 2,
        trail_head_seq: 17,
      },
      {
        at_ms: h2b,
        duration_ms: 10,
        facts_replayed: 0,
        runner_spawns: 0,
        trail_head_seq: 17,
      },
    ];
    const expected: readonly HostCostRow[] = [
      {
        window: "2026-12-11T11:00Z",
        at: h2b,
        passes: 2,
        idlePasses: 1,
        factsReplayed: 5,
        runnerSpawns: 2,
        totalDurationMs: 130,
        avgDurationMs: 65,
        maxDurationMs: 120,
      },
      {
        window: "2026-12-11T10:00Z",
        at: h1,
        passes: 1,
        idlePasses: 0,
        factsReplayed: 12,
        runnerSpawns: 1,
        totalDurationMs: 40,
        avgDurationMs: 40,
        maxDurationMs: 40,
      },
    ];
    expect(admitView(hostCost)).toEqual([]);
    expect(checkView(hostCost, { select: hostPassesDb(passes), args: {}, rows: expected })).toEqual(
      [],
    );
  });

  it("returns empty rows when host_passes has no rows and rejects invalid rows", () => {
    const select = hostPassesDb([]);
    expect(decodeViewRows(hostCost, select(hostCost.sql, {}))).toEqual([]);
    expect(() => decodeViewRows(hostCost, [{ window: "2026-12-11T10:00Z" }])).toThrow();
  });
});
