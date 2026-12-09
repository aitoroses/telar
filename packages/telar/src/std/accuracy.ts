import {
  defineView,
  type NoViewArgs,
  type View,
  type ViewRowIssue,
  type ViewRowSchema,
} from "../view.js";

export interface JudgmentAccuracyRow {
  readonly question: string;
  readonly questionVersion: string;
  readonly rung: number;
  readonly labelled: number;
  readonly correct: number;
  readonly unlabelled: number;
  readonly accuracy: number | null;
}

type Rec = Readonly<Record<string, unknown>>;

const COLUMNS = new Set([
  "question",
  "questionVersion",
  "rung",
  "labelled",
  "correct",
  "unlabelled",
  "accuracy",
]);

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function nonEmpty(row: Rec, key: string, issues: ViewRowIssue[]): string {
  const value = row[key];
  if (typeof value === "string" && value.length > 0) return value;
  issues.push({ message: "expected a non-empty string", path: [key] });
  return "";
}

function count(row: Rec, key: string, issues: ViewRowIssue[]): number {
  const value = row[key];
  if (typeof value === "number" && Number.isSafeInteger(value) && value >= 0) return value;
  issues.push({ message: "expected a count", path: [key] });
  return 0;
}

function ratio(row: Rec, issues: ViewRowIssue[]): number | null {
  const value = row["accuracy"];
  if (value === null || (typeof value === "number" && value >= 0 && value <= 1)) return value;
  issues.push({ message: "expected null or a number from 0 to 1", path: ["accuracy"] });
  return null;
}

const rowSchema: ViewRowSchema<JudgmentAccuracyRow> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (value) => {
      if (!isRec(value)) return { issues: [{ message: "expected an object" }] };
      const issues: ViewRowIssue[] = Object.keys(value)
        .filter((key) => !COLUMNS.has(key))
        .map((key) => ({ message: "unexpected column", path: [key] }));
      const row: JudgmentAccuracyRow = {
        question: nonEmpty(value, "question", issues),
        questionVersion: nonEmpty(value, "questionVersion", issues),
        rung: count(value, "rung", issues),
        labelled: count(value, "labelled", issues),
        correct: count(value, "correct", issues),
        unlabelled: count(value, "unlabelled", issues),
        accuracy: ratio(value, issues),
      };
      return issues.length > 0 ? { issues } : { value: row };
    },
  },
};

const SQL = `
WITH answers AS (
  SELECT f.case_id AS judgment,
         json_extract(f.payload, '$.value.question') AS question,
         json_extract(f.payload, '$.value.questionVersion') AS questionVersion,
         json_extract(f.payload, '$.value.rung') AS rung,
         json_extract(f.payload, '$.value.option') AS option,
         json_extract(f.payload, '$.value.probability') AS probability
  FROM facts f
  WHERE f.kind = 'case-data-recorded'
    AND json_extract(f.payload, '$.field') = 'answers'
    AND json_extract(f.payload, '$.mode') = 'append'
    AND json_extract(f.payload, '$.value.probability') IS NOT NULL
),
predictions AS (
  SELECT a.* FROM answers a
  WHERE a.probability >= (
    SELECT json_extract(c.payload, '$.args.params.thresholds[' || a.rung || ']')
    FROM facts c
    WHERE c.kind = 'check-observed' AND c.case_id = a.judgment
      AND json_extract(c.payload, '$.check') = a.question || '.policy'
    LIMIT 1
  )
),
overrides AS (
  SELECT json_extract(o.payload, '$.data.judgment') AS judgment,
         json_extract(o.payload, '$.protocol') AS protocol,
         closed.seq AS closedSeq,
         (SELECT json_extract(d.payload, '$.value') FROM facts d
          WHERE d.case_id = o.case_id AND d.kind = 'case-data-recorded'
            AND json_extract(d.payload, '$.field') = 'option'
          ORDER BY d.seq DESC LIMIT 1) AS truth
  FROM facts o
  JOIN facts closed ON closed.case_id = o.case_id AND closed.kind = 'case-closed'
  WHERE o.kind = 'case-opened' AND json_extract(o.payload, '$.data.judgment') IS NOT NULL
),
latest AS (
  SELECT o.judgment, o.protocol, o.truth FROM overrides o
  WHERE o.closedSeq = (
    SELECT MAX(x.closedSeq) FROM overrides x
    WHERE x.judgment = o.judgment AND x.protocol = o.protocol
  )
),
labelled AS (
  SELECT p.question, p.questionVersion, p.rung, p.option, l.truth
  FROM predictions p
  LEFT JOIN latest l ON l.judgment = p.judgment AND l.protocol = p.question || '-override'
)
SELECT question, questionVersion, rung,
       SUM(truth IS NOT NULL) AS labelled,
       SUM(truth IS NOT NULL AND truth = option) AS correct,
       SUM(truth IS NULL) AS unlabelled,
       CASE WHEN SUM(truth IS NOT NULL) = 0 THEN NULL
            ELSE 1.0 * SUM(truth IS NOT NULL AND truth = option) / SUM(truth IS NOT NULL) END
         AS accuracy
FROM labelled
GROUP BY question, questionVersion, rung
ORDER BY question, questionVersion, rung
`;

/** Per question, version and rung: how many confident answers a later override labelled, and how many it confirmed. */
export const judgmentAccuracy: View<JudgmentAccuracyRow, NoViewArgs> = defineView({
  name: "judgment-accuracy",
  summary: "Confirmed accuracy of confident judgment answers by question, version and rung",
  sql: SQL,
  row: rowSchema,
  columns: {
    question: "id",
    questionVersion: "enum",
    rung: "count",
    labelled: "count",
    correct: "count",
    unlabelled: "count",
    accuracy: "ratio",
  },
  show: ["question", "rung", "labelled", "accuracy"],
  empty: "no confident judgment answers recorded yet",
  next: ["telar cases --all"],
  examples: [
    "telar query judgment-accuracy",
    "telar query judgment-accuracy --fields question,questionVersion,rung,labelled,correct,unlabelled,accuracy",
  ],
});
