import {
  decodeEvaluation,
  isValidEvaluatorId,
  type AnyEvaluator,
  type EvaluatorArgs,
} from "./evaluator.js";
import { evidenceProblems, workEvidenceProblems } from "./evidence.js";
import { isValidObserverId, type AnyObserver, type Observed } from "./observer.js";
import { isValidActionId, type RunnableAction } from "./pieces.js";
import { PowerError, hostWorldPowers, type WorldPowers } from "./powers.js";
import {
  bindQuery,
  decodeQueryRows,
  issueText as queryIssueText,
  type Query,
  type QueryArgInput,
  type QueryArgs,
  type QueryParam,
} from "./query.js";
import {
  admitView,
  bindView,
  decodeViewRows,
  issueText,
  type View,
  type ViewArgInput,
  type ViewArgs,
  type ViewParam,
} from "./view.js";
import {
  RUNNER_ALREADY_ENDED,
  RunnerError,
  isValidRunnerId,
  type RunnerEndInput,
  type RunnerOptionValidation,
  type RunnerPollInput,
  type RunnerReport,
  type RunnerSeatRef,
  type RunnerWakeInput,
} from "./runner.js";
import {
  isValidSourceId,
  type AnySource,
  type SourceLast,
  type SourcePollReply,
} from "./source.js";

export interface ContractViolation {
  readonly rule: string;
  readonly message: string;
}

export interface SourceFixture {
  readonly options: unknown;
  /** Options the source refuses, each with the path its first issue names. */
  readonly invalidOptions?: readonly {
    readonly options: unknown;
    readonly path: readonly string[];
  }[];
  readonly clock: readonly string[];
  /** How many events the walk must yield, so a source that never fires cannot pass. */
  readonly events: number;
  readonly powers?: WorldPowers;
}

function poll(
  source: AnySource,
  fixture: SourceFixture,
  now: string,
  last: SourceLast | undefined,
): SourcePollReply {
  const args = { source: source.id, now, options: fixture.options, ...(last ? { last } : {}) };
  return source.dispatch(args, fixture.powers ?? hostWorldPowers());
}

function checkOptions(source: AnySource, fixture: SourceFixture): ContractViolation[] {
  const out: ContractViolation[] = [];
  if (!isValidSourceId(source.id)) {
    out.push({
      rule: "id",
      message: `${source.id} does not match <installation>/source/<name>/<v>`,
    });
  }
  if (!source.admitOptions(fixture.options).ok) {
    out.push({ rule: "options", message: "the fixture's options are refused" });
  }
  for (const bad of fixture.invalidOptions ?? []) {
    const checked = source.admitOptions(bad.options);
    const path = checked.ok ? undefined : checked.issues[0]?.path.join(".");
    if (path !== bad.path.join(".")) {
      out.push({
        rule: "options",
        message: `${JSON.stringify(bad.options)} must be refused at ${bad.path.join(".") || "<root>"}, got ${path ?? "admitted"}`,
      });
    }
  }
  return out;
}

/**
 * The source contract: the behaviour telar's host relies on from every source, std or not.
 * Walks the fixture's clock as the host would, feeding each poll's newest event back as `last`.
 */
export function checkSource(source: AnySource, fixture: SourceFixture): ContractViolation[] {
  const out = checkOptions(source, fixture);
  const seen = new Set<string>();
  let last: SourceLast | undefined;
  for (const now of fixture.clock) {
    const reply = poll(source, fixture, now, last);
    const again = poll(source, fixture, now, last);
    if (JSON.stringify(again) !== JSON.stringify(reply)) {
      out.push({ rule: "pure", message: `two polls at ${now} with the same input differ` });
    }
    for (const issue of reply.invalid) {
      out.push({ rule: "event", message: `event ${JSON.stringify(issue.key)}: ${issue.message}` });
    }
    for (const event of reply.events) {
      if (seen.has(event.key)) {
        out.push({ rule: "once", message: `event ${JSON.stringify(event.key)} repeats at ${now}` });
      }
      seen.add(event.key);
      if (last === undefined || event.at >= last.at) {
        last = { key: event.key, at: event.at };
      }
    }
  }
  if (seen.size !== fixture.events) {
    out.push({
      rule: "fires",
      message: `the walk yields ${String(seen.size)} events, expected ${String(fixture.events)}`,
    });
  }
  return out;
}

