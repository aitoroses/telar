import { PowerError, hostWorldPowers, type WorldPowers } from "./powers.js";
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
const UNGRANTED_POWERS: WorldPowers = {
  process(req) {
    throw new PowerError("GRANT_REFUSED", `process ${req.executable} is not granted`);
  },
};

function checkRunnerReport(
  rule: string,
  r: RunnerReport,
  seen: Set<string>,
  out: ContractViolation[],
): void {
  if (typeof r.ref !== "string" || !r.ref)
    out.push({ rule, message: `${rule} returned empty ref` });
  if (!RUNNER_STATES.has(r.state)) out.push({ rule, message: `${rule} invalid state ${r.state}` });
  for (const w of r.work ?? []) {
    if (typeof w.id !== "string" || !w.id) {
      out.push({ rule: "work", message: "work item requires non-empty id" });
      continue;
    }
    if (!w.startedAt || !w.endedAt) out.push({ rule: "work", message: `${w.id} missing times` });
    for (const [k, v] of Object.entries(w.readings)) {
      if (v !== undefined && (typeof v !== "number" || !Number.isFinite(v))) {
        out.push({ rule: "work", message: `${w.id} reading ${k} must be finite` });
      }
    }
    seen.add(w.id);
  }
}

function checkRunnerOptions<O>(
  runner: RunnerSubject<O>,
  fixture: RunnerFixture<O>,
): ContractViolation[] {
  const out: ContractViolation[] = [];
  if (!isValidRunnerId(runner.id)) out.push({ rule: "id", message: `invalid id ${runner.id}` });
  if (!runner.admitOptions(fixture.options).ok) {
    out.push({ rule: "options", message: "fixture options refused" });
  }
  for (const bad of fixture.invalidOptions ?? []) {
    const res = runner.admitOptions(bad.options);
    const got = res.ok ? "admitted" : (res.issues[0]?.path.join(".") ?? "");
    const want = bad.path.join(".");
    if (res.ok || got !== want) {
      out.push({ rule: "options", message: `expected refusal at ${want || "<root>"}, got ${got}` });
    }
  }
  return out;
}

/** Runner contract (interfaces.md §4.1): wake/ref, resume, poll work once by id, ended -> end, GRANT_REFUSED. */
export function checkRunner<Options>(
  runner: RunnerSubject<Options>,
  fixture: RunnerFixture<Options>,
): ContractViolation[] {
  const out = checkRunnerOptions(runner, fixture);
  const add = (rule: string, message: string) => out.push({ rule, message });
  const seat = fixture.seat ?? DEFAULT_SEAT;
  const powers = fixture.powers ?? hostWorldPowers();
  const seen = new Set<string>();
  const woke = runner.wake({ seat, prompt: "first", options: fixture.options }, powers);
  checkRunnerReport("wake", woke, seen, out);
  if (typeof woke.ref === "string" && woke.ref) {
    const ref = woke.ref;
    fixture.onPhase?.("work");
    checkRunnerReport("poll", runner.poll({ ref, options: fixture.options }, powers), seen, out);
    checkRunnerReport("poll", runner.poll({ ref, options: fixture.options }, powers), seen, out);
    const want = fixture.expectedWork ?? 1;
    if (seen.size !== want) {
      add("work", `observed ${String(seen.size)} work ids, expected ${String(want)}`);
    }
    const resumed = runner.wake({ seat, prompt: "resume", ref, options: fixture.options }, powers);
    checkRunnerReport("resume", resumed, seen, out);
    if (resumed.ref !== ref) add("resume", `resume changed ref to ${resumed.ref}`);
    fixture.onPhase?.("ended");
    const ending = runner.poll({ ref, options: fixture.options }, powers);
    checkRunnerReport("end", ending, seen, out);
    if (fixture.onPhase !== undefined && ending.state !== "ended") {
      add("end", `expected poll state "ended", got ${ending.state}`);
    }
    try {
      runner.end({ ref, options: fixture.options }, powers);
    } catch (err) {
      add("end", `end threw: ${String(err)}`);
    }
  }
  try {
    runner.wake({ seat, prompt: "ungranted", options: fixture.options }, UNGRANTED_POWERS);
    add("grant", "ungranted wake succeeded instead of GRANT_REFUSED");
  } catch (err) {
    const code: unknown =
      typeof err === "object" && err !== null ? Reflect.get(err, "code") : undefined;
    if (code !== "GRANT_REFUSED") {
      add("grant", `expected GRANT_REFUSED, got ${String(code ?? err)}`);
    }
  }
  return out;
}
