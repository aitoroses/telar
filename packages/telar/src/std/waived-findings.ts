import {
  defineView,
  type NoViewArgs,
  type View,
  type ViewRowIssue,
  type ViewRowSchema,
} from "../view.js";

export type WaivedFindingScope = "out-of-scope" | "in-scope";

export interface WaivedFindingRow {
  readonly case: string;
  readonly child: string;
  readonly waiverFact: string;
  readonly title: string;
  readonly scope: WaivedFindingScope;
  readonly reason: string;
  readonly detail: string;
}

type Rec = Readonly<Record<string, unknown>>;

const COLUMNS = new Set(["case", "child", "waiverFact", "title", "scope", "reason", "detail"]);

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function nonEmpty(row: Rec, key: string, issues: ViewRowIssue[]): string {
  const value = row[key];
  if (typeof value === "string" && value.length > 0) return value;
  issues.push({ message: "expected a non-empty string", path: [key] });
  return "";
}

function text(row: Rec, key: string, issues: ViewRowIssue[]): string {
  const value = row[key];
  if (typeof value === "string") return value;
  issues.push({ message: "expected a string", path: [key] });
  return "";
}

function scopeValue(row: Rec, issues: ViewRowIssue[]): WaivedFindingScope {
  const value = row["scope"];
  if (value === "out-of-scope" || value === "in-scope") return value;
  issues.push({ message: 'expected "out-of-scope" or "in-scope"', path: ["scope"] });
  return "in-scope";
}

const rowSchema: ViewRowSchema<WaivedFindingRow> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (value) => {
      if (!isRec(value)) return { issues: [{ message: "expected an object" }] };
      const issues: ViewRowIssue[] = Object.keys(value)
        .filter((key) => !COLUMNS.has(key))
        .map((key) => ({ message: "unexpected column", path: [key] }));
      const row: WaivedFindingRow = {
        case: nonEmpty(value, "case", issues),
        child: nonEmpty(value, "child", issues),
        waiverFact: nonEmpty(value, "waiverFact", issues),
        title: nonEmpty(value, "title", issues),
        scope: scopeValue(value, issues),
        reason: text(value, "reason", issues),
        detail: text(value, "detail", issues),
      };
      return issues.length > 0 ? { issues } : { value: row };
    },
  },
};

