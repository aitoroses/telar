import type { WorldPowers } from "./powers.js";
import type { SeatKey } from "./seating.js";

export type RunnerId = `${string}/runner/${string}/${number}`;

export type StandardSchemaIssuePath = readonly (PropertyKey | { readonly key: PropertyKey })[];

export interface StandardSchemaIssue {
  readonly message: string;
  readonly path?: StandardSchemaIssuePath | undefined;
}

export type StandardSchemaResult<Output> =
  | { readonly value: Output; readonly issues?: undefined }
  | { readonly issues: readonly StandardSchemaIssue[] };

/** A Standard Schema (v1). An Effect schema becomes one through `Schema.toStandardSchemaV1`. */
export interface StandardSchema<Output = unknown> {
  readonly "~standard": {
    readonly version: 1;
    readonly vendor: string;
    readonly validate: (
      value: unknown,
    ) => StandardSchemaResult<Output> | PromiseLike<StandardSchemaResult<Output>>;
  };
}

export interface RunnerSeatRef {
  readonly installation: string;
  readonly seat: string;
  readonly role: string;
  readonly binding: SeatKey;
}

export type RunnerState = "working" | "idle" | "ended";

export interface RunnerHolder {
  readonly runner?: string | undefined;
  readonly model?: string | undefined;
  readonly effort?: string | undefined;
  readonly account?: string | undefined;
  readonly runtime?: string | undefined;
  readonly thread?: string | undefined;
  readonly [key: string]: string | undefined;
}

export interface RunnerReadings {
  readonly "tokens.input"?: number | undefined;
  readonly "tokens.output"?: number | undefined;
  readonly "tokens.cacheRead"?: number | undefined;
  readonly "tokens.cacheWrite"?: number | undefined;
  readonly usd?: number | undefined;
  readonly durationMs?: number | undefined;
  readonly [key: string]: number | undefined;
}

export interface RunnerWork {
  readonly id: string;
  readonly startedAt: string;
  readonly endedAt: string;
  readonly readings: RunnerReadings;
}

/** How a command in the runner's thread finds this seat without TELAR_SEAT (ADR 0051 §6). */
export interface RunnerIdentity {
  /** An environment variable name the thread's commands can read, such as `BB_THREAD_ID`. */
  readonly env: string;
  /** Its value for this seat. */
  readonly value: string;
}

export interface RunnerReport {
  readonly ref: string;
  readonly state: RunnerState;
  readonly holder?: RunnerHolder;
  readonly identity?: RunnerIdentity;
  readonly work?: readonly RunnerWork[];
}

export interface RunnerWakeInput<Options = Readonly<Record<string, unknown>>> {
  readonly seat: RunnerSeatRef;
  readonly prompt: string;
  readonly ref?: string;
  readonly options: Options;
}

export interface RunnerPollInput<Options = Readonly<Record<string, unknown>>> {
  readonly ref: string;
  readonly options: Options;
}

export interface RunnerEndInput<Options = Readonly<Record<string, unknown>>> {
  readonly ref: string;
  readonly options: Options;
}

export interface DefineRunnerInput<
  Id extends RunnerId = RunnerId,
  Options = Readonly<Record<string, unknown>>,