export interface ObserverCase {
  readonly check: string;
  readonly args: Readonly<Record<string, unknown>>;
  /** The world this case observes, such as a fake process power. */
  readonly powers?: WorldPowers;
  readonly ok: boolean | null;
}

export interface ObserverFixture {
  readonly params: unknown;
  readonly invalidParams?: readonly {
    readonly params: unknown;
    readonly path: readonly string[];
  }[];
  readonly cases: readonly ObserverCase[];
}

/**
 * The observer contract: the behaviour telar's host relies on from every observer, std or not.
 * Each case observes one check in a world the case supplies, and names the answer it expects.
 */
export function checkObserver(
  observer: AnyObserver,
  fixture: ObserverFixture,
): ContractViolation[] {
  const out: ContractViolation[] = [];
  if (!isValidObserverId(observer.id)) {
    out.push({
      rule: "id",
      message: `${observer.id} does not match <namespace>/observe/<name>/<v>`,
    });
  }
  if (!observer.admitParams(fixture.params).ok) {
    out.push({ rule: "params", message: "the fixture's params are refused" });
  }
  for (const bad of fixture.invalidParams ?? []) {
    const checked = observer.admitParams(bad.params);
    const path = checked.ok ? undefined : checked.issues[0]?.path.join(".");
    if (path !== bad.path.join(".")) {
      out.push({
        rule: "params",
        message: `${JSON.stringify(bad.params)} must be refused at ${bad.path.join(".") || "<root>"}, got ${path ?? "admitted"}`,
      });
    }
  }
  for (const c of fixture.cases) {
    const powers = c.powers ?? hostWorldPowers();
    const call = (): Observed =>
      observer.dispatch(
        { observer: observer.id, check: c.check, args: c.args, params: fixture.params },
        powers,
      );
    const answer = call();
    const where = `${c.check} ${JSON.stringify(c.args)}`;
    if (answer.ok !== c.ok) {
      out.push({
        rule: "answer",
        message: `${where}: ok is ${String(answer.ok)}, expected ${String(c.ok)}`,
      });
    }
    if (answer.ok === null && answer.evidence !== undefined) {
      out.push({ rule: "evidence", message: `${where}: "not yet" carries no evidence` });
    }
    for (const problem of answer.evidence === undefined ? [] : evidenceProblems(answer.evidence)) {
      out.push({ rule: "evidence", message: `${where}: ${problem}` });
    }
    if (JSON.stringify(call()) !== JSON.stringify(answer)) {
      out.push({ rule: "pure", message: `${where}: two observations of the same world differ` });
    }
  }
  const poweredCase = fixture.cases.find((c) => c.powers !== undefined);
  if (poweredCase !== undefined) {
    try {
      observer.dispatch(
        {
          observer: observer.id,
          check: poweredCase.check,
          args: poweredCase.args,
          params: fixture.params,
        },
        UNGRANTED_POWERS,
      );
      out.push({ rule: "grant", message: "observer succeeded with ungranted powers" });
    } catch (err) {
      const code: unknown =
        typeof err === "object" && err !== null ? Reflect.get(err, "code") : undefined;
      if (code !== "GRANT_REFUSED") {
        out.push({ rule: "grant", message: `expected GRANT_REFUSED, got ${String(code ?? err)}` });
      }
    }
  }
  return out;
}

