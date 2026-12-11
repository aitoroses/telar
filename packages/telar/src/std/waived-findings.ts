import {
  defineView,
  type NoViewArgs,
  type View,
  type ViewRowIssue,
  type ViewRowSchema,
} from "../view.js";

export type WaivedFindingScope = "out-of-scope" | "in-scope" | "unclassified";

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
  if (value === "out-of-scope" || value === "in-scope" || value === "unclassified") return value;
  issues.push({
    message: 'expected "out-of-scope", "in-scope", or "unclassified"',
    path: ["scope"],
  });
  return "unclassified";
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
WITH waiver_answers AS (
  SELECT f.seq,
         f.id,
         f.batch_id,
         f.case_id,
         f.payload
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
      OR (
        json_type(f.payload, '$.payload.waiver') = 'text'
        AND LENGTH(TRIM(json_extract(f.payload, '$.payload.waiver'))) > 0
      )
      OR EXISTS (
        SELECT 1 FROM facts wd
        WHERE wd.batch_id = f.batch_id
          AND wd.case_id = f.case_id
          AND wd.kind = 'case-data-recorded'
          AND (
            (
              json_extract(wd.payload, '$.field') = 'waivedRound'
              AND json_type(wd.payload, '$.value') = 'text'
              AND LENGTH(TRIM(json_extract(wd.payload, '$.value'))) > 0
            )
            OR (
              json_extract(wd.payload, '$.field') = 'waiverUsed'
              AND json_type(wd.payload, '$.value') = 'true'
            )
          )
      )
    )
),
waivers AS (
  SELECT w.seq AS waiverSeq,
         w.id AS waiverFact,
         w.batch_id AS batchId,
         w.case_id AS parentCase,
         COALESCE(
           CASE WHEN json_type(w.payload, '$.payload.reason') = 'text' THEN json_extract(w.payload, '$.payload.reason') END,
           CASE WHEN json_type(w.payload, '$.payload.waiver') = 'text' THEN json_extract(w.payload, '$.payload.waiver') END,
           CASE WHEN json_type(w.payload, '$.payload.rationale') = 'text' THEN json_extract(w.payload, '$.payload.rationale') END,
           CASE WHEN json_type(w.payload, '$.payload.why') = 'text' THEN json_extract(w.payload, '$.payload.why') END,
           CASE WHEN json_type(w.payload, '$.payload.note') = 'text' THEN json_extract(w.payload, '$.payload.note') END,
           CASE WHEN json_type(w.payload, '$.payload.decisions[0].why') = 'text' THEN json_extract(w.payload, '$.payload.decisions[0].why') END,
           CASE WHEN json_type(w.payload, '$.payload.decisions[0].decision') = 'text' THEN json_extract(w.payload, '$.payload.decisions[0].decision') END,
           ''
         ) AS reason,
         COALESCE(
           (SELECT json_extract(d.payload, '$.value')
            FROM facts d
            WHERE d.batch_id = w.batch_id
              AND d.case_id = w.case_id
              AND d.kind = 'case-data-recorded'
              AND json_extract(d.payload, '$.field') = 'waivedRound'
              AND json_type(d.payload, '$.value') = 'text'
              AND LENGTH(TRIM(json_extract(d.payload, '$.value'))) > 0
            ORDER BY d.seq DESC LIMIT 1),
           (SELECT json_extract(d.payload, '$.value')
            FROM facts d
            WHERE d.case_id = w.case_id
              AND d.kind = 'case-data-recorded'
              AND json_extract(d.payload, '$.field') = 'round'
              AND d.seq <= w.seq
            ORDER BY d.seq DESC LIMIT 1)
         ) AS targetRound,
         COALESCE(
           (SELECT MAX(prev.seq)
            FROM waiver_answers prev
            WHERE prev.case_id = w.case_id
              AND prev.seq < w.seq),
           0
         ) AS prevWaiverSeq
  FROM waiver_answers w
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
              AND json_type(d.payload, '$.value') = 'array'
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
           NULLIF(
             TRIM(
               CASE
                 WHEN je.type = 'object' THEN
                   CASE
                     WHEN json_type(je.value, '$.title') = 'text' THEN json_extract(je.value, '$.title')
                     ELSE CAST(je.value AS TEXT)
                   END
                 WHEN je.type = 'text' THEN je.value
                 ELSE CAST(je.value AS TEXT)
               END
             ),
             ''
           ),
           '(untitled finding)'
         ) AS title,
         COALESCE(
           CASE
             WHEN je.type = 'object' THEN
               CASE
                 WHEN json_type(je.value, '$.detail') = 'text' THEN json_extract(je.value, '$.detail')
               END
           END,
           ''
         ) AS detail,
         c.reason AS reason,
         CAST(je.key AS INTEGER) AS idx
  FROM children c, json_each(c.findingsJson) je
  WHERE c.findingsJson IS NOT NULL
),
counted AS (
  SELECT i.*,
         (SELECT COUNT(*) FROM items x WHERE x.waiverFact = i.waiverFact) AS waiverCount,
         LOWER(i.title || ' ' || i.detail) AS findingText,
         LOWER(i.reason) AS waiverText
  FROM items i
),
signals AS (
  SELECT c.*,
         (c.findingText LIKE '%out of scope%'
           OR c.findingText LIKE '%out-of-scope%'
           OR c.findingText LIKE '%out_of_scope%'
           OR c.findingText LIKE '%outside scope%'
           OR c.findingText LIKE '%outside the scope%'
           OR c.findingText LIKE '%beyond scope%'
           OR c.findingText LIKE '%not in scope%') AS findingOos,
         (' ' || REPLACE(REPLACE(c.findingText, 'not in scope', ''), '(', ' ') LIKE '% in scope%'
           OR c.findingText LIKE '%in-scope%'
           OR c.findingText LIKE '%in_scope%'
           OR c.findingText LIKE '%within scope%') AS findingIns,
         (c.waiverText LIKE '%out of scope%'
           OR c.waiverText LIKE '%out-of-scope%'
           OR c.waiverText LIKE '%out_of_scope%'
           OR c.waiverText LIKE '%outside scope%'
           OR c.waiverText LIKE '%outside the scope%'
           OR c.waiverText LIKE '%beyond scope%'
           OR c.waiverText LIKE '%not in scope%') AS waiverOos,
         (' ' || REPLACE(REPLACE(c.waiverText, 'not in scope', ''), '(', ' ') LIKE '% in scope%'
           OR c.waiverText LIKE '%in-scope%'
           OR c.waiverText LIKE '%in_scope%'
           OR c.waiverText LIKE '%within scope%') AS waiverIns
  FROM counted c
)
SELECT "case",
       child,
       waiverFact,
       title,
       CASE
         WHEN findingOos AND NOT findingIns THEN 'out-of-scope'
         WHEN findingIns AND NOT findingOos THEN 'in-scope'
         WHEN findingOos AND findingIns THEN 'unclassified'
         WHEN waiverCount = 1 AND waiverOos AND NOT waiverIns THEN 'out-of-scope'
         WHEN waiverCount = 1 AND waiverIns AND NOT waiverOos THEN 'in-scope'
         ELSE 'unclassified'
       END AS scope,
       reason,
       detail
FROM signals
ORDER BY waiverSeq, child, idx
`;

/** Child findings present on a waived round, classified per finding as out-of-scope, in-scope, or unclassified. */
export const waivedFindings: View<WaivedFindingRow, NoViewArgs> = defineView({
  name: "waived-findings",
  summary:
    "Waived child findings classified per finding as out-of-scope, in-scope, or unclassified",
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
