import { pipe } from "effect/Function";
import * as Micro from "effect/Micro";

interface CallFrame {
  readonly type: "call";
  readonly id: string;
  readonly point: string;
  readonly args?: Record<string, unknown>;
}

interface MajorityArgs {
  readonly scores: ReadonlyArray<number>;
  readonly threshold: number;
}

export const declare = {
  type: "declare",
  v: 1,
  name: "score",
  capabilities: [] as ReadonlyArray<string>,
  opens: [] as ReadonlyArray<string>,
  fills: ["check:score.majority", "hook:score.send"],
  wraps: [] as ReadonlyArray<string>,
};

function evaluateMajority(
  args: MajorityArgs,
): Micro.Micro<{ holds: boolean; evidence: string }> {
  return pipe(
    Micro.sync(() => args.scores.filter((value) => value >= args.threshold).length),
    Micro.map((passing) => {
      const total = args.scores.length;
      const holds = total > 0 && passing * 2 > total;
      return {
        holds,
        evidence: `${passing}/${total} scores >= ${args.threshold}`,
      };
    }),
  );
}

function evaluateSend(
  rendered: string,
): Micro.Micro<{ allow: boolean; reason?: string }> {
  return pipe(
    Micro.sync(() => rendered.includes("FORBIDDEN")),
    Micro.map((blocked) =>
      blocked
        ? { allow: false, reason: "forbidden token in message" }
        : { allow: true },
    ),
  );
}

export function call(frame: CallFrame): Record<string, unknown> {
  if (frame.point === "check:score.majority") {
    const raw = frame.args ?? {};
    const scores = Array.isArray(raw.scores)
      ? raw.scores.filter((n): n is number => typeof n === "number")
      : [];
    const threshold = typeof raw.threshold === "number" ? raw.threshold : 0;
    const value = Micro.runSync(evaluateMajority({ scores, threshold }));
    return { type: "answer", id: frame.id, value };
  }
  if (frame.point === "hook:score.send") {
    const raw = frame.args ?? {};
    const rendered = typeof raw.rendered === "string" ? raw.rendered : "";
    const value = Micro.runSync(evaluateSend(rendered));
    return { type: "answer", id: frame.id, value };
  }
  return {
    type: "error",
    id: frame.id,
    code: "UNSUPPORTED_POINT",
    message: `score plugin does not fill ${frame.point}`,
  };
}
