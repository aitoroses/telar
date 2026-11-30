import { isValidObserverId, type AnyObserver, type Evidence, type Observed } from "./observer.js";
import { PowerError, hostWorldPowers, idNamespace, type WorldPowers } from "./powers.js";
import {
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
  return source.dispatch(args, fixture.powers ?? hostWorldPowers(idNamespace(source.id)));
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

function evidenceProblems(evidence: Evidence): string[] {
  const out: string[] = [];
  for (const ref of evidence.refs ?? []) {
    if (typeof ref.kind !== "string" || ref.kind.length === 0) out.push("a ref needs a kind");
  }
  const { status, durationMs, readings } = evidence;
  if (status !== undefined && (!Number.isInteger(status) || status < 100 || status > 599)) {
    out.push(`status ${String(status)} is not an HTTP status`);
  }
  if (durationMs !== undefined && (!Number.isInteger(durationMs) || durationMs < 0)) {
    out.push(`durationMs ${String(durationMs)} is not a non-negative integer`);
  }
  for (const [name, value] of Object.entries(readings ?? {})) {
    if (!Number.isFinite(value)) out.push(`reading ${name} is not a finite number`);
  }
  return out;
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
    const powers = c.powers ?? hostWorldPowers(idNamespace(observer.id));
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

const DEFAULT_SEAT: RunnerSeatRef = { installation: "contract", seat: "s-000001", role: "worker" };
const RUNNER_STATES: ReadonlySet<string> = new Set(["working", "idle", "ended"]);
const REPORT_KEYS: ReadonlySet<string> = new Set(["ref", "state", "holder", "work"]);
const WORK_KEYS: ReadonlySet<string> = new Set(["id", "startedAt", "endedAt", "readings"]);
const UNGRANTED_POWERS: WorldPowers = {
  process: (req) => {
    throw new PowerError("GRANT_REFUSED", `process ${req.executable} is not granted`);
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
  const { id, startedAt, endedAt, readings } = item;
  if (typeof id !== "string" || !id)
    return void out.push({ rule: "work", message: "work item requires non-empty id" });
  if (typeof startedAt !== "string" || !startedAt || typeof endedAt !== "string" || !endedAt)
    out.push({ rule: "work", message: `${id} requires non-empty startedAt and endedAt` });
  if (readings !== undefined && !isRec(readings))
    out.push({ rule: "work", message: `${id} readings must be an object` });
  else if (readings !== undefined) {
    for (const [k, v] of Object.entries(readings)) {
      if (!k || typeof v !== "number" || !Number.isFinite(v))
        out.push({ rule: "work", message: `${id} reading ${JSON.stringify(k)} must be finite` });
    }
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
      if (!k || typeof v !== "string" || !v)
        out.push({ rule: "holder", message: `${rule} holder[${JSON.stringify(k)}] empty` });
    }
  }
  if (r.work !== undefined && !Array.isArray(r.work))
    out.push({ rule: "work", message: `${rule} work must be an array` });
  else for (const item of r.work ?? []) checkWorkItem(item, seen, out);
}

/** Runner contract (interfaces.md §4.1): wake/ref, resume, poll work once by id, ended -> end, GRANT_REFUSED. */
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
  const powers = fixture.powers ?? hostWorldPowers(idNamespace(runner.id));
  const seen = new Set<string>();
  const woke = runner.wake({ seat, prompt: "first", options: fixture.options }, powers);
  checkRunnerReport("wake", woke, seen, out);
  if (typeof woke.ref === "string" && woke.ref) {
    const ref = woke.ref;
    fixture.onPhase?.("work");
    checkRunnerReport("poll", runner.poll({ ref, options: fixture.options }, powers), seen, out);
    checkRunnerReport("poll", runner.poll({ ref, options: fixture.options }, powers), seen, out);
    if (seen.size !== (fixture.expectedWork ?? 1))
      add("work", `observed ${String(seen.size)} work ids`);
    const resumed = runner.wake({ seat, prompt: "resume", ref, options: fixture.options }, powers);
    checkRunnerReport("resume", resumed, seen, out);
    if (resumed.ref !== ref) add("resume", `resume changed ref to ${resumed.ref}`);
    fixture.onPhase?.("ended");
    const ending = runner.poll({ ref, options: fixture.options }, powers);
    checkRunnerReport("end", ending, seen, out);
    if (fixture.onPhase !== undefined && ending.state !== "ended")
      add("end", `expected ended, got ${ending.state}`);
    try {
      runner.end({ ref, options: fixture.options }, powers);
    } catch (err) {
      add("end", `end threw: ${String(err)}`);
    }
  }
  try {
    runner.wake({ seat, prompt: "ungranted", options: fixture.options }, UNGRANTED_POWERS);
    add("grant", "ungranted wake succeeded");
  } catch (err) {
    const code: unknown =
      typeof err === "object" && err !== null ? Reflect.get(err, "code") : undefined;
    if (code !== "GRANT_REFUSED")
      add("grant", `expected GRANT_REFUSED, got ${String(code ?? err)}`);
  }
  return out;
}
