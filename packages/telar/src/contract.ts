import { hostWorldPowers, type WorldPowers } from "./powers.js";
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
  /** Options the source admits. */
  readonly options: unknown;
  /** Options the source refuses, each with the path its first issue names. */
  readonly invalidOptions?: readonly {
    readonly options: unknown;
    readonly path: readonly string[];
  }[];
  /** The instants the host polls at, in order. */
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
      if (last === undefined || Date.parse(event.at) >= Date.parse(last.at)) {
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
