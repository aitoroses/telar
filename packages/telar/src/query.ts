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
