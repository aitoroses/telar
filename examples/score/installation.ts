import { runSync, sync } from "effect/Effect";
import { isBoolean, isObject, isString } from "effect/Predicate";
import spec from "./score.spec.json";
import scenario from "./majority.scenario.json";

export const score = {
  config: (config: { readonly name: string }) => config,
};

export const declare = {
  type: "declare",
  v: 1,
  name: "score",
  capabilities: [],
  opens: [],
  fills: ["check:score.majority", "hook:score.send"],
  wraps: [],
};

export function call(frame: unknown) {
  return runSync(sync(() => {
    if (!isObject(frame) || !("id" in frame) || !isString(frame.id) || !("point" in frame)) {
      throw new Error("Invalid call frame");
    }
    if (frame.point === "install:admit") {
      return { type: "answer", id: frame.id, value: [] };
    }
    if (frame.point === "install:spec") {
      return { type: "answer", id: frame.id, value: spec };
    }
    if (frame.point === "install:pack") {
      return { type: "answer", id: frame.id, value: [scenario] };
    }
    if (frame.point === "hook:score.send") {
      return { type: "answer", id: frame.id, value: { allow: true } };
    }
    if (frame.point === "check:score.majority" && "args" in frame && isObject(frame.args)) {
      const votes = "votes" in frame.args ? frame.args.votes : undefined;
      if (Array.isArray(votes) && votes.every(isBoolean)) {
        const holds = votes.filter(Boolean).length > votes.length / 2;
        return { type: "answer", id: frame.id, value: { holds } };
      }
    }
    return { type: "error", id: frame.id, code: "BAD_SCORE_CALL", message: "Expected boolean votes" };
  }));
}