const SQL = `
WITH waivers AS (
  SELECT f.seq AS waiverSeq,
         f.id AS waiverFact,
         f.batch_id AS batchId,
         f.case_id AS parentCase,
         COALESCE(
           CASE WHEN json_type(f.payload, '$.payload.reason') = 'text' THEN json_extract(f.payload, '$.payload.reason') END,
           CASE WHEN json_type(f.payload, '$.payload.waiver') = 'text' THEN json_extract(f.payload, '$.payload.waiver') END,
           CASE WHEN json_type(f.payload, '$.payload.rationale') = 'text' THEN json_extract(f.payload, '$.payload.rationale') END,
           CASE WHEN json_type(f.payload, '$.payload.why') = 'text' THEN json_extract(f.payload, '$.payload.why') END,
           CASE WHEN json_type(f.payload, '$.payload.note') = 'text' THEN json_extract(f.payload, '$.payload.note') END,
           CASE WHEN json_type(f.payload, '$.payload.decisions[0].why') = 'text' THEN json_extract(f.payload, '$.payload.decisions[0].why') END,
           CASE WHEN json_type(f.payload, '$.payload.decisions[0].decision') = 'text' THEN json_extract(f.payload, '$.payload.decisions[0].decision') END,
           ''
         ) AS reason,
         COALESCE(
           (SELECT json_extract(d.payload, '$.value')
            FROM facts d
            WHERE d.batch_id = f.batch_id
              AND d.case_id = f.case_id
              AND d.kind = 'case-data-recorded'
              AND json_extract(d.payload, '$.field') = 'waivedRound'
            ORDER BY d.seq DESC LIMIT 1),
           (SELECT json_extract(d.payload, '$.value')
            FROM facts d
            WHERE d.case_id = f.case_id
              AND d.kind = 'case-data-recorded'
              AND json_extract(d.payload, '$.field') = 'round'
              AND d.seq <= f.seq
            ORDER BY d.seq DESC LIMIT 1)
         ) AS targetRound,
         COALESCE(
           (SELECT MAX(prev.seq)
            FROM facts prev
            WHERE prev.case_id = f.case_id
              AND prev.kind = 'answer-recorded'
              AND prev.seq < f.seq
              AND (
                LOWER(COALESCE(json_extract(prev.payload, '$.payload._tag'), json_extract(prev.payload, '$.payload.kind'), '')) LIKE '%waiv%'
                OR EXISTS (
                  SELECT 1 FROM facts pst
                  WHERE pst.batch_id = prev.batch_id
                    AND pst.case_id = prev.case_id
                    AND pst.kind = 'step-taken'
                    AND LOWER(COALESCE(json_extract(pst.payload, '$.step'), '')) LIKE '%waiv%'
                )
              )),
           0
         ) AS prevWaiverSeq
  FROM facts f
  WHERE f.kind = 'answer-recorded'
    AND f.case_id IS NOT NULL
    AND (
      LOWER(COALESCE(json_extract(f.payload, '$.payload._tag'), json_extract(f.payload, '$.payload.kind'), '')) LIKE '%waiv%'
      OR EXISTS (
        SELECT 1 FROM facts st
        WHERE st.batch_id = f.batch_id
          AND st.case_id = f.case_id
          AND st.kind = 'step-taken'
          AND LOWER(COALESCE(json_extract(st.payload, '$.step'), '')) LIKE '%waiv%'
      )
    )
),
children AS (
  SELECT w.waiverSeq,
         w.waiverFact,
         w.parentCase,
         w.reason,
         o.case_id AS childCase,
         COALESCE(
           (SELECT json_extract(d.payload, '$.value')
            FROM facts d
            WHERE d.case_id = o.case_id
              AND d.kind = 'case-data-recorded'
              AND json_extract(d.payload, '$.field') = 'findings'
              AND d.seq < w.waiverSeq
            ORDER BY d.seq DESC LIMIT 1),
           (SELECT json_extract(a.payload, '$.payload.findings')
            FROM facts a
            WHERE a.case_id = o.case_id
              AND a.kind = 'answer-recorded'
              AND a.seq < w.waiverSeq
              AND json_type(a.payload, '$.payload.findings') = 'array'
            ORDER BY a.seq DESC LIMIT 1)
         ) AS findingsJson
  FROM waivers w
  JOIN facts o
    ON o.kind = 'case-opened'
   AND json_extract(o.payload, '$.parent') = w.parentCase
   AND o.seq < w.waiverSeq
   AND o.seq > w.prevWaiverSeq
  WHERE w.targetRound IS NULL
     OR json_extract(o.payload, '$.data.round') IS NULL
     OR json_extract(o.payload, '$.data.round') = w.targetRound
),
items AS (
  SELECT c.waiverSeq,
         c.waiverFact,
         c.parentCase AS "case",
         c.childCase AS child,
         COALESCE(
           CASE WHEN json_type(je.value, '$.title') = 'text' THEN json_extract(je.value, '$.title') END,
           CASE WHEN json_type(je.value) = 'text' THEN je.value END,
           CAST(je.value AS TEXT)
         ) AS title,
         COALESCE(
           CASE WHEN json_type(je.value, '$.detail') = 'text' THEN json_extract(je.value, '$.detail') END,
           ''
         ) AS detail,
         c.reason AS reason,
         CAST(je.key AS INTEGER) AS idx
  FROM children c, json_each(c.findingsJson) je
  WHERE json_type(c.findingsJson) = 'array'
)
SELECT "case",
       child,
       waiverFact,
       title,
       CASE
         WHEN LOWER(reason || ' ' || title || ' ' || detail) LIKE '%out of scope%'
           OR LOWER(reason || ' ' || title || ' ' || detail) LIKE '%out-of-scope%'
           OR LOWER(reason || ' ' || title || ' ' || detail) LIKE '%out_of_scope%'
           OR LOWER(reason || ' ' || title || ' ' || detail) LIKE '%outside scope%'
           OR LOWER(reason || ' ' || title || ' ' || detail) LIKE '%outside the scope%'
           OR LOWER(reason || ' ' || title || ' ' || detail) LIKE '%beyond scope%'
           OR LOWER(reason || ' ' || title || ' ' || detail) LIKE '%not in scope%'
         THEN 'out-of-scope'
         ELSE 'in-scope'
       END AS scope,
       reason,
       detail
FROM items
ORDER BY waiverSeq, child, idx
`;

/** Child findings present on a waived round, classified by whether the waiver rationale or finding marks them out of scope. */
export const waivedFindings: View<WaivedFindingRow, NoViewArgs> = defineView({
  name: "waived-findings",
  summary: "Waived child findings and whether each waiver or finding marks them out of scope",
  sql: SQL,
  row: rowSchema,
  columns: {
    case: "case",
    child: "case",
    waiverFact: "fact",
    title: "title",
    scope: "enum",
    reason: "text",
    detail: "text",
  },
  show: ["case", "title", "scope", "waiverFact"],
  match: ["title", "reason", "detail"],
  empty: "no waived findings recorded yet",
  next: ["telar cases --all"],
  examples: [
    "telar query waived-findings",
    "telar query waived-findings --fields case,child,title,scope,reason",
  ],
});
