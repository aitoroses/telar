import {
  defineQuery,
  type Query,
  type QueryArg,
  type QueryRowIssue,
  type QueryRowSchema,
} from "../query.js";
import type { StandardSchema } from "../standard-schema.js";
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

export interface CaseStoryRow {
  readonly seq: number;
  readonly id: string;
  readonly when: number;
  readonly kind: string;
  readonly who: string;
  readonly what: string;
  readonly why: string;
}

export interface CaseSpendRow {
  readonly share: "case" | "descendants" | "unattributed";
  readonly role: string;
  readonly seat: string;
  readonly turns: number;
  readonly usd: number;
}

type Rec = Readonly<Record<string, unknown>>;

const isRec = (value: unknown): value is Rec =>
  typeof value === "object" && value !== null && !Array.isArray(value);

const text = (value: unknown): string =>
  typeof value === "string"
    ? value
    : typeof value === "number" || typeof value === "boolean"
      ? String(value)
      : "";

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

function usd(row: Rec, issues: QueryRowIssue[]): number {
  const value = row["usd"];
  if (typeof value === "number" && Number.isFinite(value) && value >= 0) return value;
  issues.push({ message: "expected a finite number >= 0", path: ["usd"] });
  return 0;
}

function share(row: Rec, issues: QueryRowIssue[]): CaseSpendRow["share"] {
  switch (row["share"]) {
    case "case":
    case "descendants":
    case "unattributed":
      return row["share"];
    default:
      issues.push({ message: "expected case, descendants or unattributed", path: ["share"] });
      return "case";
  }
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

type Parts = readonly [who: string, what: string, why: string];

interface Fact {
  readonly kind: string;
  readonly source: string;
  readonly method: string;
  readonly payload: Rec;
  readonly seatRole: string | null;
}

const seatWho = (fact: Fact, seat: unknown): string =>
  fact.seatRole === null ? text(seat) : `${fact.seatRole} (${text(seat)})`;

function bindingText(binding: unknown): string {
  const b = isRec(binding) ? binding : {};
  switch (b["kind"]) {
    case "case":
      return `case ${text(b["case_id"])}`;
    case "field":
      return `${text(b["field"])}=${text(b["value"])}`;
    case "ancestor":
      return `under ${text(b["protocol"])} ${text(b["case_id"])}`;
    default:
      return "all";
  }
}

function openWhy(origin: unknown, method: string): string {
  const o = isRec(origin) ? origin : {};
  switch (o["kind"]) {
    case "child-effect":
      return `step ${text(o["parent_step"])} on ${text(o["parent_case_id"])}`;
    case "ack-missed":
      return `ack missed on ${text(o["message"])} (attempt ${text(o["attempt"])})`;
    case "source":
      return `source ${text(o["instance"])} key ${text(o["key"])}`;
    default:
      return `external (${method})`;
  }
}

function caseParts(f: Fact, p: Rec): Parts | undefined {
  const { source: src, method: meth } = f;
  switch (f.kind) {
    case "case-opened": {
      const opened = `opened ${text(p["protocol"])} ${text(p["case_id"])}`;
      const what = typeof p["parent"] === "string" ? `${opened} under ${p["parent"]}` : opened;
      return [src, what, openWhy(p["origin"], meth)];
    }
    case "step-taken":
      return [
        src,
        `step ${text(p["step"])}: ${text(p["from"])} -> ${text(p["to"])} (visit ${text(p["visit"])})`,
        meth,
      ];
    case "case-closed":
      return [src, `closed in state ${text(p["state"])}`, meth];
    case "case-cancelled":
      return [src, "cancelled case", text(p["reason"])];
    case "child-ended":
      return [
        src,
        `child ${text(p["child_case_id"])} (${text(p["protocol"])}) ${text(p["outcome"])}`,
        meth,
      ];
    case "case-data-recorded":
      return [
        src,
        `${p["mode"] === "append" ? "appended" : "set"} data field ${text(p["field"])}`,
        meth,
      ];
    default:
      return undefined;
  }
}

function heldBy(holder: Rec): string {
  return Object.keys(holder)
    .toSorted()
    .map((key) => `${key}=${text(holder[key])}`)
    .join(", ");
}

function seatParts(f: Fact, p: Rec): Parts | undefined {
  const meth = f.method;
  switch (f.kind) {
    case "seat-bound": {
      const [seat, role] = [text(p["seat_id"]), text(p["role"])];
      const holder = isRec(p["holder"]) ? p["holder"] : {};
      const what =
        Object.keys(holder).length === 0
          ? `bound seat ${seat} as ${role} (${bindingText(p["binding"])})`
          : `seat ${seat} held by ${heldBy(holder)}`;
      return [`${role} (${seat})`, what, meth];
    }
    case "answer-recorded":
      return [`${text(p["role"])} (${text(p["seat_id"])})`, `answered ${text(p["shape"])}`, meth];
    case "authorization-recorded": {
      const what =
        typeof p["on_behalf_of"] === "string"
          ? `authorized ${text(p["class"])} on behalf of ${p["on_behalf_of"]}`
          : `authorized ${text(p["class"])}`;
      return [`${text(p["by_role"])} (${text(p["by_seat"])})`, what, meth];
    }
    case "bound-limit-reached":
      return [
        text(p["owner_role"]),
        `bound limit ${text(p["limit"])} reached on step ${text(p["step"])}`,
        meth,
      ];
    case "bound-resolved":
      return [
        f.source,
        `resolved bound on step ${text(p["step"])}: ${text(p["resolution"])}`,
        text(p["note"]),
      ];
    default:
      return undefined;
  }
}

function messageParts(f: Fact, p: Rec): Parts | undefined {
  const { source: src, method: meth } = f;
  const attempt = `(attempt ${text(p["attempt"])})`;
  switch (f.kind) {
    case "message-recorded": {
      const origin = isRec(p["origin"]) ? p["origin"] : {};
      const fromRole = typeof p["from_role"] === "string" ? p["from_role"] : undefined;
      const direct = origin["kind"] === "direct-seat";
      const who = direct
        ? fromRole === undefined
          ? seatWho(f, origin["from_seat"])
          : `${fromRole} (${text(origin["from_seat"])})`
        : (fromRole ?? src);
      const why = direct ? `direct message (${meth})` : `effect of step ${text(origin["step"])}`;
      return [who, `sent ${text(p["message_kind"])} to ${text(p["to_role"])}`, why];
    }
    case "message-delivered":
      return [seatWho(f, p["seat_id"]), `delivered ${text(p["message"])} ${attempt}`, meth];
    case "message-withheld":
      return [
        seatWho(f, p["seat_id"]),
        `withheld ${text(p["message"])} ${attempt}`,
        text(p["reason"]),
      ];
    case "message-read":
      return [seatWho(f, p["seat_id"]), `read ${text(p["message"])}`, meth];
    case "message-acked":
      return [`${text(p["role"])} (${text(p["seat_id"])})`, `acked ${text(p["message"])}`, meth];
    case "ack-missed":
      return [src, `ack missed on ${text(p["message"])} ${attempt}: ${text(p["action"])}`, meth];
    case "ack-miss-open-refused":
      return [src, `ack-miss open refused on ${text(p["message"])} ${attempt}`, text(p["code"])];
    default:
      return undefined;
  }
}

function worldParts(f: Fact, p: Rec): Parts | undefined {
  const { source: src, method: meth } = f;
  switch (f.kind) {
    case "check-observed": {
      const method = isRec(p["method"]) ? p["method"] : undefined;
      const who = method?.["kind"] === "computed" ? text(method["evaluator"]) : src;
      const why = typeof p["hint"] === "string" ? p["hint"] : meth;
      return [who, `check ${text(p["check"])} ${p["ok"] === true ? "passed" : "failed"}`, why];
    }
    case "action-requested":
      return [src, `requested action ${text(p["action"])}`, `effect of step ${text(p["step"])}`];
    case "action-completed": {
      const verdict = p["ok"] === true ? "succeeded" : "failed";
      const why = typeof p["code"] === "string" ? p["code"] : meth;
      return [src, `action ${text(p["action"])} ${verdict} (request ${text(p["request"])})`, why];
    }
    default:
      return undefined;
  }
}

function describe(f: Fact): Parts {
  const p = f.payload;
  return (
    caseParts(f, p) ??
    seatParts(f, p) ??
    messageParts(f, p) ??
    worldParts(f, p) ?? [f.source, f.kind, f.method]
  );
}

/** Decodes one row of `case-story`: composes who, what and why from the fact's kind, provenance and payload. */
export const CaseStoryRow: QueryRowSchema<CaseStoryRow> = schema((row, issues) => {
  const raw = row["payload"];
  const payload: unknown = typeof raw === "string" ? JSON.parse(raw) : raw;
  if (!isRec(payload)) issues.push({ message: "expected a JSON object", path: ["payload"] });
  const seatRole = row["seatRole"];
  const fact: Fact = {
    kind: nonEmpty(row, "kind", issues),
    source: nonEmpty(row, "source", issues),
    method: nonEmpty(row, "method", issues),
    payload: isRec(payload) ? payload : {},
    seatRole: typeof seatRole === "string" ? seatRole : null,
  };
  const [who, what, why] = describe(fact);
  return {
    seq: int(row, "seq", 1, issues),
    id: nonEmpty(row, "id", issues),
    when: int(row, "when", undefined, issues),
    kind: fact.kind,
    who,
    what,
    why,
  };
});

const CASE_ID = /^c-[0-9]{6,}$/;

const caseId: StandardSchema<string> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (value) =>
      typeof value === "string" && CASE_ID.test(value)
        ? { value }
        : { issues: [{ message: "expected a case id such as c-000001" }] },
  },
};

