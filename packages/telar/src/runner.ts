import type { WorkEvidence } from "./evidence.js";
import type { WorldPowers } from "./powers.js";
import type { SeatKey } from "./seating.js";
import type { StandardSchema, StandardSchemaIssue } from "./standard-schema.js";

export type RunnerId = `${string}/runner/${string}/${number}`;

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
  /** Thread rotations the runner made for this seat, as a decimal string such as `"3"`; `telar status` shows it. */
  readonly rotations?: string | undefined;
  readonly ref?: never;
  readonly relayRefused?: never;
  readonly [key: string]: string | undefined;
}

export interface RunnerWork {
  readonly id: string;
  readonly startedAt: string;
  readonly endedAt: string;
  readonly evidence?: WorkEvidence | undefined;
  readonly cases?: readonly string[] | undefined;
}

/** How a command in the runner's thread finds this seat without TELAR_SEAT (ADR 0051 §6). */
export interface RunnerIdentity {
  /** An environment variable name the thread's commands can read, such as `BB_THREAD_ID`. */
  readonly env: string;
  /** Its value for this seat. */
  readonly value: string;
}

/** An answer the seat's session gave, which the host admits exactly as `telar answer` (ADR 0056). */
export interface RunnerAnswer {
  /** The case id or `f-` message id, as `telar answer` takes it. */
  readonly case: string;
  /** The answer object, as `telar answer` reads it from its file. */
  readonly payload: Readonly<Record<string, unknown>>;
}

export interface RunnerReport {
  readonly ref: string;
  readonly state: RunnerState;
  readonly holder?: RunnerHolder;
  readonly identity?: RunnerIdentity;
  readonly work?: readonly RunnerWork[];
  readonly answers?: readonly RunnerAnswer[];
  /** Last reply text from the runner session, capped at 2,000 characters and kept locally on the host. */
  readonly lastReply?: string | undefined;
}

/** One debt the seat owes at this pass; `message` is set when the debt answers a message. */
export interface RunnerDebt {
  readonly case: string;
  readonly role: string;
  readonly shape: string;
  readonly message?: string;
}

export interface RunnerWakeInput<Options = Readonly<Record<string, unknown>>> {
  readonly seat: RunnerSeatRef;
  readonly prompt: string;
  /** The seat's waiting debts at this pass, the same set the prompt names; `[]` when none. */
  readonly debts: readonly RunnerDebt[];
  readonly ref?: string;
  /** True when `ref` is given and the seat's turn record from before this pass exists and is not Clear. Otherwise false. See docs/reference/runners.md. */
  readonly continuing: boolean;
  readonly options: Options;
}

export interface RunnerPollInput<Options = Readonly<Record<string, unknown>>> {
  readonly ref: string;
  readonly options: Options;
}

/**
 * Input to `Runner.end`.
 *
 * At-least-once delivery: the host commits clearing the seat's `holder.ref` (`hold_ref(None)`)
 * and closing the seat (`close_seat`) per seat right after `end` returns. If the host dies or
 * that SQLite commit fails in that window, the next host pass retries `end` with the same `ref`.
 * When the initial `wake` failed before producing a session ref, the host still calls `end` with
 * `ref: ""` so the runner cleans up seat-owned resources such as workspaces.
 * Implementations MUST complete all remaining runner-owned teardown (such as removing workspaces)
 * before settling an already-ended or vanished `ref` by returning `void` idempotently or throwing
 * `new RunnerError(RUNNER_ALREADY_ENDED, ...)`, and MUST let any cleanup failure propagate normally.
 */
