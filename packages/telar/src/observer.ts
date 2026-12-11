import type { Evidence, EvidenceRef } from "./evidence.js";
import type { WorldPowers } from "./powers.js";
import { validateStandard, type RunnerOptionIssue, type RunnerOptionValidation } from "./runner.js";
import type { StandardSchema } from "./standard-schema.js";

export type { Evidence, EvidenceRef };
export type ObserverId = `${string}/observe/${string}/${number}`;

/**
 * What the world says about a check: `ok: null` means "not yet" and writes nothing.
 * `waiting`, only beside `ok: null`, says why the check is not ready yet (kept as waiting).
 * `unobservable`, only beside `ok: null`, says why the check has nothing to observe.
 */
export interface Observed {
  readonly ok: boolean | null;
  readonly evidence?: Evidence;
  readonly unobservable?: string;
  readonly waiting?: string;
}

export interface ObserveInput<Params> {
  readonly check: string;
  readonly args: Readonly<Record<string, unknown>>;
  readonly params: Params;
}

export interface DefineObserverInput<Id extends ObserverId, Params> {
  readonly id: Id;
  readonly params: StandardSchema<Params>;
  readonly observe: (input: ObserveInput<Params>, powers: WorldPowers) => Observed;
}

export interface AnyObserver {
  readonly id: ObserverId;
  readonly admitParams: (raw: unknown) => RunnerOptionValidation<unknown>;
  readonly dispatch: (args: unknown, powers: WorldPowers) => Observed;
}

export interface Observer<
  Id extends ObserverId = ObserverId,
  Params = unknown,
> extends AnyObserver {
  readonly id: Id;
  readonly params: StandardSchema<Params>;
  readonly observe: DefineObserverInput<Id, Params>["observe"];
}

export class ObserverError extends Error {
  override readonly name: string = "ObserverError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const OBSERVER_ID_RE = /^[a-z][a-z0-9.-]*\/observe\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/;

export function isValidObserverId(id: string): boolean {
  return OBSERVER_ID_RE.test(id);
}

function isRec(value: unknown): value is Readonly<Record<string, unknown>> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function issueText(issues: readonly RunnerOptionIssue[]): string {
  const first = issues[0];
  if (first === undefined) return "invalid";
  return first.path.length > 0 ? `${first.path.join(".")}: ${first.message}` : first.message;
}

export function defineObserver<const Id extends ObserverId, Params>(
  input: DefineObserverInput<Id, Params>,
): Observer<Id, Params> {
  if (!isValidObserverId(input.id)) {
    throw new ObserverError(
      "INVALID_OBSERVER",
      `observer id ${JSON.stringify(input.id)} must match <namespace>/observe/<name>/<v>`,
    );
  }
  const admitParams = (raw: unknown): RunnerOptionValidation<Params> => {
    const checked = validateStandard(input.params, raw === undefined ? {} : raw);
    if (checked.ok === "async") {
      throw new ObserverError(
        "INVALID_OBSERVER",
        `observer ${input.id} params must validate synchronously`,
      );
    }
    return checked;
  };
  const dispatch = (args: unknown, powers: WorldPowers): Observed => {
    const check = isRec(args) ? args["check"] : undefined;
    const checkArgs = isRec(args) ? args["args"] : undefined;
    if (typeof check !== "string" || !isRec(checkArgs)) {
      throw new ObserverError("INVALID_INPUT", "observer:observe requires a check id and its args");
    }
    const params = admitParams(isRec(args) ? args["params"] : undefined);
    if (!params.ok) {
      throw new ObserverError("INVALID_OBSERVER_PARAMS", issueText(params.issues));
    }
    return input.observe({ check, args: checkArgs, params: params.value }, powers);
  };
  return Object.freeze({
    id: input.id,
    params: input.params,
    observe: input.observe,
    admitParams,
    dispatch,
  });
}
