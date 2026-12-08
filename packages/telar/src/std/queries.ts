import { defineQuery, type Query, type QueryRowIssue, type QueryRowSchema } from "../query.js";
import type { CasePhase } from "../scenario/types.js";

export interface CasesRow {
  readonly case: string;
  readonly protocol: string;
  readonly state: string;
  readonly phase: CasePhase;
  readonly parent: string | null;
  readonly enteredAt: number;
  readonly timeInStateMs: number;
  readonly waitingOn: readonly string[];
}

type Rec = Readonly<Record<string, unknown>>;

const isRec = (value: unknown): value is Rec =>
  typeof value === "object" && value !== null && !Array.isArray(value);

function nonEmpty(row: Rec, key: string, issues: QueryRowIssue[]): string {
  const value = row[key];
  if (typeof value === "string" && value.length > 0) return value;
  issues.push({ message: "expected a non-empty string", path: [key] });
  return "";
}

function int(row: Rec, key: string, min: number | undefined, issues: QueryRowIssue[]): number {
  const value = row[key];
  if (
    typeof value === "number" &&
    Number.isSafeInteger(value) &&
    (min === undefined || value >= min)
  ) {
    return value;
  }
  const bound = min === undefined ? "" : ` >= ${String(min)}`;
  issues.push({ message: `expected an integer${bound}`, path: [key] });
  return 0;
}

function phase(row: Rec, issues: QueryRowIssue[]): CasePhase {
  switch (row["phase"]) {
    case "open":
    case "final-pending-effects":
    case "closed":
    case "cancelled":
      return row["phase"];
    default:
      issues.push({ message: "expected a case phase", path: ["phase"] });
      return "open";
  }
}

function roles(row: Rec, issues: QueryRowIssue[]): readonly string[] {
  const raw = row["waitingOn"];
  const parsed: unknown = typeof raw === "string" ? JSON.parse(raw) : raw;
  if (
    Array.isArray(parsed) &&
    parsed.every((role) => typeof role === "string" && role.length > 0)
  ) {
    return parsed.filter((role): role is string => typeof role === "string");
  }
  issues.push({ message: "expected a JSON array of role names", path: ["waitingOn"] });
  return [];
}

const schema = <Row>(decode: (row: Rec, issues: QueryRowIssue[]) => Row): QueryRowSchema<Row> => ({
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (value) => {
      if (!isRec(value)) return { issues: [{ message: "expected an object" }] };
      const issues: QueryRowIssue[] = [];
      const row = decode(value, issues);
      return issues.length > 0 ? { issues } : { value: row };
    },
  },
});

/** Decodes one row of `cases`: `waitingOn` arrives as JSON text. */
export const CasesRow: QueryRowSchema<CasesRow> = schema((row, issues) => {
  const parent = row["parent"];
  if (parent !== null && (typeof parent !== "string" || parent.length === 0)) {
    issues.push({ message: "expected null or a case id", path: ["parent"] });
  }
  return {
    case: nonEmpty(row, "case", issues),
    protocol: nonEmpty(row, "protocol", issues),
    state: nonEmpty(row, "state", issues),
    phase: phase(row, issues),
    parent: typeof parent === "string" ? parent : null,
    enteredAt: int(row, "enteredAt", undefined, issues),
    timeInStateMs: int(row, "timeInStateMs", 0, issues),
    waitingOn: roles(row, issues),
  };
});

const CASES_SQL = `
WITH spans AS (
  SELECT o.case_id,
    (SELECT x.at_ms FROM facts x
     WHERE x.case_id = o.case_id AND x.kind IN ('case-opened', 'step-taken')
     ORDER BY x.seq DESC LIMIT 1) AS entered,
    (SELECT x.at_ms FROM facts x
     WHERE x.case_id = o.case_id AND x.kind IN ('case-closed', 'case-cancelled')
     ORDER BY x.seq DESC LIMIT 1) AS ended
  FROM facts o WHERE o.kind = 'case-opened'
)
SELECT c.id AS "case", c.protocol, c.state, c.phase, c.parent,
  s.entered AS enteredAt,
  MAX(0, CASE WHEN c.phase IN ('closed', 'cancelled') THEN COALESCE(s.ended, s.entered)
              ELSE (SELECT now_ms FROM clock) END - s.entered) AS timeInStateMs,
  (SELECT json_group_array(role) FROM (
     SELECT DISTINCT d.role FROM debts d WHERE d.case_id = c.id AND d.waiting ORDER BY d.role
   )) AS waitingOn
FROM cases c JOIN spans s ON s.case_id = c.id
ORDER BY c.id
`;

/** Every case on the trail with its state, phase, time in state and the roles it waits on. */
export const cases: Query<CasesRow> = defineQuery({ name: "cases", sql: CASES_SQL, row: CasesRow });
