import { runSync, sync } from "effect/Effect";
import { isBoolean } from "effect/Predicate";
import { EvaluatorError, defineEvaluator, defineInstallation } from "telar/spec";
import type { TelarSpecV1 } from "telar/spec";
import { scenario, spec } from "./pack.ts";

const majority = defineEvaluator({
  id: "score/evaluator/majority/1",
  evaluate: ({ votes }) =>
    runSync(
      sync(() => {
        if (!Array.isArray(votes) || !votes.every(isBoolean)) {
          throw new EvaluatorError("BAD_SCORE_CALL", "Expected boolean votes");
        }
        return { holds: votes.filter(Boolean).length > votes.length / 2 };
      }),
    ),
});

export const score = defineInstallation({
  name: "score",
  spec: () => spec as unknown as TelarSpecV1,
  pack: () => [scenario],
  evaluators: [majority],
  fills: { "hook:score.send": () => ({ allow: true }) },
});

export const { declare, call } = score;