export interface RunnerSubject<Options = unknown> {
  readonly id: string;
  readonly admitOptions: (raw: unknown) => RunnerOptionValidation<unknown>;
  readonly wake: (input: RunnerWakeInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly poll: (input: RunnerPollInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly end: (input: RunnerEndInput<Options>, powers: WorldPowers) => void;
}

export interface RunnerFixture<Options = unknown> {
  readonly options: Options;
  readonly invalidOptions?: readonly {
    readonly options: unknown;
    readonly path: readonly string[];
  }[];
  readonly seat?: RunnerSeatRef;
  readonly powers?: WorldPowers;
  readonly onPhase?: (phase: "work" | "ended") => void;
  readonly expectedWork?: number;
}

const DEFAULT_SEAT: RunnerSeatRef = {
  installation: "contract",
  seat: "s-000001",
  role: "worker",
  binding: { kind: "case", case_id: "c-000001" },
};
const RUNNER_STATES: ReadonlySet<string> = new Set(["working", "idle", "ended"]);
const REPORT_KEYS: ReadonlySet<string> = new Set([
  "ref",
  "state",
  "holder",
  "identity",
  "work",
  "lastReply",
]);
const ENV_NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;
const WORK_KEYS: ReadonlySet<string> = new Set(["id", "startedAt", "endedAt", "evidence", "cases"]);
const refuseRead = (): never => {
  throw new PowerError("GRANT_REFUSED", "read is not granted");
};
const refuseFiles = (): never => {
  throw new PowerError("GRANT_REFUSED", "files is not granted");
};
const UNGRANTED_POWERS: WorldPowers = {
  roots: {},
  process: (req) => {
    throw new PowerError("GRANT_REFUSED", `process ${req.executable} is not granted`);
  },
  files: {
    read: refuseFiles,
    write: refuseFiles,
    remove: refuseFiles,
    removeDir: refuseFiles,
    checkWritable: refuseFiles,
  },
  network: (req) => {
    throw new PowerError("GRANT_REFUSED", `network ${req.url} is not granted`);
  },
  read: {
    case: refuseRead,
    lineage: refuseRead,
    seats: refuseRead,
    query: refuseRead,
    rules: refuseRead,
    instanceCase: refuseRead,
  },
};

const isRec = (v: unknown): v is Readonly<Record<string, unknown>> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

function checkKeys(
  obj: Readonly<Record<string, unknown>>,
  allowed: ReadonlySet<string>,
  rule: string,
  out: ContractViolation[],
): void {
  for (const k of Object.keys(obj)) {
    if (!allowed.has(k)) out.push({ rule, message: `unknown key ${JSON.stringify(k)}` });
  }
}

function checkWorkItem(item: unknown, seen: Set<string>, out: ContractViolation[]): void {
  if (!isRec(item)) return void out.push({ rule: "work", message: "work item must be an object" });
  checkKeys(item, WORK_KEYS, "work", out);
  const { id, startedAt, endedAt, evidence, cases } = item;
  if (typeof id !== "string" || !id)
    return void out.push({ rule: "work", message: "work item requires non-empty id" });
  if (typeof startedAt !== "string" || !startedAt || typeof endedAt !== "string" || !endedAt)
    out.push({ rule: "work", message: `${id} requires non-empty startedAt and endedAt` });
  if (evidence !== undefined) {
    for (const problem of workEvidenceProblems(evidence)) {
      out.push({ rule: "work", message: `${id}: ${problem}` });
    }
  }
  if (
    cases !== undefined &&
    (!Array.isArray(cases) || cases.some((c) => typeof c !== "string" || !c))
  ) {
    out.push({ rule: "work", message: `${id}: cases must be an array of non-empty strings` });
  }
  seen.add(id);
}

function checkRunnerReport(
  rule: string,
  r: RunnerReport,
  seen: Set<string>,
  out: ContractViolation[],
): void {
  if (!isRec(r)) return void out.push({ rule, message: `${rule} report must be an object` });
  checkKeys(r, REPORT_KEYS, "report", out);
  if (typeof r.ref !== "string" || !r.ref) out.push({ rule, message: `${rule} empty ref` });
  const state: unknown = r.state;
  if (typeof state !== "string" || !RUNNER_STATES.has(state))
    out.push({ rule, message: `${rule} invalid state ${String(state)}` });
  if (r.holder !== undefined && !isRec(r.holder))
    out.push({ rule: "holder", message: `${rule} holder must be an object` });
  else if (r.holder !== undefined) {
    for (const [k, v] of Object.entries(r.holder)) {
      if (k === "ref")
        out.push({ rule: "holder", message: `${rule} holder.ref is reserved for telar` });
      else if (!k || typeof v !== "string" || !v)
        out.push({ rule: "holder", message: `${rule} holder[${JSON.stringify(k)}] empty` });
    }
  }
  const identity: unknown = r.identity;
  if (
    identity !== undefined &&
    !(
      isRec(identity) &&
      typeof identity["env"] === "string" &&
      ENV_NAME.test(identity["env"]) &&
      typeof identity["value"] === "string" &&
      identity["value"].length > 0 &&
      Object.keys(identity).every((k) => k === "env" || k === "value")
    )
  )
    out.push({
      rule: "identity",
      message: `${rule} identity must be { env: <variable name>, value: <non-empty> }`,
    });
  if (r.work !== undefined && !Array.isArray(r.work))
    out.push({ rule: "work", message: `${rule} work must be an array` });
  else for (const item of r.work ?? []) checkWorkItem(item, seen, out);
  const lastReply: unknown = r.lastReply;
  if (lastReply !== undefined && typeof lastReply !== "string")
    out.push({ rule: "lastReply", message: `${rule} lastReply must be a string` });
}

/** Runner contract (interfaces.md §4.1): wake/ref, resume, poll work once by id, ended -> end (twice, void or RUNNER_ALREADY_ENDED), GRANT_REFUSED. */
export function checkRunner<Options>(
  runner: RunnerSubject<Options>,
  fixture: RunnerFixture<Options>,
): ContractViolation[] {
  const out: ContractViolation[] = [];
  const add = (rule: string, message: string) => out.push({ rule, message });
  if (!isValidRunnerId(runner.id)) add("id", `invalid id ${runner.id}`);
  if (!runner.admitOptions(fixture.options).ok) add("options", "fixture options refused");
  for (const bad of fixture.invalidOptions ?? []) {
    const res = runner.admitOptions(bad.options);
    const got = res.ok ? "admitted" : (res.issues[0]?.path.join(".") ?? "");
    const want = bad.path.join(".");
    if (res.ok || got !== want) add("options", `expected ${want || "<root>"}, got ${got}`);
  }
  const seat = fixture.seat ?? DEFAULT_SEAT;
  const powers = fixture.powers ?? hostWorldPowers();
  const seen = new Set<string>();
  const woke = runner.wake(
    { seat, prompt: "first", debts: [], continuing: false, options: fixture.options },
    powers,
  );
  checkRunnerReport("wake", woke, seen, out);
  if (typeof woke.ref === "string" && woke.ref) {
    const ref = woke.ref;
    fixture.onPhase?.("work");
    checkRunnerReport("poll", runner.poll({ ref, options: fixture.options }, powers), seen, out);
    checkRunnerReport("poll", runner.poll({ ref, options: fixture.options }, powers), seen, out);
    if (seen.size !== (fixture.expectedWork ?? 1))
      add("work", `observed ${String(seen.size)} work ids`);
    const resumed = runner.wake(
      { seat, prompt: "resume", debts: [], ref, continuing: false, options: fixture.options },
      powers,
    );
    checkRunnerReport("resume", resumed, seen, out);
    if (resumed.ref !== ref) add("resume", `resume changed ref to ${resumed.ref}`);
    fixture.onPhase?.("ended");
    const ending = runner.poll({ ref, options: fixture.options }, powers);
    checkRunnerReport("end", ending, seen, out);
    if (fixture.onPhase !== undefined && ending.state !== "ended")
      add("end", `expected ended, got ${ending.state}`);
    for (const call of ["end", "a second end on the same ref"]) {
      try {
        runner.end({ seat, ref, options: fixture.options }, powers);
      } catch (err) {
        if (!(err instanceof RunnerError && err.code === RUNNER_ALREADY_ENDED)) {
          add("end", `${call} threw: ${String(err)}`);
        }
      }
    }
  }
  try {
    runner.wake(
      { seat, prompt: "ungranted", debts: [], continuing: false, options: fixture.options },
      UNGRANTED_POWERS,
    );
    add("grant", "ungranted wake succeeded");
  } catch (err) {
    const code: unknown =
      typeof err === "object" && err !== null ? Reflect.get(err, "code") : undefined;
    if (code !== "GRANT_REFUSED")
      add("grant", `expected GRANT_REFUSED, got ${String(code ?? err)}`);
  }
  return out;
}

export interface EvaluatorFixture {
  readonly cases: readonly { readonly args: EvaluatorArgs; readonly holds: boolean }[];
}

/** Evaluator contract (W67.5): the host records one call's {holds, evidence?} and replay trusts it. */
export function checkEvaluator(
  evaluator: AnyEvaluator,
  fixture: EvaluatorFixture,
): ContractViolation[] {
  const out: ContractViolation[] = [];
  if (!isValidEvaluatorId(evaluator.id)) {
    out.push({
      rule: "id",
      message: `${evaluator.id} does not match <installation>/evaluator/<name>/<v>`,
    });
  }
  const outcomes = new Set<boolean>();
  for (const { args, holds } of fixture.cases) {
    const at = JSON.stringify(args);
    try {
      const result = decodeEvaluation(evaluator.id, evaluator.evaluate(args));
      const again = decodeEvaluation(evaluator.id, evaluator.evaluate(args));
      outcomes.add(result.holds);
      if (JSON.stringify(again) !== JSON.stringify(result)) {
        out.push({ rule: "pure", message: `two evaluations of ${at} differ` });
      }
      if (result.holds !== holds) {
        out.push({
          rule: "decides",
          message: `${at} holds ${String(result.holds)}, expected ${String(holds)}`,
        });
      }
    } catch (err) {
      out.push({ rule: "shape", message: `${at}: ${String(err)}` });
    }
  }
  if (outcomes.size < 2) {
    out.push({
      rule: "decides",
      message: "the fixture must reach both a holding and a failing result",
    });
  }
  return out;
}

type ViewParams = Readonly<Record<string, ViewParam>>;
type ArgStrings = Readonly<Record<string, string>>;

export interface ViewFixture<A extends ViewArgs = ViewArgs> {
  /** Runs one statement on a trail, refusing a named parameter the SQL does not name, as `node:sqlite` does. */
  readonly select: (sql: string, params: ViewParams) => readonly unknown[];
  readonly args: ViewArgInput<A>;
  /** The decoded rows the view must return. At least one, so a view that returns nothing cannot pass. */
  readonly rows: readonly unknown[];
  readonly invalidArgs?: readonly { readonly args: ArgStrings; readonly path: readonly string[] }[];
}

const EXTRA_ARG = "notAnArgument";

function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (isRec(value)) {
    const keys = Object.keys(value).toSorted();
    return `{${keys.map((k) => `${JSON.stringify(k)}:${canonical(value[k])}`).join(",")}}`;
  }
  return JSON.stringify(value) ?? "undefined";
}

function refusedAt(view: View, args: ArgStrings): string | undefined {
  const bound = bindView(view, args);
  return bound.ok ? undefined : (bound.issues[0]?.path ?? []).map(String).join(".");
}

function argCases(view: View, fixture: ViewFixture): { args: ArgStrings; path: string[] }[] {
  const omit = (name: string) =>
    Object.fromEntries(Object.entries(fixture.args).filter(([k]) => k !== name));
  return [
    ...(fixture.invalidArgs ?? []).map((bad) => ({ args: bad.args, path: [...bad.path] })),
    { args: { ...fixture.args, [EXTRA_ARG]: "x" }, path: [EXTRA_ARG] },
    ...Object.keys(view.args).map((name) => ({ args: omit(name), path: [name] })),
  ];
}

function sqlParamCount(fixture: ViewFixture, sql: string, params: ViewParams): number {
  return fixture
    .select(`EXPLAIN ${sql}`, params)
    .filter((op) => isRec(op) && op["opcode"] === "Variable")
    .reduce<number>((most, op) => Math.max(most, isRec(op) ? Number(op["p1"]) : 0), 0);
}

function runRows(view: View, fixture: ViewFixture, sql: string, params: ViewParams): string {
  return canonical(decodeViewRows(view, fixture.select(sql, params)));
}

function checkRun(
  view: View,
  fixture: ViewFixture,
  sql: string,
  params: ViewParams,
): ContractViolation[] {
  const declared = Object.keys(params).length;
  let named: number;
  try {
    named = sqlParamCount(fixture, sql, params);
  } catch (err) {
    return [{ rule: "params", message: err instanceof Error ? err.message : String(err) }];
  }
  if (named !== declared) {
    const message = `the SQL names ${String(named)} parameter(s), and ${String(declared)} argument(s) are declared`;
    return [{ rule: "params", message }];
  }
  const out: ContractViolation[] = [];
  const first = runRows(view, fixture, sql, params);
  if (first !== canonical(fixture.rows)) {
    out.push({ rule: "rows", message: `got ${first}, expected ${canonical(fixture.rows)}` });
  }
  if (runRows(view, fixture, sql, params) !== first) {
    out.push({ rule: "pure", message: "two runs with the same args return different rows" });
  }
  return out;
}

/**
 * The view contract: the behaviour telar relies on from every declared view, std or not.
 * Checks §16.1 admission, argument binding, parameter matching, row decoding, and role coverage.
 */
export function checkView<Row, A extends ViewArgs>(
  typed: View<Row, A>,
  typedFixture: ViewFixture<A>,
): ContractViolation[] {
  const view: View = typed;
  const fixture: ViewFixture = typedFixture;
  const out: ContractViolation[] = admitView(view).map((problem) => ({
    rule: problem.path.endsWith(".name") ? "name" : "admit",
    message: `${problem.path}: ${problem.message}`,
  }));
  if (fixture.rows.length === 0) {
    out.push({
      rule: "rows",
      message: "the fixture expects no rows, so an empty view would pass",
    });
  }
  for (const bad of argCases(view, fixture)) {
    const got = refusedAt(view, bad.args);
    const want = bad.path.join(".");
    if (got !== want) {
      const message = `${JSON.stringify(bad.args)} must be refused at ${want || "<root>"}, got ${got ?? "bound"}`;
      out.push({ rule: "args", message });
    }
  }
  const bound = bindView(view, fixture.args);
  if (!bound.ok) {
    const message = `the fixture's args are refused: ${bound.issues.map(issueText).join("; ")}`;
    return [...out, { rule: "args", message }];
  }
  try {
    return [...out, ...checkRun(view, fixture, bound.sql, bound.params)];
  } catch (err) {
    return [...out, { rule: "rows", message: err instanceof Error ? err.message : String(err) }];
  }
}

type QueryParams = Readonly<Record<string, QueryParam>>;

/** @deprecated Use `ViewFixture` instead. */
export interface QueryFixture<A extends QueryArgs = QueryArgs> {
  /** Runs one statement on a trail, refusing a named parameter the SQL does not name, as `node:sqlite` does. */
  readonly select: (sql: string, params: QueryParams) => readonly unknown[];
  readonly args: QueryArgInput<A>;
  /** The decoded rows the query must return. At least one, so a query that returns nothing cannot pass. */
  readonly rows: readonly unknown[];
  readonly invalidArgs?: readonly { readonly args: ArgStrings; readonly path: readonly string[] }[];
}

const QUERY_NAME = /^[a-z][a-z0-9-]*$/;

function refusedQueryAt(query: Query, args: ArgStrings): string | undefined {
  const bound = bindQuery(query, args);
  return bound.ok ? undefined : (bound.issues[0]?.path ?? []).map(String).join(".");
}

function queryArgCases(
  query: Query,
  fixture: QueryFixture,
): { args: ArgStrings; path: string[] }[] {
  const omit = (name: string) =>
    Object.fromEntries(Object.entries(fixture.args).filter(([k]) => k !== name));
  return [
    ...(fixture.invalidArgs ?? []).map((bad) => ({ args: bad.args, path: [...bad.path] })),
    { args: { ...fixture.args, [EXTRA_ARG]: "x" }, path: [EXTRA_ARG] },
    ...Object.keys(query.args).map((name) => ({ args: omit(name), path: [name] })),
  ];
}

function querySqlParamCount(fixture: QueryFixture, sql: string, params: QueryParams): number {
  return fixture
    .select(`EXPLAIN ${sql}`, params)
    .filter((op) => isRec(op) && op["opcode"] === "Variable")
    .reduce<number>((most, op) => Math.max(most, isRec(op) ? Number(op["p1"]) : 0), 0);
}

function runQueryRows(
  query: Query,
  fixture: QueryFixture,
  sql: string,
  params: QueryParams,
): string {
  return canonical(decodeQueryRows(query, fixture.select(sql, params)));
}

function checkQueryRun(
  query: Query,
  fixture: QueryFixture,
  sql: string,
  params: QueryParams,
): ContractViolation[] {
  const declared = Object.keys(params).length;
  let named: number;
  try {
    named = querySqlParamCount(fixture, sql, params);
  } catch (err) {
    return [{ rule: "params", message: err instanceof Error ? err.message : String(err) }];
  }
  if (named !== declared) {
    const message = `the SQL names ${String(named)} parameter(s), and ${String(declared)} argument(s) are declared`;
    return [{ rule: "params", message }];
  }
  const out: ContractViolation[] = [];
  const first = runQueryRows(query, fixture, sql, params);
  if (first !== canonical(fixture.rows)) {
    out.push({ rule: "rows", message: `got ${first}, expected ${canonical(fixture.rows)}` });
  }
  if (runQueryRows(query, fixture, sql, params) !== first) {
    out.push({ rule: "pure", message: "two runs with the same args return different rows" });
  }
  return out;
}

/**
 * The query contract: the behaviour telar relies on from every declared query, std or not.
 * `select` runs the SQL, so the suite needs no runtime of its own.
 * @deprecated Use `checkView` instead.
 */
export function checkQuery<Row, A extends QueryArgs>(
  typed: Query<Row, A>,
  typedFixture: QueryFixture<A>,
): ContractViolation[] {
  const query: Query = typed;
  const fixture: QueryFixture = typedFixture;
  const out: ContractViolation[] = [];
  if (!QUERY_NAME.test(query.name)) {
    out.push({ rule: "name", message: `${query.name} does not match ${String(QUERY_NAME)}` });
  }
  if (fixture.rows.length === 0) {
    out.push({
      rule: "rows",
      message: "the fixture expects no rows, so an empty query would pass",
    });
  }
  for (const bad of queryArgCases(query, fixture)) {
    const got = refusedQueryAt(query, bad.args);
    const want = bad.path.join(".");
    if (got !== want) {
      const message = `${JSON.stringify(bad.args)} must be refused at ${want || "<root>"}, got ${got ?? "bound"}`;
      out.push({ rule: "args", message });
    }
  }
  const bound = bindQuery(query, fixture.args);
  if (!bound.ok) {
    const message = `the fixture's args are refused: ${bound.issues.map(queryIssueText).join("; ")}`;
    return [...out, { rule: "args", message }];
  }
  try {
    return [...out, ...checkQueryRun(query, fixture, bound.sql, bound.params)];
  } catch (err) {
    return [...out, { rule: "rows", message: err instanceof Error ? err.message : String(err) }];
  }
}

export interface ActionCase {
  readonly input: Readonly<Record<string, unknown>>;
  readonly powers?: WorldPowers;
  /** The code the call refuses with; absent when the call succeeds. */
  readonly code?: string;
}

export interface ActionFixture {
  readonly cases: readonly ActionCase[];
}

type ActionOutcome =
  | { readonly kind: "ok"; readonly output: unknown }
  | { readonly kind: "refused"; readonly code: string }
  | { readonly kind: "bare"; readonly message: string };

const ERROR_CODE_RE = /^[A-Z][A-Z0-9_]*$/;

function attempt(
  action: RunnableAction,
  input: ActionCase["input"],
  powers: WorldPowers,
): ActionOutcome {
  try {
    return { kind: "ok", output: action.run(input, powers) };
  } catch (err) {
    const code: unknown =
      typeof err === "object" && err !== null ? Reflect.get(err, "code") : undefined;
    if (typeof code === "string" && ERROR_CODE_RE.test(code)) return { kind: "refused", code };
    return { kind: "bare", message: String(err) };
  }
}

function outcomeText(outcome: ActionOutcome): string {
  return outcome.kind === "ok"
    ? "success"
    : outcome.kind === "refused"
      ? outcome.code
      : "a bare error";
}

function ungrantedPowers(): { readonly powers: WorldPowers; readonly touched: () => boolean } {
  let touched = false;
  const refuseFilesCall = (): never => {
    touched = true;
    throw new PowerError("GRANT_REFUSED", "the contract grants no files power");
  };
  const refuseReadCall = (): never => {
    touched = true;
    throw new PowerError("GRANT_REFUSED", "the contract grants no read power");
  };
  const powers: WorldPowers = Object.freeze({
    roots: {},
    process: (): never => {
      touched = true;
      throw new PowerError("GRANT_REFUSED", "the contract grants no process power");
    },
    files: {
      read: refuseFilesCall,
      write: refuseFilesCall,
      remove: refuseFilesCall,
      removeDir: refuseFilesCall,
      checkWritable: refuseFilesCall,
    },
    network: (): never => {
      touched = true;
      throw new PowerError("GRANT_REFUSED", "the contract grants no network power");
    },
    read: {
      case: refuseReadCall,
      lineage: refuseReadCall,
      seats: refuseReadCall,
      query: refuseReadCall,
      rules: refuseReadCall,
      instanceCase: refuseReadCall,
    },
  });
  return { powers, touched: () => touched };
}

/**
 * The action contract: what the host relies on when it runs an action and records its outcome.
 * Each case runs one input in a world the case supplies and names the code it refuses with, if any.
 */
export function checkAction(action: RunnableAction, fixture: ActionFixture): ContractViolation[] {
  const out: ContractViolation[] = [];
  if (!isValidActionId(action.id)) {
    out.push({ rule: "id", message: `${action.id} does not match <namespace>/action/<name>/<v>` });
  }
  for (const c of fixture.cases) {
    const where = JSON.stringify(c.input);
    const powers = c.powers ?? hostWorldPowers();
    const first = attempt(action, c.input, powers);
    if (first.kind === "bare") {
      out.push({
        rule: "outcome",
        message: `${where}: threw ${first.message} without an UPPER_SNAKE code`,
      });
    }
    if (
      first.kind === "ok" &&
      JSON.stringify(JSON.parse(JSON.stringify(first.output))) !== JSON.stringify(first.output)
    ) {
      out.push({
        rule: "outcome",
        message: `${where}: the output does not round-trip through JSON`,
      });
    }
    if (outcomeText(first) !== (c.code ?? "success")) {
      out.push({
        rule: "outcome",
        message: `${where}: ${outcomeText(first)}, expected ${c.code ?? "success"}`,
      });
    }
    const again = attempt(action, c.input, powers);
    if (outcomeText(again) !== outcomeText(first)) {
      out.push({
        rule: "repeat",
        message: `${where}: ${outcomeText(first)}, then ${outcomeText(again)}`,
      });
    }
    const ungranted = ungrantedPowers();
    const refused = attempt(action, c.input, ungranted.powers);
    if (ungranted.touched() && outcomeText(refused) !== "GRANT_REFUSED") {
      out.push({
        rule: "grant",
        message: `${where}: with no grant it ended in ${outcomeText(refused)}, not GRANT_REFUSED`,
      });
    }
  }
  return out;
}
