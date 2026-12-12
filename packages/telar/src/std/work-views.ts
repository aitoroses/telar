import {
  defineView,
  type NoViewArgs,
  type View,
  type ViewArg,
  type ViewRowSchema,
} from "../view.js";

export interface WorkQueueRow {
  readonly slot: string;
  readonly caseId: string;
  readonly reason: string;
  readonly position: number | null;
  readonly ranked: number;
  readonly expiresAt: number | null;
  readonly ageMs: number;
  readonly capacity: number | null;
  readonly reserved: number;
  readonly used: number | null;
  readonly idleReserved: number | null;
}

const columns = {
  slot: "id",
  caseId: "case",
  reason: "enum",
  position: "count",
  ranked: "count",
  expiresAt: "time",
  ageMs: "duration",
  capacity: "count",
  reserved: "count",
  used: "count",
  idleReserved: "count",
} as const;

const integer = (n: unknown): n is number => typeof n === "number" && Number.isSafeInteger(n);
const optional = (n: unknown) => n === null || integer(n);

const row: ViewRowSchema<WorkQueueRow> = {
  "~standard": {
    vendor: "telar.std",
    version: 1,
    validate: (input) => {
      if (typeof input === "object" && input !== null) {
        const value: Record<string, unknown> = { ...input };
        const {
          slot,
          caseId,
          reason,
          position,
          ranked,
          expiresAt,
          ageMs,
          capacity,
          reserved,
          used,
          idleReserved,
        } = value;
        if (
          typeof slot === "string" &&
          typeof caseId === "string" &&
          typeof reason === "string" &&
          optional(position) &&
          integer(ranked) &&
          optional(expiresAt) &&
          integer(ageMs) &&
          optional(capacity) &&
          integer(reserved) &&
          optional(used) &&
          optional(idleReserved)
        ) {
          return {
            value: {
              slot,
              caseId,
              reason,
              position,
              ranked,
              expiresAt,
              ageMs,
              capacity,
              reserved,
              used,
              idleReserved,
            },
          };
        }
      }
      return { issues: [{ message: "Invalid slot queue row" }] };
    },
  },
};

const sql = `SELECT slot, case_id AS caseId, reason, position, ranked, expires_at_ms AS expiresAt,
    MAX(0, now_ms - since_ms) AS ageMs, capacity, reserved, used, idle_reserved AS idleReserved
    FROM slot_queue CROSS JOIN clock`;
const common = {
  row,
  columns,
  show: ["slot", "caseId", "reason", "ageMs"],
};
export const workViews: readonly [
  View<WorkQueueRow, NoViewArgs>,
  View<WorkQueueRow, { readonly caseId: ViewArg<string> }>,
] = [
  defineView({
    ...common,
    name: "queue",
    summary: "Show visible slot holders, eligible waiters in priority order and blocked work",
    sql:
      sql +
      " ORDER BY slot, CASE WHEN reason = 'holding' THEN 0 WHEN position IS NOT NULL THEN 1 ELSE 2 END, position, case_id",
    examples: ["telar query queue"],
  }),
  defineView({
    ...common,
    name: "explain-work",
    summary: "Explain slot admission for one visible case",
    args: {
      caseId: {
        description: "Case id",
        completes: "case",
        schema: {
          "~standard": {
            vendor: "telar.std",
            version: 1,
            validate: (v: unknown) =>
              typeof v === "string" && v.trim() !== ""
                ? { value: v }
                : { issues: [{ message: "Expected a case id" }] },
          },
        },
      },
    },
    sql: sql + " WHERE case_id = :caseId ORDER BY slot",
    examples: ["telar query explain-work c1"],
  }),
] as const;
