import { compile, type Installation } from "./compile.js";
import {
  EvaluatorError,
  decodeEvaluation,
  type AnyEvaluator,
  type Evaluation,
} from "./evaluator.js";
import {
  UpcasterError,
  decodeUpcast,
  decodeUpcastInput,
  type AnyUpcaster,
  type Upcast,
} from "./upcaster.js";
import {
  QueryError,
  bindQuery,
  decodeQueryRows,
  issueText as queryIssueText,
  queryUsage,
  type Query,
  type QueryArgInput,
  type QueryArgs,
} from "./query.js";
import {
  ViewError,
  admitView,
  bindView,
  decodeViewRows,
  interpolateTemplate,
  issueText,
  viewMeta,
  viewUsage,
  type View,
  type ViewArgInput,
  type ViewMeta,
  type ViewParam,
} from "./view.js";
import { ObserverError, type AnyObserver } from "./observer.js";
import { ActionError, type RunnableAction } from "./pieces.js";
import {
  PowerError,
  hostWorldPowers,
  type WorldNetworkRequest,
  type WorldNetworkResponse,
} from "./powers.js";
import { RunnerError, type AnyRunner, type RunnerPoint } from "./runner.js";
import { RuntimeError, type AnyRuntime } from "./runtime.js";
import { SurfaceError, routeSurface, type AnySurface } from "./surface.js";
import { terminalSurface } from "./std/terminal-surface.js";
import { SourceError, type AnySource, type SourcesConfig } from "./source.js";
import type { TelarScenarioV1 } from "./scenario/types.js";
import { mergeSeating, type Seating } from "./seating.js";
import type { TelarSpecV1 } from "./types.js";

type Rec = Readonly<Record<string, unknown>>;

export interface AdmissionProblem {
  readonly path: string;
  readonly message: string;
  readonly fix: string;
}

export interface CheckWarning {
  readonly path: string;
  readonly message: string;
  readonly fix: string;
}

export interface CheckWarnPowers {
  readonly network?: (req: WorldNetworkRequest) => WorldNetworkResponse;
}

export interface InstallationConfigBase<
  Runners extends readonly AnyRunner[] = readonly [],
  Sources extends readonly AnySource[] = readonly [],
> {
  readonly name: string;
  readonly seating?: Seating<Runners> | undefined;
  readonly surfaces?: Readonly<Record<string, Readonly<Record<string, unknown>>>> | undefined;
  readonly sources?: SourcesConfig<Sources> | undefined;
  readonly slots?: TelarSpecV1["roster"]["slots"];
  readonly diskBudgetBytes?: number | undefined;
  readonly sharedCaches?: Readonly<Record<string, { readonly maxBytes: number }>> | undefined;
}

interface ViewTrailProof<Row = unknown, A extends QueryArgs = QueryArgs> {
  readonly view: View<Row, A>;
  readonly query?: undefined;
  readonly args?: ViewArgInput<A>;
  readonly rows: readonly Row[];
}

interface QueryTrailProof<Row = unknown, A extends QueryArgs = QueryArgs> {
  /** @deprecated Use `view` with `defineView` instead. */
  readonly query: Query<Row, A>;
  readonly view?: undefined;
  readonly args?: QueryArgInput<A>;
  readonly rows: readonly Row[];
}

/** Runs a declared view (or deprecated query) on the scenario's trail, as `telar query` runs it, and expects its decoded rows. */
export type TrailProof<Row = unknown, A extends QueryArgs = QueryArgs> =
  | ViewTrailProof<Row, A>
  | QueryTrailProof<Row, A>;

/**
 * One scenario `telar test` runs. With `failsWith` it is a mutant: it must fail, and its failure
 * output must contain that text (name the refusal code where the failure has one). A test that
 * must fail takes no proofs.
 */
export type InstallationTest =
  | {
      readonly scenario: TelarScenarioV1;
      readonly proofs?: readonly TrailProof[];
      readonly failsWith?: undefined;
    }
  | {
      readonly scenario: TelarScenarioV1;
      readonly failsWith: string;
      readonly proofs?: undefined;
    };

export interface DeclareFrame<Name extends string = string> {
  readonly type: "declare";
  readonly v: 1;
  readonly name: Name;
  readonly capabilities: readonly string[];
  readonly opens: readonly string[];
  readonly fills: readonly string[];
  readonly wraps: readonly string[];
}

export type InstallationCallReply =
  | { readonly type: "answer"; readonly id: string; readonly value: unknown }
  | {
      readonly type: "error";
      readonly id: string;
      readonly code: string;
      readonly message: string;
    };

