export type EvaluatorId = `${string}/evaluator/${string}/${number}`;

export type StdEvaluatorId = `telar.std/${string}/${number}`;

export interface Evaluation {
  readonly holds: boolean;
  readonly evidence?: string;
}

export type EvaluatorArgs = Readonly<Record<string, unknown>>;

export interface Evaluator<Id extends EvaluatorId = EvaluatorId> {
  readonly id: Id;
  readonly evaluate: (args: EvaluatorArgs) => Evaluation;
}

export type AnyEvaluator = Evaluator;

export class EvaluatorError extends Error {
  override readonly name: string = "EvaluatorError";
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.code = code;
  }
}

const EVALUATOR_ID_RE = /^[a-z][a-z0-9-]*\/evaluator\/[a-z][a-z0-9-]*\/[1-9][0-9]*$/;

export function isValidEvaluatorId(id: string): boolean {
  return EVALUATOR_ID_RE.test(id);
}

function isRec(value: unknown): value is EvaluatorArgs {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function decodeEvaluation(id: string, raw: unknown): Evaluation {
  const bad = (why: string): never => {
    throw new EvaluatorError("INVALID_EVALUATION", `evaluator ${id} ${why}`);
  };
  if (!isRec(raw)) return bad("must return {holds, evidence?}");
  const extra = Object.keys(raw).find((k) => k !== "holds" && k !== "evidence");
  if (extra !== undefined) return bad(`returned unknown key ${JSON.stringify(extra)}`);
  const { holds, evidence } = raw;
  if (typeof holds !== "boolean") return bad("must return a boolean holds");
  if (evidence === undefined) return { holds };
  if (typeof evidence !== "string" || evidence.length === 0) {
    return bad("evidence must be a non-empty string");
  }
  return { holds, evidence };
}

export function defineEvaluator<const Id extends EvaluatorId>(input: {
  readonly id: Id;
  readonly evaluate: (args: EvaluatorArgs) => Evaluation;
}): Evaluator<Id> {
  if (!isValidEvaluatorId(input.id)) {
    throw new EvaluatorError(
      "INVALID_EVALUATOR",
      `evaluator id ${JSON.stringify(input.id)} must match <installation>/evaluator/<name>/<v>`,
    );
  }
  return Object.freeze({ id: input.id, evaluate: input.evaluate });
}