export interface RunnerEndInput<Options = Readonly<Record<string, unknown>>> {
  readonly seat: RunnerSeatRef;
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
  /**
   * End the external session for `input.ref` and tear down runner-owned seat resources.
   *
   * At-least-once delivery: the host commits `hold_ref(None)` and `close_seat` per seat right
   * after `end` returns. If the host process dies or the SQLite commit fails in that window,
   * the next pass retries `end` with the same `ref`. When `ref` is already ended or gone, `end`
   * MUST still finish all remaining runner-owned teardown (propagating any cleanup failure
   * normally) before returning `void` idempotently or throwing
   * `new RunnerError(RUNNER_ALREADY_ENDED, ...)`. `checkRunner` in `telar/contract` checks only
   * that repeated `end` calls produce one of those accepted outcomes, not that runner-owned
   * cleanup completed.
   */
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
  /**
   * End the external session for `input.ref` and tear down runner-owned seat resources.
   *
   * At-least-once delivery: the host commits `hold_ref(None)` and `close_seat` per seat right
   * after `end` returns. If the host process dies or the SQLite commit fails in that window,
   * the next pass retries `end` with the same `ref`. When `ref` is already ended or gone, `end`
   * MUST still finish all remaining runner-owned teardown (propagating any cleanup failure
   * normally) before returning `void` idempotently or throwing
   * `new RunnerError(RUNNER_ALREADY_ENDED, ...)`. `checkRunner` in `telar/contract` checks only
   * that repeated `end` calls produce one of those accepted outcomes, not that runner-owned
   * cleanup completed.
   */
  readonly end: (input: RunnerEndInput<Options>, powers: WorldPowers) => void;
}

/**
 * Typed `RunnerError` code a runner's `end` handler may throw when the external session for `ref`
 * is already ended or gone, ONLY after all remaining runner-owned teardown (such as removing
 * workspaces) has completed. Any cleanup failure MUST propagate normally rather than throwing
 * `RUNNER_ALREADY_ENDED`, because the host and `telar retire` treat both returning `void` and
 * throwing `new RunnerError(RUNNER_ALREADY_ENDED, ...)` as settled teardown and close the seat
 * with no further `end` retry.
 */
export const RUNNER_ALREADY_ENDED = "RUNNER_ALREADY_ENDED";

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

function readDebt(raw: unknown): RunnerDebt {
  if (
    !isRec(raw) ||
    typeof raw["case"] !== "string" ||
    typeof raw["role"] !== "string" ||
    typeof raw["shape"] !== "string" ||
    (raw["message"] !== undefined && typeof raw["message"] !== "string")
  ) {
    throw new RunnerError("INVALID_INPUT", "runner:wake requires a debts array");
  }
  const message = raw["message"];
  return {
    case: raw["case"],
    role: raw["role"],
    shape: raw["shape"],
    ...(message !== undefined ? { message } : {}),
  };
}

function readDebts(raw: unknown): readonly RunnerDebt[] {
  if (!Array.isArray(raw)) {
    throw new RunnerError("INVALID_INPUT", "runner:wake requires a debts array");
  }
  return raw.map(readDebt);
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
      "runner:wake and runner:end require seat {installation, seat, role, binding}",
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
      const continuing = args["continuing"];
      if (typeof continuing !== "boolean") {
        throw new RunnerError("INVALID_INPUT", "runner:wake requires a boolean continuing");
      }
      const ref = typeof args["ref"] === "string" ? args["ref"] : undefined;
      return input.wake(
        {
          seat: readSeatRef(args["seat"]),
          prompt: args["prompt"],
          debts: readDebts(args["debts"]),
          ...(ref !== undefined ? { ref } : {}),
          continuing,
          options: validated.value,
        },
        powers,
      );
    }
    if (point === "runner:poll") {
      if (!isRec(args) || typeof args["ref"] !== "string" || args["ref"].length === 0) {
        throw new RunnerError("INVALID_INPUT", "runner:poll requires a non-empty string ref");
      }
      return input.poll({ ref: args["ref"], options: validated.value }, powers);
    }
    if (!isRec(args) || (args["ref"] !== undefined && typeof args["ref"] !== "string")) {
      throw new RunnerError("INVALID_INPUT", "runner:end ref must be a string when given");
    }
    input.end(
      { seat: readSeatRef(args["seat"]), ref: args["ref"] ?? "", options: validated.value },
      powers,
    );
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
