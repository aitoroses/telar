import type { StandardSchema } from "./standard-schema.js";

/** @deprecated Use `ViewRowIssuePath` instead. */
export type QueryRowIssuePath = readonly (PropertyKey | { readonly key: PropertyKey })[];

/** @deprecated Use `ViewRowIssue` instead. */
export interface QueryRowIssue {
  readonly message: string;
  readonly path?: QueryRowIssuePath | undefined;
}

/** @deprecated Use `ViewRowResult` instead. */
export type QueryRowResult<Row> =
  | { readonly value: Row; readonly issues?: undefined }
  | { readonly issues: readonly QueryRowIssue[] };

/**
 * A Standard Schema (v1) for one row. An Effect schema becomes one through `Schema.toStandardSchemaV1`.
 * @deprecated Use `ViewRowSchema` instead.
 */
export interface QueryRowSchema<Row> {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (value: unknown) => QueryRowResult<Row> | PromiseLike<QueryRowResult<Row>>;
  };
}

/** @deprecated Use `ViewParam` instead. */
export type QueryParam = string | number | null;

/**
 * One argument: its schema decodes the string a caller gives into the value the SQL binds as `:<name>`.
 * @deprecated Use `ViewArg` instead.
 */
export interface QueryArg<Out extends QueryParam = QueryParam> {
  readonly schema: StandardSchema<Out>;
  readonly description?: string;
}

/** @deprecated Use `ViewArgs` instead. */
export type QueryArgs = Readonly<Record<string, QueryArg>>;

/** @deprecated Use `NoViewArgs` instead. */
export type NoQueryArgs = Readonly<Record<string, never>>;

/** @deprecated Use `ViewArgInput` instead. */
export type QueryArgInput<A extends QueryArgs> = { readonly [K in keyof A]: string };

/** @deprecated Use `View` instead. */
export interface Query<Row = unknown, A extends QueryArgs = QueryArgs> {
  readonly name: string;
  readonly args: A;
  readonly sql: string;
  readonly row: QueryRowSchema<Row>;
}

/** @deprecated Use `ViewBinding` instead. */
export type QueryBinding =
  | {
      readonly ok: true;
      readonly sql: string;
      readonly params: Readonly<Record<string, QueryParam>>;
    }
  | { readonly ok: false; readonly issues: readonly QueryRowIssue[] };

/** @deprecated Use `ViewError` instead. */
export class QueryError extends Error {
  override readonly name: string = "QueryError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const QUERY_NAME = /^[a-z][a-z0-9-]*$/;
const ARG_NAME = /^[a-z][a-zA-Z0-9]*$/;

interface QueryDeclaration<Row> {
  readonly name: string;
  readonly sql: string;
  readonly row: QueryRowSchema<Row>;
}

/** @deprecated Use `defineView` instead. */
export function defineQuery<Row>(query: QueryDeclaration<Row>): Query<Row, NoQueryArgs>;
/** @deprecated Use `defineView` instead. */
export function defineQuery<Row, A extends QueryArgs>(
  query: QueryDeclaration<Row> & { readonly args: A },
): Query<Row, A>;
/** @deprecated Use `defineView` instead. */
export function defineQuery(
  query: QueryDeclaration<unknown> & { readonly args?: QueryArgs },
): Query {
  if (!QUERY_NAME.test(query.name)) {
    throw new QueryError(
      "INVALID_QUERY",
      `query name ${JSON.stringify(query.name)} must match ${String(QUERY_NAME)}`,
    );
  }
  const args = query.args ?? {};
  for (const arg of Object.keys(args)) {
    if (!ARG_NAME.test(arg)) {
      throw new QueryError(
        "INVALID_QUERY",
        `query ${query.name} argument ${JSON.stringify(arg)} must match ${String(ARG_NAME)}`,
      );
    }
  }
  const sql = query.sql.trim();
  if (sql.length === 0) {
    throw new QueryError("INVALID_QUERY", `query ${query.name} has empty SQL`);
  }
  return Object.freeze({ name: query.name, args, sql, row: query.row });
}

function isQueryParam(value: unknown): value is QueryParam {
  return (
    value === null ||
    typeof value === "string" ||
    (typeof value === "number" && Number.isFinite(value))
  );
}

type ArgResult =
  | { readonly ok: true; readonly value: QueryParam }
  | { readonly ok: false; readonly issues: readonly QueryRowIssue[] };

function decodeArg(name: string, arg: QueryArg, raw: unknown): ArgResult {
  const refuse = (message: string): ArgResult => ({
    ok: false,
    issues: [{ message, path: [name] }],
  });
  if (typeof raw !== "string") return refuse("is missing");
  const result = arg.schema["~standard"].validate(raw);
  if (isPromiseLike(result)) return refuse("must decode synchronously");
  if (result.issues !== undefined) {
    const issues = result.issues.map((issue) => ({
      message: issue.message,
      path: [name, ...(issue.path ?? [])],
    }));
    return { ok: false, issues };
  }
  if (!isQueryParam(result.value))
    return refuse("must decode to a string, a finite number or null");
  return { ok: true, value: result.value };
}

/**
 * Decodes a caller's arguments with the query's schemas into the named parameters its SQL binds.
 * @deprecated Use `bindView` instead.
 */
export function bindQuery<A extends QueryArgs>(
  query: Query<unknown, A>,
  input: QueryArgInput<A>,
): QueryBinding {
  const issues: QueryRowIssue[] = Object.keys(input)
    .filter((key) => !Object.hasOwn(query.args, key))
    .map((key) => ({ message: `is not an argument of ${query.name}`, path: [key] }));
  const params: Record<string, QueryParam> = {};
  for (const [name, arg] of Object.entries(query.args)) {
    const decoded = decodeArg(name, arg, Reflect.get(input, name));
    if (decoded.ok) params[name] = decoded.value;
    else issues.push(...decoded.issues);
  }
  return issues.length > 0 ? { ok: false, issues } : { ok: true, sql: query.sql, params };
}

export function queryUsage(query: Query): string {
  const names = Object.keys(query.args);
  const call = ["telar query", query.name, ...names.map((name) => `<${name}>`)].join(" ");
  const described = Object.entries(query.args)
    .filter(([, arg]) => arg.description !== undefined)
    .map(([name, arg]) => `<${name}>: ${arg.description ?? ""}`);
  return described.length > 0 ? `${call} (${described.join("; ")})` : call;
}

export function issueText(issue: QueryRowIssue): string {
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

/** @deprecated Use `decodeViewRows` instead. */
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
