import { formatIsoUtc, parseIsoUtc } from "./iso.js";
import type { WorldPowers } from "./powers.js";
import {
  validateStandard,
  type RunnerOptionIssue,
  type RunnerOptionValidation,
  type StandardSchema,
} from "./runner.js";

export type SourceId = `${string}/source/${string}/${number}`;

/** One schema per field of the event data. The host merges these fields into the opened case's data. */
export type SourceEventFields = Readonly<Record<string, StandardSchema>>;

export type SourceEventData<Fields extends SourceEventFields> = {
  readonly [K in keyof Fields]: Fields[K] extends StandardSchema<infer O> ? O : never;
};

export interface SourceEvent<Data> {
  readonly key: string;
  readonly at: string;
  readonly data: Data;
}

export interface SourceLast {
  readonly key: string;
  readonly at: string;
}

export interface SourcePollInput<Options> {
  readonly now: string;
  readonly last?: SourceLast;
  readonly options: Options;
}

export interface DefineSourceInput<Id extends SourceId, Options, Fields extends SourceEventFields> {
  readonly id: Id;
  readonly options: StandardSchema<Options>;
  readonly event: Fields;
  readonly poll: (
    input: SourcePollInput<Options>,
    powers: WorldPowers,
  ) => readonly SourceEvent<SourceEventData<Fields>>[];
}

export interface SourceEventIssue {
  readonly key: string;
  readonly message: string;
}

/** What `source:poll` answers: the events that decode, and one issue per event that does not. */
export interface SourcePollReply {
  readonly events: readonly SourceEvent<Readonly<Record<string, unknown>>>[];
  readonly invalid: readonly SourceEventIssue[];
}

export interface AnySource {
  readonly id: SourceId;
  readonly eventFields: readonly string[];
  readonly admitOptions: (raw: unknown) => RunnerOptionValidation<unknown>;
  readonly dispatch: (args: unknown, powers: WorldPowers) => SourcePollReply;
}

export interface Source<
  Id extends SourceId = SourceId,
  Options = Readonly<Record<string, unknown>>,
  Fields extends SourceEventFields = SourceEventFields,
> extends AnySource {
  readonly id: Id;
  readonly options: StandardSchema<Options>;
  readonly event: Fields;
  readonly poll: DefineSourceInput<Id, Options, Fields>["poll"];
}

export type SourceIdOf<S> = S extends { readonly id: infer Id extends SourceId } ? Id : never;

export type SourceOptionsOf<S> = S extends { readonly options: StandardSchema<infer O> }
  ? O
  : never;

export type SourceFieldsOf<S> = S extends { readonly event: infer F } ? keyof F & string : never;

export interface AnySourceChoice {
  readonly source: string;
  readonly options?: unknown;
  readonly opens: { readonly protocol: string; readonly data?: Readonly<Record<string, unknown>> };
}

export type SourceChoice<Sources extends readonly AnySource[]> = AnySource extends Sources[number]
  ? AnySourceChoice
  : Sources[number] extends infer S
    ? S extends AnySource
      ? {
          readonly source: SourceIdOf<S>;
          readonly options?: SourceOptionsOf<S> | undefined;
          readonly opens: {
            readonly protocol: string;
            readonly data?:
              | (Readonly<Record<string, unknown>> & { readonly [K in SourceFieldsOf<S>]?: never })
              | undefined;
          };
        }
      : never
    : never;

/** The team config's source instances, by name, each a choice among the installation's sources. */
export type SourcesConfig<Sources extends readonly AnySource[] = readonly []> = Readonly<
  Record<string, SourceChoice<Sources>>
>;