const CASE_STORY_SQL = `
SELECT f.seq, f.id, f.at_ms AS "when", f.kind, f.source, f.method, f.payload,
  (SELECT json_extract(b.payload, '$.role') FROM facts b
   WHERE b.kind = 'seat-bound'
     AND json_extract(b.payload, '$.seat_id') =
         COALESCE(json_extract(f.payload, '$.seat_id'), json_extract(f.payload, '$.origin.from_seat'))
   ORDER BY b.seq LIMIT 1) AS seatRole
FROM facts f
WHERE f.case_id = :case
ORDER BY f.seq
`;

/** One case's facts in append order, each told as who did what and why. */
export const caseStory: Query<CaseStoryRow, { readonly case: QueryArg<string> }> = defineQuery({
  name: "case-story",
  args: { case: { schema: caseId, description: "a case id, such as c-000001" } },
  sql: CASE_STORY_SQL,
  row: CaseStoryRow,
});

/** Decodes one row of `case-spend`. */
export const CaseSpendRow: QueryRowSchema<CaseSpendRow> = schema((row, issues) => ({
  share: share(row, issues),
  role: nonEmpty(row, "role", issues),
  seat: nonEmpty(row, "seat", issues),
  turns: int(row, "turns", 1, issues),
  usd: usd(row, issues),
}));