> {
  readonly id: Id;
  readonly options: StandardSchema<Options>;
  readonly wake: (input: RunnerWakeInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly poll: (input: RunnerPollInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly end: (input: RunnerEndInput<Options>, powers: WorldPowers) => void;
}

export type RunnerPoint = "runner:wake" | "runner:poll" | "runner:end";

export interface RunnerOptionIssue {
  readonly path: readonly string[];
  readonly message: string;
}

export type RunnerOptionValidation<Options> =
  | { readonly ok: true; readonly value: Options }
  | { readonly ok: false; readonly issues: readonly RunnerOptionIssue[] };

export interface AnyRunner {
  readonly id: RunnerId;
  readonly options: StandardSchema;
  readonly admitOptions: (raw: unknown) => RunnerOptionValidation<unknown>;
  readonly dispatch: (point: RunnerPoint, args: unknown, powers: WorldPowers) => unknown;
}

export type RunnerIdOf<R> = R extends { readonly id: infer Id extends RunnerId } ? Id : never;

export type RunnerOptionsOf<R> = R extends { readonly options: StandardSchema<infer O> }
  ? O
  : never;

export interface Runner<
  Id extends RunnerId = RunnerId,
  Options = Readonly<Record<string, unknown>>,
> extends AnyRunner {
  readonly id: Id;
  readonly options: StandardSchema<Options>;
  readonly wake: (input: RunnerWakeInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly poll: (input: RunnerPollInput<Options>, powers: WorldPowers) => RunnerReport;
  readonly end: (input: RunnerEndInput<Options>, powers: WorldPowers) => void;
}

export class RunnerError extends Error {
  override readonly name: string = "RunnerError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const RUNNER_ID_RE = /^[a-z][a-z0-9.-]*\/runner\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/;

export function isValidRunnerId(id: string): boolean {
  return RUNNER_ID_RE.test(id);
}

function isPromiseLike(value: unknown): value is PromiseLike<unknown> {
  return (
    typeof value === "object" && value !== null && typeof Reflect.get(value, "then") === "function"
  );
}

function issuePath(issue: StandardSchemaIssue): readonly string[] {
  return (issue.path ?? []).map((part) => String(typeof part === "object" ? part.key : part));
}

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function reqNonEmpty(obj: Readonly<Record<string, unknown>>, key: string): string {
  const val = obj[key];
  if (typeof val !== "string" || val.length === 0) {
    throw new RunnerError(
      "INVALID_INPUT",
      `runner:wake seat.binding.${key} must be a non-empty string`,
    );
  }
  return val;
}

function readSeatKey(raw: unknown): SeatKey {
  if (!isRec(raw) || typeof raw["kind"] !== "string") {
    throw new RunnerError("INVALID_INPUT", "runner:wake requires seat.binding SeatKey");
  }
  const kind = raw["kind"];
  if (kind === "all") return { kind: "all" };
  if (kind === "case") return { kind: "case", case_id: reqNonEmpty(raw, "case_id") };
  if (kind === "field") {
    return { kind: "field", field: reqNonEmpty(raw, "field"), value: reqNonEmpty(raw, "value") };
  }
  if (kind === "ancestor") {
    return {
      kind: "ancestor",
      protocol: reqNonEmpty(raw, "protocol"),
      case_id: reqNonEmpty(raw, "case_id"),
    };
  }
  throw new RunnerError("INVALID_INPUT", `unknown seat.binding kind ${JSON.stringify(kind)}`);
}

function readSeatRef(raw: unknown): RunnerSeatRef {
  if (
    !isRec(raw) ||
    typeof raw["installation"] !== "string" ||
    typeof raw["seat"] !== "string" ||
    typeof raw["role"] !== "string"
  ) {
    throw new RunnerError(
      "INVALID_INPUT",
      "runner:wake requires seat {installation, seat, role, binding}",
    );
  }
  return {
    installation: raw["installation"],
    seat: raw["seat"],
    role: raw["role"],
    binding: readSeatKey(raw["binding"]),
  };
}

export type StandardValidation<Output> =
  | { readonly ok: true; readonly value: Output }
  | { readonly ok: false; readonly issues: readonly RunnerOptionIssue[] }
  | { readonly ok: "async" };

export function validateStandard<Output>(
  schema: StandardSchema<Output>,
  raw: unknown,
): StandardValidation<Output> {
  const result = schema["~standard"].validate(raw);
  if (isPromiseLike(result)) {
    return { ok: "async" };
  }
  if (result.issues !== undefined) {
    return {
      ok: false,
      issues: result.issues.map((issue) => ({
        path: issuePath(issue),
        message: issue.message,
      })),
    };
  }
  return { ok: true, value: result.value };
}

export function validateRunnerOptions<Options>(
  runner: Pick<DefineRunnerInput<RunnerId, Options>, "id" | "options">,
  raw: unknown,
): RunnerOptionValidation<Options> {
  const checked = validateStandard(runner.options, raw === undefined ? {} : raw);
  if (checked.ok === "async") {
    throw new RunnerError(
      "INVALID_RUNNER",
      `runner ${runner.id} options schema must validate synchronously`,
    );
  }
  return checked;
}

export function defineRunner<const Id extends RunnerId, Options>(
  input: DefineRunnerInput<Id, Options>,
): Runner<Id, Options> {
  if (!isValidRunnerId(input.id)) {
    throw new RunnerError(
      "INVALID_RUNNER",
      `runner id ${JSON.stringify(input.id)} must match <installation>/runner/<name>/<v>`,
    );
  }
  const std = input.options["~standard"];
  if (std.version !== 1 || typeof std.validate !== "function") {
    throw new RunnerError(
      "INVALID_RUNNER",
      `runner ${input.id} options must be a Standard Schema v1`,
    );
  }
  const admitOptions = (raw: unknown): RunnerOptionValidation<Options> =>
    validateRunnerOptions(input, raw);

  const dispatch = (point: RunnerPoint, args: unknown, powers: WorldPowers): unknown => {
    const rawOptions = isRec(args) ? args["options"] : undefined;
    const validated = admitOptions(rawOptions);
    if (!validated.ok) {
      const first = validated.issues[0];
      const path = first !== undefined && first.path.length > 0 ? `${first.path.join(".")}: ` : "";
      throw new RunnerError("INVALID_SEATING", `${path}${first?.message ?? "invalid options"}`);
    }
    if (point === "runner:wake") {
      if (!isRec(args) || typeof args["prompt"] !== "string") {
        throw new RunnerError("INVALID_INPUT", "runner:wake requires a string prompt");
      }
      const ref = typeof args["ref"] === "string" ? args["ref"] : undefined;
      return input.wake(
        {
          seat: readSeatRef(args["seat"]),
          prompt: args["prompt"],
          ...(ref !== undefined ? { ref } : {}),
          options: validated.value,
        },
        powers,
      );
    }
    if (!isRec(args) || typeof args["ref"] !== "string" || args["ref"].length === 0) {
      throw new RunnerError("INVALID_INPUT", `${point} requires a non-empty string ref`);
    }
    if (point === "runner:poll") {
      return input.poll({ ref: args["ref"], options: validated.value }, powers);
    }
    input.end({ ref: args["ref"], options: validated.value }, powers);
    return {};
  };

  return Object.freeze({
    id: input.id,
    options: input.options,
    wake: input.wake,
    poll: input.poll,
    end: input.end,
    admitOptions,
    dispatch,
  });
}
