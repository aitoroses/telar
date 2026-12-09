import type { Guide } from "./guide.js";
import type { StandardSchema } from "./standard-schema.js";

export type ViewRowIssuePath = readonly (PropertyKey | { readonly key: PropertyKey })[];

export interface ViewRowIssue {
  readonly message: string;
  readonly path?: ViewRowIssuePath | undefined;
}

export type ViewRowResult<Row> =
  | { readonly value: Row; readonly issues?: undefined }
  | { readonly issues: readonly ViewRowIssue[] };

/** A Standard Schema (v1) for one row. An Effect schema becomes one through `Schema.toStandardSchemaV1`. */
export interface ViewRowSchema<Row> {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (value: unknown) => ViewRowResult<Row> | PromiseLike<ViewRowResult<Row>>;
  };
}

export type ScalarColumnRole =
  | "id"
  | "fact"
  | "case"
  | "title"
  | "text"
  | "state"
  | "role"
  | "enum"
  | "time"
  | "duration"
  | "money"
  | "count"
  | "ratio"
  | "link"
  | "refs"
  | "json";

export interface ColumnRelation {
  readonly fact: string;
}

export type ColumnRole = ScalarColumnRole | ColumnRelation;

export type ViewCompletes = "case" | "seat" | "role" | "fact" | readonly string[];

export type ViewParam = string | number | null;

/** One argument: its schema decodes the string a caller gives into the value the SQL binds as `:<name>`. */
export interface ViewArg<Out extends ViewParam = ViewParam> {
  readonly schema: StandardSchema<Out>;
  readonly completes?: ViewCompletes;
  readonly description?: string;
}

export type ViewArgs = Readonly<Record<string, ViewArg>>;

export type NoViewArgs = Readonly<Record<string, never>>;

export type ViewArgInput<A extends ViewArgs> = { readonly [K in keyof A]: string };

export interface ViewProblem {
  readonly path: string;
  readonly message: string;
  readonly fix: string;
}

export interface ViewMeta {
  readonly name: string;
  readonly summary: string;
  readonly args: readonly {
    readonly name: string;
    readonly completes?: ViewCompletes;
    readonly description?: string;
  }[];
  readonly columns: Readonly<Record<string, ColumnRole>>;
  readonly show: readonly string[];
  readonly match: readonly string[];
  readonly limit: number;
  readonly empty?: string;
  readonly next: readonly string[];
  readonly examples: readonly string[];
}

export interface View<Row = unknown, A extends ViewArgs = ViewArgs> {
  readonly name: string;
  readonly summary: string;
  readonly args: A;
  readonly sql: string;
  readonly row: ViewRowSchema<Row>;
  readonly columns: Readonly<Record<string, ColumnRole>>;
  readonly show: readonly string[];
  readonly match: readonly string[];
  readonly limit: number;
  readonly empty?: string;
  readonly next: readonly string[];
  readonly examples: readonly string[];
}

export type ViewBinding =
  | {
      readonly ok: true;
      readonly sql: string;
      readonly params: Readonly<Record<string, ViewParam>>;
    }
  | { readonly ok: false; readonly issues: readonly ViewRowIssue[] };

