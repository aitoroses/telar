import { isValidObserverId, type AnyObserver, type Evidence, type Observed } from "./observer.js";
import { hostWorldPowers, idNamespace, type WorldPowers } from "./powers.js";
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