export class PluginCallError extends Error {
  override readonly name: string = "PluginCallError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

export interface DefineInstallationInput<
  Name extends string = string,
  InputConfig extends InstallationConfigBase<Runners, Sources> = InstallationConfigBase,
  OutputConfig extends InstallationConfigBase<Runners, Sources> = InputConfig,
  Runners extends readonly AnyRunner[] = readonly [],
  Sources extends readonly AnySource[] = readonly [],
> {
  readonly name: Name;
  readonly config?: (settings: InputConfig) => OutputConfig;
  readonly spec: (config: OutputConfig) => Installation | TelarSpecV1;
  readonly pack?: (config: OutputConfig, spec: TelarSpecV1) => readonly unknown[];
  readonly test?: (config: OutputConfig, spec: TelarSpecV1) => Iterable<InstallationTest>;
  readonly admit?: (config: OutputConfig) => readonly AdmissionProblem[];
  readonly warn?: (config: OutputConfig, powers: CheckWarnPowers) => readonly CheckWarning[];
  readonly fills?: Readonly<Record<string, (args: unknown) => unknown>>;
  readonly views?: readonly View[];
  /** @deprecated Use `views` with `defineView` instead. */
  readonly queries?: readonly Query[];
  readonly runners?: Runners;
  readonly runtimes?: readonly AnyRuntime[];
  readonly surfaces?: readonly AnySurface[];
  readonly sources?: Sources;
  readonly evaluators?: readonly AnyEvaluator[];
  readonly upcasters?: readonly AnyUpcaster[];
  readonly observers?: readonly AnyObserver[];
  readonly actions?: readonly RunnableAction[];
  readonly seating?: Seating<Runners>;
  readonly capabilities?: readonly string[];
  readonly opens?: readonly string[];
  readonly wraps?: readonly string[];
}

export type ConfiguredInstallation<
  OutputConfig extends InstallationConfigBase<Runners, Sources>,
  Runners extends readonly AnyRunner[] = readonly [],
  Sources extends readonly AnySource[] = readonly [],
> = OutputConfig & {
  readonly spec: TelarSpecV1;
};

export interface DefinedInstallation<
  Name extends string = string,
  InputConfig extends InstallationConfigBase<Runners, Sources> = InstallationConfigBase,
  OutputConfig extends InstallationConfigBase<Runners, Sources> = InputConfig,
  Runners extends readonly AnyRunner[] = readonly [],
  Sources extends readonly AnySource[] = readonly [],
> {
  readonly name: Name;
  readonly runners: Runners;
  readonly sources: Sources;
  readonly declare: DeclareFrame<Name>;
  readonly config: (
    settings: InputConfig,
  ) => ConfiguredInstallation<OutputConfig, Runners, Sources>;
  readonly call: (frame: unknown) => InstallationCallReply;
}

export type SeatingFor<I> =
  I extends DefinedInstallation<string, never, never, infer Runners, readonly AnySource[]>
    ? Seating<Runners>
    : I extends { readonly runners: infer Runners extends readonly AnyRunner[] }
      ? Seating<Runners>
      : never;

export type SourcesFor<I> = I extends {
  readonly sources: infer Sources extends readonly AnySource[];
}
  ? SourcesConfig<Sources>
  : never;

function isRec(value: unknown): value is Rec {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

interface RuntimeConfigBase {
  readonly name: string;
  readonly seating?: Seating<readonly AnyRunner[]> | undefined;
  readonly surfaces?: Readonly<Record<string, Readonly<Record<string, unknown>>>> | undefined;
  readonly sources?: SourcesConfig<readonly AnySource[]> | undefined;
  readonly slots?: TelarSpecV1["roster"]["slots"];
  readonly diskBudgetBytes?: number | undefined;
  readonly sharedCaches?: Readonly<Record<string, { readonly maxBytes: number }>> | undefined;
}

function isConfigBase(value: unknown): value is RuntimeConfigBase {
  return isRec(value) && typeof value["name"] === "string";
}

function isCompiledSpec(value: unknown): value is TelarSpecV1 {
  return isRec(value) && value["format"] === "telar.spec/1";
}

function existingCompiledSpec(value: object): TelarSpecV1 | undefined {
  if (!("spec" in value)) return undefined;
  return isCompiledSpec(value.spec) ? value.spec : undefined;
}

function compileSpecValue(value: Installation | TelarSpecV1): TelarSpecV1 {
  return "kind" in value ? compile(value) : value;
}

function errorReply(id: string, code: string, message: string): InstallationCallReply {
  const clean = message.trim();
  return { type: "error", id, code, message: clean.length > 0 ? clean : code };
}

function readConfigArg(args: unknown, input: RuntimeInstallInput): RuntimeConfigBase {
  const raw: RuntimeConfigBase =
    isRec(args) && isConfigBase(args["config"]) ? args["config"] : { name: input.name };
  if (input.config !== undefined && existingCompiledSpec(raw) === undefined) {
    return input.config(raw);
  }
  return raw;
}

interface RuntimeInstallInput {
  readonly name: string;
  config?(settings: RuntimeConfigBase): RuntimeConfigBase;
  spec(config: RuntimeConfigBase): Installation | TelarSpecV1;
  pack?(config: RuntimeConfigBase, spec: TelarSpecV1): readonly unknown[];
  test?(config: RuntimeConfigBase, spec: TelarSpecV1): Iterable<InstallationTest>;
  admit?(config: RuntimeConfigBase): readonly AdmissionProblem[];
  warn?(config: RuntimeConfigBase, powers: CheckWarnPowers): readonly CheckWarning[];
  readonly fills?: Readonly<Record<string, (args: unknown) => unknown>>;
  readonly views?: readonly View[];
  readonly queries?: readonly Query[];
  readonly runners?: readonly AnyRunner[];
  readonly runtimes?: readonly AnyRuntime[];
  readonly surfaces?: readonly AnySurface[];
  readonly sources?: readonly AnySource[];
  readonly evaluators?: readonly AnyEvaluator[];
  readonly upcasters?: readonly AnyUpcaster[];
  readonly observers?: readonly AnyObserver[];
  readonly actions?: readonly RunnableAction[];
  readonly seating?: Seating<readonly AnyRunner[]>;
  readonly capabilities?: readonly string[];
  readonly opens?: readonly string[];
  readonly wraps?: readonly string[];
}

function checkWarnPowers(hasNetworkCapability: boolean): CheckWarnPowers {
  if (!hasNetworkCapability || typeof Reflect.get(globalThis, "__telar_network") !== "function") {
    return Object.freeze({});
  }
  const world = hostWorldPowers();
  return Object.freeze({
    network(req: WorldNetworkRequest): WorldNetworkResponse {
      const method = (req.method ?? "GET").toUpperCase();
      if (method !== "GET" && method !== "HEAD") {
        throw new PowerError(
          "GRANT_REFUSED",
          `install:warn network power is read-only (GET and HEAD only, got ${method})`,
        );
      }
      return world.network(req);
    },
  });
}

function viewTable(views: readonly View[]): ReadonlyMap<string, View> {
  const table = new Map<string, View>();
  for (const view of views) {
    if (table.has(view.name)) {
      throw new ViewError("INVALID_VIEW", `view ${view.name} is declared twice`);
    }
    table.set(view.name, view);
  }
  return table;
}

function queryTable(
  queries: readonly Query[],
  views: ReadonlyMap<string, View>,
): ReadonlyMap<string, Query> {
  const table = new Map<string, Query>();
  for (const query of queries) {
    if (views.has(query.name) || table.has(query.name)) {
      throw new QueryError("INVALID_QUERY", `query ${query.name} is declared twice`);
    }
    table.set(query.name, query);
  }
  return table;
}

type ViewResolution =
  | {
      readonly ok: true;
      readonly sql: string;
      readonly params: Readonly<Record<string, ViewParam>>;
      readonly args: Readonly<Record<string, string>>;
      readonly meta: ViewMeta;
    }
  | { readonly ok: false; readonly code: string; readonly message: string; readonly fix: string };

function resolveDeprecatedQuery(query: Query, given: readonly string[]): ViewResolution {
  const usage = `Run ${queryUsage(query)}.`;
  const names = Object.keys(query.args);
  if (given.length !== names.length) {
    const message = `query ${query.name} takes ${String(names.length)} argument(s), got ${String(given.length)}`;
    return { ok: false, code: "INVALID_QUERY_ARGS", message, fix: usage };
  }
  const argMap = Object.fromEntries(names.map((arg, i) => [arg, given[i] ?? ""]));
  const bound = bindQuery(query, argMap);
  if (!bound.ok) {
    const message = `query ${query.name}: ${bound.issues.map(queryIssueText).join("; ")}`;
    return { ok: false, code: "INVALID_QUERY_ARGS", message, fix: usage };
  }
  const meta: ViewMeta = {
    name: query.name,
    summary: "",
    args: Object.entries(query.args).map(([argName, arg]) => ({
      name: argName,
      ...(arg.description !== undefined ? { description: arg.description } : {}),
    })),
    columns: {},
    show: [],
    match: [],
    limit: 0,
    next: [],
    examples: [],
  };
  return { ok: true, sql: bound.sql, params: bound.params, args: argMap, meta };
}

function resolveView(
  views: ReadonlyMap<string, View>,
  queries: ReadonlyMap<string, Query>,
  args: unknown,
): ViewResolution {
  const name = isRec(args) ? args["name"] : undefined;
  const raw: unknown = isRec(args) ? args["args"] : undefined;
  const given = Array.isArray(raw)
    ? raw.filter((arg): arg is string => typeof arg === "string")
    : [];
  const view = typeof name === "string" ? views.get(name) : undefined;
  if (view === undefined) {
    const query = typeof name === "string" ? queries.get(name) : undefined;
    if (query !== undefined) return resolveDeprecatedQuery(query, given);
    const known = [...[...views.values()].map(viewUsage), ...[...queries.values()].map(queryUsage)];
    return {
      ok: false,
      code: "UNKNOWN_QUERY",
      message: `the installation declares no view ${JSON.stringify(name)}`,
      fix: `${known.length > 0 ? `Run one of: ${known.join(", ")}. ` : ""}Declare a view in defineInstallation({ views }).`,
    };
  }
  const problems = admitView(view);
  if (problems.length > 0) {
    const first = problems[0];
    return {
      ok: false,
      code: "INVALID_VIEW",
      message: problems.map((p) => `${p.path}: ${p.message}`).join("; "),
      fix: first?.fix ?? "Fix the view declaration and run telar check.",
    };
  }
  const usage = `Run ${viewUsage(view)}.`;
  const names = Object.keys(view.args);
  if (given.length !== names.length) {
    const message = `view ${view.name} takes ${String(names.length)} argument(s), got ${String(given.length)}`;
    return { ok: false, code: "INVALID_QUERY_ARGS", message, fix: usage };
  }
  const argMap = Object.fromEntries(names.map((arg, i) => [arg, given[i] ?? ""]));
  const bound = bindView(view, argMap);
  if (!bound.ok) {
    const message = `view ${view.name}: ${bound.issues.map(issueText).join("; ")}`;
    return { ok: false, code: "INVALID_QUERY_ARGS", message, fix: usage };
  }
  const baseMeta = viewMeta(view);
  const meta: ViewMeta = {
    ...baseMeta,
    ...(baseMeta.empty !== undefined ? { empty: interpolateTemplate(baseMeta.empty, argMap) } : {}),
    next: baseMeta.next.map((cmd) => interpolateTemplate(cmd, argMap)),
  };
  return { ok: true, sql: bound.sql, params: bound.params, args: argMap, meta };
}

function proofWire(
  views: ReadonlyMap<string, View>,
  queries: ReadonlyMap<string, Query>,
  proof: TrailProof,
): unknown {
  if (proof.view !== undefined) {
    const { view } = proof;
    if (views.get(view.name) !== view) {
      throw new ViewError(
        "UNKNOWN_QUERY",
        `proof view ${view.name} is not declared; list it in defineInstallation({ views })`,
      );
    }
    const bound = bindView(view, proof.args ?? {});
    if (!bound.ok) {
      const detail = bound.issues.map(issueText).join("; ");
      throw new ViewError("INVALID_QUERY_ARGS", `proof of ${view.name}: ${detail}`);
    }
    return {
      view: view.name,
      sql: bound.sql,
      params: bound.params,
      args: proof.args ?? {},
      rows: proof.rows,
    };
  }
  const { query } = proof;
  if (queries.get(query.name) !== query && views.get(query.name) !== query) {
    throw new QueryError(
      "UNKNOWN_QUERY",
      `proof query ${query.name} is not declared; list it in defineInstallation({ queries })`,
    );
  }
  const bound = bindQuery(query, proof.args ?? {});
  if (!bound.ok) {
    const detail = bound.issues.map(queryIssueText).join("; ");
    throw new QueryError("INVALID_QUERY_ARGS", `proof of ${query.name}: ${detail}`);
  }
  return {
    query: query.name,
    sql: bound.sql,
    params: bound.params,
    args: proof.args ?? {},
    rows: proof.rows,
  };
}

function formatInstallationTest(
  views: ReadonlyMap<string, View>,
  queries: ReadonlyMap<string, Query>,
  test: InstallationTest,
): unknown {
  return test.proofs === undefined
    ? test
    : { ...test, proofs: test.proofs.map((proof) => proofWire(views, queries, proof)) };
}

function viewRows(
  views: ReadonlyMap<string, View>,
  queries: ReadonlyMap<string, Query>,
  args: unknown,
): readonly unknown[] {
  const name = isRec(args) ? args["name"] : undefined;
  const view = typeof name === "string" ? views.get(name) : undefined;
  if (view !== undefined) {
    return decodeViewRows(view, isRec(args) ? args["rows"] : undefined);
  }
  const query = typeof name === "string" ? queries.get(name) : undefined;
  if (query !== undefined) {
    return decodeQueryRows(query, isRec(args) ? args["rows"] : undefined);
  }
  throw new ViewError("UNKNOWN_QUERY", `no declared view named ${JSON.stringify(name)}`);
}

const RUNNER_FILL_POINTS = ["runner:wake", "runner:poll", "runner:end"] as const;
const isRuntimePoint = (p: string): p is Parameters<AnyRuntime["dispatch"]>[0] =>
  p.startsWith("runtime:");

function runnerTable(
  installationName: string,
  runners: readonly AnyRunner[],
  fills: Readonly<Record<string, (args: unknown) => unknown>>,
): ReadonlyMap<string, AnyRunner> {
  const table = new Map<string, AnyRunner>();
  const prefix = `${installationName}/runner/`;
  for (const runner of runners) {
    if (!runner.id.startsWith(prefix) && !runner.id.startsWith("telar.std/runner/")) {
      throw new RunnerError(
        "INVALID_RUNNER",
        `runner id ${JSON.stringify(runner.id)} must belong to installation ${JSON.stringify(installationName)} or telar.std`,
      );
    }
    if (table.has(runner.id)) {
      throw new RunnerError("INVALID_RUNNER", `runner ${runner.id} is declared twice`);
    }
    table.set(runner.id, runner);
  }
  if (table.size > 0) {
    for (const point of RUNNER_FILL_POINTS) {
      if (point in fills) {
        throw new RunnerError(
          "INVALID_RUNNER",
          `do not declare both runners and fills[${JSON.stringify(point)}]`,
        );
      }
    }
  }
  return table;
}

function resolveRunner(runners: ReadonlyMap<string, AnyRunner>, args: unknown): AnyRunner {
  const id = isRec(args) ? args["runner"] : undefined;
  const runner = typeof id === "string" ? runners.get(id) : undefined;
  if (runner === undefined) {
    throw new RunnerError("UNKNOWN_RUNNER", `no declared runner named ${JSON.stringify(id)}`);
  }
  return runner;
}

function callRunnerPoint(
  runners: ReadonlyMap<string, AnyRunner>,
  point: RunnerPoint,
  args: unknown,
): unknown {
  return resolveRunner(runners, args).dispatch(point, args, hostWorldPowers());
}

function runtimeTable(name: string, list: readonly AnyRuntime[]): ReadonlyMap<string, AnyRuntime> {
  const m = new Map<string, AnyRuntime>();
  for (const r of list) {
    if (
      (!r.id.startsWith(`${name}/runtime/`) && !r.id.startsWith("telar.std/runtime/")) ||
      m.has(r.id)
    )
      throw new RuntimeError("INVALID_RUNTIME", `invalid runtime ${r.id}`);
    m.set(r.id, r);
  }
  return m;
}

function getRuntime(m: ReadonlyMap<string, AnyRuntime>, args: unknown): AnyRuntime {
  const p = isRec(args) && isRec(args["profile"]) ? args["profile"]["runtime"] : undefined;
  const id = isRec(args) ? (args["runtime"] ?? p) : undefined;
  const r = typeof id === "string" ? m.get(id) : undefined;
  if (!r) throw new RuntimeError("UNKNOWN_RUNTIME", `unknown runtime ${JSON.stringify(id)}`);
  return r;
}

function surfaceTable(name: string, list: readonly AnySurface[]): ReadonlyMap<string, AnySurface> {
  const m = new Map<string, AnySurface>([[terminalSurface.id, terminalSurface]]);
  for (const s of list) {
    if (s === terminalSurface) continue;
    const ok = s.id.startsWith(`${name}/surface/`) || s.id.startsWith("telar.std/surface/");
    if (!ok || m.has(s.id)) throw new SurfaceError("INVALID_SURFACE", `invalid surface ${s.id}`);
    m.set(s.id, s);
  }
  return m;
}
function getSurface(m: ReadonlyMap<string, AnySurface>, args: unknown): AnySurface {
  const id = isRec(args) ? (args["surface"] ?? terminalSurface.id) : terminalSurface.id;
  const s = typeof id === "string" ? m.get(id) : undefined;
  if (!s) throw new SurfaceError("UNKNOWN_SURFACE", `unknown surface ${JSON.stringify(id)}`);
  return s;
}

function sourceTable(sources: readonly AnySource[]): ReadonlyMap<string, AnySource> {
  const table = new Map<string, AnySource>();
  for (const source of sources) {
    if (table.has(source.id)) {
      throw new SourceError("INVALID_SOURCE", `source ${source.id} is declared twice`);
    }
    table.set(source.id, source);
  }
  return table;
}

const EVALUATOR_POINT = "evaluator:";

function evaluatorTable(
  installationName: string,
  evaluators: readonly AnyEvaluator[],
  fills: Readonly<Record<string, (args: unknown) => unknown>>,
): ReadonlyMap<string, AnyEvaluator> {
  for (const point of Object.keys(fills)) {
    if (point.startsWith("check:") || point.startsWith(EVALUATOR_POINT)) {
      throw new EvaluatorError(
        "INVALID_EVALUATOR",
        `fills[${JSON.stringify(point)}] is not a fill point; declare the evaluator with defineEvaluator and list it in evaluators`,
      );
    }
  }
  const table = new Map<string, AnyEvaluator>();
  for (const evaluator of evaluators) {
    if (!evaluator.id.startsWith(`${installationName}/evaluator/`)) {
      throw new EvaluatorError(
        "INVALID_EVALUATOR",
        `evaluator id ${JSON.stringify(evaluator.id)} must belong to installation ${JSON.stringify(installationName)}`,
      );
    }
    if (table.has(evaluator.id)) {
      throw new EvaluatorError("INVALID_EVALUATOR", `evaluator ${evaluator.id} is declared twice`);
    }
    table.set(evaluator.id, evaluator);
  }
  return table;
}

const UPCASTER_POINT = "upcaster:";

function upcasterTable(
  installationName: string,
  upcasters: readonly AnyUpcaster[],
): ReadonlyMap<string, AnyUpcaster> {
  const table = new Map<string, AnyUpcaster>();
  for (const upcaster of upcasters) {
    if (!upcaster.id.startsWith(`${installationName}/upcaster/`)) {
      throw new UpcasterError(
        "INVALID_UPCASTER",
        `upcaster id ${JSON.stringify(upcaster.id)} must belong to installation ${JSON.stringify(installationName)}`,
      );
    }
    if (table.has(upcaster.id)) {
      throw new UpcasterError("INVALID_UPCASTER", `upcaster ${upcaster.id} is declared twice`);
    }
    table.set(upcaster.id, upcaster);
  }
  return table;
}

function callUpcaster(
  upcasters: ReadonlyMap<string, AnyUpcaster>,
  point: string,
  args: unknown,
): Upcast {
  const id = point.slice(UPCASTER_POINT.length);
  const upcaster = upcasters.get(id);
  if (upcaster === undefined) {
    throw new UpcasterError("UNKNOWN_UPCASTER", `no declared upcaster named ${JSON.stringify(id)}`);
  }
  return decodeUpcast(id, upcaster.upcast(decodeUpcastInput(id, args)));
}

function callEvaluator(
  evaluators: ReadonlyMap<string, AnyEvaluator>,
  point: string,
  args: unknown,
): Evaluation {
  const id = point.slice(EVALUATOR_POINT.length);
  const evaluator = evaluators.get(id);
  if (evaluator === undefined) {
    throw new EvaluatorError(
      "UNKNOWN_EVALUATOR",
      `no declared evaluator named ${JSON.stringify(id)}`,
    );
  }
  if (!isRec(args)) {
    throw new EvaluatorError("INVALID_INPUT", `evaluator ${id} args must be an object`);
  }
  return decodeEvaluation(id, evaluator.evaluate(args));
}

function actionTable(
  installationName: string,
  actions: readonly RunnableAction[],
): ReadonlyMap<string, RunnableAction> {
  const table = new Map<string, RunnableAction>();
  for (const action of actions) {
    const ns = action.id.slice(0, action.id.indexOf("/action/"));
    if (ns !== installationName && ns !== "telar.std") {
      throw new ActionError(
        "INVALID_ACTION",
        `action id ${JSON.stringify(action.id)} must belong to installation ${JSON.stringify(installationName)} or be a std action`,
      );
    }
    if (table.has(action.id)) {
      throw new ActionError("INVALID_ACTION", `action ${action.id} is declared twice`);
    }
    table.set(action.id, action);
  }
  return table;
}

function runAction(actions: ReadonlyMap<string, RunnableAction>, args: unknown): unknown {
  const id = isRec(args) ? args["action"] : undefined;
  const action = typeof id === "string" ? actions.get(id) : undefined;
  if (action === undefined) {
    throw new ActionError("UNKNOWN_ACTION", `no declared action named ${JSON.stringify(id)}`);
  }
  const input = isRec(args) ? args["input"] : undefined;
  if (!isRec(input)) {
    throw new ActionError("INVALID_INPUT", `action ${action.id} input must be an object`);
  }
  return action.run(input, hostWorldPowers());
}

function observerTable(observers: readonly AnyObserver[]): ReadonlyMap<string, AnyObserver> {
  const table = new Map<string, AnyObserver>();
  for (const observer of observers) {
    if (table.has(observer.id)) {
      throw new ObserverError("INVALID_OBSERVER", `observer ${observer.id} is declared twice`);
    }
    table.set(observer.id, observer);
  }
  return table;
}

function resolveObserver(observers: ReadonlyMap<string, AnyObserver>, args: unknown): AnyObserver {
  const id = isRec(args) ? args["observer"] : undefined;
  const observer = typeof id === "string" ? observers.get(id) : undefined;
  if (observer === undefined) {
    throw new ObserverError("UNKNOWN_OBSERVER", `no declared observer named ${JSON.stringify(id)}`);
  }
  return observer;
}

function resolveSource(sources: ReadonlyMap<string, AnySource>, args: unknown): AnySource {
  const id = isRec(args) ? args["source"] : undefined;
  const source = typeof id === "string" ? sources.get(id) : undefined;
  if (source === undefined) {
    throw new SourceError("UNKNOWN_SOURCE", `no declared source named ${JSON.stringify(id)}`);
  }
  return source;
}

export function defineInstallation<
  const Name extends string,
  InputConfig extends InstallationConfigBase<Runners, Sources>,
  OutputConfig extends InstallationConfigBase<Runners, Sources> = InputConfig,
  const Runners extends readonly AnyRunner[] = readonly [],
  const Sources extends readonly AnySource[] = readonly [],
>(
  input: DefineInstallationInput<Name, InputConfig, OutputConfig, Runners, Sources> & {
    readonly config: (settings: InputConfig) => OutputConfig;
  },
): DefinedInstallation<Name, InputConfig, OutputConfig, Runners, Sources>;
export function defineInstallation<
  const Name extends string,
  const Runners extends readonly AnyRunner[] = readonly [],
  const Sources extends readonly AnySource[] = readonly [],
>(
  input: Omit<
    DefineInstallationInput<
      Name,
      InstallationConfigBase<Runners, Sources>,
      InstallationConfigBase<Runners, Sources>,
      Runners,
      Sources
    >,
    "config"
  >,
): DefinedInstallation<
  Name,
  InstallationConfigBase<Runners, Sources>,
  InstallationConfigBase<Runners, Sources>,
  Runners,
  Sources
>;
export function defineInstallation(
  input: RuntimeInstallInput,
): DefinedInstallation<
  string,
  RuntimeConfigBase,
  RuntimeConfigBase,
  readonly AnyRunner[],
  readonly AnySource[]
> {
  const fills = input.fills ?? {};
  const views = viewTable(input.views ?? []);
  const queries = queryTable(input.queries ?? [], views);
  const runnerList = Object.freeze([...(input.runners ?? [])]);
  const runners = runnerTable(input.name, runnerList, fills);
  const runtimes = runtimeTable(input.name, input.runtimes ?? []);
  const surfaces = surfaceTable(input.name, input.surfaces ?? []);
  const sourceList = Object.freeze([...(input.sources ?? [])]);
  const sources = sourceTable(sourceList);
  const evaluators = evaluatorTable(input.name, input.evaluators ?? [], fills);
  const upcasters = upcasterTable(input.name, input.upcasters ?? []);
  const observers = observerTable(input.observers ?? []);
  const actions = actionTable(input.name, input.actions ?? []);
  const fillKeys = [
    ...Object.keys(fills),
    ...(runners.size > 0 ? RUNNER_FILL_POINTS : []),
    ...(runtimes.size > 0
      ? [
          "runtime:start",
          "runtime:outcome",
          "runtime:transcript-path",
          "runtime:resume-cmd",
          "runtime:since",
          "runtime:end",
        ]
      : []),
    ...([...runtimes.values()].some((r) => r.history) ? ["runtime:history"] : []),
    "surface:inbox",
    "surface:attach",
    ...(sources.size > 0 ? ["source:poll"] : []),
    ...[...evaluators.keys()].map((id) => `${EVALUATOR_POINT}${id}`),
    ...[...upcasters.keys()].map((id) => `${UPCASTER_POINT}${id}`),
    ...(observers.size > 0 ? ["observer:observe"] : []),
    ...(actions.size > 0 ? ["action:run"] : []),
    ...(input.warn !== undefined ? ["install:warn"] : []),
  ];
  const declare: DeclareFrame = Object.freeze({
    type: "declare",
    v: 1,
    name: input.name,
    capabilities: Object.freeze([...(input.capabilities ?? [])]),
    opens: Object.freeze([...(input.opens ?? [])]),
    fills: Object.freeze(fillKeys),
    wraps: Object.freeze([...(input.wraps ?? [])]),
  });

  let testStream: Iterator<InstallationTest> | undefined;

  const pullTest = (id: string): InstallationCallReply => {
    if (testStream === undefined) {
      return errorReply(id, "INVALID_INPUT", "install:test next called without an active stream");
    }
    try {
      const step = testStream.next();
      if (step.done === true) {
        testStream = undefined;
        return { type: "answer", id, value: { done: true } };
      }
      return {
        type: "answer",
        id,
        value: { done: false, test: formatInstallationTest(views, queries, step.value) },
      };
    } catch (err) {
      testStream = undefined;
      throw err;
    }
  };

  const mergeConfigSlots = (compiled: TelarSpecV1, cfg: RuntimeConfigBase): TelarSpecV1 => {
    if (cfg.slots === undefined) return compiled;
    const merged: Record<string, NonNullable<TelarSpecV1["roster"]["slots"]>[string]> = {
      ...compiled.roster.slots,
    };
    for (const [k, v] of Object.entries(cfg.slots)) {
      if (v !== undefined) merged[k] = v;
    }
    if (Object.keys(merged).length === 0) return compiled;
    return {
      ...compiled,
      roster: {
        ...compiled.roster,
        slots: merged,
      },
    };
  };

  const resolveCompiledSpec = (cfg: RuntimeConfigBase): TelarSpecV1 => {
    const existing = existingCompiledSpec(cfg);
    if (existing !== undefined) return mergeConfigSlots(existing, cfg);
    return mergeConfigSlots(compileSpecValue(input.spec(cfg)), cfg);
  };

  const config = (
    settings: RuntimeConfigBase,
  ): ConfiguredInstallation<RuntimeConfigBase, readonly AnyRunner[], readonly AnySource[]> => {
    const normalized = input.config !== undefined ? input.config(settings) : settings;
    const compiled = resolveCompiledSpec(normalized);
    const seating = mergeSeating(input.seating, normalized.seating);
    return { ...normalized, ...(seating !== undefined ? { seating } : {}), spec: compiled };
  };

  const call = (frame: unknown): InstallationCallReply => {
    const id = isRec(frame) && typeof frame["id"] === "string" ? frame["id"] : "unknown";
    if (!isRec(frame) || frame["type"] !== "call") {
      const got = isRec(frame) ? frame["type"] : typeof frame;
      return errorReply(id, "UNEXPECTED_FRAME", `Expected call frame, got ${String(got)}`);
    }
    if (frame["wrap"] === true) {
      return errorReply(id, "UNSUPPORTED_WRAP", "wrap calls are not supported");
    }
    const point = frame["point"];
    const args = frame["args"];
    if (typeof point !== "string") {
      return errorReply(id, "UNKNOWN_POINT", `Unsupported extension point ${String(point)}`);
    }
    try {
      if (point === "install:admit") {
        const cfg = readConfigArg(args, input);
        const problems = input.admit !== undefined ? [...input.admit(cfg)] : [];
        return { type: "answer", id, value: problems };
      }
      if (point === "install:warn") {
        const cfg = readConfigArg(args, input);
        const warnings =
          input.warn !== undefined
            ? [...input.warn(cfg, checkWarnPowers(declare.capabilities.includes("network")))]
            : [];
        return { type: "answer", id, value: warnings };
      }
      if (point === "install:spec") {
        const cfg = readConfigArg(args, input);
        return { type: "answer", id, value: resolveCompiledSpec(cfg) };
      }
      if (point === "install:pack") {
        const cfg = readConfigArg(args, input);
        const compiled = resolveCompiledSpec(cfg);
        const scenarios = input.pack !== undefined ? [...input.pack(cfg, compiled)] : [];
        return { type: "answer", id, value: scenarios };
      }
      if (point === "install:test") {
        if (isRec(args) && args["next"] === true) {
          return pullTest(id);
        }
        if (isRec(args) && args["stream"] === true) {
          testStream = undefined;
          const cfg = readConfigArg(args, input);
          const compiled = resolveCompiledSpec(cfg);
          const iterable = input.test !== undefined ? input.test(cfg, compiled) : [];
          testStream = iterable[Symbol.iterator]();
          return pullTest(id);
        }
        const cfg = readConfigArg(args, input);
        const compiled = resolveCompiledSpec(cfg);
        const tests =
          input.test !== undefined
            ? Array.from(input.test(cfg, compiled), (test) =>
                formatInstallationTest(views, queries, test),
              )
            : [];
        return { type: "answer", id, value: tests };
      }
      if (point === "install:views") {
        const list = [...views.values()];
        return {
          type: "answer",
          id,
          value: {
            views: list.map(viewMeta),
            problems: list.flatMap(admitView),
            sqls: Object.fromEntries(list.map((v) => [v.name, v.sql])),
          },
        };
      }
      if (point === "install:query") {
        return { type: "answer", id, value: resolveView(views, queries, args) };
      }
      if (point === "install:query-rows") {
        return { type: "answer", id, value: viewRows(views, queries, args) };
      }
      if (point === "install:runners") {
        return { type: "answer", id, value: [...runners.keys()] };
      }
      if (point === "install:runner-admit") {
        const runner = resolveRunner(runners, args);
        const rawOptions = isRec(args) ? args["options"] : undefined;
        const checked = runner.admitOptions(rawOptions);
        return {
          type: "answer",
          id,
          value: checked.ok ? { ok: true } : { ok: false, issues: checked.issues },
        };
      }
      if (point === "install:runtimes") return { type: "answer", id, value: [...runtimes.keys()] };
      if (point === "install:runtime-admit") {
        const rt = getRuntime(runtimes, args);
        const mode = isRec(args) && typeof args["mode"] === "string" ? args["mode"] : "turn";
        const ok = (mode === "turn" || mode === "live") && rt.modes.includes(mode);
        const res = ok
          ? rt.admitCfg(isRec(args) ? args["cfg"] : undefined)
          : { ok: false as const, issues: [{ path: ["mode"], message: `unsupported ${mode}` }] };
        const value = res.ok ? { ok: true } : { ok: false, issues: res.issues };
        return { type: "answer", id, value };
      }
      if (point === "install:surfaces") return { type: "answer", id, value: [...surfaces.keys()] };
      if (point === "install:surface-admit") {
        const s = getSurface(surfaces, args);
        const res = s.admitCfg(isRec(args) ? args["cfg"] : undefined);
        const ok = { ok: true, surface: s.id, mode: s.mode };
        const value = res.ok ? ok : { ok: false, issues: res.issues };
        return { type: "answer", id, value };
      }
      if (point === "install:sources") {
        const declared = [...sources.values()].map((s) => ({
          id: s.id,
          eventFields: s.eventFields,
        }));
        return { type: "answer", id, value: declared };
      }
      if (point === "install:source-admit") {
        const checked = resolveSource(sources, args).admitOptions(
          isRec(args) ? args["options"] : undefined,
        );
        return {
          type: "answer",
          id,
          value: checked.ok ? { ok: true } : { ok: false, issues: checked.issues },
        };
      }
      if (point === "install:observers")
        return { type: "answer", id, value: [...observers.keys()] };
      if (point === "install:observer-admit") {
        const checked = resolveObserver(observers, args).admitParams(
          isRec(args) ? args["params"] : undefined,
        );
        return {
          type: "answer",
          id,
          value: checked.ok ? { ok: true } : { ok: false, issues: checked.issues },
        };
      }
      if (point === "install:actions") return { type: "answer", id, value: [...actions.keys()] };
      if (actions.size > 0 && point === "action:run") {
        return { type: "answer", id, value: runAction(actions, args) };
      }
      if (observers.size > 0 && point === "observer:observe") {
        const value = resolveObserver(observers, args).dispatch(args, hostWorldPowers());
        return { type: "answer", id, value };
      }
      if (sources.size > 0 && point === "source:poll") {
        const value = resolveSource(sources, args).dispatch(args, hostWorldPowers());
        return { type: "answer", id, value };
      }
      if (
        runners.size > 0 &&
        (point === "runner:wake" || point === "runner:poll" || point === "runner:end")
      ) {
        return { type: "answer", id, value: callRunnerPoint(runners, point, args) };
      }
      if (runtimes.size > 0 && isRuntimePoint(point)) {
        const rt = getRuntime(runtimes, args);
        const history = point === "runtime:history";
        if (history && !rt.history) return errorReply(id, "HISTORY_UNSUPPORTED", "no history");
        const powers = history ? undefined : hostWorldPowers();
        return { type: "answer", id, value: rt.dispatch(point, args, powers) };
      }
      if (point === "surface:inbox" || point === "surface:attach")
        return { type: "answer", id, value: routeSurface(getSurface(surfaces, args), point, args) };
      if (point.startsWith(EVALUATOR_POINT)) {
        return { type: "answer", id, value: callEvaluator(evaluators, point, args) };
      }
      if (point.startsWith(UPCASTER_POINT)) {
        return { type: "answer", id, value: callUpcaster(upcasters, point, args) };
      }
      const handler = fills[point];
      if (handler !== undefined) {
        return { type: "answer", id, value: handler(args) };
      }
      return errorReply(id, "UNKNOWN_POINT", `Unsupported extension point ${point}`);
    } catch (err) {
      if (
        err instanceof PluginCallError ||
        err instanceof ActionError ||
        err instanceof EvaluatorError ||
        err instanceof UpcasterError ||
        err instanceof QueryError ||
        err instanceof ViewError ||
        err instanceof RunnerError ||
        err instanceof RuntimeError ||
        err instanceof SurfaceError ||
        err instanceof SourceError ||
        err instanceof ObserverError ||
        err instanceof PowerError
      ) {
        return errorReply(id, err.code, err.message);
      }
      const message = err instanceof Error ? err.message : String(err);
      return errorReply(id, "HANDLER_ERROR", message);
    }
  };

  return Object.freeze({
    name: input.name,
    runners: runnerList,
    sources: sourceList,
    declare,
    config,
    call,
  });
}
