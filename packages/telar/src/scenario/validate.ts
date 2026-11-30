import { ScenarioCompileError, type ScenarioStepV1 } from "./types.js";

export const STEP_ID_RE: RegExp = /^[a-z0-9][a-z0-9/_.-]*$/;
export const STEP_NOTE_RE: RegExp = /^\[id:([a-z0-9][a-z0-9/_.-]*)\](?: ([\s\S]*))?$/;

export function stepIdOf(step: Pick<ScenarioStepV1, "note">): string | undefined {
  if (typeof step.note !== "string") return undefined;
  const match = STEP_NOTE_RE.exec(step.note);
  return match?.[1];
}

export function stepById<S extends Pick<ScenarioStepV1, "note">>(
  sc: { readonly steps: readonly S[] },
  id: string,
): S {
  if (!STEP_ID_RE.test(id)) {
    throw new ScenarioCompileError("stepById", `invalid step id ${JSON.stringify(id)}`);
  }
  const found = sc.steps.find((s) => stepIdOf(s) === id);
  if (found === undefined) {
    throw new ScenarioCompileError(
      "stepById",
      `scenario has no step with id ${JSON.stringify(id)}`,
    );
  }
  return found;
}
