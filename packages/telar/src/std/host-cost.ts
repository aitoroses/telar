import {
  defineView,
  type NoViewArgs,
  type View,
  type ViewRowIssue,
  type ViewRowSchema,
} from "../view.js";

export interface HostCostRow {
  readonly window: string;
  readonly at: number;
  readonly passes: number;
  readonly idlePasses: number;
  readonly factsReplayed: number;
  readonly runnerSpawns: number;
  readonly totalDurationMs: number;
  readonly avgDurationMs: number;
  readonly maxDurationMs: number;
}

const COLUMNS = {
  window: "id",
  at: "time",
  passes: "count",
  idlePasses: "count",
  factsReplayed: "count",
  runnerSpawns: "count",
  totalDurationMs: "duration",
  avgDurationMs: "duration",
  maxDurationMs: "duration",
} as const;

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

const rowSchema: ViewRowSchema<HostCostRow> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (value) => {
      if (!isRec(value)) return { issues: [{ message: "expected an object" }] };
      const issues: ViewRowIssue[] = Object.keys(value)
        .filter((key) => !(key in COLUMNS))
        .map((key) => ({ message: "unexpected column", path: [key] }));
      const raw = value["window"];
      const window = typeof raw === "string" && raw.length > 0 ? raw : "";
      if (!window) issues.push({ message: "expected a non-empty string", path: ["window"] });
      const n = (k: string): number => {
        const v = value[k];
        if (typeof v === "number" && Number.isSafeInteger(v) && v >= 0) return v;
        issues.push({ message: "expected a non-negative integer", path: [k] });
        return 0;
      };
      const row: HostCostRow = {
        window,
        at: n("at"),
        passes: n("passes"),
        idlePasses: n("idlePasses"),
        factsReplayed: n("factsReplayed"),
        runnerSpawns: n("runnerSpawns"),
        totalDurationMs: n("totalDurationMs"),
        avgDurationMs: n("avgDurationMs"),
        maxDurationMs: n("maxDurationMs"),
      };
      return issues.length > 0 ? { issues } : { value: row };
    },
  },
};

const SQL = `
SELECT strftime('%Y-%m-%dT%H:00Z', at_ms / 1000, 'unixepoch') AS window,
       MAX(at_ms) AS at,
       COUNT(*) AS passes,
       SUM(CASE WHEN runner_spawns = 0 AND facts_replayed = 0 THEN 1 ELSE 0 END) AS idlePasses,
       COALESCE(SUM(facts_replayed), 0) AS factsReplayed,
       COALESCE(SUM(runner_spawns), 0) AS runnerSpawns,
       COALESCE(SUM(duration_ms), 0) AS totalDurationMs,
       CAST(ROUND(AVG(duration_ms)) AS INTEGER) AS avgDurationMs,
       COALESCE(MAX(duration_ms), 0) AS maxDurationMs
FROM host_passes
GROUP BY window
ORDER BY at DESC, window DESC
`;

/** Hourly summary of host pass counts, idle passes, facts replayed, runner spawns, and pass durations. */
export const hostCost: View<HostCostRow, NoViewArgs> = defineView({
  name: "host-cost",
  summary:
    "Host pass counts, idle passes, facts replayed, runner spawns, and pass durations by hour",
  sql: SQL,
  row: rowSchema,
  columns: COLUMNS,
  show: ["window", "passes", "runnerSpawns", "totalDurationMs"],
  empty: "no host passes recorded yet",
  next: ["telar query host-cost --since 24h"],
  examples: [
    "telar query host-cost",
    "telar query host-cost --since 24h",
    "telar query host-cost --fields window,at,passes,idlePasses,factsReplayed,runnerSpawns,totalDurationMs,avgDurationMs,maxDurationMs",
  ],
});
