export type QueryRowIssuePath = readonly (PropertyKey | { readonly key: PropertyKey })[];

export interface QueryRowIssue {
  readonly message: string;
  readonly path?: QueryRowIssuePath | undefined;
}

export type QueryRowResult<Row> =
  | { readonly value: Row; readonly issues?: undefined }
  | { readonly issues: readonly QueryRowIssue[] };

/** A Standard Schema (v1) for one row. An Effect schema becomes one through `Schema.toStandardSchemaV1`. */
export interface QueryRowSchema<Row> {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (value: unknown) => QueryRowResult<Row> | PromiseLike<QueryRowResult<Row>>;
  };
}

export interface Query<Row = unknown> {
  readonly name: string;
  readonly sql: string;
  readonly row: QueryRowSchema<Row>;
}

export class QueryError extends Error {
  override readonly name: string = "QueryError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const QUERY_NAME = /^[a-z][a-z0-9-]*$/;
const RESERVED_STD_QUERIES = new Set(["cases", "case-story"]);

export function defineQuery<Row>(query: Query<Row>): Query<Row> {
  if (!QUERY_NAME.test(query.name)) {
    throw new QueryError(
      "INVALID_QUERY",
      `query name ${JSON.stringify(query.name)} must match ${String(QUERY_NAME)}`,
    );
  }
  if (RESERVED_STD_QUERIES.has(query.name)) {
    throw new QueryError(
      "INVALID_QUERY",
      `query name ${JSON.stringify(query.name)} is reserved for a built-in telar std query`,
    );
  }
  const sql = query.sql.trim();
  if (sql.length === 0) {
    throw new QueryError("INVALID_QUERY", `query ${query.name} has empty SQL`);
  }
  return Object.freeze({ name: query.name, sql, row: query.row });
}

function issueText(issue: QueryRowIssue): string {
  const path = (issue.path ?? [])
    .map((part) => String(typeof part === "object" ? part.key : part))
    .join(".");
  return path.length > 0 ? `${path}: ${issue.message}` : issue.message;
}

function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  return (
    typeof value === "object" &&
    value !== null &&
    typeof (value as { readonly then?: unknown }).then === "function"
  );
}

export function decodeQueryRows<Row>(query: Query<Row>, rows: unknown): readonly Row[] {
  if (!Array.isArray(rows)) {
    throw new QueryError("ROW_DECODE_ERROR", `query ${query.name} expected an array of rows`);
  }
  return rows.map((raw: unknown, index) => {
    const result = query.row["~standard"].validate(raw);
    if (isPromiseLike(result)) {
      throw new QueryError(
        "ROW_DECODE_ERROR",
        `query ${query.name} row schema must decode synchronously`,
      );
    }
    if (result.issues !== undefined) {
      const detail = result.issues.map(issueText).join("; ");
      throw new QueryError(
        "ROW_DECODE_ERROR",
        `query ${query.name} row ${String(index)} does not decode: ${detail}`,
      );
    }
    return result.value;
  });
}

export type CasePhase = "open" | "final-pending-effects" | "closed" | "cancelled";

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

type Rec = Readonly<Record<string, unknown>>;

const CASES_COLUMNS = new Set([
  "case",
  "protocol",
  "state",
  "phase",
  "parent",
  "enteredAt",
  "timeInStateMs",
  "waitingOn",
]);
const STORY_COLUMNS = new Set(["seq", "id", "when", "kind", "who", "what", "why"]);

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function reqNonEmpty(row: Rec, key: string, issues: QueryRowIssue[]): string {
  const value = row[key];
  if (typeof value === "string" && value.length > 0) return value;
  issues.push({ message: "expected a non-empty string", path: [key] });
  return "";
}

function reqInt(row: Rec, key: string, min: number | undefined, issues: QueryRowIssue[]): number {
  const value = row[key];
  if (
    typeof value === "number" &&
    Number.isSafeInteger(value) &&
    (min === undefined || value >= min)
  ) {
    return value;
  }
  const msg = min === undefined ? "expected an integer" : `expected an integer >= ${String(min)}`;
  issues.push({ message: msg, path: [key] });
  return 0;
}

function reqPhase(row: Rec, issues: QueryRowIssue[]): CasePhase {
  switch (row["phase"]) {
    case "open":
    case "final-pending-effects":
    case "closed":
    case "cancelled":
      return row["phase"];
    default:
      issues.push({ message: "expected a valid case phase", path: ["phase"] });
      return "open";
  }
}

function reqNullableNonEmpty(row: Rec, key: string, issues: QueryRowIssue[]): string | null {
  const value = row[key];
  if (value === null) return null;
  if (typeof value === "string" && value.length > 0) return value;
  issues.push({ message: "expected null or a non-empty string", path: [key] });
  return null;
}

function reqRoleList(row: Rec, issues: QueryRowIssue[]): readonly string[] {
  const value = row["waitingOn"];
  if (!Array.isArray(value)) {
    issues.push({ message: "expected an array of role names", path: ["waitingOn"] });
    return [];
  }
  const out: string[] = [];
  for (let i = 0; i < value.length; i += 1) {
    const item: unknown = value[i];
    if (typeof item === "string" && item.length > 0) {
      out.push(item);
    } else {
      issues.push({ message: "expected a non-empty role name", path: ["waitingOn", i] });
    }
  }
  return out;
}

function unknownColumnIssues(value: Rec, allowed: ReadonlySet<string>): QueryRowIssue[] {
  return Object.keys(value)
    .filter((key) => !allowed.has(key))
    .map((key) => ({ message: "unexpected column", path: [key] }));
}

/** Standard Schema v1 for one row returned by `telar show cases`. */
export const CasesRow: QueryRowSchema<CasesRow> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (value) => {
      if (!isRec(value)) return { issues: [{ message: "expected an object" }] };
      const issues = unknownColumnIssues(value, CASES_COLUMNS);
      const row: CasesRow = {
        case: reqNonEmpty(value, "case", issues),
        protocol: reqNonEmpty(value, "protocol", issues),
        state: reqNonEmpty(value, "state", issues),
        phase: reqPhase(value, issues),
        parent: reqNullableNonEmpty(value, "parent", issues),
        enteredAt: reqInt(value, "enteredAt", undefined, issues),
        timeInStateMs: reqInt(value, "timeInStateMs", 0, issues),
        waitingOn: reqRoleList(value, issues),
      };
      return issues.length > 0 ? { issues } : { value: row };
    },
  },
};

/** Standard Schema v1 for one row returned by `telar show case-story <id>`. */
export const CaseStoryRow: QueryRowSchema<CaseStoryRow> = {
  "~standard": {
    version: 1,
    vendor: "telar.std",
    validate: (value) => {
      if (!isRec(value)) return { issues: [{ message: "expected an object" }] };
      const issues = unknownColumnIssues(value, STORY_COLUMNS);
      const row: CaseStoryRow = {
        seq: reqInt(value, "seq", 1, issues),
        id: reqNonEmpty(value, "id", issues),
        when: reqInt(value, "when", undefined, issues),
        kind: reqNonEmpty(value, "kind", issues),
        who: reqNonEmpty(value, "who", issues),
        what: reqNonEmpty(value, "what", issues),
        why: reqNonEmpty(value, "why", issues),
      };
      return issues.length > 0 ? { issues } : { value: row };
    },
  },
};
