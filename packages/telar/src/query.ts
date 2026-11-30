export type QueryRowIssuePath = readonly (PropertyKey | { readonly key: PropertyKey })[];

export interface QueryRowIssue {
  readonly message: string;
  readonly path?: QueryRowIssuePath | undefined;
}

export type QueryRowResult<Row> =
  | { readonly value: Row; readonly issues?: undefined }
  | { readonly issues: readonly QueryRowIssue[] };

/** A Standard Schema (v1) for one row or one argument. An Effect schema becomes one through `Schema.toStandardSchemaV1`. */
export interface QueryRowSchema<Row> {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (value: unknown) => QueryRowResult<Row> | PromiseLike<QueryRowResult<Row>>;
  };
}

/** A value SQLite binds to a named parameter. */
export type QueryParam = string | number | null;

/** One argument: its schema decodes the string a caller gives into the value the SQL binds as `:<name>`. */
export interface QueryArg<Out extends QueryParam = QueryParam> {
  readonly schema: QueryRowSchema<Out>;
  readonly description?: string;
}

export type QueryArgs = Readonly<Record<string, QueryArg>>;

export type NoQueryArgs = Readonly<Record<string, never>>;

/** What a caller passes: one string per declared argument. */
export type QueryArgInput<A extends QueryArgs> = { readonly [K in keyof A]: string };

export interface Query<Row = unknown, A extends QueryArgs = QueryArgs> {
  readonly name: string;
  readonly args: A;
  readonly sql: string;
  readonly row: QueryRowSchema<Row>;
}

export type QueryBinding =
  | {
      readonly ok: true;
      readonly sql: string;
      readonly params: Readonly<Record<string, QueryParam>>;
    }
  | { readonly ok: false; readonly issues: readonly QueryRowIssue[] };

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
const RESERVED_STD_QUERIES = new Set(["cases", "case-story"]);

interface QueryDeclaration<Row> {
  readonly name: string;
  readonly sql: string;
  readonly row: QueryRowSchema<Row>;
}

export function defineQuery<Row>(query: QueryDeclaration<Row>): Query<Row, NoQueryArgs>;
export function defineQuery<Row, A extends QueryArgs>(
  query: QueryDeclaration<Row> & { readonly args: A },
): Query<Row, A>;
export function defineQuery(
  query: QueryDeclaration<unknown> & { readonly args?: QueryArgs },
): Query {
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

/** Decodes a caller's arguments with the query's schemas into the named parameters its SQL binds. */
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

/** How to call the query from the CLI, with each argument's description. */
export function queryUsage(query: Query): string {
  const names = Object.keys(query.args);
  const call = ["telar show", query.name, ...names.map((name) => `<${name}>`)].join(" ");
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