export class ViewError extends Error {
  override readonly name: string = "ViewError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const VIEW_NAME = /^[a-z][a-z0-9-]*$/;
const ARG_NAME = /^[a-z][a-zA-Z0-9]*$/;
const DEFAULT_LIMIT = 50;
const SCALAR_ROLES = new Set<string>([
  "id",
  "fact",
  "case",
  "title",
  "text",
  "state",
  "role",
  "enum",
  "time",
  "duration",
  "money",
  "count",
  "ratio",
  "link",
  "refs",
  "json",
]);
const COMPLETES_KINDS = new Set<string>(["case", "seat", "role", "fact"]);
const VALUE_FLAGS = new Set<string>(["--fields", "--match", "--limit", "--since", "--color"]);
const SINGLE_VALUE_FLAGS = new Set<string>(["--limit", "--since", "--color"]);
const COLOR_VALUES = new Set<string>(["auto", "always", "never"]);
const BOOL_FLAGS = new Set<string>(["--json", "--no-pager", "--all"]);
const DURATION_VALUE = /^(?:\d+[smhdw])+$/;
const LIMIT_VALUE = /^\d+$/;
const ISO_DATE = /^(\d{4})-(\d{2})-(\d{2})$/;
const ISO_INSTANT =
  /^(\d{4})-(\d{2})-(\d{2})[Tt](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?([Zz]|[+-](\d{2}):(\d{2}))$/;

interface ViewDeclaration<Row> {
  readonly name: string;
  readonly summary: string;
  readonly sql: string;
  readonly row: ViewRowSchema<Row>;
  readonly columns: Readonly<Record<string, ColumnRole>>;
  readonly show: readonly string[];
  readonly match?: readonly string[];
  readonly limit?: number;
  readonly empty?: Guide | string;
  readonly next?: readonly string[];
  readonly examples?: readonly string[];
}

export function defineView<Row>(view: ViewDeclaration<Row>): View<Row, NoViewArgs>;
export function defineView<Row, A extends ViewArgs>(
  view: ViewDeclaration<Row> & { readonly args: A },
): View<Row, A>;
export function defineView(view: ViewDeclaration<unknown> & { readonly args?: ViewArgs }): View {
  if (!VIEW_NAME.test(view.name)) {
    throw new ViewError(
      "INVALID_VIEW",
      `view name ${JSON.stringify(view.name)} must match ${String(VIEW_NAME)}`,
    );
  }
  const args = view.args ?? {};
  for (const arg of Object.keys(args)) {
    if (!ARG_NAME.test(arg)) {
      throw new ViewError(
        "INVALID_VIEW",
        `view ${view.name} argument ${JSON.stringify(arg)} must match ${String(ARG_NAME)}`,
      );
    }
  }
  const sql = view.sql.trim();
  if (sql.length === 0) {
    throw new ViewError("INVALID_VIEW", `view ${view.name} has empty SQL`);
  }
  const empty =
    view.empty === undefined
      ? undefined
      : typeof view.empty === "string"
        ? view.empty
        : view.empty.template;
  return Object.freeze({
    name: view.name,
    summary: view.summary.trim(),
    args,
    sql,
    row: view.row,
    columns: Object.freeze({ ...view.columns }),
    show: Object.freeze([...view.show]),
    match: Object.freeze([...(view.match ?? [])]),
    limit: view.limit ?? DEFAULT_LIMIT,
    ...(empty !== undefined ? { empty } : {}),
    next: Object.freeze([...(view.next ?? [])]),
    examples: Object.freeze([...(view.examples ?? [])]),
  });
}

function isColumnRole(role: unknown): role is ColumnRole {
  if (typeof role === "string") return SCALAR_ROLES.has(role);
  if (typeof role !== "object" || role === null || Array.isArray(role)) return false;
  const keys = Object.keys(role);
  const fact: unknown = Reflect.get(role, "fact");
  return (
    keys.length === 1 && keys[0] === "fact" && typeof fact === "string" && fact.trim().length > 0
  );
}

function placeholders(template: string): readonly string[] {
  const names: string[] = [];
  for (const match of template.matchAll(/\{\{([^}]+)\}\}|<([a-zA-Z][a-zA-Z0-9_-]*)>/g)) {
    const name = match[1] ?? match[2];
    if (name !== undefined) names.push(name);
  }
  return names;
}

function tokenizeExample(line: string): readonly string[] | undefined {
  const out: string[] = [];
  let cur = "";
  let hasToken = false;
  let quote: string | undefined;
  for (const ch of line) {
    if (quote !== undefined) {
      if (ch === quote) quote = undefined;
      else cur += ch;
    } else if (ch === "'" || ch === '"') {
      quote = ch;
      hasToken = true;
    } else if (/\s/.test(ch)) {
      if (hasToken) {
        out.push(cur);
        cur = "";
        hasToken = false;
      }
    } else {
      cur += ch;
      hasToken = true;
    }
  }
  if (quote !== undefined) return undefined;
  if (hasToken) out.push(cur);
  return out;
}

const I64_MAX_STR = "9223372036854775807";

function fitsSigned64(digits: string): boolean {
  const trimmed = digits.replace(/^0+/, "") || "0";
  if (trimmed.length !== I64_MAX_STR.length) return trimmed.length < I64_MAX_STR.length;
  return trimmed <= I64_MAX_STR;
}

function isValidCalendarDate(year: number, month: number, day: number): boolean {
  if (month < 1 || month > 12 || day < 1) return false;
  const leap = (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
  const maxDays = [31, leap ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1] ?? 0;
  return day <= maxDays;
}

function isValidSinceValue(raw: string): boolean {
  if (DURATION_VALUE.test(raw)) {
    for (const part of raw.matchAll(/(\d+)[smhdw]/g)) {
      if (!fitsSigned64(part[1] ?? "")) return false;
    }
    return true;
  }
  const date = ISO_DATE.exec(raw);
  if (date !== null) {
    return isValidCalendarDate(Number(date[1]), Number(date[2]), Number(date[3]));
  }
  const ts = ISO_INSTANT.exec(raw);
  if (ts === null) return false;
  if (!isValidCalendarDate(Number(ts[1]), Number(ts[2]), Number(ts[3]))) return false;
  const hour = Number(ts[4]);
  const minute = Number(ts[5]);
  const second = Number(ts[6]);
  if (hour > 23 || minute > 59 || second > 60) return false;
  if (ts[8] !== undefined && ts[9] !== undefined) {
    const offH = Number(ts[8]);
    const offM = Number(ts[9]);
    if (offH > 23 || offM > 59) return false;
  }
  return true;
}

function hasTimeColumn(view: View): boolean {
  return Object.values(view.columns).some((role) => role === "time");
}

function rowSchemaFields(row: unknown): readonly string[] {
  if (typeof row !== "object" || row === null) return [];
  const ast: unknown = Reflect.get(row, "ast");
  if (typeof ast === "object" && ast !== null && Reflect.get(ast, "_tag") === "TypeLiteral") {
    const sigs: unknown = Reflect.get(ast, "propertySignatures");
    if (Array.isArray(sigs)) {
      return sigs
        .map((sig: unknown): unknown =>
          typeof sig === "object" && sig !== null ? Reflect.get(sig, "name") : undefined,
        )
        .filter((name): name is string => typeof name === "string");
    }
  }
  const props: unknown = Reflect.get(row, "properties");
  if (typeof props === "object" && props !== null && !Array.isArray(props)) {
    return Object.keys(props);
  }
  return [];
}

function exampleFlagError(
  view: View,
  example: string,
  flag: string,
  val: string,
  fieldsList: string[],
): string | undefined {
  if (flag === "--limit") {
    if (!LIMIT_VALUE.test(val) || !Number.isSafeInteger(Number(val))) {
      return `example ${JSON.stringify(example)} has invalid --limit value ${JSON.stringify(val)}`;
    }
    return undefined;
  }
  if (flag === "--since") {
    if (!hasTimeColumn(view)) {
      return `example ${JSON.stringify(example)} uses --since on a view with no time column`;
    }
    if (!isValidSinceValue(val)) {
      return `example ${JSON.stringify(example)} has invalid --since value ${JSON.stringify(val)}`;
    }
    return undefined;
  }
  if (flag === "--fields") {
    const parts = val.split(",");
    if (val.length === 0 || parts.some((p) => p.length === 0)) {
      return `example ${JSON.stringify(example)} has empty --fields value`;
    }
    for (const col of parts) {
      if (!Object.hasOwn(view.columns, col)) {
        return `example ${JSON.stringify(example)} names unknown column ${JSON.stringify(col)} in --fields`;
      }
      fieldsList.push(col);
    }
    return undefined;
  }
  if (flag === "--match") {
    if (view.match.length === 0) {
      return `example ${JSON.stringify(example)} uses --match on a view with no match columns`;
    }
    if (val.length === 0) {
      return `example ${JSON.stringify(example)} has empty --match value`;
    }
    return undefined;
  }
  if (flag === "--color" && !COLOR_VALUES.has(val)) {
    return `example ${JSON.stringify(example)} has invalid --color value ${JSON.stringify(val)}`;
  }
  return undefined;
}

function exampleError(view: View, example: string): string | undefined {
  const tokens = tokenizeExample(example);
  if (tokens === undefined || tokens.length < 3) {
    return `example ${JSON.stringify(example)} must be a \`telar query ${view.name} ...\` command`;
  }
  if (tokens[0] !== "telar" || tokens[1] !== "query") {
    return `example ${JSON.stringify(example)} must start with \`telar query ${view.name}\``;
  }
  const positional: string[] = [];
  const fieldsList: string[] = [];
  const seenSingle = new Set<string>();
  let hasJson = false;
  let afterTerminator = false;
  for (let i = 2; i < tokens.length; i += 1) {
    const tok = tokens[i] ?? "";
    if (!afterTerminator && tok === "--") {
      afterTerminator = true;
      continue;
    }
    if (!afterTerminator && tok.startsWith("-") && tok.length > 1) {
      if (!tok.startsWith("--")) {
        return `example ${JSON.stringify(example)} uses unknown flag ${tok}`;
      }
      const eqIdx = tok.indexOf("=");
      const flag = eqIdx === -1 ? tok : tok.slice(0, eqIdx);
      const eq = eqIdx === -1 ? undefined : tok.slice(eqIdx + 1);
      if (BOOL_FLAGS.has(flag)) {
        if (eq !== undefined) {
          return `example ${JSON.stringify(example)} passes a value to boolean flag ${flag}`;
        }
        if (flag === "--json") hasJson = true;
        continue;
      }
      if (VALUE_FLAGS.has(flag)) {
        if (SINGLE_VALUE_FLAGS.has(flag)) {
          if (seenSingle.has(flag)) {
            return `example ${JSON.stringify(example)} repeats flag ${flag}`;
          }
          seenSingle.add(flag);
        }
        let val = eq;
        if (val === undefined) {
          const next = tokens[i + 1];
          if (next === undefined || (next.startsWith("-") && next.length > 1)) {
            return `example ${JSON.stringify(example)} is missing a value for ${flag}`;
          }
          i += 1;
          val = next;
        }
        const err = exampleFlagError(view, example, flag, val, fieldsList);
        if (err !== undefined) return err;
        continue;
      }
      return `example ${JSON.stringify(example)} uses unknown flag ${flag}`;
    }
    positional.push(tok);
  }
  if (positional[0] !== view.name) {
    return `example ${JSON.stringify(example)} must run \`telar query ${view.name}\``;
  }
  const viewArgs = positional.slice(1);
  if (!hasJson) {
    const jsonCol = fieldsList.find((col) => view.columns[col] === "json");
    if (jsonCol !== undefined) {
      return `example ${JSON.stringify(example)} shows json-only column ${JSON.stringify(jsonCol)} without --json`;
    }
  }
  const argNames = Object.keys(view.args);
  if (viewArgs.length !== argNames.length) {
    return `example ${JSON.stringify(example)} passes ${String(viewArgs.length)} argument(s), expected ${String(argNames.length)}`;
  }
  if (argNames.length > 0) {
    const argMap = Object.fromEntries(argNames.map((name, idx) => [name, viewArgs[idx] ?? ""]));
    const bound = bindView(view, argMap);
    if (!bound.ok) {
      return `example ${JSON.stringify(example)} has invalid argument(s): ${bound.issues.map(issueText).join("; ")}`;
    }
  }
  return undefined;
}

export function admitView(view: View): readonly ViewProblem[] {
  const problems: ViewProblem[] = [];
  const base = `views.${view.name}`;
  const add = (path: string, message: string, fix: string): void => {
    problems.push({ path, message, fix });
  };
  if (!VIEW_NAME.test(view.name)) {
    add(
      `${base}.name`,
      `view name ${JSON.stringify(view.name)} must match ${String(VIEW_NAME)}`,
      "Use lowercase letters, digits and hyphens.",
    );
  }
  if (view.summary.trim().length === 0) {
    add(
      `${base}.summary`,
      `view ${view.name} summary must be non-empty`,
      "Add a short summary string.",
    );
  }
  if (view.sql.trim().length === 0) {
    add(`${base}.sql`, `view ${view.name} has empty SQL`, "Provide a read-only SELECT statement.");
  }
  const argNames = new Set(Object.keys(view.args));
  for (const [argName, arg] of Object.entries(view.args)) {
    if (!ARG_NAME.test(argName)) {
      add(
        `${base}.args.${argName}`,
        `argument ${JSON.stringify(argName)} must match ${String(ARG_NAME)}`,
        "Use a camelCase identifier.",
      );
    }
    const c = arg.completes;
    if (
      c !== undefined &&
      !(
        (typeof c === "string" && COMPLETES_KINDS.has(c)) ||
        (Array.isArray(c) && c.length > 0 && c.every((v) => typeof v === "string" && v.length > 0))
      )
    ) {
      add(
        `${base}.args.${argName}.completes`,
        `invalid completes value for argument ${argName}`,
        'Use "case", "seat", "role", "fact", or a non-empty string array.',
      );
    }
  }
  const colEntries = Object.entries(view.columns);
  if (colEntries.length === 0) {
    add(
      `${base}.columns`,
      `view ${view.name} must declare at least one column role`,
      "Declare a column role for every row field.",
    );
  }
  for (const [col, role] of colEntries) {
    if (!isColumnRole(role)) {
      add(
        `${base}.columns.${col}`,
        `column ${JSON.stringify(col)} has invalid role ${JSON.stringify(role)}`,
        "Assign a valid ColumnRole.",
      );
    }
  }
  for (const field of rowSchemaFields(view.row)) {
    if (!Object.hasOwn(view.columns, field)) {
      add(
        `${base}.columns.${field}`,
        `view ${view.name} row field ${JSON.stringify(field)} has no column role in columns`,
        `Declare a column role for ${JSON.stringify(field)} in view ${view.name}.`,
      );
    }
  }
  if (view.show.length === 0 || view.show.length > 4) {
    add(
      `${base}.show`,
      `view ${view.name} show must list 1 to 4 columns, got ${String(view.show.length)}`,
      "List between 1 and 4 default columns in show.",
    );
  }
  const seenShow = new Set<string>();
  let hasTitleOrId = false;
  for (const col of view.show) {
    if (seenShow.has(col)) {
      add(
        `${base}.show`,
        `column ${JSON.stringify(col)} is listed twice in show`,
        `Remove the duplicate ${col} from show.`,
      );
    }
    seenShow.add(col);
    const role = view.columns[col];
    if (role === undefined) {
      add(
        `${base}.show`,
        `show column ${JSON.stringify(col)} is not declared in columns`,
        `Declare ${col} in columns or remove it from show.`,
      );
    } else if (role === "json") {
      add(
        `${base}.show`,
        `show column ${JSON.stringify(col)} has role "json" and cannot be shown in text`,
        `Remove ${col} from show.`,
      );
    } else if (role === "title" || role === "id") {
      hasTitleOrId = true;
    }
  }
  if (view.show.length > 0 && !hasTitleOrId) {
    add(
      `${base}.show`,
      `view ${view.name} show must include at least one column with role "title" or "id"`,
      'Include a "title" or "id" column in show.',
    );
  }
  for (const col of view.match) {
    const role = view.columns[col];
    if (role !== "title" && role !== "text") {
      add(
        `${base}.match`,
        `match column ${JSON.stringify(col)} must have role "title" or "text", got ${JSON.stringify(role ?? "undeclared")}`,
        `Remove ${col} from match or give it role "title" or "text".`,
      );
    }
  }
  if (!Number.isSafeInteger(view.limit) || view.limit < 1) {
    add(
      `${base}.limit`,
      `view ${view.name} limit must be a positive integer`,
      "Set limit to a positive integer (default 50).",
    );
  }
  if (view.empty !== undefined) {
    for (const ref of placeholders(view.empty)) {
      if (!argNames.has(ref)) {
        add(
          `${base}.empty`,
          `empty references undeclared argument ${JSON.stringify(ref)}`,
          `Declare ${ref} in args or remove it from empty.`,
        );
      }
    }
  }
  view.next.forEach((cmd, idx) => {
    if (cmd.trim().length === 0) {
      add(
        `${base}.next[${String(idx)}]`,
        "next entry must be non-empty",
        "Provide a runnable command.",
      );
    }
    for (const ref of placeholders(cmd)) {
      if (!argNames.has(ref)) {
        add(
          `${base}.next[${String(idx)}]`,
          `next references undeclared argument ${JSON.stringify(ref)}`,
          `Declare ${ref} in args or remove <${ref}> from next.`,
        );
      }
    }
  });
  view.examples.forEach((example, idx) => {
    const err = exampleError(view, example);
    if (err !== undefined) {
      add(
        `${base}.examples[${String(idx)}]`,
        err,
        `Write an example starting with \`telar query ${view.name}\`.`,
      );
    }
  });
  return problems;
}

export function interpolateTemplate(
  template: string,
  args: Readonly<Record<string, string>>,
): string {
  return template.replace(
    /\{\{([^}]+)\}\}|<([a-zA-Z][a-zA-Z0-9_-]*)>/g,
    (full, a?: string, b?: string) => {
      const key = a ?? b ?? "";
      return Object.hasOwn(args, key) ? (args[key] ?? full) : full;
    },
  );
}

export function viewMeta(view: View): ViewMeta {
  return {
    name: view.name,
    summary: view.summary,
    args: Object.entries(view.args).map(([name, arg]) => ({
      name,
      ...(arg.completes !== undefined ? { completes: arg.completes } : {}),
      ...(arg.description !== undefined ? { description: arg.description } : {}),
    })),
    columns: { ...view.columns },
    show: [...view.show],
    match: [...view.match],
    limit: view.limit,
    ...(view.empty !== undefined ? { empty: view.empty } : {}),
    next: [...view.next],
    examples: [...view.examples],
  };
}

function isViewParam(value: unknown): value is ViewParam {
  return (
    value === null ||
    typeof value === "string" ||
    (typeof value === "number" && Number.isFinite(value))
  );
}

type ArgResult =
  | { readonly ok: true; readonly value: ViewParam }
  | { readonly ok: false; readonly issues: readonly ViewRowIssue[] };

function decodeArg(name: string, arg: ViewArg, raw: unknown): ArgResult {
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
  if (!isViewParam(result.value)) return refuse("must decode to a string, a finite number or null");
  return { ok: true, value: result.value };
}

/** Decodes a caller's arguments with the view's schemas into the named parameters its SQL binds. */
export function bindView<A extends ViewArgs>(
  view: View<unknown, A>,
  input: ViewArgInput<A>,
): ViewBinding {
  const issues: ViewRowIssue[] = Object.keys(input)
    .filter((key) => !Object.hasOwn(view.args, key))
    .map((key) => ({ message: `is not an argument of ${view.name}`, path: [key] }));
  const params: Record<string, ViewParam> = {};
  for (const [name, arg] of Object.entries(view.args)) {
    const decoded = decodeArg(name, arg, Reflect.get(input, name));
    if (decoded.ok) params[name] = decoded.value;
    else issues.push(...decoded.issues);
  }
  return issues.length > 0 ? { ok: false, issues } : { ok: true, sql: view.sql, params };
}

export function viewUsage(view: View): string {
  const names = Object.keys(view.args);
  const call = ["telar query", view.name, ...names.map((name) => `<${name}>`)].join(" ");
  const described = Object.entries(view.args)
    .filter(([, arg]) => arg.description !== undefined)
    .map(([name, arg]) => `<${name}>: ${arg.description ?? ""}`);
  return described.length > 0 ? `${call} (${described.join("; ")})` : call;
}

export function issueText(issue: ViewRowIssue): string {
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

export function decodeViewRows<Row>(view: View<Row>, rows: unknown): readonly Row[] {
  if (!Array.isArray(rows)) {
    throw new ViewError("ROW_DECODE_ERROR", `view ${view.name} expected an array of rows`);
  }
  return rows.map((raw: unknown, index) => {
    const result = view.row["~standard"].validate(raw);
    if (isPromiseLike(result)) {
      throw new ViewError(
        "ROW_DECODE_ERROR",
        `view ${view.name} row schema must decode synchronously`,
      );
    }
    if (result.issues !== undefined) {
      const detail = result.issues.map(issueText).join("; ");
      throw new ViewError(
        "ROW_DECODE_ERROR",
        `view ${view.name} row ${String(index)} does not decode: ${detail}`,
      );
    }
    const decoded = result.value;
    if (typeof decoded === "object" && decoded !== null && !Array.isArray(decoded)) {
      for (const key of Object.keys(decoded)) {
        if (!Object.hasOwn(view.columns, key)) {
          throw new ViewError(
            "MISSING_COLUMN_ROLE",
            `view ${view.name} row ${String(index)} field ${JSON.stringify(key)} has no column role in columns`,
          );
        }
      }
    }
    return decoded;
  });
}
