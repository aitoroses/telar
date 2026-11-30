export type RunnerId = `${string}/runner/${string}/${number}`;

export const CLAUDE_CODE_RUNNER_ID: RunnerId & "telar.std/runner/claude-code/1" =
  "telar.std/runner/claude-code/1";

export type ClaudeCodeRunnerId = typeof CLAUDE_CODE_RUNNER_ID;

export interface ClaudeCodeRunnerOptions {
  readonly model?: string | undefined;
  readonly effort?: string | undefined;
}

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

export type SeatContextBinding =
  | { readonly kind: "all" }
  | { readonly kind: "scope"; readonly scope: string }
  | { readonly kind: "case"; readonly case: string };

export interface CaseSeatRef {
  readonly seat: string;
  readonly role: string;
  readonly ref?: string | undefined;
}

export interface CaseContext {
  readonly id: string;
  readonly protocol: string;
  readonly state: string;
  readonly data: Readonly<Record<string, unknown>>;
  readonly seats: readonly CaseSeatRef[];
}

export interface SeatContext {
  readonly installation: string;
  readonly seat: string;
  readonly role: string;
  readonly binding: SeatContextBinding;
  readonly case?: CaseContext | undefined;
  readonly lineage: readonly CaseContext[];
}

export type RunnerSeatRef = SeatContext;

export type RunnerState = "working" | "idle" | "ended";

export interface RunnerLabels {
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

export interface RunnerReport {
  readonly ref: string;
  readonly state: RunnerState;
  readonly labels?: RunnerLabels;
  readonly work?: readonly RunnerWork[];
}

export interface RunnerProcessRequest {
  readonly executable: string;
  readonly args?: readonly string[];
  readonly stdin?: string;
  readonly env?: Readonly<Record<string, string>>;
}

export interface RunnerProcessResult {
  readonly exitCode: number;
  readonly stdout: string;
  readonly stderr: string;
}

export interface RunnerPowers {
  readonly process: (req: RunnerProcessRequest) => RunnerProcessResult;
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
  readonly wake: (input: RunnerWakeInput<Options>, powers: RunnerPowers) => RunnerReport;
  readonly poll: (input: RunnerPollInput<Options>, powers: RunnerPowers) => RunnerReport;
  readonly end: (input: RunnerEndInput<Options>, powers: RunnerPowers) => void;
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
  readonly dispatch: (point: RunnerPoint, args: unknown, powers: RunnerPowers) => unknown;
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
  readonly wake: (input: RunnerWakeInput<Options>, powers: RunnerPowers) => RunnerReport;
  readonly poll: (input: RunnerPollInput<Options>, powers: RunnerPowers) => RunnerReport;
  readonly end: (input: RunnerEndInput<Options>, powers: RunnerPowers) => void;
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

function readBinding(raw: unknown): SeatContextBinding {
  if (!isRec(raw) || typeof raw["kind"] !== "string") {
    throw new RunnerError("INVALID_INPUT", "seat.binding must be {kind: all|scope|case}");
  }
  if (raw["kind"] === "all") return { kind: "all" };
  if (raw["kind"] === "scope" && typeof raw["scope"] === "string") {
    return { kind: "scope", scope: raw["scope"] };
  }
  if (raw["kind"] === "case" && typeof raw["case"] === "string") {
    return { kind: "case", case: raw["case"] };
  }
  throw new RunnerError("INVALID_INPUT", "seat.binding has invalid fields");
}

function readCaseContext(raw: unknown): CaseContext {
  if (
    !isRec(raw) ||
    typeof raw["id"] !== "string" ||
    typeof raw["protocol"] !== "string" ||
    typeof raw["state"] !== "string" ||
    !isRec(raw["data"]) ||
    !Array.isArray(raw["seats"])
  ) {
    throw new RunnerError(
      "INVALID_INPUT",
      "case context requires id, protocol, state, data, seats",
    );
  }
  const seats: CaseSeatRef[] = raw["seats"].map((entry) => {
    if (!isRec(entry) || typeof entry["seat"] !== "string" || typeof entry["role"] !== "string") {
      throw new RunnerError("INVALID_INPUT", "case.seats entries require seat and role");
    }
    const ref = typeof entry["ref"] === "string" ? entry["ref"] : undefined;
    return { seat: entry["seat"], role: entry["role"], ...(ref !== undefined ? { ref } : {}) };
  });
  return {
    id: raw["id"],
    protocol: raw["protocol"],
    state: raw["state"],
    data: raw["data"],
    seats,
  };
}

function readSeatRef(raw: unknown): SeatContext {
  if (
    !isRec(raw) ||
    typeof raw["installation"] !== "string" ||
    typeof raw["seat"] !== "string" ||
    typeof raw["role"] !== "string"
  ) {
    throw new RunnerError("INVALID_INPUT", "runner:wake requires seat context");
  }
  const binding = readBinding(raw["binding"]);
  const boundCase = raw["case"] !== undefined ? readCaseContext(raw["case"]) : undefined;
  const lineage = Array.isArray(raw["lineage"]) ? raw["lineage"].map(readCaseContext) : [];
  return {
    installation: raw["installation"],
    seat: raw["seat"],
    role: raw["role"],
    binding,
    ...(boundCase !== undefined ? { case: boundCase } : {}),
    lineage,
  };
}

export function validateRunnerOptions<Options>(
  runner: Pick<DefineRunnerInput<RunnerId, Options>, "id" | "options">,
  raw: unknown,
): RunnerOptionValidation<Options> {
  const input = raw === undefined ? {} : raw;
  const result = runner.options["~standard"].validate(input);
  if (isPromiseLike(result)) {
    throw new RunnerError(
      "INVALID_RUNNER",
      `runner ${runner.id} options schema must validate synchronously`,
    );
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

  const dispatch = (point: RunnerPoint, args: unknown, powers: RunnerPowers): unknown => {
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

export function hostRunnerPowers(): RunnerPowers {
  return Object.freeze({
    process(req: RunnerProcessRequest): RunnerProcessResult {
      const bridge: unknown = Reflect.get(globalThis, "__telar_process");
      if (typeof bridge !== "function") {
        throw new RunnerError(
          "GRANT_REFUSED",
          `process power for ${JSON.stringify(req.executable)} is not granted; declare capabilities: ["process"] and grant the executable in roster.grants`,
        );
      }
      const rawReply: unknown = Reflect.apply(bridge, undefined, [JSON.stringify(req)]);
      if (typeof rawReply !== "string") {
        throw new RunnerError("RUNNER_ERROR", "host process bridge returned a non-string reply");
      }
      const parsed: unknown = JSON.parse(rawReply);
      if (!isRec(parsed)) {
        throw new RunnerError("RUNNER_ERROR", "host process bridge returned invalid JSON");
      }
      if (parsed["ok"] !== true) {
        const code = typeof parsed["code"] === "string" ? parsed["code"] : "RUNNER_ERROR";
        const message =
          typeof parsed["message"] === "string" ? parsed["message"] : "process call failed";
        throw new RunnerError(code, message);
      }
      const exitCode = typeof parsed["exitCode"] === "number" ? parsed["exitCode"] : 1;
      const stdout = typeof parsed["stdout"] === "string" ? parsed["stdout"] : "";
      const stderr = typeof parsed["stderr"] === "string" ? parsed["stderr"] : "";
      return { exitCode, stdout, stderr };
    },
  });
}