const UNIX_MS = (at: string) =>
  `CAST(ROUND((julianday(json_extract(w.payload, '$.${at}')) - 2440587.5) * 86400000) AS INTEGER)`;

const CASE_SPEND_SQL = `
WITH RECURSIVE lineage(case_id) AS (
  SELECT :case
  UNION
  SELECT o.case_id FROM facts o JOIN lineage l ON json_extract(o.payload, '$.parent') = l.case_id
  WHERE o.kind = 'case-opened'
),
turns AS (
  SELECT w.id AS turn, json_extract(w.payload, '$.seat_id') AS seat,
    COALESCE(json_extract(w.payload, '$.evidence.readings.usd'),
      json_extract(w.payload, '$.readings.usd'), 0) AS usd,
    ${UNIX_MS("started_at")} AS from_ms,
    ${UNIX_MS("ended_at")} + 60000 AS to_ms
  FROM facts w WHERE w.kind = 'work-recorded'
),
answered AS (
  SELECT DISTINCT t.turn, a.case_id FROM turns t JOIN facts a
    ON a.kind = 'answer-recorded' AND json_extract(a.payload, '$.seat_id') = t.seat
   AND a.at_ms BETWEEN t.from_ms AND t.to_ms
),
split AS (
  SELECT a.turn, a.case_id, t.seat, 1.0 * t.usd / COUNT(*) OVER (PARTITION BY a.turn) AS usd
  FROM answered a JOIN turns t ON t.turn = a.turn
),
seats AS (
  SELECT DISTINCT json_extract(a.payload, '$.seat_id') AS seat
  FROM facts a JOIN lineage l ON l.case_id = a.case_id WHERE a.kind = 'answer-recorded'
),
spent AS (
  SELECT CASE WHEN s.case_id = :case THEN 'case' ELSE 'descendants' END AS share,
    s.seat, s.turn, s.usd
  FROM split s JOIN lineage l ON l.case_id = s.case_id
  UNION ALL
  SELECT 'unattributed', t.seat, t.turn, t.usd FROM turns t JOIN seats z ON z.seat = t.seat
  WHERE NOT EXISTS (SELECT 1 FROM answered a WHERE a.turn = t.turn)
)
SELECT p.share,
  (SELECT json_extract(b.payload, '$.role') FROM facts b
   WHERE b.kind = 'seat-bound' AND json_extract(b.payload, '$.seat_id') = p.seat
   ORDER BY b.seq LIMIT 1) AS role,
  p.seat, COUNT(DISTINCT p.turn) AS turns, SUM(p.usd) AS usd
FROM spent p
GROUP BY p.share, p.seat
ORDER BY CASE p.share WHEN 'case' THEN 0 WHEN 'descendants' THEN 1 ELSE 2 END, role, p.seat
`;

/**
 * Spend on one case and its descendants by share, role and seat, from `work-recorded` turns.
 * A turn counts for the cases its seat answered between its start and 60 s after its end,
 * split evenly across them. Every seat that answered in the lineage, at any time, has its turns
 * that answered nothing reported as `unattributed`.
 */
export const caseSpend: Query<CaseSpendRow, { readonly case: QueryArg<string> }> = defineQuery({
  name: "case-spend",
  args: { case: { schema: caseId, description: "a case id, such as c-000001" } },
  sql: CASE_SPEND_SQL,
  row: CaseSpendRow,
});