export class SourceError extends Error {
  override readonly name: string = "SourceError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const SOURCE_ID_RE = /^[a-z][a-z0-9.-]*\/source\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/;

export function isValidSourceId(id: string): boolean {
  return SOURCE_ID_RE.test(id);
}

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function issueText(issues: readonly RunnerOptionIssue[]): string {
  const first = issues[0];
  if (first === undefined) return "invalid";
  return first.path.length > 0 ? `${first.path.join(".")}: ${first.message}` : first.message;
}

function decodeData(
  id: SourceId,
  fields: SourceEventFields,
  raw: unknown,
): Readonly<Record<string, unknown>> | string {
  if (!isRec(raw)) return "data must be an object";
  const extra = Object.keys(raw).find((k) => !(k in fields));
  if (extra !== undefined) return `data.${extra} is not a declared event field`;
  const out: Record<string, unknown> = {};
  for (const [name, schema] of Object.entries(fields)) {
    const checked = validateStandard(schema, raw[name]);
    if (checked.ok === "async") {
      throw new SourceError(
        "INVALID_SOURCE",
        `source ${id} event.${name} must validate synchronously`,
      );
    }
    if (!checked.ok) return `data.${name}: ${issueText(checked.issues)}`;
    out[name] = checked.value;
  }
  return out;
}

function readLast(raw: unknown): SourceLast | undefined {
  if (!isRec(raw) || typeof raw["key"] !== "string" || typeof raw["at"] !== "string") {
    return undefined;
  }
  return { key: raw["key"], at: raw["at"] };
}

function decodeEvents(
  id: SourceId,
  fields: SourceEventFields,
  now: string,
  events: readonly SourceEvent<unknown>[],
): SourcePollReply {
  const nowMs = parseIsoUtc(now) ?? Number.NEGATIVE_INFINITY;
  const valid: SourceEvent<Readonly<Record<string, unknown>>>[] = [];
  const invalid: SourceEventIssue[] = [];
  for (const event of events) {
    const key = typeof event.key === "string" ? event.key : "";
    if (key.length === 0) {
      invalid.push({ key: "", message: "an event needs a non-empty key" });
      continue;
    }
    const at = typeof event.at === "string" ? parseIsoUtc(event.at) : undefined;
    if (at === undefined || at > nowMs) {
      invalid.push({ key, message: `at must be an ISO-UTC instant no later than ${now}` });
      continue;
    }
    const data = decodeData(id, fields, event.data);
    if (typeof data === "string") invalid.push({ key, message: data });
    else valid.push({ key, at: formatIsoUtc(at), data });
  }
  return { events: valid, invalid };
}

export function defineSource<
  const Id extends SourceId,
  Options,
  const Fields extends SourceEventFields,
>(input: DefineSourceInput<Id, Options, Fields>): Source<Id, Options, Fields> {
  if (!isValidSourceId(input.id)) {
    throw new SourceError(
      "INVALID_SOURCE",
      `source id ${JSON.stringify(input.id)} must match <installation>/source/<name>/<v>`,
    );
  }
  const admitOptions = (raw: unknown): RunnerOptionValidation<Options> => {
    const checked = validateStandard(input.options, raw === undefined ? {} : raw);
    if (checked.ok === "async") {
      throw new SourceError(
        "INVALID_SOURCE",
        `source ${input.id} options must validate synchronously`,
      );
    }
    return checked;
  };
  const dispatch = (args: unknown, powers: WorldPowers): SourcePollReply => {
    const now = isRec(args) ? args["now"] : undefined;
    if (typeof now !== "string" || parseIsoUtc(now) === undefined) {
      throw new SourceError("INVALID_INPUT", "source:poll requires now as an ISO-UTC instant");
    }
    const options = admitOptions(isRec(args) ? args["options"] : undefined);
    if (!options.ok) {
      throw new SourceError("INVALID_SOURCE", issueText(options.issues));
    }
    const last = readLast(isRec(args) ? args["last"] : undefined);
    const events = input.poll(
      { now, ...(last !== undefined ? { last } : {}), options: options.value },
      powers,
    );
    return decodeEvents(input.id, input.event, now, events);
  };
  return Object.freeze({
    id: input.id,
    options: input.options,
    event: input.event,
    eventFields: Object.freeze(Object.keys(input.event)),
    poll: input.poll,
    admitOptions,
    dispatch,
  });
}
